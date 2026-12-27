//! Auto-orientation (spec 2.1).

use glam::{Quat, Vec3};
use manifold3d::{CrossSection, Manifold};
use serde::{Deserialize, Serialize};

use super::{solid, to_mesh};
use crate::error::{Error, Result};
use crate::mesh::Mesh;

/// How much each measure counts in the score; only the ratios matter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OrientWeights {
    pub support_area: f32,
    pub peak_area: f32,
    pub height: f32,
    pub suction_area: f32,
}

impl Default for OrientWeights {
    fn default() -> Self {
        OrientWeights {
            support_area: 0.35,
            peak_area: 0.35,
            height: 0.15,
            suction_area: 0.15,
        }
    }
}

impl OrientWeights {
    fn array(&self) -> [f32; 4] {
        [
            self.support_area,
            self.peak_area,
            self.height,
            self.suction_area,
        ]
    }

    /// Checks the weights, returning a clear message for bad input.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let w = self.array();
        if !w.iter().all(|v| (0.0..=1.0).contains(v)) {
            return Err("orientation weights must be between 0 and 1".into());
        }
        if w.iter().all(|&v| v == 0.0) {
            return Err("at least one orientation weight must be above 0".into());
        }
        Ok(())
    }
}

/// One scored orientation; lower `score` is better.
#[derive(Debug, Clone, Copy)]
pub struct Orientation {
    /// Rotation to apply to the mesh.
    pub rotation: Quat,
    /// Weighted, normalised score.
    pub score: f32,
    /// Area of faces steeper than 45° overhang, not on the plate (mm²).
    pub support_area: f32,
    /// Largest cross-section (mm²).
    pub peak_area: f32,
    /// Z extent (mm).
    pub height: f32,
    /// Largest trapped (cupped) area (mm²).
    pub suction_area: f32,
}

/// Returns up to five orientations, best first.
pub fn auto_orient(mesh: &Mesh, weights: &OrientWeights) -> Result<Vec<Orientation>> {
    weights.validate().map_err(Error::Prep)?;
    let full = solid(mesh)?;
    let diag = mesh.bounds().map_or(1.0, |b| b.size().length());
    let small = full.simplify(f64::from(diag) * 0.002);

    let mut rotations: Vec<Quat> = [
        Vec3::X,
        Vec3::NEG_X,
        Vec3::Y,
        Vec3::NEG_Y,
        Vec3::Z,
        Vec3::NEG_Z,
    ]
    .map(|d| Quat::from_rotation_arc(d, Vec3::NEG_Z))
    .to_vec();
    for n in hull_facets(&small) {
        let flat = Quat::from_rotation_arc(n, Vec3::NEG_Z);
        rotations.push(flat);
        for deg in [30f32, 45.0] {
            rotations.push(Quat::from_rotation_x(deg.to_radians()) * flat);
        }
    }

    let base = to_mesh(&small);
    let mut all: Vec<Orientation> = rotations.iter().map(|&r| measure(&base, r)).collect();
    let mut max = [1e-6f32; 4];
    for o in &all {
        for (m, v) in max.iter_mut().zip(metrics(o)) {
            *m = m.max(v);
        }
    }
    for o in &mut all {
        o.score = metrics(o)
            .iter()
            .zip(max)
            .zip(weights.array())
            .map(|((v, m), w)| w * v / m)
            .sum();
    }
    all.sort_by(|a, b| a.score.total_cmp(&b.score));
    let mut top: Vec<Orientation> = Vec::new();
    for o in all {
        if top.len() < 5
            && top
                .iter()
                .all(|t| t.rotation.angle_between(o.rotation) > 0.05)
        {
            top.push(o);
        }
    }
    Ok(top)
}

fn metrics(o: &Orientation) -> [f32; 4] {
    [o.support_area, o.peak_area, o.height, o.suction_area]
}

/// Normals of the 20 largest flat facets of the convex hull.
fn hull_facets(m: &Manifold) -> Vec<Vec3> {
    let hull = to_mesh(&m.hull());
    let mut facets = std::collections::HashMap::new();
    for t in &hull.triangles {
        let [a, b, c] = t.map(|i| hull.vertices[i as usize]);
        let cross = (b - a).cross(c - a);
        let key = (cross.normalize_or_zero() * 100.0).round().as_ivec3();
        *facets.entry(key).or_insert(Vec3::ZERO) += cross;
    }
    let mut v: Vec<Vec3> = facets.into_values().filter(|v| v.length() > 0.0).collect();
    v.sort_by(|a, b| {
        b.length().total_cmp(&a.length()).then(
            a.to_array()
                .partial_cmp(&b.to_array())
                .unwrap_or(std::cmp::Ordering::Equal),
        )
    });
    v.into_iter().take(20).map(Vec3::normalize).collect()
}

fn measure(mesh: &Mesh, rotation: Quat) -> Orientation {
    let verts: Vec<Vec3> = mesh.vertices.iter().map(|&v| rotation * v).collect();
    let (min, max) = verts.iter().fold(
        (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)),
        |(lo, hi), &v| (lo.min(v), hi.max(v)),
    );
    let mut support_area = 0.0;
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|i| verts[i as usize]);
        let cross = (b - a).cross(c - a);
        let on_plate = a.z.max(b.z).max(c.z) - min.z < 0.05;
        if !on_plate && cross.normalize_or_zero().z < -std::f32::consts::FRAC_1_SQRT_2 {
            support_area += cross.length() * 0.5;
        }
    }

    let rotated = Mesh::new(verts, mesh.triangles.clone());
    let (mut peak, mut suction) = (0.0f64, 0.0f64);
    if let Ok(m) = solid(&rotated) {
        let mut below = CrossSection::empty();
        for k in 0..32 {
            let z = f64::from(min.z) + f64::from(max.z - min.z) * (f64::from(k) + 0.5) / 32.0;
            let polys = m.slice_at_z(z);
            let section = CrossSection::from_polygons(&polys);
            peak = peak.max(section.area());
            // Holes (clockwise contours) that sit over earlier material are cups.
            let holes: Vec<Vec<[f64; 2]>> = polys
                .into_iter()
                .filter(|p| signed_area(p) < 0.0)
                .map(|p| p.into_iter().rev().collect())
                .collect();
            suction = suction.max(
                CrossSection::from_polygons(&holes)
                    .intersection(&below)
                    .area(),
            );
            below = below.union(&section);
        }
    }
    Orientation {
        rotation,
        score: 0.0,
        support_area,
        peak_area: peak as f32,
        height: max.z - min.z,
        suction_area: suction as f32,
    }
}

fn signed_area(p: &[[f64; 2]]) -> f64 {
    (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        * 0.5
}
