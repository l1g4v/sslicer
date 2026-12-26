//! Procedural test primitives: cube, UV sphere, and a hollow box.
//!
//! These exist so tests and the CLI demo can slice known geometry without
//! shipping binary files. All are consistently oriented (counter-clockwise
//! seen from outside).

use glam::Vec3;

use crate::mesh::Mesh;

/// A cube of side `size` mm centred on the origin in X/Y, sitting on Z=0
/// (bottom face at Z=0, top at Z=size).
pub fn cube(size: f32) -> Mesh {
    let h = size / 2.0;
    // Bottom face at z=0, top at z=size. Vertices CCW seen from outside.
    let vertices = vec![
        Vec3::new(-h, -h, 0.0),  // 0 bottom-left-front  (bottom face)
        Vec3::new(h, -h, 0.0),   // 1 bottom-right-front
        Vec3::new(h, h, 0.0),    // 2 top-right-front (of bottom face)
        Vec3::new(-h, h, 0.0),   // 3 top-left-front (of bottom face)
        Vec3::new(-h, -h, size), // 4 bottom-left-back (top face)
        Vec3::new(h, -h, size),  // 5
        Vec3::new(h, h, size),   // 6
        Vec3::new(-h, h, size),  // 7
    ];
    let triangles = vec![
        // Bottom (z=0), normal -Z: CCW seen from below.
        [0, 3, 2],
        [0, 2, 1],
        // Top (z=size), normal +Z.
        [4, 5, 6],
        [4, 6, 7],
        // Front (y=-h), normal -Y.
        [0, 1, 5],
        [0, 5, 4],
        // Right (x=+h), normal +X.
        [1, 2, 6],
        [1, 6, 5],
        // Back (y=+h), normal +Y.
        [2, 3, 7],
        [2, 7, 6],
        // Left (x=-h), normal -X.
        [3, 0, 4],
        [3, 4, 7],
    ];
    Mesh::new(vertices, triangles)
}

/// A UV sphere of radius `radius` mm centred at the origin.
///
/// `segments` around the equator, `rings` from pole to pole. Higher values
/// approach the analytic sphere more closely.
pub fn uv_sphere(radius: f32, segments: usize, rings: usize) -> Mesh {
    let segments = segments.max(3);
    let rings = rings.max(2);
    let mut vertices = Vec::with_capacity(segments * rings + 2);
    let mut triangles = Vec::new();

    // Top pole.
    vertices.push(Vec3::new(0.0, 0.0, radius));
    // Ring vertices.
    for ring in 1..rings {
        let theta = std::f32::consts::PI * ring as f32 / rings as f32; // 0..pi
        let sin_t = theta.sin();
        let cos_t = theta.cos();
        for seg in 0..segments {
            let phi = 2.0 * std::f32::consts::PI * seg as f32 / segments as f32;
            vertices.push(Vec3::new(
                radius * sin_t * phi.cos(),
                radius * sin_t * phi.sin(),
                radius * cos_t,
            ));
        }
    }
    // Bottom pole.
    vertices.push(Vec3::new(0.0, 0.0, -radius));

    let bottom_pole = vertices.len() - 1;
    // Top cap fan (normal outward = +Z at top).
    for seg in 0..segments {
        let a = 1 + seg;
        let b = 1 + (seg + 1) % segments;
        triangles.push([0, b, a]);
    }
    // Middle quads as two triangles each.
    for ring in 1..rings - 1 {
        let ring_start = 1 + (ring - 1) * segments;
        let next_start = 1 + ring * segments;
        for seg in 0..segments {
            let a = ring_start + seg;
            let b = ring_start + (seg + 1) % segments;
            let c = next_start + (seg + 1) % segments;
            let d = next_start + seg;
            triangles.push([a, b, c]);
            triangles.push([a, c, d]);
        }
    }
    // Bottom cap fan.
    let last_ring_start = 1 + (rings - 2) * segments;
    for seg in 0..segments {
        let a = last_ring_start + seg;
        let b = last_ring_start + (seg + 1) % segments;
        triangles.push([bottom_pole, a, b]);
    }
    Mesh::new(
        vertices,
        triangles
            .into_iter()
            // Built clockwise above; reverse to face outward.
            .map(|t| [t[0] as u32, t[2] as u32, t[1] as u32])
            .collect(),
    )
}

/// A hollow box: an outer cube of side `outer` with a concentric cubic cavity
/// of side `inner`, leaving a wall of `(outer - inner) / 2` on every side.
///
/// The cavity is a separate inner shell with reversed winding, so the
/// non-zero-winding slicer renders it as a hole. The box sits on Z=0.
pub fn hollow_box(outer: f32, inner: f32) -> Mesh {
    let mut mesh = cube(outer);
    // Shift the cube so it sits on Z=0 (cube() already does), then add the
    // inner cavity shell centred in X/Y at mid-height.
    let wall_centre_z = outer / 2.0;
    let hi = inner / 2.0;
    let base = mesh.vertices.len() as u32;
    // Inner shell vertices, CCW seen from *inside* the cavity (reversed).
    let inner_vertices = [
        Vec3::new(-hi, -hi, wall_centre_z - hi),
        Vec3::new(hi, -hi, wall_centre_z - hi),
        Vec3::new(hi, hi, wall_centre_z - hi),
        Vec3::new(-hi, hi, wall_centre_z - hi),
        Vec3::new(-hi, -hi, wall_centre_z + hi),
        Vec3::new(hi, -hi, wall_centre_z + hi),
        Vec3::new(hi, hi, wall_centre_z + hi),
        Vec3::new(-hi, hi, wall_centre_z + hi),
    ];
    for v in inner_vertices {
        mesh.vertices.push(v);
    }
    // Cavity faces with winding reversed relative to the outer shell (normals
    // point INTO the cavity) so the non-zero-winding slicer reads the cavity
    // as a hole: outer loop CW => interior +1, cavity loop CCW => -1, which
    // cancels to 0 inside the cavity and leaves the walls filled.
    mesh.triangles.extend_from_slice(&[
        // Cavity bottom (z = centre - hi), normal +Z (into cavity, up).
        [base + 2, base + 3, base],
        [base + 1, base + 2, base],
        // Cavity top (z = centre + hi), normal -Z (into cavity, down).
        [base + 6, base + 5, base + 4],
        [base + 7, base + 6, base + 4],
        // Cavity front (y = -hi), normal +Y (into cavity).
        [base + 5, base + 1, base],
        [base + 4, base + 5, base],
        // Cavity right (x = +hi), normal -X (into cavity).
        [base + 6, base + 2, base + 1],
        [base + 5, base + 6, base + 1],
        // Cavity back (y = +hi), normal -Y (into cavity).
        [base + 7, base + 3, base + 2],
        [base + 6, base + 7, base + 2],
        // Cavity left (x = -hi), normal +X (into cavity).
        [base + 4, base, base + 3],
        [base + 7, base + 4, base + 3],
    ]);
    mesh
}
