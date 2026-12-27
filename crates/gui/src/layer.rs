//! Draws one sliced layer, seen from above, into an image.

use eframe::egui::{Color32, ColorImage};
use sslicer_core::project::Sliced;
use sslicer_core::slice::{cpu, geometry};
use sslicer_core::{Mesh, SliceGrid};

/// The visible part of the plate: centre in mm and mm per image pixel.
#[derive(Clone, Copy, PartialEq)]
pub struct View {
    pub center: [f32; 2],
    pub scale: f32,
}

impl View {
    /// Asks the canvas to choose a view that shows everything.
    pub const FIT: View = View {
        center: [0.0; 2],
        scale: 0.0,
    };
}

/// The cross-section of `meshes` at `z`, filled by the slicer's own rules.
pub fn section<M: std::borrow::Borrow<Mesh>>(
    meshes: &[M],
    z: f32,
    view: View,
    [w, h]: [usize; 2],
) -> ColorImage {
    let mut segments = geometry::cross_section(meshes, z);
    let [x, y] = view.center;
    for s in &mut segments {
        (s.x0, s.x1, s.y0, s.y1) = (s.x0 - x, s.x1 - x, s.y0 - y, s.y1 - y);
    }
    // One "printer pixel" per image pixel, centred on the view.
    let grid = SliceGrid {
        width: w as u32,
        height: h as u32,
        pitch_x: view.scale,
        pitch_y: view.scale,
        mirror_x: false,
        mirror_y: false,
    };
    let mut grey = vec![0; w * h];
    cpu::rasterize_layer(&segments, &grid, 4, &mut grey);
    let pixels = grey.iter().map(|&v| shade(f32::from(v))).collect();
    ColorImage::new([w, h], pixels)
}

/// Unlit pixels stay visible against the area outside the screen.
fn shade(v: f32) -> Color32 {
    Color32::from_gray(26 + (v.min(255.0) * (229.0 / 255.0)) as u8)
}

/// Area-averages the exported pixels into `w` x `h` image pixels. Printer
/// mirroring is undone, so the image matches the 3D view.
pub fn render(sliced: &Sliced, index: usize, view: View, [w, h]: [usize; 2]) -> ColorImage {
    let grid = SliceGrid::from_printer(&sliced.printer);
    let width = grid.width as usize;
    let mut acc = vec![0f32; w * h];
    // Image coordinates of the start of screen column / row `i`.
    let edge = |i: f32, pitch: f32, half: f32, flip: bool, center: f32, size: usize| {
        let mm = if flip {
            half - i * pitch
        } else {
            i * pitch - half
        };
        (mm - center) / view.scale + size as f32 * 0.5
    };
    let (half_x, half_y) = grid.half_extents();
    let col = |i: usize| {
        edge(
            i as f32,
            grid.pitch_x,
            half_x,
            grid.mirror_x,
            view.center[0],
            w,
        )
    };
    // Row 0 is +Y unless mirrored; image rows grow downwards.
    let row = |i: usize| {
        let up = edge(
            i as f32,
            grid.pitch_y,
            half_y,
            !grid.mirror_y,
            view.center[1],
            h,
        );
        h as f32 - up
    };
    let overlaps = |a: f32, b: f32, n: usize| {
        let (lo, hi) = (a.min(b).clamp(0.0, n as f32), a.max(b).clamp(0.0, n as f32));
        (lo as usize..(hi.ceil() as usize).min(n))
            .map(move |i| (i, (hi.min(i as f32 + 1.0) - lo.max(i as f32)).max(0.0)))
    };

    let mut at = 0usize;
    for (len, value) in sliced.runs(index) {
        let mut left = len as usize;
        while left > 0 {
            let (r, c) = (at / width, at % width);
            let n = left.min(width - c);
            if value > 0 {
                for (y, wy) in overlaps(row(r), row(r + 1), h) {
                    for (x, wx) in overlaps(col(c), col(c + n), w) {
                        acc[y * w + x] += wx * wy * f32::from(value);
                    }
                }
            }
            at += n;
            left -= n;
        }
    }
    // Outside the screen area is shown darker than unlit pixels.
    let inside = |i: usize, size: usize, center: f32, half: f32| {
        ((i as f32 + 0.5 - size as f32 * 0.5) * view.scale + center).abs() <= half
    };
    let pixels = acc
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let (x, y) = (i % w, i / w);
            if inside(x, w, view.center[0], half_x) && inside(h - 1 - y, h, view.center[1], half_y)
            {
                shade(v)
            } else {
                Color32::from_gray(12)
            }
        })
        .collect();
    ColorImage::new([w, h], pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sslicer_core::project::Project;
    use sslicer_core::{Device, JobCtx, SliceOptions, cube, profile};

    #[test]
    fn section_shows_cavity_and_wall() {
        // 20 mm box, 14 mm cavity: 3 mm walls. 0.1 mm per pixel, off centre.
        let mesh = sslicer_core::hollow_box(20.0, 14.0);
        let view = View {
            center: [2.0, -1.0],
            scale: 0.1,
        };
        let solid = |z: f32, y: f32| {
            let image = section(&[&mesh], z, view, [300, 300]);
            let row = (150.0 - (y + 1.0) * 10.0) as usize;
            let row = &image.pixels()[row * 300..][..300];
            let runs = row.chunk_by(|a, b| (a.r() > 140) == (b.r() > 140));
            runs.map(|r| (r[0].r() > 140, r.len())).collect::<Vec<_>>()
        };
        let through_cavity = [
            (false, 30),
            (true, 30),
            (false, 140),
            (true, 30),
            (false, 70),
        ];
        assert_eq!(solid(10.0, 0.05), through_cavity);
        let through_wall = [(false, 30), (true, 200), (false, 70)];
        assert_eq!(solid(10.0, 8.55), through_wall);
        // Below the cavity the box is solid.
        assert_eq!(solid(1.0, 0.05), through_wall);
    }

    #[test]
    fn preview_matches_world_position() {
        let mut project = Project::default();
        let id = project.add("cube", cube(10.0), 0);
        project.move_by(id, 20.0, -15.0).unwrap();
        let printer = profile::builtin_printers()
            .into_iter()
            .find(|p| p.mirror[0])
            .unwrap();
        let mut resin = profile::builtin_resins()[0].clone();
        resin.layer_height = 0.3;
        let opts = SliceOptions {
            device: Device::Cpu,
            antialias: 4,
        };
        let sliced = project
            .slice(0, &printer, &resin, &opts, &JobCtx::new())
            .unwrap();
        let view = View {
            center: [0.0, 0.0],
            scale: 1.0,
        };
        let image = render(&sliced, 3, view, [100, 100]);
        // World (20, -15) is right of and below the centre.
        assert!(image.pixels()[65 * 100 + 70].r() > 240);
        assert_eq!(image.pixels()[35 * 100 + 70].r(), 26);
        assert_eq!(image.pixels()[65 * 100 + 30].r(), 26);
        let lit: f32 = image
            .pixels()
            .iter()
            .map(|p| p.r().saturating_sub(26) as f32)
            .sum();
        assert!((lit / 229.0 - 100.0).abs() < 3.0, "{}", lit / 229.0);
    }
}
