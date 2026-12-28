//! Hollowing and drain holes (spec 2.1).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

use glam::{DVec3, Vec3};
use manifold3d::{ExecutionContext, Manifold};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{rod, shells, solid, submesh, to_mesh, volume};
use crate::error::{Error, Result};
use crate::mesh::Mesh;
use crate::slice::JobCtx;
use crate::support::geom::{append, crossing};

/// Internal lattice placed inside a hollow cavity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InfillOptions {
    /// Add struts inside the cavity. Off by default, so the cavity stays empty.
    pub enabled: bool,
    /// Distance between struts in mm (cell size of the lattice).
    pub spacing_mm: f32,
    /// Strut thickness in mm.
    pub strut_diameter_mm: f32,
}

impl Default for InfillOptions {
    fn default() -> Self {
        InfillOptions {
            enabled: false,
            spacing_mm: 8.0,
            strut_diameter_mm: 1.2,
        }
    }
}

/// Hollowing parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HollowOptions {
    /// Wall thickness in mm.
    pub wall: f32,
    /// Distance-grid voxel in mm; `None` picks `min(wall/4, 0.5)`. Raised if the
    /// grid would exceed 512³. Wall accuracy is about half a voxel.
    pub voxel: Option<f32>,
    /// Drain hole diameter in mm.
    pub drain_diameter: f32,
    /// Automatic drain holes per cavity (0 disables; lowest point first).
    pub drain_holes: usize,
    /// Fixed drain-hole depth in mm. `None` computes it from the cavity, adding
    /// a 2 mm overshoot on each side so the hole always breaks through.
    pub drain_depth_mm: Option<f32>,
    /// Cavities smaller than this (mm³) are ignored.
    pub min_cavity_mm3: f32,
    /// Internal lattice inside the cavity.
    pub infill: InfillOptions,
}

impl Default for HollowOptions {
    fn default() -> Self {
        HollowOptions {
            wall: 2.0,
            voxel: None,
            drain_diameter: 3.0,
            drain_holes: 2,
            drain_depth_mm: None,
            min_cavity_mm3: 1.0,
            infill: InfillOptions::default(),
        }
    }
}

impl HollowOptions {
    /// Checks the parameters, returning a clear message for bad input.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let range = |name: &str, v: f32, lo: f32, hi: f32| -> std::result::Result<(), String> {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(format!("{name} must be between {lo} and {hi} mm"));
            }
            Ok(())
        };
        range("wall", self.wall, 0.2, 50.0)?;
        if let Some(v) = self.voxel {
            range("voxel", v, 0.05, 10.0)?;
            if v > self.wall {
                return Err("voxel must not be larger than the wall".into());
            }
        }
        range("drain diameter", self.drain_diameter, 0.5, 50.0)?;
        if self.drain_holes > 10 {
            return Err("drain holes must be 0 to 10 per cavity".into());
        }
        if let Some(d) = self.drain_depth_mm {
            range("drain depth", d, 0.5, 200.0)?;
        }
        range("minimum cavity", self.min_cavity_mm3, 0.0, 10000.0)?;
        if self.infill.enabled {
            range("infill spacing", self.infill.spacing_mm, 1.0, 50.0)?;
            range("infill strut", self.infill.strut_diameter_mm, 0.2, 10.0)?;
            if self.infill.strut_diameter_mm >= self.infill.spacing_mm {
                return Err("infill strut must be thinner than the spacing".into());
            }
        }
        Ok(())
    }

    /// Grid size for a part of this size.
    fn cell(&self, size: Vec3) -> f32 {
        self.voxel
            .unwrap_or_else(|| (self.wall / 4.0).min(0.5))
            .max(size.max_element() / 508.0)
    }
}

/// A cylindrical drain hole.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DrainHole {
    /// Start point, on or just outside the surface.
    pub position: Vec3,
    /// Direction into the model.
    pub direction: Vec3,
    /// Diameter in mm.
    pub diameter: f32,
    /// Length from `position` in mm; must reach the cavity.
    pub depth: f32,
}

impl DrainHole {
    /// Checks a hole placed or edited by the user.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !(0.5..=50.0).contains(&self.diameter) {
            return Err("hole diameter must be between 0.5 and 50 mm".into());
        }
        if !(0.1..=1000.0).contains(&self.depth) {
            return Err("hole depth must be between 0.1 and 1000 mm".into());
        }
        if !(self.position.is_finite() && self.direction.is_finite())
            || self.direction.normalize_or_zero() == Vec3::ZERO
        {
            return Err("hole position or direction is invalid".into());
        }
        Ok(())
    }
}

/// Result of [`hollow`].
#[derive(Debug, Clone)]
pub struct Hollowed {
    /// The new shell mesh.
    pub mesh: Mesh,
    /// The removed cavities (before drilling), for preview.
    pub cavities: Vec<Mesh>,
    /// Drain holes that were cut.
    pub holes: Vec<DrainHole>,
    /// The shell before the holes were cut.
    pub shell: Mesh,
}

/// Hollows `mesh` and cuts drain holes. Stops soon after `ctx` is cancelled, except
/// while the kernel simplifies the cavity: up to a minute on large parts.
pub fn hollow(mesh: &Mesh, opts: &HollowOptions, ctx: &JobCtx) -> Result<Hollowed> {
    opts.validate().map_err(Error::Prep)?;
    let model = solid(mesh)?;
    // The fractions are typical shares of the time on large parts.
    let step = |done: f32| {
        ctx.report(done);
        if ctx.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    };
    step(0.02)?;
    let field = Field::new(mesh, opts, ctx)?;
    step(0.25)?;
    let h = f64::from(field.h);
    let (lo, hi) = field.bounds();
    let kernel = ExecutionContext::new();
    let cavity = Manifold::from_sdf_with_context(
        &kernel,
        |x, y, z| {
            if ctx.is_cancelled() {
                kernel.cancel();
            }
            field.sample(Vec3::new(x as f32, y as f32, z as f32))
        },
        (lo, hi),
        h,
        0.0,
        h * 0.01,
    );
    step(0.45)?;
    let cavity = cavity.simplify(h * 0.05);
    step(0.9)?;
    let cavities: Vec<Manifold> = cavity
        .decompose()
        .into_iter()
        .filter(|c| c.volume() >= f64::from(opts.min_cavity_mm3))
        .collect();
    if cavities.is_empty() {
        return Err(Error::Prep(format!(
            "model is too thin to hollow with a {} mm wall",
            opts.wall
        )));
    }
    let voids = if opts.infill.enabled {
        let cut = cavities.iter().map(|c| without_lattice(c, &opts.infill));
        cut.collect::<Result<_>>()?
    } else {
        cavities.clone()
    };
    let shell = if field.single && 3.0 * field.h <= opts.wall {
        // Grid and simplification move a cavity by less than three voxels, so it
        // cannot touch the surface. Its own surface turned inside out is enough;
        // cutting it out takes minutes on some parts.
        let mut shell = mesh.clone();
        for v in &voids {
            let mut v = to_mesh(v);
            v.triangles_mut().iter_mut().for_each(|t| t.swap(1, 2));
            append(&mut shell, &v);
        }
        shell
    } else {
        to_mesh(&voids.iter().fold(model, |shell, v| shell.difference(v)))
    };
    let meshes: Vec<Mesh> = cavities.iter().map(to_mesh).collect();
    let holes = place(mesh, &meshes, opts, field.h);
    let mut out = shell.clone();
    if !holes.is_empty() {
        out = drill(&out, &holes)?;
        if shells(&out).len() > shells(mesh).len() {
            return Err(Error::Prep("a drain hole did not reach its cavity".into()));
        }
    }
    Ok(Hollowed {
        mesh: out,
        cavities: meshes,
        holes,
        shell,
    })
}

/// Holes from the outer surface into each cavity.
fn place(outer: &Mesh, cavities: &[Mesh], opts: &HollowOptions, h: f32) -> Vec<DrainHole> {
    let targets = (cavities.iter()).flat_map(|c| drain_targets(c, opts.drain_holes, h));
    targets
        .map(|p| {
            let q = closest_on_surface(outer, p);
            let direction = (p - q).normalize_or(Vec3::Z);
            // Auto depth breaks 1 mm through on both sides; a fixed depth is used as given.
            let depth = opts.drain_depth_mm.unwrap_or(p.distance(q) + 2.0);
            DrainHole {
                position: q - direction,
                direction,
                diameter: opts.drain_diameter,
                depth,
            }
        })
        .collect()
}

/// Cavities with no opening, at least [`HollowOptions::min_cavity_mm3`] large.
/// Their surfaces are inside out.
pub(crate) fn closed_cavities(mesh: &Mesh, opts: &HollowOptions) -> Vec<Mesh> {
    let least = f64::from(opts.min_cavity_mm3).max(1e-6);
    (shells(mesh).into_iter())
        .map(|s| submesh(mesh, s))
        .filter(|s| -volume(s) >= least)
        .collect()
}

/// Automatic drain holes for `cavities` of `mesh`, placed as [`hollow`] does.
pub(crate) fn auto_holes(mesh: &Mesh, cavities: &[Mesh], opts: &HollowOptions) -> Vec<DrainHole> {
    let mut outer = Mesh::default();
    (shells(mesh).into_iter())
        .map(|s| submesh(mesh, s))
        .filter(|s| volume(s) > 0.0)
        .for_each(|s| append(&mut outer, &s));
    let size = mesh.bounds().map_or(Vec3::ZERO, |b| b.size());
    place(&outer, cavities, opts, opts.cell(size))
}

/// A cavity less a lattice of struts: rods along all three axes at the infill
/// spacing, so every strut meets the cavity wall or another strut.
fn without_lattice(cavity: &Manifold, infill: &InfillOptions) -> Result<Manifold> {
    let Some(bb) = cavity.bounding_box() else {
        return Ok(Manifold::empty());
    };
    let (min, max) = (bb.min(), bb.max());
    let span = |a: f64, b: f64| (b - a).max(1e-6);
    let size = [
        span(min[0], max[0]),
        span(min[1], max[1]),
        span(min[2], max[2]),
    ];
    // ponytail: at most 32 cells per axis (rod count grows with the square).
    let finest = size.iter().copied().fold(0.0, f64::max) / 32.0;
    let spacing = f64::from(infill.spacing_mm);
    if spacing < finest {
        return Err(Error::Prep(format!(
            "infill spacing is too small for this part; use at least {:.1} mm",
            (finest * 10.0).ceil() / 10.0
        )));
    }
    let r = f64::from(infill.strut_diameter_mm) / 2.0;
    let grid = |a: f64, b: f64| {
        let mut v = Vec::new();
        let mut x = a;
        while x <= b + 1e-9 {
            v.push(x);
            x += spacing;
        }
        v
    };
    let (xs, ys, zs) = (
        grid(min[0], max[0]),
        grid(min[1], max[1]),
        grid(min[2], max[2]),
    );
    let mut rods = Vec::new();
    for &x in &xs {
        for &y in &ys {
            rods.push(rod([x, y, min[2]].into(), [x, y, max[2]].into(), r));
        }
    }
    for &x in &xs {
        for &z in &zs {
            rods.push(rod([x, min[1], z].into(), [x, max[1], z].into(), r));
        }
    }
    for &y in &ys {
        for &z in &zs {
            rods.push(rod([min[0], y, z].into(), [max[0], y, z].into(), r));
        }
    }
    Ok(cavity.difference(&Manifold::batch_union(&rods)))
}

/// Subtracts the given holes from `mesh` (also used for manual drain holes).
pub fn drill(mesh: &Mesh, holes: &[DrainHole]) -> Result<Mesh> {
    let mut out = solid(mesh)?;
    for hole in holes {
        let valid = hole.diameter > 0.0
            && hole.depth > 0.0
            && (hole.diameter + hole.depth).is_finite()
            && hole.position.is_finite()
            && hole.direction.normalize_or_zero() != Vec3::ZERO;
        if !valid {
            return Err(Error::Prep(format!("invalid drain hole {hole:?}")));
        }
        let from = hole.position.as_dvec3();
        let to = from + hole.direction.as_dvec3().normalize() * f64::from(hole.depth);
        out = out.difference(&rod(from, to, f64::from(hole.diameter) / 2.0));
    }
    Ok(to_mesh(&out))
}

/// Lowest point, then highest, then farthest from those already chosen. Ties
/// go to the point nearest the middle of the tied set.
fn drain_targets(cavity: &Mesh, count: usize, h: f32) -> Vec<Vec3> {
    let v = &cavity.vertices;
    let mut out: Vec<Vec3> = Vec::new();
    for k in 0..count {
        let key: Box<dyn Fn(Vec3) -> f32> = match k {
            0 => Box::new(|p: Vec3| -p.z),
            1 => Box::new(|p: Vec3| p.z),
            _ => Box::new(|p: Vec3| out.iter().map(|q| p.distance(*q)).fold(f32::MAX, f32::min)),
        };
        let best = v.iter().map(|&p| key(p)).fold(f32::MIN, f32::max);
        let tied: Vec<Vec3> = v.iter().copied().filter(|&p| key(p) >= best - h).collect();
        let mid = tied.iter().sum::<Vec3>() / tied.len() as f32;
        let pick = tied
            .into_iter()
            .min_by(|a, b| a.distance(mid).total_cmp(&b.distance(mid)));
        drop(key);
        out.extend(pick);
    }
    out
}

fn closest_on_surface(mesh: &Mesh, p: Vec3) -> Vec3 {
    mesh.triangles
        .iter()
        .map(|t| closest_on_triangle(p, t.map(|i| mesh.vertices[i as usize])))
        .min_by(|a, b| a.distance_squared(p).total_cmp(&b.distance_squared(p)))
        .unwrap_or(p)
}

fn closest_on_triangle(p: Vec3, [a, b, c]: [Vec3; 3]) -> Vec3 {
    let n = (b - a).cross(c - a);
    let foot = p - n * ((p - a).dot(n) / n.length_squared().max(f32::MIN_POSITIVE));
    let within = |u: Vec3, v: Vec3| (v - u).cross(foot - u).dot(n) >= 0.0;
    if n != Vec3::ZERO && within(a, b) && within(b, c) && within(c, a) {
        return foot;
    }
    let seg = |u: Vec3, v: Vec3| {
        let d = v - u;
        u + d * ((p - u).dot(d) / d.length_squared().max(f32::MIN_POSITIVE)).clamp(0.0, 1.0)
    };
    [seg(a, b), seg(b, c), seg(c, a)]
        .into_iter()
        .min_by(|x, y| x.distance_squared(p).total_cmp(&y.distance_squared(p)))
        .unwrap_or(a)
}

/// A narrow part of a triangle.
struct Piece {
    whole: [Vec3; 3],
    /// Its bounding box.
    lo: Vec3,
    hi: Vec3,
    /// Start and direction of its longest side; all of it is within `width`.
    a: Vec3,
    d: Vec3,
    width: f32,
}

/// Halves a triangle until the pieces are at most `max` wide. `f` gets each piece,
/// starting with its longest side, and its width.
fn narrow([a, b, c]: [Vec3; 3], max: f32, f: &mut impl FnMut([Vec3; 3], f32)) {
    let (ab, bc, ca) = (a.distance(b), b.distance(c), c.distance(a));
    if bc > ab && bc >= ca {
        return narrow([b, c, a], max, f);
    }
    if ca > ab {
        return narrow([c, a, b], max, f);
    }
    let width = (b - a).cross(c - a).length() / ab.max(f32::MIN_POSITIVE);
    if width <= max {
        return f([a, b, c], width);
    }
    let middle = a.midpoint(b);
    narrow([a, middle, c], max, f);
    narrow([middle, b, c], max, f);
}

/// The range of `s` within 0 to 1 where `a + d * s` is within `r` of `at`. The
/// first is above the second when there is none.
fn part_near(a: f32, d: f32, at: f32, r: f32) -> (f32, f32) {
    if d.abs() < 1e-6 {
        return (0.0, 1.0);
    }
    let (s, t) = ((at - r - a) / d, (at + r - a) / d);
    (s.min(t).max(0.0), s.max(t).min(1.0))
}

/// Grid of `depth_inside_surface - wall` (positive inside the cavity).
struct Field {
    origin: Vec3,
    h: f32,
    n: [usize; 3],
    values: Vec<f32>,
    /// False when a cavity lies where bodies overlap.
    single: bool,
}

impl Field {
    fn new(mesh: &Mesh, opts: &HollowOptions, ctx: &JobCtx) -> Result<Field> {
        let b = mesh
            .bounds()
            .ok_or_else(|| Error::Prep("empty mesh".into()))?;
        let size = b.size();
        if size.min_element() <= 2.0 * opts.wall {
            return Err(Error::Prep(format!(
                "model is too thin to hollow with a {} mm wall",
                opts.wall
            )));
        }
        let h = opts.cell(size);
        let origin = b.min - Vec3::splat(h);
        let n = (size / h).ceil().to_array().map(|v| v as usize + 3);
        let band = opts.wall + 2.0 * h;
        let tris: Vec<[Vec3; 3]> = mesh
            .triangles
            .iter()
            .map(|t| t.map(|i| mesh.vertices[i as usize]))
            .collect();

        // Grid index range covering [lo, hi] mm on one axis.
        let range = |lo: f32, hi: f32, axis: usize| {
            let a = ((lo - origin[axis]) / h).ceil().max(0.0) as usize;
            let b = ((hi - origin[axis]) / h).floor().max(-1.0);
            a..((b + 1.0) as usize).min(n[axis])
        };

        // Signed crossings of a +Z ray through each column (winding number).
        // The tiny offset keeps rays off the walls of straight parts.
        let jitter = Vec3::new(1.234_5e-4, 2.345_6e-4, 0.0) * h;
        let mut columns: Vec<Vec<(f32, i32)>> = vec![Vec::new(); n[0] * n[1]];
        for tri in &tris {
            // The margins cover rounding.
            let [a, b, c] = *tri;
            let lo = a.min(b).min(c) - jitter - 1e-3;
            let hi = a.max(b).max(c) - jitter + 1e-3;
            for j in range(lo.y, hi.y, 1) {
                for i in range(lo.x, hi.x, 0) {
                    let p = origin + Vec3::new(i as f32, j as f32, 0.0) * h + jitter;
                    columns[j * n[0] + i].extend(crossing(tri, p.truncate()));
                }
            }
        }

        // Long thin triangles are common, and once tilted their boxes are mostly
        // empty. So triangles are cut into narrow pieces, and cells are looked for
        // along the longest side of each.
        let mut parts: Vec<Piece> = Vec::with_capacity(tris.len());
        let mut slabs: Vec<Vec<usize>> = vec![Vec::new(); n[2]];
        for tri in &tris {
            narrow(*tri, band, &mut |[a, b, c], width| {
                // The margins cover rounding.
                let piece = Piece {
                    whole: *tri,
                    lo: a.min(b).min(c) - 1e-3,
                    hi: a.max(b).max(c) + 1e-3,
                    a,
                    d: b - a,
                    width: width + 1e-3,
                };
                for k in range(piece.lo.z - band, piece.hi.z + band, 2) {
                    slabs[k].push(parts.len());
                }
                parts.push(piece);
            });
        }
        let single = AtomicBool::new(true);
        let slabs_done = AtomicUsize::new(0);
        let mut values = vec![0.0f32; n[0] * n[1] * n[2]];
        values
            .par_chunks_mut(n[0] * n[1])
            .enumerate()
            .for_each(|(k, slab)| {
                if ctx.is_cancelled() {
                    return;
                }
                let done = slabs_done.fetch_add(1, Relaxed) as f32 / n[2] as f32;
                ctx.report(0.02 + 0.23 * done);
                let z = origin.z + k as f32 * h;
                slab.fill(band * band);
                for part in slabs[k].iter().map(|&i| &parts[i]) {
                    let Piece { lo, hi, a, d, .. } = *part;
                    let r = band + part.width;
                    let per_len2 = 1.0 / d.length_squared().max(f32::MIN_POSITIVE);
                    // The part of the side near this slab, then near each row.
                    let (s0, s1) = part_near(a.z, d.z, z, r);
                    let (y0, y1) = (a.y + d.y * s0, a.y + d.y * s1);
                    for j in range(y0.min(y1) - r, y0.max(y1) + r, 1) {
                        let (t0, t1) = part_near(a.y, d.y, origin.y + j as f32 * h, r);
                        let (s0, s1) = (s0.max(t0), s1.min(t1));
                        if s0 > s1 {
                            continue;
                        }
                        let (x0, x1) = (a.x + d.x * s0, a.x + d.x * s1);
                        for i in range(x0.min(x1) - r, x0.max(x1) + r, 0) {
                            let p = origin + Vec3::new(i as f32, j as f32, k as f32) * h;
                            let cell = &mut slab[j * n[0] + i];
                            // Most pieces are farther away than the best so far: by
                            // their box, or by their longest side less the width.
                            let gap = (lo - p).max(p - hi).max(Vec3::ZERO);
                            if gap.length_squared() >= *cell {
                                continue;
                            }
                            let q = p - a;
                            let along = (q.dot(d) * per_len2).clamp(0.0, 1.0);
                            let gap = q.distance(d * along) - part.width;
                            if gap <= 0.0 || gap * gap < *cell {
                                let d = closest_on_triangle(p, part.whole).distance_squared(p);
                                *cell = cell.min(d);
                            }
                        }
                    }
                }
                for (cell, column) in slab.iter_mut().zip(&columns) {
                    let winding: i32 = column.iter().filter(|c| c.0 > z).map(|c| c.1).sum();
                    let d = cell.sqrt();
                    *cell = if winding != 0 { d } else { -d } - opts.wall;
                    if *cell > 0.0 && winding != 1 {
                        single.store(false, Relaxed);
                    }
                }
            });
        Ok(Field {
            origin,
            h,
            n,
            values,
            single: single.into_inner(),
        })
    }

    fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let lo: DVec3 = self.origin.as_dvec3();
        let cells = DVec3::from_array(self.n.map(|n| (n - 1) as f64));
        (lo.to_array(), (lo + cells * f64::from(self.h)).to_array())
    }

    /// Trilinear interpolation.
    fn sample(&self, p: Vec3) -> f64 {
        let g = ((p - self.origin) / self.h).max(Vec3::ZERO);
        let base = |a: usize| (g[a] as usize).min(self.n[a] - 2);
        let (i, j, k) = (base(0), base(1), base(2));
        let f = (g - Vec3::new(i as f32, j as f32, k as f32)).min(Vec3::ONE);
        let at = |i: usize, j: usize, k: usize| self.values[(k * self.n[1] + j) * self.n[0] + i];
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let x = |j, k| lerp(at(i, j, k), at(i + 1, j, k), f.x);
        f64::from(lerp(
            lerp(x(j, k), x(j + 1, k), f.y),
            lerp(x(j, k + 1), x(j + 1, k + 1), f.y),
            f.z,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Transform, cube, uv_sphere};

    /// The grid must hold the distance to the closest of all triangles.
    #[test]
    fn grid_matches_a_search_of_all_triangles() {
        // Slivers over the full height, big faces and small ones.
        let mut column = uv_sphere(6.0, 90, 2);
        column.vertices.iter_mut().for_each(|v| v.z *= 3.0);
        let mut ball = uv_sphere(4.0, 24, 16);
        ball.vertices.iter_mut().for_each(|v| v.x += 5.0);
        for mesh in [column, cube(14.0), ball] {
            for turn in [Vec3::ZERO, Vec3::new(0.4, 0.7, 0.2)] {
                let mesh = mesh.transformed(&Transform::rotate(Vec3::Z, turn.z));
                let mesh = mesh.transformed(&Transform::rotate(Vec3::X, turn.x));
                let opts = HollowOptions {
                    wall: 1.0,
                    voxel: Some(0.6),
                    ..HollowOptions::default()
                };
                let field = Field::new(&mesh, &opts, &JobCtx::new()).unwrap();
                let band = opts.wall + 2.0 * field.h;
                let (mut near, mut inside) = (0, 0);
                for (at, value) in field.values.iter().enumerate() {
                    let (i, rest) = (at % field.n[0], at / field.n[0]);
                    let (j, k) = (rest % field.n[1], rest / field.n[1]);
                    let p = field.origin + Vec3::new(i as f32, j as f32, k as f32) * field.h;
                    let closest = closest_on_surface(&mesh, p).distance(p).min(band);
                    assert!(((value + opts.wall).abs() - closest).abs() < 1e-4);
                    near += usize::from(closest < band);
                    inside += usize::from(*value > 0.0);
                }
                assert!(near > 1000 && inside > 100);
            }
        }
    }
}
