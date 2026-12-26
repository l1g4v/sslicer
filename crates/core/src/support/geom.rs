//! Triangle queries (BVH) and the closed solids supports are built from.

use glam::{Vec2, Vec3};

use crate::mesh::{Aabb, Mesh};

struct Node {
    bb: Aabb,
    /// Leaf: `start..start+len` into `tris`. Inner: `len == 0`, children at `start`, `start + 1`.
    start: u32,
    len: u32,
}

/// Bounding volume hierarchy over a mesh.
pub struct Bvh {
    nodes: Vec<Node>,
    tris: Vec<[Vec3; 3]>,
}

fn bb_of(t: &[[Vec3; 3]]) -> Aabb {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for v in t.iter().flatten() {
        min = min.min(*v);
        max = max.max(*v);
    }
    Aabb { min, max }
}

/// Unit face normal (zero for degenerate triangles).
pub fn normal(t: &[Vec3; 3]) -> Vec3 {
    (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero()
}

impl Bvh {
    pub fn new(mesh: &Mesh) -> Bvh {
        let mut tris: Vec<[Vec3; 3]> = mesh
            .triangles
            .iter()
            .map(|t| t.map(|i| mesh.vertices[i as usize]))
            .collect();
        let mut nodes = vec![Node {
            bb: bb_of(&tris),
            start: 0,
            len: tris.len() as u32,
        }];
        let mut todo = vec![0usize];
        while let Some(n) = todo.pop() {
            let (start, len) = (nodes[n].start as usize, nodes[n].len as usize);
            if len <= 8 {
                continue;
            }
            let size = nodes[n].bb.size();
            let axis = if size.x >= size.y && size.x >= size.z {
                0
            } else if size.y >= size.z {
                1
            } else {
                2
            };
            let slice = &mut tris[start..start + len];
            slice.sort_by(|a, b| {
                let c = |t: &[Vec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
                c(a).total_cmp(&c(b))
            });
            let half = len / 2;
            let child = nodes.len();
            nodes.push(Node {
                bb: bb_of(&tris[start..start + half]),
                start: start as u32,
                len: half as u32,
            });
            nodes.push(Node {
                bb: bb_of(&tris[start + half..start + len]),
                start: (start + half) as u32,
                len: (len - half) as u32,
            });
            nodes[n].start = child as u32;
            nodes[n].len = 0;
            todo.extend([child, child + 1]);
        }
        Bvh { nodes, tris }
    }

    /// Calls `f` for every triangle in boxes accepted by `test`; stops when `f` returns true.
    fn walk(&self, test: impl Fn(&Aabb) -> bool, mut f: impl FnMut(&[Vec3; 3]) -> bool) -> bool {
        if self.tris.is_empty() {
            return false;
        }
        let mut stack = vec![0usize];
        while let Some(n) = stack.pop() {
            let n = &self.nodes[n];
            if !test(&n.bb) {
                continue;
            }
            if n.len == 0 {
                stack.extend([n.start as usize, n.start as usize + 1]);
            } else {
                for t in &self.tris[n.start as usize..(n.start + n.len) as usize] {
                    if f(t) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True when a capsule (segment `a`-`b`, radius `r`) touches the surface.
    pub fn capsule_hits(&self, a: Vec3, b: Vec3, r: f32) -> bool {
        let lo = a.min(b) - Vec3::splat(r);
        let hi = a.max(b) + Vec3::splat(r);
        self.walk(
            |bb| bb.min.cmple(hi).all() && bb.max.cmpge(lo).all(),
            |t| seg_tri_dist(a, b, t) < r,
        )
    }

    /// Closest surface point within `max`, with the face normal.
    pub fn closest(&self, p: Vec3, max: f32) -> Option<(Vec3, Vec3)> {
        let mut best: Option<(f32, Vec3, Vec3)> = None;
        let lo = p - Vec3::splat(max);
        let hi = p + Vec3::splat(max);
        self.walk(
            |bb| bb.min.cmple(hi).all() && bb.max.cmpge(lo).all(),
            |t| {
                let q = closest_on_tri(p, t);
                let d = q.distance(p);
                if d <= max && best.is_none_or(|b| d < b.0) {
                    best = Some((d, q, normal(t)));
                }
                false
            },
        );
        best.map(|b| (b.1, b.2))
    }

    /// All hits of the vertical line through `(x, y)`: `(z, face normal)`, sorted by z.
    pub fn vertical_hits(&self, x: f32, y: f32) -> Vec<(f32, Vec3)> {
        // Nudge off shared edges/vertices so each crossing counts once.
        let p = Vec2::new(x + 1.3e-5, y + 0.7e-5);
        let mut hits = Vec::new();
        self.walk(
            |bb| bb.min.x <= p.x && bb.max.x >= p.x && bb.min.y <= p.y && bb.max.y >= p.y,
            |t| {
                let [a, b, c] = t.map(|v| v.truncate());
                let area = (b - a).perp_dot(c - a);
                if area.abs() > 1e-12 {
                    let u = (b - p).perp_dot(c - p) / area;
                    let v = (c - p).perp_dot(a - p) / area;
                    let w = 1.0 - u - v;
                    if u >= 0.0 && v >= 0.0 && w >= 0.0 {
                        hits.push((u * t[0].z + v * t[1].z + w * t[2].z, normal(t)));
                    }
                }
                false
            },
        );
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        hits
    }

    /// Non-zero-winding inside test (same rule as the slicer).
    pub fn inside(&self, p: Vec3) -> bool {
        let mut w = 0i32;
        for (z, n) in self.vertical_hits(p.x, p.y) {
            if z > p.z {
                w += if n.z > 0.0 { 1 } else { -1 };
            }
        }
        w != 0
    }
}

fn closest_on_tri(p: Vec3, t: &[Vec3; 3]) -> Vec3 {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let sum = va + vb + vc;
    if sum == 0.0 {
        return a;
    }
    a + ab * (vb / sum) + ac * (vc / sum)
}

fn seg_seg_dist(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> f32 {
    let (d1, d2, r) = (q1 - p1, q2 - p2, p1 - p2);
    let (a, e, f) = (d1.length_squared(), d2.length_squared(), d2.dot(r));
    let (s, t);
    if a <= 1e-12 {
        s = 0.0;
        t = if e <= 1e-12 {
            0.0
        } else {
            (f / e).clamp(0.0, 1.0)
        };
    } else {
        let c = d1.dot(r);
        if e <= 1e-12 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let den = a * e - b * b;
            let s0 = if den > 1e-12 {
                ((b * f - c * e) / den).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let t0 = (b * s0 + f) / e;
            t = t0.clamp(0.0, 1.0);
            s = if t0 != t {
                ((b * t - c) / a).clamp(0.0, 1.0)
            } else {
                s0
            };
        }
    }
    (p1 + d1 * s).distance(p2 + d2 * t)
}

fn seg_tri_dist(a: Vec3, b: Vec3, t: &[Vec3; 3]) -> f32 {
    let n = normal(t);
    let (da, db) = (n.dot(a - t[0]), n.dot(b - t[0]));
    if da * db < 0.0 {
        let p = a.lerp(b, da / (da - db));
        if closest_on_tri(p, t).distance_squared(p) < 1e-10 {
            return 0.0;
        }
    }
    let mut d = closest_on_tri(a, t)
        .distance(a)
        .min(closest_on_tri(b, t).distance(b));
    for i in 0..3 {
        d = d.min(seg_seg_dist(a, b, t[i], t[(i + 1) % 3]));
    }
    d
}

/// Appends `other` to `mesh` as a separate shell.
pub fn append(mesh: &mut Mesh, other: &Mesh) {
    let base = mesh.vertices.len() as u32;
    mesh.vertices.extend_from_slice(&other.vertices);
    mesh.triangles
        .extend(other.triangles.iter().map(|t| t.map(|i| i + base)));
}

/// Closed prism between two convex CCW (about `up`) rings of equal length.
fn prism(mesh: &mut Mesh, bottom: &[Vec3], top: &[Vec3]) {
    let (base, n) = (mesh.vertices.len() as u32, bottom.len() as u32);
    mesh.vertices.extend_from_slice(bottom);
    mesh.vertices.extend_from_slice(top);
    for i in 0..n {
        let j = (i + 1) % n;
        mesh.triangles.push([base + i, base + j, base + n + j]);
        mesh.triangles.push([base + i, base + n + j, base + n + i]);
    }
    for i in 1..n - 1 {
        mesh.triangles.push([base, base + i + 1, base + i]);
        mesh.triangles
            .push([base + n, base + n + i, base + n + i + 1]);
    }
}

/// Closed truncated cone from `a` (radius `ra`) to `b` (radius `rb`), outward winding.
pub fn frustum(mesh: &mut Mesh, a: Vec3, b: Vec3, ra: f32, rb: f32, sides: u32) {
    let axis = (b - a).normalize_or_zero();
    if axis == Vec3::ZERO {
        return;
    }
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    let ring = |c: Vec3, r: f32| -> Vec<Vec3> {
        (0..sides)
            .map(|i| {
                let (s, co) = (std::f32::consts::TAU * i as f32 / sides as f32).sin_cos();
                c + (u * co + v * s) * r
            })
            .collect()
    };
    prism(mesh, &ring(a, ra), &ring(b, rb));
}

/// Counter-clockwise convex hull (monotone chain).
pub fn hull(mut p: Vec<Vec2>) -> Vec<Vec2> {
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut h: Vec<Vec2> = Vec::new();
    for pass in 0..2 {
        let start = h.len();
        for &q in &p {
            while h.len() >= start + 2
                && (h[h.len() - 1] - h[h.len() - 2]).perp_dot(q - h[h.len() - 2]) <= 0.0
            {
                h.pop();
            }
            h.push(q);
        }
        h.pop();
        if pass == 0 {
            p.reverse();
        }
    }
    h
}

/// Raft: convex hull of `feet` grown by `offset`, `height` tall from Z=0, with
/// the side wall flaring outward upwards at `slot_deg` so a scraper gets under.
pub fn base_plate(mesh: &mut Mesh, feet: &[Vec2], offset: f32, height: f32, slot_deg: f32) {
    if feet.is_empty() || height <= 0.0 {
        return;
    }
    let grown = |off: f32, z: f32| -> Vec<Vec3> {
        let pts = feet
            .iter()
            .flat_map(|f| {
                (0..16).map(move |i| {
                    *f + Vec2::from_angle(std::f32::consts::TAU * i as f32 / 16.0) * off
                })
            })
            .collect();
        hull(pts).iter().map(|p| p.extend(z)).collect()
    };
    let top = grown(offset, height);
    let flare = (height / slot_deg.to_radians().tan()).min(offset * 0.9);
    // Same ring length needed: shrink the top ring towards its own centroid.
    let c = top.iter().sum::<Vec3>() / top.len() as f32;
    let bottom: Vec<Vec3> = top
        .iter()
        .map(|p| {
            let d = (*p - c).truncate();
            let k = (1.0 - flare / d.length().max(1e-3)).max(0.5);
            (c.truncate() + d * k).extend(0.0)
        })
        .collect();
    prism(mesh, &bottom, &top);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(m: &Mesh) -> f32 {
        m.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|i| m.vertices[i as usize]);
                a.dot(b.cross(c)) / 6.0
            })
            .sum()
    }

    #[test]
    fn solids_wind_outward_and_queries_work() {
        let mut m = Mesh::default();
        frustum(&mut m, Vec3::ZERO, Vec3::Z * 2.0, 1.0, 1.0, 32);
        assert!((volume(&m) - 2.0 * std::f32::consts::PI).abs() < 0.1);
        let bvh = Bvh::new(&m);
        assert!(bvh.inside(Vec3::new(0.1, 0.1, 1.0)));
        assert!(!bvh.inside(Vec3::new(0.1, 0.1, 3.0)));
        assert!(bvh.capsule_hits(Vec3::new(1.2, 0.0, 0.0), Vec3::new(1.2, 0.0, 2.0), 0.3));
        assert!(!bvh.capsule_hits(Vec3::new(2.0, 0.0, 0.0), Vec3::new(2.0, 0.0, 2.0), 0.3));
        // Primitives must wind outward too, or overlaps with frusta cancel out.
        assert!(volume(&crate::mesh::primitives::uv_sphere(1.0, 32, 16)) > 3.9);
        let mut b = Mesh::default();
        base_plate(&mut b, &[Vec2::ZERO, Vec2::new(5.0, 0.0)], 2.0, 1.0, 45.0);
        assert!(volume(&b) > 20.0);
    }
}
