//! GPU rasterizer via wgpu compute.
//!
//! Requests the high-performance adapter (discrete graphics when present) and
//! rasterizes each layer with the same non-zero-winding model as the CPU
//! backend: one workgroup per image row, cooperative crossing collection into
//! shared memory, an in-shared-memory sort, then per-thread column-block
//! coverage accumulation with exact fractional horizontal coverage and
//! `antialias` sub-scanlines per pixel row.
//!
//! The shader writes one byte per pixel and the host reads the layer back after
//! a blocking poll. Layers are streamed in order like [`crate::slice::cpu`].

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use wgpu::util::DeviceExt;

use crate::error::Error;
use crate::mesh::Mesh;
use crate::profile::Resin;
use crate::slice::cpu::rasterize_layer;
use crate::slice::geometry::{Segment, cross_section};
use crate::slice::{JobCtx, Layer, SliceGrid, SliceOptions, layer_sample_z, layer_top_z};

/// Compute shader source. See the module docs for the algorithm.
const SHADER: &str = r#"
struct Params {
    width: u32,
    height: u32,
    pitch_x: f32,
    pitch_y: f32,
    half_x: f32,
    half_y: f32,
    mirror_x: u32,
    mirror_y: u32,
    subscanlines: u32,
    segment_count: u32,
    _pad0: u32,
    _pad1: u32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> segments: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> grey: array<u32>;

const SH_CROSS: u32 = 256u;
const MAX_COLS: u32 = 64u;

var<workgroup> sh_x: array<f32, SH_CROSS>;
var<workgroup> sh_d: array<f32, SH_CROSS>;
var<workgroup> sh_count: atomic<u32>;

@compute @workgroup_size(256, 1, 1)
fn main(
    @builtin(workgroup_id) wg: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
) {
    let row = wg.x;
    if row >= params.height {
        return;
    }
    let width = params.width;
    // A multiple of 4, so no two threads share an output word.
    let cols_per_thread = (width + 1023u) / 1024u * 4u;
    // Threads past the last column still collect crossings below, so they get an
    // empty column range instead of returning early.
    let c0 = min(lid * cols_per_thread, width);
    let c1 = min(c0 + cols_per_thread, width);

    let l = params.subscanlines;
    let n_seg = params.segment_count;

    var y_center: f32;
    if params.mirror_y == 0u {
        y_center = params.half_y - (f32(row) + 0.5) * params.pitch_y;
    } else {
        y_center = -params.half_y + (f32(row) + 0.5) * params.pitch_y;
    }
    let y_top = y_center + params.pitch_y * 0.5;

    var cov: array<f32, MAX_COLS>;
    for (var c = 0u; c < MAX_COLS; c = c + 1u) {
        cov[c] = 0.0;
    }

    for (var s = 0u; s < l; s = s + 1u) {
        let y_sub = y_top - (f32(s) + 0.5) / f32(l) * params.pitch_y;

        if lid == 0u {
            atomicStore(&sh_count, 0u);
        }
        workgroupBarrier();

        // Cooperative crossing collection: each thread checks a strided subset.
        var i = lid;
        loop {
            if i >= n_seg {
                break;
            }
            let seg = segments[i];
            let x0 = seg.x;
            let y0 = seg.y;
            let x1 = seg.z;
            let y1 = seg.w;
            if (y0 <= y_sub) != (y1 <= y_sub) {
                let span = y1 - y0;
                var cx: f32;
                if abs(span) < 1e-9 {
                    cx = 0.5 * (x0 + x1);
                } else {
                    cx = x0 + (y_sub - y0) / span * (x1 - x0);
                }
                var cf: f32;
                if params.mirror_x == 0u {
                    cf = (cx + params.half_x) / params.pitch_x - 0.5;
                } else {
                    cf = (params.half_x - cx) / params.pitch_x - 0.5;
                }
                let delta = select(-1.0, 1.0, y0 < y1);
                let idx = atomicAdd(&sh_count, 1u);
                if idx < SH_CROSS {
                    sh_x[idx] = cf;
                    sh_d[idx] = delta;
                }
            }
            i = i + 256u;
        }
        workgroupBarrier();

        let n_cross = min(atomicLoad(&sh_count), SH_CROSS);

        // Pad unused slots with +inf so they sort after real crossings.
        var p = lid;
        loop {
            if p >= SH_CROSS {
                break;
            }
            if p >= n_cross {
                sh_x[p] = 1e30;
                sh_d[p] = 0.0;
            }
            p = p + 256u;
        }
        workgroupBarrier();

        // Sort crossings by col_f (thread 0; n_cross is small in practice).
        if lid == 0u {
            for (var a = 1u; a < n_cross; a = a + 1u) {
                let kx = sh_x[a];
                let kd = sh_d[a];
                var b = a;
                loop {
                    if b == 0u {
                        break;
                    }
                    if sh_x[b - 1u] > kx {
                        sh_x[b] = sh_x[b - 1u];
                        sh_d[b] = sh_d[b - 1u];
                        b = b - 1u;
                    } else {
                        break;
                    }
                }
                sh_x[b] = kx;
                sh_d[b] = kd;
            }
        }
        workgroupBarrier();

        // Fill: walk sorted crossings, accumulate coverage for this thread's
        // column block. Pixel c covers col_f [c - 0.5, c + 0.5].
        var winding = 0.0;
        var prev = -1e30;
        var ci = 0u;
        loop {
            if ci >= n_cross {
                break;
            }
            let cf = sh_x[ci];
            let delta = sh_d[ci];
            if winding != 0.0 {
                let a = max(prev, f32(c0) - 0.5);
                let b = min(cf, f32(c1 - 1u) + 0.5);
                if b > a {
                    let first = max(c0, u32(floor(a + 0.5)));
                    let last = min(c1 - 1u, u32(ceil(b + 0.5) - 1.0));
                    var cc = first;
                    loop {
                        if cc > last {
                            break;
                        }
                        let cfw = f32(cc);
                        let ov = min(b, cfw + 0.5) - max(a, cfw - 0.5);
                        if ov > 0.0 && cc - c0 < MAX_COLS {
                            cov[cc - c0] += ov;
                        }
                        cc = cc + 1u;
                    }
                }
            }
            winding += delta;
            prev = cf;
            ci = ci + 1u;
        }
        // Tail after the last crossing.
        if winding != 0.0 {
            let a = max(prev, f32(c0) - 0.5);
            let b = f32(c1 - 1u) + 0.5;
            if b > a {
                let first = max(c0, u32(floor(a + 0.5)));
                let last = min(c1 - 1u, u32(ceil(b + 0.5) - 1.0));
                var cc = first;
                loop {
                    if cc > last {
                        break;
                    }
                    let cfw = f32(cc);
                    let ov = min(b, cfw + 0.5) - max(a, cfw - 0.5);
                    if ov > 0.0 && cc - c0 < MAX_COLS {
                        cov[cc - c0] += ov;
                    }
                    cc = cc + 1u;
                }
            }
        }
        workgroupBarrier();
    }

    // Write grey for this thread's columns.
    let denom = f32(l);
    var word = 0u;
    var c = c0;
    loop {
        if c >= c1 {
            break;
        }
        let covv = cov[c - c0] / denom;
        var g: u32;
        if l == 1u {
            g = select(0u, 255u, covv >= 0.5);
        } else {
            g = u32(round(covv * 255.0));
        }
        word |= g << (8u * (c % 4u));
        c = c + 1u;
        if c % 4u == 0u || c == c1 {
            grey[row * ((width + 3u) / 4u) + (c - 1u) / 4u] = word;
            word = 0u;
        }
    }
}
"#;

/// Uniform-block layout matching the shader's `Params` struct (48 bytes).
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
struct SliceParams {
    width: u32,
    height: u32,
    pitch_x: f32,
    pitch_y: f32,
    half_x: f32,
    half_y: f32,
    mirror_x: u32,
    mirror_y: u32,
    subscanlines: u32,
    segment_count: u32,
    _pad0: u32,
    _pad1: u32,
}

/// A created wgpu device + pipeline for GPU slicing.
pub struct GpuContext {
    _instance: wgpu::Instance,
    #[allow(dead_code)]
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    adapter_name: String,
    /// First uncaptured wgpu error (validation, out of memory, lost device).
    failure: Arc<Mutex<Option<String>>>,
}

impl GpuContext {
    /// Create the wgpu instance, request the high-performance adapter, and
    /// build the compute pipeline. Returns [`Error::NoGpuAdapter`] when no
    /// adapter is available.
    pub fn new() -> Result<GpuContext, Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None::<&wgpu::Surface<'static>>,
            apply_limit_buckets: false,
        }))
        .map_err(|e| Error::NoGpuAdapter {
            reason: e.to_string(),
        })?;
        let adapter_name = adapter.get_info().name.to_string();

        // Request the limits this rasterizer needs; wgpu defaults are lower
        // (notably a 128 MiB storage-buffer binding, too small for 8K/16K
        // layers). If the adapter cannot provide them, device creation fails
        // and the caller's Auto mode falls back to CPU.
        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: 512 * 1024 * 1024, // 512 MiB
            max_buffer_size: 512 * 1024 * 1024,
            ..wgpu::Limits::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("sslicer-slice"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: Default::default(),
            memory_hints: Default::default(),
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| Error::Gpu(e.to_string()))?;
        // wgpu's default handler panics; keep the message so slicing can fail
        // cleanly (and Auto can fall back to the CPU).
        let failure = Arc::new(Mutex::new(None));
        let slot = failure.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            slot.lock().unwrap().get_or_insert(e.to_string());
        }));

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("slice-shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(SHADER)),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("slice-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("slice-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("slice-pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        Ok(GpuContext {
            _instance: instance,
            adapter,
            device,
            queue,
            pipeline,
            bind_group_layout,
            adapter_name,
            failure,
        })
    }

    fn check(&self) -> Result<(), Error> {
        match self.failure.lock().unwrap().take() {
            Some(message) => Err(Error::Gpu(message)),
            None => Ok(()),
        }
    }

    /// The selected adapter's name (for logs and benchmark output).
    pub fn adapter_name(&self) -> String {
        self.adapter_name.clone()
    }

    /// Stream GPU-sliced layers to `sink`, in order. Returns the number of
    /// layers produced. Stops early if [`JobCtx`] is cancelled.
    #[allow(clippy::too_many_arguments)]
    pub fn slice_stream<E>(
        &self,
        meshes: &[Mesh],
        grid: &SliceGrid,
        resin: &Resin,
        opts: &SliceOptions,
        ctx: &JobCtx,
        first_layer: i64,
        layer_count: u32,
        sink: &mut dyn FnMut(Layer) -> Result<(), E>,
    ) -> Result<u32, E>
    where
        E: From<Error>,
    {
        let width = grid.width;
        let height = grid.height;
        let (half_x, half_y) = grid.half_extents();
        let l = opts.antialias;

        // Compute output buffer: one byte per pixel, rows padded to 4 bytes. The
        // shader writes it via STORAGE; each layer's result is copied into a
        // mappable staging buffer for read-back (see below).
        let stride = (width as usize).next_multiple_of(4);
        let grey_bytes = (stride * height as usize) as u64;
        let grey_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grey-out"),
            size: grey_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        // Staging buffer for read-back: mappable (MAP_READ) and a valid copy
        // destination (COPY_DST), so the MAPPABLE_PRIMARY_BUFFERS feature is
        // not required. Each layer is copied here, mapped, read, then unmapped.
        let staging_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("grey-staging"),
            size: grey_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        self.check()?;
        let mut produced = 0u32;
        for i in 0..layer_count {
            if ctx.is_cancelled() {
                break;
            }
            let abs = first_layer + i as i64;
            let z = layer_sample_z(abs, resin);
            let segments = cross_section(meshes, z);
            if crowded(&segments, grid, l) {
                let mut grey = vec![0u8; width as usize * height as usize];
                rasterize_layer(&segments, grid, l, &mut grey);
                sink(Layer::from_grey(i, layer_top_z(abs, resin), width, &grey))?;
                produced += 1;
                ctx.report(produced as f32 / layer_count.max(1) as f32);
                continue;
            }

            // Pack segments as vec4<x0, y0, x1, y1>.
            let mut seg_data: Vec<f32> = Vec::with_capacity(segments.len() * 4 + 4);
            for s in &segments {
                seg_data.extend_from_slice(&[s.x0, s.y0, s.x1, s.y1]);
            }
            if seg_data.is_empty() {
                seg_data.extend_from_slice(&[0.0; 4]);
            }
            let seg_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("segments"),
                    contents: bytemuck::cast_slice(&seg_data),
                    usage: wgpu::BufferUsages::STORAGE,
                });

            let params = SliceParams {
                width,
                height,
                pitch_x: grid.pitch_x,
                pitch_y: grid.pitch_y,
                half_x,
                half_y,
                mirror_x: grid.mirror_x as u32,
                mirror_y: grid.mirror_y as u32,
                subscanlines: l,
                segment_count: segments.len() as u32,
                _pad0: 0,
                _pad1: 0,
            };
            let params_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("params"),
                    contents: bytemuck::bytes_of(&params),
                    usage: wgpu::BufferUsages::UNIFORM,
                });

            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("slice-bg"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: seg_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: grey_buffer.as_entire_binding(),
                    },
                ],
            });

            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("slice-enc"),
                });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("slice-pass"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                // One workgroup per image row.
                pass.dispatch_workgroups(height, 1, 1);
            }
            // Copy the compute result into the mappable staging buffer.
            encoder.copy_buffer_to_buffer(&grey_buffer, 0, &staging_buffer, 0, grey_bytes);
            self.queue.submit(Some(encoder.finish()));
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .map_err(|e| Error::Gpu(e.to_string()))?;
            self.check()?;

            // Read back the grey from the staging
            // buffer: map for read, copy out, then unmap so the buffer is
            // Idle for the next layer's copy.
            self.map_read_blocking(&staging_buffer)?;
            let grey_view = staging_buffer
                .get_mapped_range(..)
                .map_err(|e| Error::Gpu(format!("mapped range: {e:?}")))?;
            let mut grey = grey_view.to_vec();
            drop(grey_view);
            staging_buffer.unmap();
            if stride != width as usize {
                grey = grey
                    .chunks(stride)
                    .flat_map(|row| &row[..width as usize])
                    .copied()
                    .collect();
            }

            let layer = Layer::from_grey(i, layer_top_z(abs, resin), width, &grey);
            sink(layer)?;
            produced += 1;
            ctx.report(produced as f32 / layer_count.max(1) as f32);
        }

        Ok(produced)
    }

    /// Map `buffer` for reading, blocking until the async mapping completes.
    ///
    /// `map_async` delivers its result via callback once the device processes
    /// it, so we poll the device until the callback fires. This keeps the
    /// streaming loop synchronous (one layer at a time) without holding a
    /// buffer mapped across submissions.
    fn map_read_blocking(&self, buffer: &wgpu::Buffer) -> Result<(), Error> {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |res| {
            let _ = tx.send(res);
        });
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(5)) {
                Ok(res) => {
                    return res.map_err(|e| Error::Gpu(format!("map_async read: {e:?}")));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Error::Gpu(
                        "map_async callback channel disconnected".to_string(),
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    self.device
                        .poll(wgpu::PollType::wait_indefinitely())
                        .map_err(|e| Error::Gpu(e.to_string()))?;
                }
            }
        }
    }
}

/// True when some sub-scanline may have more crossings than the shader can hold
/// (`SH_CROSS`); such layers go to the CPU rasterizer.
fn crowded(segments: &[Segment], grid: &SliceGrid, l: u32) -> bool {
    const SH_CROSS: i32 = 256;
    if segments.len() <= SH_CROSS as usize {
        return false;
    }
    let lines = (grid.height * l) as usize;
    let mut delta = vec![0i32; lines + 1];
    let (_, half_y) = grid.half_extents();
    let line = |y: f32| (half_y - y) / grid.pitch_y * l as f32 - 0.5;
    for s in segments {
        let (a, b) = (line(s.y0.max(s.y1)), line(s.y0.min(s.y1)));
        // Slightly widened, so rounding cannot hide a crossing.
        let first = (a - 0.01).ceil().clamp(0.0, lines as f32) as usize;
        let end = ((b + 0.01).floor() + 1.0).clamp(0.0, lines as f32) as usize;
        if first < end {
            delta[first] += 1;
            delta[end] -= 1;
        }
    }
    let mut open = 0;
    delta.iter().any(|d| {
        open += d;
        open > SH_CROSS
    })
}

/// Probe for a GPU adapter without creating a device. Returns the adapter
/// name, or [`Error::NoGpuAdapter`] when none is available. Used by
/// [`crate::slice::resolve_backend`] and by the CLI to log the selected
/// device.
pub fn probe_adapter() -> Result<String, Error> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None::<&wgpu::Surface<'static>>,
        apply_limit_buckets: false,
    }))
    .map_err(|e| Error::NoGpuAdapter {
        reason: e.to_string(),
    })?;
    Ok(adapter.get_info().name.to_string())
}
