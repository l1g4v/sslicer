//! Slicing engine: turn a [`Scene`](crate::scene::Scene) plus printer and resin
//! profiles into a stream of run-length-encoded grey layers.
//!
//! Model (spec section 5):
//! - Sample plane at the middle of each layer: `z = (i + 0.5) * layer_height`,
//!   on a layer grid anchored at the build plate (Z=0).
//! - Fill rule: non-zero winding over all shells, so overlapping parts,
//!   supports and bases merge without booleans, and reversed-winding inner
//!   shells read as holes.
//! - Grey: 8-bit coverage. Anti-aliasing uses `antialias` sub-scanlines per
//!   pixel row (1, 2, 4 or 8); level 1 thresholds coverage at 50 %.
//!   Horizontal coverage is exact (fractional), vertical uses sub-scanlines.
//! - Layers are streamed to the caller's sink in order; the whole uncompressed
//!   stack is never held in memory.
//!
//! Backends: a multithreaded CPU rasterizer (rayon) and a GPU rasterizer
//! (wgpu compute). [`Device`] selects auto / gpu / cpu; auto falls back to CPU
//! when no adapter is available.

pub mod cpu;
pub mod geometry;
pub mod gpu;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::mesh::Mesh;
use crate::profile::{Printer, Resin};
use crate::scene::Scene;

pub use geometry::Segment;

/// Which device to slice on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    /// Prefer the GPU (high-performance adapter); fall back to CPU when no
    /// adapter is available.
    #[default]
    Auto,
    /// Require the GPU; [`Error::NoGpuAdapter`] when none is available.
    Gpu,
    /// Multithreaded CPU only.
    Cpu,
}

/// Slicing options.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SliceOptions {
    /// Device selection (see [`Device`]).
    pub device: Device,
    /// Anti-aliasing level: number of sub-scanlines per pixel row.
    /// One of 1, 2, 4 or 8. Level 1 thresholds coverage at 50 % (binary).
    pub antialias: u32,
}

impl Default for SliceOptions {
    fn default() -> Self {
        SliceOptions {
            device: Device::Auto,
            antialias: 4,
        }
    }
}

impl SliceOptions {
    /// Validate the options, returning a clear error for bad input.
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!(self.antialias, 1 | 2 | 4 | 8) {
            return Err(Error::Gpu(format!(
                "invalid anti-aliasing level {}; expected 1, 2, 4 or 8",
                self.antialias
            )));
        }
        Ok(())
    }
}

/// One run-length-encoded span of a layer: `len` consecutive pixels with grey
/// `value` (0–255). Runs tile each image row; no run crosses a row boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// Number of pixels.
    pub len: u32,
    /// Grey value 0–255.
    pub value: u8,
}

/// One sliced layer: a full-image run-length-encoded grey mask.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Zero-based layer index.
    pub index: u32,
    /// Z of the layer's top surface in mm: `(index_absolute + 1) * layer_height`.
    pub z_top_mm: f32,
    /// Run-length encoding of the full image, row-major. The runs of one row
    /// sum to the image width; runs never cross rows.
    pub runs: Vec<Run>,
}

impl Layer {
    /// Builds a layer from a grey pixel buffer (row-major, `width * height`).
    pub fn from_grey(index: u32, z_top_mm: f32, width: u32, grey: &[u8]) -> Layer {
        let runs = grey
            .par_chunks(width.max(1) as usize)
            .flat_map_iter(|row| {
                row.chunk_by(|a, b| a == b).map(|run| Run {
                    len: run.len() as u32,
                    value: run[0],
                })
            })
            .collect();
        Layer {
            index,
            z_top_mm,
            runs,
        }
    }

    /// Expand the runs back to a row-major grey buffer of `width * height`.
    pub fn expand(&self, width: u32) -> Vec<u8> {
        let width = width as usize;
        let mut grey = Vec::new();
        for run in &self.runs {
            grey.extend(std::iter::repeat_n(run.value, run.len as usize));
        }
        debug_assert_eq!(grey.len() % width, 0);
        grey
    }

    /// Total image pixels implied by the runs.
    pub fn pixel_count(&self) -> u64 {
        self.runs.iter().map(|r| r.len as u64).sum()
    }

    /// Covered area in mm², treating grey `v` as coverage `v / 255`.
    pub fn area_mm2(&self, pixel_area_mm2: f32) -> f32 {
        let mut cov_pixels = 0.0f32;
        for run in &self.runs {
            cov_pixels += run.len as f32 * (run.value as f32 / 255.0);
        }
        cov_pixels * pixel_area_mm2
    }

    /// Mean grey value (0–255) over the whole image.
    pub fn mean_grey(&self) -> f32 {
        let mut sum = 0.0f64;
        let mut count = 0u64;
        for run in &self.runs {
            sum += run.value as f64 * run.len as f64;
            count += run.len as u64;
        }
        if count == 0 {
            0.0
        } else {
            (sum / count as f64) as f32
        }
    }
}

/// Which backend actually ran, and on what device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    /// Multithreaded CPU; `String` describes the thread pool, e.g. "cpu (8 threads)".
    Cpu(String),
    /// GPU; `String` is the adapter name from wgpu.
    Gpu(String),
}

impl Backend {
    /// Human-readable device description (for logs and benchmark output).
    pub fn description(&self) -> String {
        match self {
            Backend::Cpu(d) | Backend::Gpu(d) => d.clone(),
        }
    }
}

/// Results of a slicing job.
#[derive(Debug, Clone)]
pub struct SliceStats {
    /// Number of layers produced (0 for an empty scene).
    pub layer_count: u32,
    /// Backend that ran and the device it used.
    pub backend: Backend,
    /// Wall-clock slicing time.
    pub duration: std::time::Duration,
    /// Triangles across all scene objects.
    pub triangles: usize,
}

/// Job context: progress reporting and cancellation.
///
/// Cloneable; all clones share the same cancellation flag and progress
/// callback. The slicer checks [`JobCtx::is_cancelled`] between layers and
/// stops early when it is set.
#[derive(Debug, Clone, Default)]
pub struct JobCtx {
    inner: Arc<JobCtxInner>,
}

#[derive(Default)]
struct JobCtxInner {
    cancel: AtomicBool,
    progress: Option<Box<dyn Fn(f32) + Send + Sync>>,
}

impl std::fmt::Debug for JobCtxInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobCtxInner")
            .field("cancel", &self.cancel)
            .field("has_progress", &self.progress.is_some())
            .finish()
    }
}

impl JobCtx {
    /// A new context with no progress callback.
    pub fn new() -> Self {
        JobCtx::default()
    }

    /// Set the progress callback (receives a fraction 0.0–1.0).
    pub fn with_progress<F>(self, f: F) -> Self
    where
        F: Fn(f32) + Send + Sync + 'static,
    {
        JobCtx {
            inner: Arc::new(JobCtxInner {
                cancel: AtomicBool::new(false),
                progress: Some(Box::new(f)),
            }),
        }
    }

    /// Signal the job to stop after the current layer.
    pub fn cancel(&self) {
        self.inner.cancel.store(true, Ordering::Relaxed);
    }

    /// Whether cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.cancel.load(Ordering::Relaxed)
    }

    /// Report progress (no-op without a callback).
    pub fn report(&self, fraction: f32) {
        if let Some(f) = &self.inner.progress {
            f(fraction.clamp(0.0, 1.0));
        }
    }
}

/// World-to-pixel mapping for one printer: resolution, pixel pitch and
/// mirroring. Origin at plate centre, Z up; row 0 is the top (+Y) edge.
#[derive(Debug, Clone)]
pub struct SliceGrid {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// Pixel pitch X in mm.
    pub pitch_x: f32,
    /// Pixel pitch Y in mm.
    pub pitch_y: f32,
    /// Mirror columns (printer `mirror[0]`).
    pub mirror_x: bool,
    /// Mirror rows (printer `mirror[1]`).
    pub mirror_y: bool,
}

impl SliceGrid {
    /// Build the grid from a printer profile.
    pub fn from_printer(printer: &Printer) -> SliceGrid {
        let [pitch_x, pitch_y] = printer.pixel_pitch_mm();
        SliceGrid {
            width: printer.px[0],
            height: printer.px[1],
            pitch_x,
            pitch_y,
            mirror_x: printer.mirror[0],
            mirror_y: printer.mirror[1],
        }
    }

    /// Build plate half-extents in mm: X spans `[-half_x, half_x]`,
    /// Y spans `[-half_y, half_y]`.
    pub fn half_extents(&self) -> (f32, f32) {
        (
            self.width as f32 * self.pitch_x * 0.5,
            self.height as f32 * self.pitch_y * 0.5,
        )
    }

    /// World X of a pixel column's centre (column 0 is the left edge).
    pub fn col_center_x(&self, col: u32) -> f32 {
        let (half_x, _) = self.half_extents();
        let x = -half_x + (col as f32 + 0.5) * self.pitch_x;
        if self.mirror_x {
            half_x - (col as f32 + 0.5) * self.pitch_x
        } else {
            x
        }
    }

    /// World Y of a pixel row's centre (row 0 is the top edge, +Y).
    pub fn row_center_y(&self, row: u32) -> f32 {
        let (_, half_y) = self.half_extents();
        let y = half_y - (row as f32 + 0.5) * self.pitch_y;
        if self.mirror_y {
            -half_y + (row as f32 + 0.5) * self.pitch_y
        } else {
            y
        }
    }

    /// Continuous column coordinate of a world X (pixel centres at integers).
    pub fn world_x_to_col(&self, x: f32) -> f32 {
        let (half_x, _) = self.half_extents();
        if self.mirror_x {
            (half_x - x) / self.pitch_x - 0.5
        } else {
            (x + half_x) / self.pitch_x - 0.5
        }
    }

    /// Continuous row coordinate of a world Y (pixel centres at integers).
    pub fn world_y_to_row(&self, y: f32) -> f32 {
        let (_, half_y) = self.half_extents();
        if self.mirror_y {
            (y + half_y) / self.pitch_y - 0.5
        } else {
            (half_y - y) / self.pitch_y - 0.5
        }
    }
}

/// Resolve the device selection into a concrete backend, creating the GPU
/// context when needed. `auto` falls back to CPU when no adapter exists.
pub fn resolve_backend(device: Device) -> Result<Backend, Error> {
    match device {
        Device::Cpu => Ok(Backend::Cpu(format!(
            "cpu ({} threads)",
            rayon::current_num_threads()
        ))),
        Device::Gpu => {
            let info = gpu::probe_adapter()?;
            Ok(Backend::Gpu(info))
        }
        Device::Auto => match gpu::probe_adapter() {
            Ok(info) => Ok(Backend::Gpu(info)),
            Err(e) => {
                log::warn!("GPU unavailable ({e}); falling back to CPU slicing");
                Ok(Backend::Cpu(format!(
                    "cpu ({} threads)",
                    rayon::current_num_threads()
                )))
            }
        },
    }
}

/// Compute the world-space meshes of a scene once (transforms applied).
pub fn world_meshes(scene: &Scene) -> Vec<Mesh> {
    scene.world_meshes().map(|(_, m)| m).collect()
}

/// Layer grid for a scene: `(first_absolute_layer_index, layer_count)`.
///
/// Layers are tiled on a grid anchored at the build plate (Z=0) with the
/// resin's layer height; the range covers the scene's Z bounds.
pub fn layer_grid(scene: &Scene, resin: &Resin) -> Option<(i64, u32)> {
    let bounds = scene.bounds()?;
    layer_span(bounds.min.z, bounds.max.z, resin.layer_height)
}

/// Layer grid for a height range: `(first_absolute_layer_index, layer_count)`.
/// `None` when a value is not finite or the layer height is not positive.
pub fn layer_span(z_min: f32, z_max: f32, lh: f32) -> Option<(i64, u32)> {
    if !lh.is_finite() || lh <= 0.0 {
        return None;
    }
    if !(z_min.is_finite() && z_max.is_finite()) {
        return None;
    }
    let first = (z_min / lh).floor() as i64;
    let last = ((z_max / lh).ceil() as i64) - 1;
    let count = (last - first + 1).max(1) as u32;
    Some((first, count))
}

/// Z of the sample plane (middle of the layer) for an absolute layer index.
pub fn layer_sample_z(absolute_index: i64, resin: &Resin) -> f32 {
    (absolute_index as f32 + 0.5) * resin.layer_height
}

/// Z of the layer's top surface for an absolute layer index.
pub fn layer_top_z(absolute_index: i64, resin: &Resin) -> f32 {
    (absolute_index as f32 + 1.0) * resin.layer_height
}

/// Slice a scene into a stream of run-length-encoded grey layers.
///
/// This is the main entry point. It validates the options, computes the
/// world-space meshes and the layer grid, resolves the slicing backend (GPU
/// with CPU fallback for [`Device::Auto`]), and streams each layer to `sink`
/// in order. Returns [`SliceStats`] describing the job.
///
/// The sink's error type `E` must cover [`Error`]; layer production stops at
/// the first `Err` returned by the sink. Cancellation via [`JobCtx`] stops
/// after the current layer.
pub fn slice<E>(
    scene: &Scene,
    printer: &Printer,
    resin: &Resin,
    opts: &SliceOptions,
    ctx: &JobCtx,
    sink: &mut dyn FnMut(Layer) -> Result<(), E>,
) -> Result<SliceStats, E>
where
    E: From<Error>,
{
    opts.validate()?;
    let start = Instant::now();
    let meshes = world_meshes(scene);
    let grid = SliceGrid::from_printer(printer);
    let triangles = scene.total_triangles();

    // Resolve the backend, creating the GPU context when selected. Auto falls
    // back to CPU when no adapter (or device creation) fails.
    enum BackendRun {
        Cpu,
        Gpu(gpu::GpuContext),
    }
    let run = match opts.device {
        Device::Cpu => BackendRun::Cpu,
        Device::Gpu => BackendRun::Gpu(gpu::GpuContext::new()?),
        Device::Auto => match gpu::GpuContext::new() {
            Ok(g) => BackendRun::Gpu(g),
            Err(e) => {
                log::warn!("GPU slicing unavailable ({e}); falling back to CPU");
                BackendRun::Cpu
            }
        },
    };
    let cpu = || Backend::Cpu(format!("cpu ({} threads)", rayon::current_num_threads()));
    let mut backend = match &run {
        BackendRun::Cpu => cpu(),
        BackendRun::Gpu(g) => Backend::Gpu(g.adapter_name()),
    };

    let (first, count) = layer_grid(scene, resin).unwrap_or((0, 0));
    let produced = if count == 0 {
        0
    } else {
        match run {
            BackendRun::Cpu => {
                cpu::slice_stream(&meshes, &grid, resin, opts, ctx, first, count, sink)?
            }
            BackendRun::Gpu(g) => {
                let (mut done, mut sink_failed) = (0, false);
                let result = g.slice_stream(
                    &meshes,
                    &grid,
                    resin,
                    opts,
                    ctx,
                    first,
                    count,
                    &mut |layer| {
                        let r = sink(layer);
                        sink_failed = r.is_err();
                        done += r.is_ok() as u32;
                        r
                    },
                );
                match result {
                    // The GPU gave up part-way: finish the remaining layers on the CPU.
                    Err(_) if opts.device == Device::Auto && !sink_failed => {
                        log::warn!("GPU slicing failed at layer {done}; continuing on the CPU");
                        backend = cpu();
                        let (from, left) = (first + done as i64, count - done);
                        done + cpu::slice_stream(
                            &meshes,
                            &grid,
                            resin,
                            opts,
                            ctx,
                            from,
                            left,
                            &mut |mut layer| {
                                layer.index += done;
                                sink(layer)
                            },
                        )?
                    }
                    other => other?,
                }
            }
        }
    };

    Ok(SliceStats {
        layer_count: produced,
        backend,
        duration: start.elapsed(),
        triangles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile;

    #[test]
    fn layer_from_grey_roundtrips() {
        // 4x2 image: two black rows patterns.
        let width = 4;
        let grey = vec![
            0, 255, 255, 0, // row 0
            128, 128, 0, 0, // row 1
        ];
        let layer = Layer::from_grey(0, 0.05, width, &grey);
        // Row 0: black(1) white(2) black(1); row 1: grey(2) black(2).
        assert_eq!(
            layer.runs,
            vec![
                Run { len: 1, value: 0 },
                Run { len: 2, value: 255 },
                Run { len: 1, value: 0 },
                Run { len: 2, value: 128 },
                Run { len: 2, value: 0 },
            ]
        );
        assert_eq!(layer.expand(width), grey);
        assert_eq!(layer.pixel_count(), 8);
    }

    #[test]
    fn area_counts_coverage() {
        // 10x1 image, fully white => 10 pixels of coverage.
        let grey = vec![255; 10];
        let layer = Layer::from_grey(0, 0.0, 10, &grey);
        assert!((layer.area_mm2(1.0) - 10.0).abs() < 1e-3);
        // Half-grey everywhere => 5.0.
        let grey = vec![128; 10];
        let layer = Layer::from_grey(0, 0.0, 10, &grey);
        let area = layer.area_mm2(1.0);
        assert!((area - 10.0 * 128.0 / 255.0).abs() < 1e-3);
    }

    #[test]
    fn grid_maps_world_to_pixels() {
        let printer = profile::builtin_printers()[0].clone(); // generic-4k
        let grid = SliceGrid::from_printer(&printer);
        // Origin (plate centre) maps to the image centre.
        let col = grid.world_x_to_col(0.0);
        let row = grid.world_y_to_row(0.0);
        assert!((col - (grid.width as f32 * 0.5 - 0.5)).abs() < 0.51);
        assert!((row - (grid.height as f32 * 0.5 - 0.5)).abs() < 0.51);
        // Pixel pitch matches volume / resolution.
        let [px, py] = printer.pixel_pitch_mm();
        assert!((px - printer.volume_mm[0] / printer.px[0] as f32).abs() < 1e-4);
        assert!((py - printer.volume_mm[1] / printer.px[1] as f32).abs() < 1e-4);
    }

    #[test]
    fn layer_grid_covers_scene() {
        let scene = crate::scene::Scene::new();
        let mut scene = scene;
        scene.add("cube", crate::mesh::primitives::cube(20.0));
        let resin = profile::builtin_resins()[1].clone(); // 50µm
        let (first, count) = layer_grid(&scene, &resin).unwrap();
        assert_eq!(first, 0); // cube sits on Z=0
        assert_eq!(count, 400); // 20mm / 0.05mm
    }

    #[test]
    fn job_ctx_cancel_and_progress() {
        let ctx = JobCtx::new();
        assert!(!ctx.is_cancelled());
        ctx.cancel();
        assert!(ctx.is_cancelled());
        // Progress callback receives clamped fractions.
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen2 = std::sync::Arc::clone(&seen);
        let ctx = JobCtx::new().with_progress(move |f| seen2.lock().unwrap().push(f));
        ctx.report(0.5);
        ctx.report(-1.0);
        ctx.report(2.0);
        assert_eq!(*seen.lock().unwrap(), vec![0.5, 0.0, 1.0]);
    }

    #[test]
    fn options_validate() {
        let mut opts = SliceOptions::default();
        assert!(opts.validate().is_ok());
        opts.antialias = 3;
        assert!(opts.validate().is_err());
    }
}
