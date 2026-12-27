//! Multithreaded CPU rasterizer.
//!
//! Per layer, the cross-section segments (see [`crate::slice::geometry`]) are
//! filled with the non-zero-winding rule: sub-scanline samples per pixel row
//! (anti-aliasing), exact fractional horizontal coverage. Only the triangles
//! near a layer and the pixels on an edge are looked at; everything between two
//! edges becomes a run directly. Layers are made in parallel blocks and streamed
//! to the caller's sink in order.

use rayon::prelude::*;

use crate::error::Error;
use crate::mesh::Mesh;
use crate::profile::Resin;
use crate::slice::geometry::{Segment, Sweep};
use crate::slice::{JobCtx, Layer, Run, SliceGrid, SliceOptions, layer_sample_z, layer_top_z};

/// Rasterize one layer's grey buffer (row-major, `width * height`).
///
/// `segments` are the world-space cross-section segments at the layer's Z.
pub fn rasterize_layer(segments: &[Segment], grid: &SliceGrid, aa: u32, grey: &mut [u8]) {
    debug_assert_eq!(grey.len(), grid.width as usize * grid.height as usize);
    let mut at = 0;
    for run in layer_runs(segments.iter().copied(), grid, aa) {
        let end = at + run.len as usize;
        grey[at..end].fill(run.value);
        at = end;
    }
}

/// The runs of one layer, as in [`Layer::runs`].
pub(super) fn layer_runs(
    segments: impl Iterator<Item = Segment>,
    grid: &SliceGrid,
    aa: u32,
) -> Vec<Run> {
    let l = aa.max(1) as usize;
    let (width, height) = (grid.width as usize, grid.height as usize);
    if width == 0 {
        return Vec::new();
    }
    let lines: Vec<f32> = (0..height * l)
        .map(|i| {
            let y_top = grid.row_center_y((i / l) as u32) + grid.pitch_y * 0.5;
            y_top - ((i % l) as f32 + 0.5) / l as f32 * grid.pitch_y
        })
        .collect();

    // Crossings `(sub-scanline, column, winding change)`.
    let mut hits: Vec<(u32, f32, i32)> = Vec::new();
    for seg in segments {
        let (a, b) = (grid.world_y_to_row(seg.y0), grid.world_y_to_row(seg.y1));
        // One spare row on each side absorbs rounding; crosses_y decides.
        let first = (a.min(b) - 1.0).floor().max(0.0) as usize;
        let last = (a.max(b) + 2.0).ceil().clamp(0.0, height as f32) as usize;
        let turn = if seg.upward() { 1 } else { -1 };
        for (i, &y) in lines.iter().enumerate().take(last * l).skip(first * l) {
            if seg.crosses_y(y) {
                hits.push((i as u32, grid.world_x_to_col(seg.cross_x(y)), turn));
            }
        }
    }
    // Group by sub-scanline; `ends[i]` is where the next hit of line `i` goes.
    let mut ends = vec![0u32; lines.len() + 1];
    hits.iter().for_each(|h| ends[h.0 as usize + 1] += 1);
    (1..ends.len()).for_each(|i| ends[i] += ends[i - 1]);
    let mut sorted = vec![(0.0f32, 0i32); hits.len()];
    for (i, col, turn) in hits {
        let at = &mut ends[i as usize];
        sorted[*at as usize] = (col, turn);
        *at += 1;
    }

    let right = width as f32 - 0.5;
    let mut runs = Vec::new();
    // Filled intervals of one row: sub-scanline by sub-scanline, left to right.
    let mut spans: Vec<Span> = Vec::new();
    let mut lanes = vec![(0, 0); l];
    let mut edges: Vec<usize> = Vec::new();
    let mut done = 0;
    for row in 0..height {
        spans.clear();
        edges.clear();
        for (lane, &end) in lanes.iter_mut().zip(&ends[row * l..]) {
            let line = &mut sorted[done..end as usize];
            done = end as usize;
            line.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            lane.0 = spans.len();
            let mut winding = 0;
            for (i, &(col, turn)) in line.iter().enumerate() {
                winding += turn;
                let a = col.max(-0.5);
                // An outline that does not close fills up to the edge.
                let b = line.get(i + 1).map_or(right, |h| h.0.min(right));
                if winding != 0 && b > a {
                    let first = ((a - 0.5).floor() + 1.0).max(0.0) as usize;
                    let last = ((b + 0.5).ceil() - 1.0).clamp(0.0, right) as usize;
                    if first <= last {
                        edges.extend([first, last]);
                        spans.push(Span { a, b, first, last });
                    }
                }
            }
            lane.1 = spans.len();
        }
        edges.sort_unstable();
        edges.dedup();

        // Grey of column `c`; must be asked from left to right.
        let mut grey = |c: usize| {
            let mut cover = 0.0;
            for (at, end) in &mut lanes {
                while at < end && spans[*at].last < c {
                    *at += 1;
                }
                let touching = spans[*at..*end].iter().take_while(|s| s.first <= c);
                touching.for_each(|s| cover += s.cover(c as f32));
            }
            let cover = (cover / l as f32).clamp(0.0, 1.0);
            match aa {
                1 => u8::from(cover >= 0.5) * 255,
                _ => (cover * 255.0).round() as u8,
            }
        };
        let start = runs.len();
        let mut push = |len: usize, value: u8| match runs[start..].last_mut() {
            Some(Run { len: n, value: v }) if *v == value => *n += len as u32,
            _ if len > 0 => runs.push(Run {
                len: len as u32,
                value,
            }),
            _ => {}
        };
        // Between two edge columns every pixel is the same.
        push(edges.first().copied().unwrap_or(width), 0);
        for (i, &c) in edges.iter().enumerate() {
            push(1, grey(c));
            let next = edges.get(i + 1).copied().unwrap_or(width);
            if next > c + 1 {
                push(next - c - 1, grey(c + 1));
            }
        }
    }
    runs
}

/// A filled interval `a..b` in columns, where pixel `c` covers `c - 0.5..c + 0.5`,
/// and the outermost pixels it touches.
struct Span {
    a: f32,
    b: f32,
    first: usize,
    last: usize,
}

impl Span {
    /// The covered part of pixel `c`; exactly 1 between `first` and `last`.
    fn cover(&self, c: f32) -> f32 {
        (self.b.min(c + 0.5) - self.a.max(c - 0.5)).max(0.0)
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
    /// Layers that share one list of triangles.
    const BLOCK: u32 = 4;
    let mut sweep = Sweep::new(meshes, glam::Vec3::ZERO);
    let z_of = |i: u32| layer_sample_z(first_layer + i as i64, resin);
    let blocks: Vec<u32> = (0..layer_count).step_by(BLOCK as usize).collect();
    let mut produced = 0u32;

    for group in blocks.chunks(2 * rayon::current_num_threads()) {
        if ctx.is_cancelled() {
            break;
        }
        let near: Vec<(u32, u32, Vec<u32>)> = group
            .iter()
            .map(|&i| {
                let end = (i + BLOCK).min(layer_count);
                (i, end, sweep.between(z_of(i), z_of(end - 1)))
            })
            .collect();
        let layers: Vec<Vec<Layer>> = near
            .par_iter()
            .map(|(from, end, near)| {
                (*from..*end)
                    .map(|i| Layer {
                        index: i,
                        z_top_mm: layer_top_z(first_layer + i as i64, resin),
                        runs: layer_runs(sweep.segments(near, z_of(i)), grid, opts.antialias),
                    })
                    .collect()
            })
            .collect();
        for layer in layers.into_iter().flatten() {
            sink(layer)?;
            produced += 1;
        }
        ctx.report(produced as f32 / layer_count.max(1) as f32);
    }
    Ok(produced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice::geometry::cross_section;
    use crate::{Transform, profile, uv_sphere};

    /// Every sub-scanline over the whole width, pixel by pixel.
    fn slow(segments: &[Segment], grid: &SliceGrid, aa: u32) -> Vec<u8> {
        let mut grey = Vec::new();
        for row in 0..grid.height {
            let mut cover = vec![0.0f32; grid.width as usize];
            for s in 0..aa {
                let y = grid.row_center_y(row) + grid.pitch_y * 0.5
                    - (s as f32 + 0.5) / aa as f32 * grid.pitch_y;
                let mut hits: Vec<(f32, i32)> = (segments.iter())
                    .filter(|s| s.crosses_y(y))
                    .map(|s| {
                        let turn = if s.upward() { 1 } else { -1 };
                        (grid.world_x_to_col(s.cross_x(y)), turn)
                    })
                    .collect();
                hits.sort_by(|a, b| a.0.total_cmp(&b.0));
                hits.push((f32::INFINITY, 0));
                let mut winding = 0;
                for pair in hits.windows(2) {
                    winding += pair[0].1;
                    let (a, b) = (pair[0].0, pair[1].0);
                    for (c, v) in cover.iter_mut().enumerate().filter(|_| winding != 0) {
                        let c = c as f32;
                        *v += (b.min(c + 0.5) - a.max(c - 0.5)).max(0.0);
                    }
                }
            }
            grey.extend(cover.iter().map(|c| {
                let c = (c / aa as f32).clamp(0.0, 1.0);
                match aa {
                    1 => u8::from(c >= 0.5) * 255,
                    _ => (c * 255.0).round() as u8,
                }
            }));
        }
        grey
    }

    #[test]
    fn runs_match_a_pixel_by_pixel_raster() {
        let mut seed = 1u32;
        let mut random = |size: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1 << 24) as f32 - 0.5) * size
        };
        for case in 0..160 {
            let grid = SliceGrid {
                width: 1 + case % 53,
                height: 1 + case % 37,
                pitch_x: 0.05,
                pitch_y: 0.07,
                mirror_x: case % 2 == 1,
                mirror_y: case % 4 > 1,
            };
            // Outlines of any shape and size, partly off the screen. Every
            // fifth case misses a segment, so its rows fill up to the edge.
            let mut segments = Vec::new();
            for _ in 0..case % 7 {
                let size = 0.02 + random(4.0).abs();
                let (cx, cy) = (random(3.0), random(3.0));
                let points: Vec<[f32; 2]> = (0..3 + case % 5)
                    .map(|_| [cx + random(size), cy + random(size)])
                    .collect();
                for (i, [x0, y0]) in points.iter().copied().enumerate() {
                    let [x1, y1] = points[(i + 1) % points.len()];
                    segments.push(Segment { x0, y0, x1, y1 });
                }
            }
            if case % 5 == 0 {
                segments.pop();
            }
            for aa in [1, 2, 4, 8] {
                let grey = slow(&segments, &grid, aa);
                let runs = layer_runs(segments.iter().copied(), &grid, aa);
                let expected = Layer::from_grey(0, 0.0, grid.width, &grey).runs;
                assert_eq!(runs, expected, "case {case}, {aa} sub-scanlines");
                let mut out = vec![7; grey.len()];
                rasterize_layer(&segments, &grid, aa, &mut out);
                assert_eq!(out, grey);
            }
        }
    }

    /// Looking only at nearby triangles must not change any layer.
    #[test]
    fn layers_match_a_scan_of_all_triangles() {
        let turn = Transform::rotate(glam::Vec3::new(0.3, 0.5, 0.8), 0.7);
        let mut meshes = vec![uv_sphere(3.0, 24, 12).transformed(&turn)];
        meshes.push(crate::cube(2.0).transformed(&Transform::translation(glam::Vec3::X * 2.5)));
        let mut resin = profile::builtin_resins()[0].clone();
        let mut grid = SliceGrid::from_printer(&profile::builtin_printers()[0]);
        (grid.width, grid.height) = (300, 200);
        let opts = SliceOptions::default();
        for (height, first, count) in [(0.07, -43, 86), (0.3, -10, 21), (0.011, 20, 5)] {
            resin.layer_height = height;
            let mut layers = Vec::new();
            let done = slice_stream(
                &meshes,
                &grid,
                &resin,
                &opts,
                &JobCtx::new(),
                first,
                count,
                &mut |l| {
                    layers.push(l);
                    Ok::<(), Error>(())
                },
            );
            assert_eq!((done.unwrap(), layers.len()), (count, count as usize));
            for (i, layer) in layers.iter().enumerate() {
                let segments = cross_section(&meshes, layer_sample_z(first + i as i64, &resin));
                let runs = layer_runs(segments.into_iter(), &grid, opts.antialias);
                assert!(layer.index == i as u32 && layer.runs == runs, "layer {i}");
            }
            assert!(layers.iter().any(|l| l.runs.len() > 200));
        }
    }
}
