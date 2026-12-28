//! Triangle queries (BVH) and the closed solids supports are built from.

use std::cell::Cell;

use glam::{Vec2, Vec3};

use crate::mesh::{Aabb, Mesh};

/// Levels that may split unevenly. Below, halving a `u32` count adds at most 32.
const GOOD_DEPTH: usize = 30;

struct Node {
    bb: Aabb,
    /// Leaf: `start..start+len` into `tris`. Inner: `len == 0`, children right
    /// after this node and at `start`.
    start: u32,
    len: u32,
}

/// Bounding volume hierarchy over a mesh.
pub struct Bvh {
    nodes: Vec<Node>,
    /// Triangles by leaf, with their index in the mesh. A long one is in several.
    tris: Vec<([Vec3; 3], u32)>,
}

fn bb_of<'a>(t: impl IntoIterator<Item = &'a [Vec3; 3]>) -> Aabb {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for v in t.into_iter().flatten() {
        min = min.min(*v);
        max = max.max(*v);
    }
    Aabb { min, max }
}

/// Unit face normal (zero for degenerate triangles).
pub fn normal(t: &[Vec3; 3]) -> Vec3 {
    (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero()
}

const EMPTY: Aabb = Aabb {
    min: Vec3::INFINITY,
    max: Vec3::NEG_INFINITY,
};

fn join(a: &Aabb, b: &Aabb) -> Aabb {
    Aabb {
        min: a.min.min(b.min),
        max: a.max.max(b.max),
    }
}

fn longest_axis(size: Vec3) -> usize {
    if size.x >= size.y && size.x >= size.z {
        0
    } else if size.y >= size.z {
        1
    } else {
        2
    }
}

/// Boxes that cover a triangle in `n` steps along its longest extent. One box
/// around a long slanted triangle is mostly empty.
fn boxes(t: &[Vec3; 3], n: usize) -> impl Iterator<Item = Aabb> {
    let t = *t;
    let whole = bb_of([&t]);
    let axis = longest_axis(whole.size());
    // Covers the rounding of the cuts.
    let margin = 1e-3 + 1e-6 * whole.min.abs().max(whole.max.abs()).max_element();
    (0..n).map(move |i| {
        if n == 1 {
            return whole;
        }
        let [lo, hi] =
            [i, i + 1].map(|i| whole.min[axis] + whole.size()[axis] * i as f32 / n as f32);
        let mut part = EMPTY;
        let mut add = |p: Vec3| part = join(&part, &Aabb { min: p, max: p });
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            if (lo - margin..=hi + margin).contains(&a[axis]) {
                add(a);
            }
            for at in [lo, hi] {
                if (a[axis] < at) != (b[axis] < at) {
                    add(a.lerp(b, (at - a[axis]) / (b[axis] - a[axis])));
                }
            }
        }
        Aabb {
            min: (part.min - margin).max(whole.min),
            max: (part.max + margin).min(whole.max),
        }
    })
}

/// Reorders `refs` and returns how many go into the first half of a node: where
/// the halves have the smallest surface, weighted by what they hold. A query
/// meets a box about as often as the box is large.
fn halve(refs: &mut [(Aabb, u32)]) -> Option<usize> {
    const BINS: usize = 16;
    let centre = |r: &(Aabb, u32)| r.0.min + r.0.max;
    let range = (refs.iter().map(centre)).fold(EMPTY, |a, c| join(&a, &Aabb { min: c, max: c }));
    // Without any extent this is 0 times infinity, which ends up in the first bin.
    let scale = BINS as f32 / range.size();
    let bin = |r: &(Aabb, u32)| {
        let at = (centre(r) - range.min) * scale;
        at.to_array().map(|v| (v as usize).min(BINS - 1))
    };
    let mut bins = [[(EMPTY, 0); BINS]; 3];
    for r in refs.iter() {
        for (row, i) in bins.iter_mut().zip(bin(r)) {
            row[i] = (join(&row[i].0, &r.0), row[i].1 + 1);
        }
    }
    let cost = |bins: &[(Aabb, usize)]| {
        let (bb, n) = (bins.iter()).fold((EMPTY, 0), |a, b| (join(&a.0, &b.0), a.1 + b.1));
        let s = bb.size();
        (n > 0).then_some((s.x * s.y + s.y * s.z + s.z * s.x) * n as f32)
    };
    let (_, axis, at) = (0..3)
        .flat_map(|axis| (1..BINS).map(move |at| (axis, at)))
        .filter_map(|(axis, at)| {
            let (lo, hi) = bins[axis].split_at(at);
            Some((cost(lo)? + cost(hi)?, axis, at))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    let (lo, hi): (Vec<_>, Vec<_>) = refs.iter().partition(|r| bin(r)[axis] < at);
    refs[..lo.len()].copy_from_slice(&lo);
    refs[lo.len()..].copy_from_slice(&hi);
    Some(lo.len())
}

/// Subtree over `refs`, boxes with the index of their triangle, which start at
/// `start` in the whole list; root first.
fn split(refs: &mut [(Aabb, u32)], start: u32, depth: usize) -> Vec<Node> {
    let len = refs.len();
    let bb = refs.iter().fold(EMPTY, |a, r| join(&a, &r.0));
    let mut nodes = vec![Node {
        bb,
        start,
        len: len as u32,
    }];
    if len <= 8 {
        return nodes;
    }
    let good = (depth < GOOD_DEPTH).then(|| halve(refs)).flatten();
    let half = good.unwrap_or_else(|| {
        let axis = longest_axis(bb.size());
        let centre = |r: &(Aabb, u32)| r.0.min[axis] + r.0.max[axis];
        refs.sort_by(|a, b| centre(a).total_cmp(&centre(b)));
        len / 2
    });
    let (lo, hi) = refs.split_at_mut(half);
    let mid = start + half as u32;
    let (lo, hi) = if len > 4096 {
        rayon::join(|| split(lo, start, depth + 1), || split(hi, mid, depth + 1))
    } else {
        (split(lo, start, depth + 1), split(hi, mid, depth + 1))
    };
    let second = 1 + lo.len() as u32;
    (nodes[0].start, nodes[0].len) = (second, 0);
    for (at, side) in [(1, lo), (second, hi)] {
        nodes.extend(side.into_iter().map(|mut n| {
            if n.len == 0 {
                n.start += at;
            }
            n
        }));
    }
    nodes
}

/// False when the capsule `a`-`b` of radius `r` surely misses the box.
fn near_box(a: Vec3, b: Vec3, r: f32, bb: &Aabb) -> bool {
    // Separating axes of the segment and the grown box; the margin covers rounding.
    let e = bb.size() * 0.5 + Vec3::splat(r + 1e-3);
    let m = (a + b) * 0.5 - bb.center();
    let d = (b - a) * 0.5;
    let ad = d.abs();
    let across = Vec3::new(
        e.y * ad.z + e.z * ad.y,
        e.x * ad.z + e.z * ad.x,
        e.x * ad.y + e.y * ad.x,
    );
    m.abs().cmple(e + ad).all() && m.cross(d).abs().cmple(across + Vec3::splat(1e-3)).all()
}

impl Bvh {
    pub fn new(mesh: &Mesh) -> Bvh {
        let tris: Vec<[Vec3; 3]> = mesh
            .triangles
            .iter()
            .map(|t| t.map(|i| mesh.vertices[i as usize]))
            .collect();
        // Cut long triangles until there is one more box for each on average.
        // Pieces under 2 mm are no larger than what the queries ask for.
        let long: Vec<f32> = (tris.iter())
            .map(|t| bb_of([t]).size().max_element())
            .collect();
        let count = |long: f32, piece: f32| (long / piece).ceil().max(1.0) as usize;
        let longest = long.iter().copied().fold(0.0, f32::max);
        let piece = (0..32)
            .map(|i| longest / (1u64 << i) as f32)
            .take_while(|p| *p >= 2.0)
            .take_while(|p| long.iter().map(|l| count(*l, *p)).sum::<usize>() <= 2 * tris.len())
            .last()
            .unwrap_or(longest);
        let mut refs: Vec<(Aabb, u32)> = (tris.iter().zip(&long).zip(0..))
            .flat_map(|((t, l), i)| boxes(t, count(*l, piece)).map(move |bb| (bb, i)))
            .collect();
        let nodes = split(&mut refs, 0, 0);
        let tris = refs.iter().map(|r| (tris[r.1 as usize], r.1)).collect();
        Bvh { nodes, tris }
    }

    pub(super) fn bounds(&self) -> Option<Aabb> {
        (!self.tris.is_empty()).then(|| self.nodes[0].bb)
    }

    /// Calls `f` for every triangle in boxes accepted by `test`, with its index;
    /// stops when `f` returns true. Long triangles can come more than once.
    fn walk(
        &self,
        test: impl Fn(&Aabb) -> bool,
        mut f: impl FnMut(&[Vec3; 3], u32) -> bool,
    ) -> bool {
        if self.tris.is_empty() {
            return false;
        }
        let (mut stack, mut top) = ([0u32; GOOD_DEPTH + 34], 1);
        while top > 0 {
            top -= 1;
            let i = stack[top];
            let n = &self.nodes[i as usize];
            if !test(&n.bb) {
                continue;
            }
            if n.len == 0 {
                stack[top] = i + 1;
                stack[top + 1] = n.start;
                top += 2;
            } else {
                for (t, i) in &self.tris[n.start as usize..(n.start + n.len) as usize] {
                    if f(t, *i) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// True when a capsule (segment `a`-`b`, radius `r`) touches the surface.
    pub fn capsule_hits(&self, a: Vec3, b: Vec3, r: f32) -> bool {
        self.walk(
            |bb| near_box(a, b, r, bb),
            |t, _| near_box(a, b, r, &bb_of([t])) && seg_tri_dist(a, b, t) < r,
        )
    }

    /// Whether the surface comes within `r` of `p`.
    pub(super) fn near(&self, p: Vec3, r: f32) -> bool {
        self.walk(
            |bb| p.distance_squared(p.clamp(bb.min, bb.max)) <= r * r,
            |t, _| closest_on_tri(p, t).distance_squared(p) <= r * r,
        )
    }

    /// Closest surface point within `max`, with the face normal.
    pub fn closest(&self, p: Vec3, max: f32) -> Option<(Vec3, Vec3)> {
        let mut best: Option<(f32, Vec3, Vec3)> = None;
        let reach = Cell::new(max);
        self.walk(
            |bb| p.distance(p.clamp(bb.min, bb.max)) <= reach.get() + 1e-3,
            |t, _| {
                let q = closest_on_tri(p, t);
                let d = q.distance(p);
                if d <= max && best.is_none_or(|b| d < b.0) {
                    best = Some((d, q, normal(t)));
                    reach.set(d);
                }
                false
            },
        );
        best.map(|b| (b.1, b.2))
    }

    /// Calls `f(z, triangle, turn)` for every triangle the vertical line through
    /// `(x, y)` crosses, leaving out what lies below `above`; see [`crossing`].
    fn crossings(&self, x: f32, y: f32, above: f32, mut f: impl FnMut(f32, &[Vec3; 3], i32)) {
        // Off the edges of straight parts, where walls have no height to report.
        let p = Vec2::new(x + 1.3e-5, y + 0.7e-5);
        let mut seen = Vec::new();
        self.walk(
            |bb| {
                bb.min.x <= p.x
                    && bb.max.x >= p.x
                    && bb.min.y <= p.y
                    && bb.max.y >= p.y
                    && bb.max.z >= above
            },
            |t, i| {
                if let Some((z, turn)) = crossing(t, p)
                    && !seen.contains(&i)
                {
                    seen.push(i);
                    f(z, t, turn);
                }
                false
            },
        );
    }

    /// All hits of the vertical line through `(x, y)`: `(z, face normal)`, sorted by z.
    pub fn vertical_hits(&self, x: f32, y: f32) -> Vec<(f32, Vec3)> {
        let mut hits = Vec::new();
        self.crossings(x, y, f32::NEG_INFINITY, |z, t, _| hits.push((z, normal(t))));
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        hits
    }

    /// Non-zero-winding inside test (same rule as the slicer).
    pub fn inside(&self, p: Vec3) -> bool {
        let mut w = 0i32;
        // The margin covers rounding of the interpolated height.
        self.crossings(p.x, p.y, p.z - 1e-3, |z, _, turn| {
            if z > p.z {
                w += turn;
            }
        });
        w != 0
    }
}

/// Where the vertical line through `p` crosses a triangle: the height, and 1 for a
/// face that looks up or -1 for one that looks down.
///
/// The turns of a closed surface always add up to 0. A line through a shared edge
/// or corner counts as passing just beside it, on the same side for every triangle.
pub(crate) fn crossing(t: &[Vec3; 3], p: Vec2) -> Option<(f32, i32)> {
    // Swapping the ends of a side exactly negates its product.
    let [a, b, c] = t.map(|v| v.truncate().as_dvec2() - p.as_dvec2());
    let sides = [(b, c), (c, a), (a, b)].map(|(s, e)| (s.perp_dot(e), s, e));
    let [u, v, w] = sides.map(|(d, s, e)| match d == 0.0 {
        true => (s.x, s.y) < (e.x, e.y),
        false => d > 0.0,
    });
    let area = sides[0].0 + sides[1].0 + sides[2].0;
    if u != v || v != w || area == 0.0 {
        return None;
    }
    let z: f64 = (0..3).map(|i| sides[i].0 * f64::from(t[i].z)).sum();
    Some(((z / area) as f32, if u { 1 } else { -1 }))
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
    mesh.triangles_mut()
        .extend(other.triangles.iter().map(|t| t.map(|i| i + base)));
}

/// Closed prism between two convex CCW (about `up`) rings of equal length.
fn prism(mesh: &mut Mesh, bottom: &[Vec3], top: &[Vec3]) {
    let (base, n) = (mesh.vertices.len() as u32, bottom.len() as u32);
    mesh.vertices.extend_from_slice(bottom);
    mesh.vertices.extend_from_slice(top);
    let tris = mesh.triangles_mut();
    for i in 0..n {
        let j = (i + 1) % n;
        tris.push([base + i, base + j, base + n + j]);
        tris.push([base + i, base + n + j, base + n + i]);
    }
    for i in 1..n - 1 {
        tris.push([base, base + i + 1, base + i]);
        tris.push([base + n, base + n + i, base + n + i + 1]);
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
    use crate::{Transform, cube, uv_sphere};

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

    /// Skipping boxes, or meeting a long triangle twice, must never change an answer.
    #[test]
    fn queries_match_brute_force() {
        let ball = uv_sphere(5.0, 48, 24);
        // 40 mm long, under 0.1 mm wide, and slanted in every direction.
        let mut column = uv_sphere(5.0, 400, 2);
        column.vertices.iter_mut().for_each(|v| v.z *= 4.0);
        let column = column
            .transformed(&Transform::rotate(Vec3::X, 0.7))
            .transformed(&Transform::rotate(Vec3::Y, 0.6));
        for (mesh, cut) in [(ball, false), (column, true)] {
            let bvh = Bvh::new(&mesh);
            assert_eq!(bvh.tris.len() > mesh.triangles.len(), cut);
            assert!(bvh.tris.len() <= 2 * mesh.triangles.len());
            assert_eq!(bvh.bounds(), mesh.bounds());
            let tris: Vec<[Vec3; 3]> = (mesh.triangles.iter())
                .map(|t| t.map(|i| mesh.vertices[i as usize]))
                .collect();
            // Fixed pseudo-random points in a box around the middle.
            let mut seed = 7u32;
            let mut point = || {
                Vec3::from_array([0; 3].map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 8) as f32 / (1 << 24) as f32 * 14.0 - 7.0
                }))
            };
            let (mut hits, mut inside) = (0, 0);
            for i in 0..3000 {
                let (a, b, r) = (point(), point(), 0.1 + (i % 5) as f32 * 0.3);
                let b = if i % 3 == 0 { a.with_z(-7.0) } else { b };
                let b = if i % 4 == 0 { a } else { b };
                let hit = tris.iter().any(|t| seg_tri_dist(a, b, t) < r);
                assert_eq!(bvh.capsule_hits(a, b, r), hit, "{a} {b} {r}");
                let near = tris
                    .iter()
                    .map(|t| closest_on_tri(a, t).distance(a))
                    .fold(f32::MAX, f32::min);
                let found = bvh.closest(a, 2.0).map(|q| q.0.distance(a));
                assert_eq!(found, (near <= 2.0).then_some(near), "{a}");
                assert_eq!(bvh.near(a, r), near <= r, "{a} {r}");
                let at = Vec2::new(a.x + 1.3e-5, a.y + 0.7e-5);
                let mut all: Vec<(f32, i32)> =
                    (tris.iter()).filter_map(|t| crossing(t, at)).collect();
                all.sort_by(|a, b| a.0.total_cmp(&b.0));
                let heights: Vec<f32> = all.iter().map(|h| h.0).collect();
                let found: Vec<f32> = (bvh.vertical_hits(a.x, a.y).iter()).map(|h| h.0).collect();
                assert_eq!(found, heights, "{a}");
                let winding: i32 = all.iter().filter(|h| h.0 > a.z).map(|h| h.1).sum();
                assert_eq!(bvh.inside(a), winding != 0, "{a}");
                (hits, inside) = (hits + i32::from(hit), inside + i32::from(winding != 0));
            }
            assert!(
                (300..2700).contains(&hits) && (300..2700).contains(&inside),
                "{hits} {inside}"
            );
        }
    }

    /// Lines through corners, sides and points next to them enter and leave a
    /// closed surface equally often.
    #[test]
    fn crossings_of_a_closed_surface_cancel_out() {
        let turned = |m: Mesh, x: f32, y: f32| {
            let m = m.transformed(&Transform::rotate(Vec3::X, x));
            m.transformed(&Transform::rotate(Vec3::Y, y))
        };
        // Thin slivers over the full height, and faces of all directions.
        let mut column = uv_sphere(60.0, 400, 2);
        column.vertices.iter_mut().for_each(|v| v.z *= 2.0);
        let ball = uv_sphere(80.0, 60, 40);
        for m in [cube(20.0), turned(column, 0.2, 0.3), turned(ball, 0.7, 0.1)] {
            let corners: Vec<[Vec3; 3]> = (m.triangles.iter())
                .map(|t| t.map(|i| m.vertices[i as usize]))
                .collect();
            let mut crossed = 0;
            for t in corners.iter().step_by(7) {
                for along in [0.0, 0.25, 0.5, 0.77] {
                    let p = t[0].lerp(t[1], along).truncate();
                    let hits = || corners.iter().filter_map(|t| crossing(t, p));
                    assert_eq!(hits().map(|h| h.1).sum::<i32>(), 0, "{p}");
                    assert!(hits().all(|h| h.0.is_finite()));
                    crossed += usize::from(hits().count() > 0);
                }
            }
            assert!(crossed > 0);
        }
    }
}
