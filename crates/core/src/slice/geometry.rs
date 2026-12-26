//! Cross-section geometry: intersect a mesh with a horizontal plane.
//!
//! For each triangle that straddles the slice plane we emit the directed 2D
//! segment(s) of the intersection. Segment direction follows the triangle
//! winding (counter-clockwise seen from outside ⇒ normal `n`, segment
//! direction `n × ẑ`), so a consistently-oriented closed mesh yields
//! consistently-directed cross-section loops. The non-zero-winding fill rule
//! in [`crate::slice`] then fills the interior and leaves reversed-winding
//! inner shells (cavities) as holes.

use glam::Vec3;

use crate::mesh::Mesh;

/// A directed 2D segment in world millimetres (the slice plane's XY).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Segment {
    /// Start x.
    pub x0: f32,
    /// Start y.
    pub y0: f32,
    /// End x.
    pub x1: f32,
    /// End y.
    pub y1: f32,
}

impl Segment {
    /// Half-open crossing test: true when the horizontal line `y` crosses this
    /// segment exactly once under the convention `min <= y < max` on the
    /// segment's own direction. Uses `(y0 <= y) != (y1 <= y)` so shared
    /// vertices are not double-counted.
    pub fn crosses_y(&self, y: f32) -> bool {
        (self.y0 <= y) != (self.y1 <= y)
    }

    /// The x coordinate where the segment crosses the horizontal line `y`.
    pub fn cross_x(&self, y: f32) -> f32 {
        let span = self.y1 - self.y0;
        if span.abs() < f32::EPSILON {
            return 0.5 * (self.x0 + self.x1);
        }
        let t = (y - self.y0) / span;
        self.x0 + t * (self.x1 - self.x0)
    }

    /// True when the segment runs from lower y to higher y ("upward").
    /// Upward crossings add +1 to the winding, downward subtract 1.
    pub fn upward(&self) -> bool {
        self.y0 < self.y1
    }
}

/// Collect the directed cross-section segments of `meshes` at height `z`.
pub fn cross_section(meshes: &[Mesh], z: f32) -> Vec<Segment> {
    let mut segments = Vec::new();
    for mesh in meshes {
        for tri in &mesh.triangles {
            let a = mesh.vertices[tri[0] as usize];
            let b = mesh.vertices[tri[1] as usize];
            let c = mesh.vertices[tri[2] as usize];
            segments.extend(triangle_cross_section(a, b, c, z));
        }
    }
    segments
}

/// Cross-section of a single triangle with the plane `z = height`.
///
/// Returns 0–3 segments:
/// - generic (two edges cross): one segment,
/// - triangle coplanar with the plane: its three edges as a loop,
/// - touching at a single point: nothing.
fn triangle_cross_section(a: Vec3, b: Vec3, c: Vec3, z: f32) -> Vec<Segment> {
    let vs = [a, b, c];
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(3);
    for i in 0..3 {
        let p = vs[i];
        let q = vs[(i + 1) % 3];
        let dp = p.z - z;
        let dq = q.z - z;
        // Edge meets the plane unless both endpoints are strictly on one side.
        if (dp > 0.0 && dq > 0.0) || (dp < 0.0 && dq < 0.0) {
            continue;
        }
        let denom = dp - dq;
        let t = if denom.abs() > f32::EPSILON {
            (dp / denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let point = p.lerp(q, t);
        let pt = (point.x, point.y);
        // Skip duplicates (a vertex on the plane is shared by two edges).
        if pts
            .last()
            .is_none_or(|last| (last.0 - pt.0).abs() > 1e-6 || (last.1 - pt.1).abs() > 1e-6)
        {
            pts.push(pt);
        }
    }
    // Close the loop: drop a repeated final point.
    if pts.len() >= 2 {
        let first = pts[0];
        let last = pts[pts.len() - 1];
        if (first.0 - last.0).abs() < 1e-6 && (first.1 - last.1).abs() < 1e-6 {
            pts.pop();
        }
    }
    match pts.len() {
        2 => {
            // Orient the segment to follow the surface winding. The slice
            // plane is horizontal, so the cross-section line runs along
            // `normal × ẑ`; order the endpoints to match that direction
            // (spec section 5). This makes a consistently-oriented closed mesh
            // yield consistently-directed loops, so reversed-winding inner
            // shells (cavities) cancel to a hole under the non-zero rule.
            let want = (b - a).cross(c - b).cross(Vec3::Z);
            let mut seg = Segment {
                x0: pts[0].0,
                y0: pts[0].1,
                x1: pts[1].0,
                y1: pts[1].1,
            };
            if (seg.x1 - seg.x0) * want.x + (seg.y1 - seg.y0) * want.y < 0.0 {
                std::mem::swap(&mut seg.x0, &mut seg.x1);
                std::mem::swap(&mut seg.y0, &mut seg.y1);
            }
            vec![seg]
        }
        3 => {
            // Coplanar triangle: emit its three directed edges as a loop, in
            // vertex order so the loop follows the same winding as the 2-point
            // case (normal = (b - a) × (c - b)).
            let mut segs = Vec::with_capacity(3);
            for i in 0..3 {
                segs.push(Segment {
                    x0: pts[i].0,
                    y0: pts[i].1,
                    x1: pts[(i + 1) % 3].0,
                    y1: pts[(i + 1) % 3].1,
                });
            }
            segs
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::primitives;

    #[test]
    fn cube_midplane_is_square_loop() {
        let mesh = primitives::cube(20.0);
        let segs = cross_section(&[mesh], 10.0);
        // Four side faces, each split into two triangles => 8 segments, but the
        // horizontal (top/bottom in XY) ones lie along y=±10 and the vertical
        // ones along x=±10. All eight should be axis-aligned.
        assert!(!segs.is_empty());
        for s in &segs {
            let horizontal = (s.y0 - s.y1).abs() < 1e-4;
            let vertical = (s.x0 - s.x1).abs() < 1e-4;
            assert!(horizontal || vertical, "segment not axis-aligned: {s:?}");
        }
    }

    #[test]
    fn crossing_direction_is_consistent() {
        let mesh = primitives::cube(20.0);
        let segs = cross_section(&[mesh], 10.0);
        // The left edge runs upward (+y) and the right edge downward (-y).
        let mut upward = 0;
        let mut downward = 0;
        for s in &segs {
            if s.upward() {
                upward += 1;
            } else if s.y0 != s.y1 {
                downward += 1;
            }
        }
        assert!(upward >= 1 && downward >= 1);
    }
}
