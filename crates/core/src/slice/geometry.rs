//! Cross-section geometry: intersect a mesh with a horizontal plane.
//!
//! For each triangle that straddles the slice plane we emit the directed 2D
//! segment(s) of the intersection. Segment direction follows the triangle
//! winding (counter-clockwise seen from outside ⇒ normal `n`, segment
//! direction `n × ẑ`), so a consistently-oriented closed mesh yields
//! consistently-directed cross-section loops. The non-zero-winding fill rule
//! in [`crate::slice`] then fills the interior and leaves reversed-winding
//! inner shells (cavities) as holes.

use std::borrow::Borrow;

use glam::Vec3;
use rayon::prelude::*;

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
pub fn cross_section<M: Borrow<Mesh>>(meshes: &[M], z: f32) -> Vec<Segment> {
    let mut segments = Vec::new();
    for mesh in meshes.iter().map(M::borrow) {
        // Small meshes stay on one thread. Order is kept either way.
        segments.par_extend(
            mesh.triangles
                .par_iter()
                .with_min_len(1 << 16)
                .filter_map(|tri| {
                    let [a, b, c] = tri.map(|v| mesh.vertices[v as usize]);
                    triangle_cross_section(a, b, c, z)
                }),
        );
    }
    segments
}

/// Cuts meshes at rising heights, looking only at the triangles near each one.
pub(crate) struct Sweep {
    /// `(lowest z, highest z, corners)`, by lowest z.
    tris: Vec<(f32, f32, [Vec3; 3])>,
    /// The first triangle not reached yet.
    next: usize,
    /// Triangles reached and not yet passed.
    open: Vec<u32>,
}

impl Sweep {
    /// `origin` is subtracted from every vertex.
    pub fn new(meshes: &[Mesh], origin: Vec3) -> Sweep {
        let mut tris: Vec<_> = meshes
            .par_iter()
            .flat_map(|m| {
                m.triangles.par_iter().map(move |t| {
                    let [a, b, c] = t.map(|i| m.vertices[i as usize] - origin);
                    (a.z.min(b.z).min(c.z), a.z.max(b.z).max(c.z), [a, b, c])
                })
            })
            .collect();
        tris.par_sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        Sweep {
            tris,
            next: 0,
            open: Vec::new(),
        }
    }

    /// The triangles that planes from `lo` to `hi` can cut, for
    /// [`Sweep::segments`]. `lo` must not decrease between calls.
    pub fn between(&mut self, lo: f32, hi: f32) -> Vec<u32> {
        let tris = &self.tris;
        self.open.retain(|&t| tris[t as usize].1 >= lo);
        while self.next < tris.len() && tris[self.next].0 < hi {
            if tris[self.next].1 >= lo {
                self.open.push(self.next as u32);
            }
            self.next += 1;
        }
        self.open.clone()
    }

    /// The cross-section at `z` of the triangles in `near`.
    pub fn segments(&self, near: &[u32], z: f32) -> impl Iterator<Item = Segment> {
        (near.iter().map(|&t| &self.tris[t as usize]))
            .filter(move |t| t.0 < z && t.1 >= z)
            .filter_map(move |(_, _, [a, b, c])| triangle_cross_section(*a, *b, *c, z))
    }
}

/// Cross-section of a single triangle with the plane at height `z`.
///
/// Vertices at or above the plane count as above, so a triangle gives one
/// segment or none, and vertices or faces exactly on the plane need no special
/// case. Each edge is interpolated from its lower to its upper vertex, so both
/// triangles sharing it get bit-identical points. Loops therefore close exactly;
/// a gap of one rounding step would let the fill leak across a whole row.
pub(crate) fn triangle_cross_section(a: Vec3, b: Vec3, c: Vec3, z: f32) -> Option<Segment> {
    let (mut up, mut down) = (None, None);
    for (p, q) in [(a, b), (b, c), (c, a)] {
        let at = |lo: Vec3, hi: Vec3| Some(lo.lerp(hi, (z - lo.z) / (hi.z - lo.z)));
        match (p.z >= z, q.z >= z) {
            (false, true) => up = at(p, q),
            (true, false) => down = at(q, p),
            _ => {}
        }
    }
    // From the rising to the falling edge is `normal × ẑ`, so the loop follows
    // the surface winding and reversed inner shells read as holes.
    let (s, e) = (up?, down?);
    Some(Segment {
        x0: s.x,
        y0: s.y,
        x1: e.x,
        y1: e.y,
    })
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
    fn loops_close_exactly() {
        let t = crate::scene::Transform::rotate(Vec3::new(0.3, 0.5, 0.8), 0.7);
        let mesh = primitives::uv_sphere(8.0, 48, 24).transformed(&t);
        let segs = cross_section(&[mesh], 1.234);
        let bits = |x: f32, y: f32| (x.to_bits(), y.to_bits());
        let mut starts: Vec<_> = segs.iter().map(|s| bits(s.x0, s.y0)).collect();
        let mut ends: Vec<_> = segs.iter().map(|s| bits(s.x1, s.y1)).collect();
        starts.sort();
        ends.sort();
        assert!(!segs.is_empty());
        assert_eq!(starts, ends);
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
