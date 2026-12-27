//! Hollowing and drain holes (spec 2.1).

use glam::{DVec3, Vec3};
use manifold3d::Manifold;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{rod, shells, solid, to_mesh};
use crate::error::{Error, Result};
use crate::mesh::Mesh;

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

/// Hollows `mesh` and cuts drain holes.
pub fn hollow(mesh: &Mesh, opts: &HollowOptions) -> Result<Hollowed> {
    opts.validate().map_err(Error::Prep)?;
    let model = solid(mesh)?;
    let field = Field::new(mesh, opts)?;
    let h = f64::from(field.h);
    let (lo, hi) = field.bounds();
    let cavity = Manifold::from_sdf(
        |x, y, z| field.sample(Vec3::new(x as f32, y as f32, z as f32)),
        (lo, hi),
        h,
        0.0,
        h * 0.01,
    )
    .simplify(h * 0.05);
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
    let mut shell = model;
    for c in &cavities {
        shell = shell.difference(c);
    }
    if opts.infill.enabled {
        let lattice: Vec<Manifold> = cavities
            .iter()
            .map(|c| infill_lattice(c, &opts.infill))
            .collect::<Result<_>>()?;
        shell = shell.union(&Manifold::batch_union(&lattice));
    }
    let meshes: Vec<Mesh> = cavities.iter().map(to_mesh).collect();
    let mut holes = Vec::new();
    for c in &meshes {
        for p in drain_targets(c, opts.drain_holes, field.h) {
            let q = closest_on_surface(mesh, p);
            let direction = (p - q).normalize_or(Vec3::Z);
            // Auto depth breaks 1 mm through on both sides; a fixed depth is used as given.
            let depth = opts.drain_depth_mm.unwrap_or(p.distance(q) + 2.0);
            holes.push(DrainHole {
                position: q - direction,
                direction,
                diameter: opts.drain_diameter,
                depth,
            });
        }
    }
    let shell = to_mesh(&shell);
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

/// A lattice of struts clipped to one cavity: rods along all three axes at the
/// infill spacing, so every strut meets the cavity wall or another strut.
fn infill_lattice(cavity: &Manifold, infill: &InfillOptions) -> Result<Manifold> {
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
    Ok(cavity.intersection(&Manifold::batch_union(&rods)))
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

/// Grid of `depth_inside_surface - wall` (positive inside the cavity).
struct Field {
    origin: Vec3,
    h: f32,
    n: [usize; 3],
    values: Vec<f32>,
}

impl Field {
    // ponytail: narrow-band splat per triangle; use a BVH if dense meshes are slow.
    fn new(mesh: &Mesh, opts: &HollowOptions) -> Result<Field> {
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
        let h = opts
            .voxel
            .unwrap_or_else(|| (opts.wall / 4.0).min(0.5))
            .max(size.max_element() / 508.0);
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
        // The tiny offset keeps rays off shared edges and vertices.
        let jitter = Vec3::new(1.234_5e-4, 2.345_6e-4, 0.0) * h;
        let mut columns: Vec<Vec<(f32, i32)>> = vec![Vec::new(); n[0] * n[1]];
        for [a, b, c] in &tris {
            let (a, b, c) = (*a - jitter, *b - jitter, *c - jitter);
            let area = (b - a).truncate().perp_dot((c - a).truncate());
            if area == 0.0 {
                continue;
            }
            for j in range(a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y), 1) {
                for i in range(a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x), 0) {
                    let p = (origin + Vec3::new(i as f32, j as f32, 0.0) * h).truncate();
                    let u = (b.truncate() - p).perp_dot(c.truncate() - p) / area;
                    let v = (c.truncate() - p).perp_dot(a.truncate() - p) / area;
                    let w = 1.0 - u - v;
                    if u >= 0.0 && v >= 0.0 && w >= 0.0 {
                        let z = u * a.z + v * b.z + w * c.z;
                        columns[j * n[0] + i].push((z, area.signum() as i32));
                    }
                }
            }
        }

        let mut slabs: Vec<Vec<usize>> = vec![Vec::new(); n[2]];
        for (t, [a, b, c]) in tris.iter().enumerate() {
            for k in range(
                a.z.min(b.z).min(c.z) - band,
                a.z.max(b.z).max(c.z) + band,
                2,
            ) {
                slabs[k].push(t);
            }
        }
        let mut values = vec![0.0f32; n[0] * n[1] * n[2]];
        values
            .par_chunks_mut(n[0] * n[1])
            .enumerate()
            .for_each(|(k, slab)| {
                let z = origin.z + k as f32 * h;
                slab.fill(band * band);
                for &t in &slabs[k] {
                    let [a, b, c] = tris[t];
                    let (lo, hi) = (a.min(b).min(c) - band, a.max(b).max(c) + band);
                    for j in range(lo.y, hi.y, 1) {
                        for i in range(lo.x, hi.x, 0) {
                            let p = origin + Vec3::new(i as f32, j as f32, k as f32) * h;
                            let d = closest_on_triangle(p, tris[t]).distance_squared(p);
                            let cell = &mut slab[j * n[0] + i];
                            *cell = cell.min(d);
                        }
                    }
                }
                for (cell, column) in slab.iter_mut().zip(&columns) {
                    let winding: i32 = column.iter().filter(|c| c.0 > z).map(|c| c.1).sum();
                    let d = cell.sqrt();
                    *cell = if winding != 0 { d } else { -d } - opts.wall;
                }
            });
        Ok(Field {
            origin,
            h,
            n,
            values,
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
