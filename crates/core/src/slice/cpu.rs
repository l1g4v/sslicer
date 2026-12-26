//! Multithreaded CPU rasterizer.
//!
//! Per layer, the cross-section segments (see [`crate::slice::geometry`]) are
//! rasterized with the non-zero-winding fill rule: sub-scanline samples per
//! pixel row (anti-aliasing), exact fractional horizontal coverage. Layers are
//! processed in order and streamed to the caller's sink; a chunked rayon
//! parallel-for bounds the number of grey buffers in flight so memory stays
//! bounded even for large images.

use rayon::prelude::*;

use crate::error::Error;
use crate::mesh::Mesh;
use crate::profile::Resin;
use crate::slice::geometry::{Segment, cross_section};
use crate::slice::{JobCtx, Layer, SliceGrid, SliceOptions, layer_sample_z, layer_top_z};

/// Rasterize one layer's grey buffer (row-major, `width * height`).
///
/// `segments` are the world-space cross-section segments at the layer's Z.
pub fn rasterize_layer(segments: &[Segment], grid: &SliceGrid, aa: u32, grey: &mut [u8]) {
    let l = aa.max(1) as usize;
    let width = grid.width as usize;
    let height = grid.height as usize;
    debug_assert_eq!(grey.len(), width * height);
    let mut row_cov = vec![0.0f32; width];
    let width_f = width as f32 - 0.5;

    // Crossings `(col_f, winding delta)` per sub-scanline.
    let mut lines: Vec<Vec<(f32, f32)>> = vec![Vec::new(); height * l];
    let y_of = |row: usize, s: usize| {
        let y_top = grid.row_center_y(row as u32) + grid.pitch_y * 0.5;
        y_top - (s as f32 + 0.5) / l as f32 * grid.pitch_y
    };
    for seg in segments {
        let (a, b) = (grid.world_y_to_row(seg.y0), grid.world_y_to_row(seg.y1));
        // One spare row on each side absorbs rounding; crosses_y decides.
        let first = (a.min(b) - 1.0).floor().max(0.0) as usize;
        let last = (a.max(b) + 2.0).ceil().clamp(0.0, height as f32) as usize;
        for row in first..last {
            for s in 0..l {
                let y = y_of(row, s);
                if seg.crosses_y(y) {
                    let delta = if seg.upward() { 1.0 } else { -1.0 };
                    lines[row * l + s].push((grid.world_x_to_col(seg.cross_x(y)), delta));
                }
            }
        }
    }

    for row in 0..height {
        if lines[row * l..][..l].iter().all(Vec::is_empty) {
            grey[row * width..][..width].fill(0);
            continue;
        }
        row_cov.fill(0.0);
        for s in 0..l {
            let mut crossings = std::mem::take(&mut lines[row * l + s]);
            crossings.sort_by(|a, b| a.0.total_cmp(&b.0));

            // Walk left to right, accumulating winding; fill where non-zero.
            let mut winding = 0.0f32;
            let mut prev = f32::NEG_INFINITY;
            for (cf, delta) in crossings {
                if winding != 0.0 {
                    let a = prev.max(-0.5);
                    let b = cf.min(width_f);
                    if b > a {
                        add_interval_coverage(&mut row_cov, a, b);
                    }
                }
                winding += delta;
                prev = cf;
            }
            // Tail (after the last crossing).
            if winding != 0.0 {
                let a = prev.max(-0.5);
                let b = width_f;
                if b > a {
                    add_interval_coverage(&mut row_cov, a, b);
                }
            }
        }

        // Convert coverage to grey.
        let denom = l as f32;
        let binary = aa == 1;
        for col in 0..width {
            let cov = (row_cov[col] / denom).clamp(0.0, 1.0);
            grey[row * width + col] = if binary {
                if cov >= 0.5 { 255 } else { 0 }
            } else {
                (cov * 255.0).round() as u8
            };
        }
    }
}

/// Add the coverage of the world-to-col_f interval `[a, b]` to `row_cov`.
///
/// Pixel `c` covers col_f `[c - 0.5, c + 0.5]`; it gains the overlap of that
/// range with `[a, b]`.
fn add_interval_coverage(row_cov: &mut [f32], a: f32, b: f32) {
    let width = row_cov.len();
    if width == 0 {
        return;
    }
    let first = ((a - 0.5).floor() + 1.0).max(0.0) as usize;
    let last = ((b + 0.5).ceil() - 1.0).min(width as f32 - 1.0).max(0.0) as usize;
    if first > last {
        return;
    }
    for (offset, cov) in row_cov[first..=last].iter_mut().enumerate() {
        let cf = (first + offset) as f32;
        let overlap = (b.min(cf + 0.5) - a.max(cf - 0.5)).max(0.0);
        *cov += overlap;
    }
}

/// Stream CPU-sliced layers to `sink`, in order.
///
/// Returns the number of layers produced. Stops early if [`JobCtx`] is
/// cancelled. `E` is the sink's error type (must cover [`Error`]).
#[allow(clippy::too_many_arguments)]
pub fn slice_stream<E>(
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
    let bytes_per_layer = (grid.width * grid.height) as usize;
    // Chunk so at most ~256 MiB of grey buffers are in flight.
    let chunk = (256 * 1024 * 1024 / bytes_per_layer.max(1)).clamp(1, 64);
    let indices: Vec<u32> = (0..layer_count).collect();
    let mut produced = 0u32;

    for chunk_indices in indices.chunks(chunk) {
        if ctx.is_cancelled() {
            break;
        }
        let layers: Vec<Layer> = chunk_indices
            .par_iter()
            .map(|&i| {
                let abs = first_layer + i as i64;
                let z = layer_sample_z(abs, resin);
                let segments = cross_section(meshes, z);
                let mut grey = vec![0u8; (grid.width * grid.height) as usize];
                rasterize_layer(&segments, grid, opts.antialias, &mut grey);
                Layer::from_grey(i, layer_top_z(abs, resin), grid.width, &grey)
            })
            .collect();
        for layer in layers {
            sink(layer)?;
            produced += 1;
        }
        ctx.report(produced as f32 / layer_count.max(1) as f32);
    }
    Ok(produced)
}
