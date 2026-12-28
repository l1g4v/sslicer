//! Turns anchors into geometry: heads, bar/tree shafts, lattice, bracing, base.

use std::collections::{BTreeMap, BTreeSet};

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use super::detour::Ways;
use super::geom::{Bvh, append, base_plate, frustum, hull};
use super::{Anchor, Cross, Kind, Mode, SupportParams, Supports, Unrouted};
use crate::mesh::{Mesh, primitives::uv_sphere};

/// One cylindrical member from `a` to `b` (`a` is the upper end for shafts).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strut {
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
    /// True when `b` intentionally touches the part (landing).
    pub lands: bool,
}

impl Strut {
    /// Whether it touches the part where it should not. A landing strut may do so
    /// in its lower half.
    pub(super) fn collides(&self, bvh: &Bvh) -> bool {
        let b = if self.lands {
            self.a.lerp(self.b, 0.5)
        } else {
            self.b
        };
        bvh.capsule_hits(self.a, b, self.radius * 0.98) || bvh.inside((self.a + b) * 0.5)
    }
}

/// Places to try beside a shaft that is blocked: (sideways, distance).
fn beside() -> impl Iterator<Item = (Vec2, f32)> {
    [1.5f32, 3.0, 5.0, 8.0, 12.0].into_iter().flat_map(|dist| {
        (0..16).map(move |i| {
            let to = Vec2::from_angle(std::f32::consts::TAU * i as f32 / 16.0);
            (to * dist, dist)
        })
    })
}

struct Router<'a> {
    bvh: &'a Bvh,
    p: &'a SupportParams,
    struts: Vec<Strut>,
    /// Ball joints: (centre, radius).
    joints: Vec<(Vec3, f32)>,
    feet: Vec<Vec2>,
}

impl<'r> Router<'r> {
    fn new(bvh: &'r Bvh, p: &'r SupportParams) -> Router<'r> {
        Router {
            bvh,
            p,
            struts: Vec::new(),
            joints: Vec::new(),
            feet: Vec::new(),
        }
    }

    fn base(&self) -> f32 {
        self.p.base_height_mm
    }

    fn radius(&self) -> f32 {
        self.p.strut_diameter_mm / 2.0
    }

    /// Capsule clear of the part, preferring the full clearance.
    fn clear(&self, a: Vec3, b: Vec3, r: f32) -> bool {
        !self.bvh.capsule_hits(a, b, r + self.p.clearance_mm) && !self.bvh.inside((a + b) * 0.5)
    }

    fn tight(&self, a: Vec3, b: Vec3, r: f32) -> bool {
        !self.bvh.capsule_hits(a, b, r + 0.05) && !self.bvh.inside((a + b) * 0.5)
    }

    fn push(&mut self, a: Vec3, b: Vec3, radius: f32) {
        self.struts.push(Strut {
            a,
            b,
            radius,
            lands: false,
        });
    }

    fn foot(&mut self, at: Vec3) {
        self.feet.push(at.truncate());
    }

    fn tip_diameter(&self, a: &Anchor) -> f32 {
        a.tip_diameter.unwrap_or(self.p.tip_diameter_mm)
    }

    /// Start and end joint of the heads along `dirs` that fit, longest first, with
    /// a radius of `room` free around the end joint.
    fn heads(&self, a: &Anchor, dirs: &[Vec3], room: f32) -> impl Iterator<Item = (Vec3, Vec3)> {
        let p = self.p;
        let tip_r = self.tip_diameter(a) / 2.0;
        let base_r = (p.tip_base_diameter_mm / 2.0).max(tip_r);
        let all = ([1.0f32, 0.6, 0.35].into_iter())
            .flat_map(move |scale| dirs.iter().map(move |&dir| (scale, dir)));
        all.filter_map(move |(scale, dir)| {
            let end = a.pos + dir * p.tip_length_mm * scale;
            // Outside the contact zone the cone must not touch the part.
            let fits = end.z >= self.base()
                && !self.bvh.capsule_hits(end, end, room)
                && (3..=8).all(|i| {
                    let t = i as f32 / 8.0;
                    let q = a.pos.lerp(end, t);
                    let r = tip_r + (base_r - tip_r) * t;
                    !self.bvh.capsule_hits(q, q, r * 0.9) && !self.bvh.inside(q)
                });
            fits.then_some((a.pos - dir * p.tip_depth_mm, end))
        })
    }

    /// Directions to try first: "normal as needed", at most `head_max_tilt_deg`
    /// from straight down, and straight down.
    fn usual(&self, a: &Anchor) -> [Vec3; 2] {
        let p = self.p;
        let down = Vec3::NEG_Z;
        let mut n = a.normal.normalize_or(down);
        let tilt = p.head_max_tilt_deg.to_radians();
        if n.angle_between(down) > tilt {
            let side = Vec3::new(n.x, n.y, 0.0).normalize_or_zero();
            let (sin, cos) = if p.head_max_tilt_deg == 60.0 {
                (0.75f32.sqrt(), 0.5) // exact values; `cos()` is one ulp off
            } else {
                tilt.sin_cos()
            };
            n = (down * cos + side * sin).normalize();
        }
        [n, down]
    }

    /// Every direction a head may take. The usual ones come first, then those
    /// closest to the surface normal.
    fn all_dirs(&self, a: &Anchor) -> Vec<Vec3> {
        let usual = self.usual(a);
        let mut more: Vec<Vec3> = (0..36)
            .map(|i| {
                let tilt = self.p.head_max_tilt_deg.to_radians() * (1 + i / 12) as f32 / 3.0;
                let side = Vec2::from_angle(std::f32::consts::TAU * (i % 12) as f32 / 12.0);
                (side * tilt.sin()).extend(-tilt.cos())
            })
            .collect();
        more.sort_by(|x, y| usual[0].dot(*y).total_cmp(&usual[0].dot(*x)));
        [&usual[..], &more].concat()
    }

    /// Every head that fits and leaves room for a shaft.
    fn all_heads(&self, a: &Anchor) -> Vec<(Vec3, Vec3)> {
        let room = self.radius() + 0.05;
        self.heads(a, &self.all_dirs(a), room).collect()
    }

    /// Straight down, else with one jog sideways.
    fn drop_to_plate(&mut self, from: Vec3, r: f32) -> bool {
        let base = self.base();
        let down = |s: &Self, q: Vec3, clear: bool| {
            let end = Vec3::new(q.x, q.y, base);
            if clear {
                s.clear(q, end, r)
            } else {
                s.tight(q, end, r)
            }
        };
        let knees: Vec<Vec3> = beside()
            .map(|(to, dist)| from + to.extend(-dist))
            .filter(|knee| knee.z > base)
            .collect();
        for clear in [true, false] {
            if down(self, from, clear) {
                let end = Vec3::new(from.x, from.y, base);
                self.push(from, end, r);
                self.foot(end);
                return true;
            }
            let knee = knees.par_iter().with_min_len(4).find_first(|&&knee| {
                let ok = if clear {
                    self.clear(from, knee, r)
                } else {
                    self.tight(from, knee, r)
                };
                ok && down(self, knee, clear)
            });
            if let Some(&knee) = knee {
                let end = Vec3::new(knee.x, knee.y, base);
                self.push(from, knee, r);
                self.push(knee, end, r);
                self.joints.push((knee, r));
                self.foot(end);
                return true;
            }
        }
        false
    }

    /// Longer ways round the part to the plate, highest contact first. Takes the
    /// contacts it can route out of `lost` and returns their heads.
    fn detours<'a>(&mut self, lost: &mut Vec<&'a Anchor>, share: bool) -> Vec<Head<'a>> {
        /// A shaft with corners, and the squared tip diameters it holds.
        struct Trunk {
            points: Vec<Vec3>,
            load: f32,
        }
        let (r, base) = (self.radius(), self.base());
        lost.sort_by(|a, b| b.pos.z.total_cmp(&a.pos.z).then(a.id.cmp(&b.id)));
        let Some(top) = lost.first().map(|a| a.pos.z) else {
            return Vec::new();
        };
        let Some(ways) = Ways::new(self.bvh, base, top, r, self.p.clearance_mm) else {
            return Vec::new();
        };
        let fits: Vec<_> = lost.par_iter().map(|a| self.all_heads(a)).collect();
        let mut trunks: Vec<Trunk> = Vec::new();
        let (mut found, mut still) = (Vec::new(), Vec::new());
        for (a, heads) in lost.drain(..).zip(fits) {
            let load = self.tip_diameter(a).powi(2);
            // A trunk takes tips until together they are as thick as it is.
            let room = |t: &&mut Trunk| t.load + load <= self.p.strut_diameter_mm.powi(2);
            let joint = share.then(|| {
                let mut open: Vec<_> = trunks.iter_mut().filter(room).collect();
                let (head, t, at) = heads.iter().find_map(|&head| {
                    let end: Vec3 = head.1;
                    let mut spots: Vec<(f32, usize, Vec3)> = Vec::new();
                    for (t, trunk) in open.iter().enumerate() {
                        for q in &trunk.points {
                            let flat = q.truncate().distance(end.truncate());
                            let d = q.distance(end);
                            if d <= self.p.branch_max_mm && flat <= end.z - q.z {
                                spots.push((d, t, *q));
                            }
                        }
                    }
                    spots.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                    let spot = spots.into_iter().find(|s| self.tight(end, s.2, r))?;
                    Some((head, spot.1, spot.2))
                })?;
                open[t].load += load;
                Some((head, at))
            });
            if let Some((head, at)) = joint.flatten() {
                self.push(head.1, at, r);
                found.push((a, head.0, head.1));
                continue;
            }
            let way = heads.par_iter().find_map_first(|&head| {
                let way = ways.from(head.1, |a, b| self.tight(a, b, r))?;
                Some((head, self.straighten(&way)))
            });
            let Some((head, corners)) = way else {
                still.push(a);
                continue;
            };
            let mut points = Vec::new();
            for w in corners.windows(2) {
                self.push(w[0], w[1], r);
                self.joints.push((w[1], r));
                let n = w[0].distance(w[1]).ceil().max(1.0);
                points.extend((1..=n as usize).map(|i| w[0].lerp(w[1], i as f32 / n)));
            }
            self.foot(corners[corners.len() - 1]);
            trunks.push(Trunk { points, load });
            found.push((a, head.0, head.1));
        }
        *lost = still;
        found
    }

    /// Corners of `way` that are needed: it may cut across free space, but the
    /// last piece stays upright so that it can be braced.
    fn straighten(&self, way: &[(Vec3, bool)]) -> Vec<Vec3> {
        let r = self.radius();
        let end = way[way.len() - 1].0;
        let foot = |p: &(Vec3, bool)| p.0.truncate() == end.truncate();
        let last = way.len() - way.iter().rev().take_while(|p| foot(p)).count();
        let last = last.min(way.len() - 1);
        let free = |i: usize, j: usize| {
            let (a, b) = (way[i].0, way[j].0);
            if way[i..=j].iter().any(|p| p.1) {
                self.tight(a, b, r)
            } else {
                self.clear(a, b, r)
            }
        };
        let (mut corners, mut i) = (vec![way[0].0], 0);
        while i < last {
            // Neighbours always fit; reach further while that works.
            let (mut j, mut jump) = (i + 1, 1);
            while j < last {
                let next = (j + jump).min(last);
                if free(i, next) {
                    (j, jump) = (next, jump * 2);
                } else if jump > 1 {
                    jump /= 2;
                } else {
                    break;
                }
            }
            corners.push(way[j].0);
            i = j;
        }
        if corners[corners.len() - 1] != end {
            corners.push(end);
        }
        corners
    }

    /// A shaft from a contact down to the part itself: its head, the shaft and
    /// the tip it stands on.
    fn landing(&self, a: &Anchor) -> Option<((Vec3, Vec3), [Strut; 2])> {
        let (p, r) = (self.p, self.radius());
        self.all_heads(a).into_iter().find_map(|head| {
            let from = head.1;
            let mut spots = std::iter::once((Vec2::ZERO, 0.0)).chain(beside());
            spots.find_map(|(to, dist)| {
                let at = from.truncate() + to;
                let hits = self.bvh.vertical_hits(at.x, at.y);
                let (z, _) = (hits.into_iter().rev())
                    .find(|(z, n)| *z < from.z - dist.max(0.5) && n.z > 0.0)?;
                // The middle of the shortest tip may be too thick to clear the part.
                [1.0f32, 0.6, 0.4, 0.35].into_iter().find_map(|scale| {
                    let neck = at.extend(z + p.tip_length_mm * scale);
                    let shaft = Strut {
                        a: from,
                        b: neck,
                        radius: r,
                        lands: false,
                    };
                    let tip = Strut {
                        a: neck,
                        b: at.extend(z - p.tip_depth_mm),
                        radius: p.tip_diameter_mm,
                        lands: true,
                    };
                    (neck.z < from.z - dist.max(1e-3)
                        && self.tight(from, neck, r)
                        && !tip.collides(self.bvh))
                    .then_some((head, [shaft, tip]))
                })
            })
        })
    }

    /// Greedy highest-first merging (spec 4.3). Returns ids that could not be routed.
    fn trees(&mut self, heads: &[(u32, Vec3)], merge: bool) -> Vec<u32> {
        struct Node {
            p: Vec3,
            r: f32,
            ids: Vec<u32>,
            live: bool,
        }
        let r0 = self.radius();
        let mut nodes: Vec<Node> = heads
            .iter()
            .map(|&(id, p)| Node {
                p,
                r: r0,
                ids: vec![id],
                live: true,
            })
            .collect();
        // Queue ordered by height; ties go to the lower node index.
        let order = |n: &Node, i: usize| (std::cmp::Reverse((n.p.z * 1000.0) as i64), i);
        let mut queue: BTreeSet<_> = nodes.iter().enumerate().map(|(i, n)| order(n, i)).collect();
        let mut failed = Vec::new();
        while let Some((_, i)) = queue.pop_first() {
            if !nodes[i].live {
                continue;
            }
            nodes[i].live = false;
            let a = nodes[i].p;
            let mut options: Vec<(f32, usize, Vec3)> = Vec::new();
            if merge {
                for (j, n) in nodes.iter().enumerate() {
                    let d = a.truncate().distance(n.p.truncate());
                    if !n.live || d > self.p.merge_distance_mm {
                        continue;
                    }
                    // 45 degrees at most: drop at least half the horizontal gap.
                    let z = (a.z - d / 2.0).min(n.p.z - d / 2.0) - 0.01;
                    let m = ((a.truncate() + n.p.truncate()) / 2.0).extend(z);
                    let cost = a.distance(m) + n.p.distance(m) + (z - self.base());
                    let apart = (a.z - self.base()) + (n.p.z - self.base());
                    if z > self.base() + self.p.foot_height_mm && cost < apart {
                        options.push((cost - apart, j, m));
                    }
                }
                options.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            }
            let wide = |j: usize| {
                (nodes[i].r.powi(2) + nodes[j].r.powi(2))
                    .sqrt()
                    .min(2.0 * r0)
            };
            let base = self.base();
            let pick = options
                .par_iter()
                .with_min_len(4)
                .find_first(|&&(_, j, m)| {
                    self.clear(a, m, nodes[i].r)
                        && self.clear(nodes[j].p, m, nodes[j].r)
                        && self.clear(m, Vec3::new(m.x, m.y, base), wide(j))
                });
            if let Some(&(_, j, m)) = pick {
                let r = wide(j);
                self.push(a, m, nodes[i].r);
                self.push(nodes[j].p, m, nodes[j].r);
                self.joints.push((m, r));
                nodes[j].live = false;
                let mut ids = nodes[i].ids.clone();
                ids.extend_from_slice(&nodes[j].ids);
                nodes.push(Node {
                    p: m,
                    r,
                    ids,
                    live: true,
                });
                queue.insert(order(nodes.last().expect("pushed"), nodes.len() - 1));
            } else if !self.drop_to_plate(a, nodes[i].r) {
                failed.extend_from_slice(&nodes[i].ids);
            }
        }
        failed
    }

    /// Crossed 45-degree braces between nearby vertical shafts.
    fn brace(&mut self) {
        if self.p.cross == Cross::Off {
            return;
        }
        let base = self.base();
        let shafts: Vec<Strut> = self
            .struts
            .iter()
            .filter(|s| (s.b.z - base).abs() < 1e-3 && s.a.truncate() == s.b.truncate())
            .copied()
            .collect();
        let at: Vec<Vec2> = shafts.iter().map(|s| s.a.truncate()).collect();
        let near = |i: usize| {
            let mut v: Vec<(f32, usize)> = (0..at.len())
                .filter(|&j| j != i)
                .map(|j| (at[i].distance(at[j]), j))
                .filter(|&(d, _)| d <= self.p.merge_distance_mm && d > 0.1)
                .collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            v
        };
        let mut links = BTreeSet::new();
        let mut link = |i: usize, j: usize| links.insert((i.min(j), i.max(j)));
        match self.p.cross {
            Cross::Min2 => {
                for i in 0..at.len() {
                    for (_, j) in near(i).into_iter().take(2) {
                        link(i, j);
                    }
                }
            }
            Cross::Mst => {
                // Kruskal over links shorter than the merge distance.
                let mut all: Vec<(f32, usize, usize)> = (0..at.len())
                    .flat_map(|i| {
                        near(i)
                            .into_iter()
                            .filter(move |&(_, j)| j > i)
                            .map(move |(d, j)| (d, i, j))
                    })
                    .collect();
                all.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
                let mut set: Vec<usize> = (0..at.len()).collect();
                for (_, i, j) in all {
                    let (a, b) = (find(&mut set, i), find(&mut set, j));
                    if a != b {
                        set[a] = b;
                        link(i, j);
                    }
                }
            }
            Cross::Border => {
                let h = hull(at.clone());
                for k in 0..h.len() {
                    let find_at = |p: Vec2| at.iter().position(|q| *q == p);
                    if let (Some(i), Some(j)) = (find_at(h[k]), find_at(h[(k + 1) % h.len()])) {
                        link(i, j);
                    }
                }
            }
            Cross::Off => {}
        }
        for (i, j) in links {
            let d = at[i].distance(at[j]);
            let top = shafts[i].a.z.min(shafts[j].a.z);
            let mut z = base + 3.0;
            let mut flip = false;
            while z + d <= top {
                let (lo, hi) = if flip { (j, i) } else { (i, j) };
                let (a, b) = (at[lo].extend(z), at[hi].extend(z + d));
                let r = self.radius() * 0.7;
                if self.clear(a, b, r) {
                    self.push(a, b, r);
                }
                flip = !flip;
                z += self.p.merge_distance_mm.max(d);
            }
        }
    }

    /// Tango "smart support": crossed diamonds (spec 3.2). Columns cut off from
    /// the plate stand on the part if `land`. Returns unserved heads.
    fn lattice(&mut self, heads: &[(u32, Vec3)], land: bool) -> Vec<(u32, Vec3)> {
        let p = self.p;
        let half = p.diamond_width_mm / 2.0;
        let rise = half * p.diamond_angle_deg.to_radians().tan();
        let (base, r) = (self.base(), self.radius());
        // Tango `rotateAngle`: the grid may be turned around the Z axis.
        let (sin, cos) = p.lattice_rotate_deg.to_radians().sin_cos();
        let pos = |n: [i32; 3]| {
            let (x, y) = (n[0] as f32 * half, n[1] as f32 * half);
            Vec3::new(
                x * cos - y * sin,
                x * sin + y * cos,
                base + n[2] as f32 * rise,
            )
        };
        // Tips to nodes: highest reachable node, branch at most 45 degrees from vertical.
        let mut tips: Vec<(u32, Vec3, [i32; 3])> = Vec::new();
        let mut rest = Vec::new();
        let mut load: BTreeMap<[i32; 3], u32> = BTreeMap::new();
        for &(id, h) in heads {
            // Undo the grid turn to find the nearest node indices.
            let (gx, gy) = (h.x * cos + h.y * sin, -h.x * sin + h.y * cos);
            let (ci, cj) = ((gx / half).round() as i32, (gy / half).round() as i32);
            let reach = (self.p.branch_max_mm / half).ceil() as i32;
            let top = ((h.z - base) / rise).floor() as i32;
            let mut options = Vec::new();
            for i in ci - reach..=ci + reach {
                for j in cj - reach..=cj + reach {
                    for k in (1..=top).rev() {
                        if (i + j + k).rem_euclid(2) != 0 {
                            continue;
                        }
                        let q = pos([i, j, k]);
                        let dz = h.z - q.z;
                        let flat = h.truncate().distance(q.truncate());
                        if h.distance(q) <= p.branch_max_mm && flat <= dz + 1e-3 {
                            options.push((h.distance(q), [i, j, k]));
                        }
                    }
                }
            }
            options.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            // Six tips per node look and break off best; dense contacts share
            // more before any of them has to fall back to a bar. Tango
            // `shortSupLength`: stubby branches are avoided when a longer one fits.
            let pick = [6, 16].into_iter().find_map(|limit| {
                let fits = |o: &(f32, [i32; 3])| {
                    load.get(&o.1).copied().unwrap_or(0) < limit && self.tight(h, pos(o.1), r)
                };
                options
                    .iter()
                    .find(|o| o.0 >= p.branch_min_mm && fits(o))
                    .or_else(|| options.iter().find(|o| fits(o)))
                    .copied()
            });
            match pick {
                Some((_, n)) => {
                    *load.entry(n).or_default() += 1;
                    tips.push((id, h, n));
                }
                None => rest.push((id, h)),
            }
        }
        if tips.is_empty() {
            return rest;
        }
        // Occupied cells (side `diamond_width`) and their top level.
        let mut cells: BTreeMap<(i32, i32), i32> = BTreeMap::new();
        for (_, _, n) in &tips {
            let c = (n[0].div_euclid(2), n[1].div_euclid(2));
            let t = cells.entry(c).or_insert(0);
            *t = (*t).max(n[2] + n[2] % 2);
        }
        // Widening: one more ring for every `ratio` diamonds below the top.
        let step = 2 * p.height_width_ratio as i32;
        let mut ring = cells.clone();
        for _ in 0..p.max_extend {
            let mut next = BTreeMap::new();
            for (&(x, y), &t) in &ring {
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let c = (x + dx, y + dy);
                    if t > step && !cells.contains_key(&c) {
                        let e = next.entry(c).or_insert(0);
                        *e = (t - step).max(*e);
                    }
                }
            }
            cells.extend(next.iter().map(|(k, v)| (*k, *v)));
            ring = next;
        }
        // Taper (Tango cluster `bottomWidth`/`topWidth`): members thicken
        // towards the foot of the lattice and stay nominal at the top.
        let span = (cells.values().max().copied().unwrap_or(1).max(1) as f32 * rise).max(1e-3);
        let member =
            |z: f32| r * (1.0 + p.lattice_taper * (1.0 - ((z - base) / span).clamp(0.0, 1.0)));
        let mut edges: BTreeSet<([i32; 3], [i32; 3])> = BTreeSet::new();
        for (&(cx, cy), &top) in &cells {
            let (i0, j0) = (2 * cx, 2 * cy);
            for k in 0..top {
                // Diagonals on the four faces of the cell.
                for u in 0..2 {
                    let faces = [
                        ([i0 + u, j0], [1, 0]),
                        ([i0 + u, j0 + 2], [1, 0]),
                        ([i0, j0 + u], [0, 1]),
                        ([i0 + 2, j0 + u], [0, 1]),
                    ];
                    for ([i, j], [di, dj]) in faces {
                        let lo_here = (i + j + k).rem_euclid(2) == 0;
                        let a = [i, j, k + i32::from(!lo_here)];
                        let b = [i + di, j + dj, k + i32::from(lo_here)];
                        edges.insert((a, b));
                    }
                }
            }
            // Columns at the corners.
            for (i, j) in [(i0, j0), (i0 + 2, j0), (i0, j0 + 2), (i0 + 2, j0 + 2)] {
                for k in ((i + j).rem_euclid(2)..=top - 2).step_by(2) {
                    edges.insert(([i, j, k], [i, j, k + 2]));
                }
            }
        }
        edges = (edges.into_par_iter())
            .filter(|&(a, b)| {
                let (pa, pb) = (pos(a), pos(b));
                // Structure is decided at the nominal radius so the taper
                // thickens members without pruning the lower lattice away.
                self.clear(pa, pb, r)
            })
            .collect();
        // Tango `locateOnNeightbor`: a column cut off from the plate may still
        // stand, straight down on the raft or, when allowed, on the part.
        let bvh = self.bvh;
        let drop = |n: [i32; 3]| {
            let top = pos(n);
            let land = land.then(|| {
                (bvh.vertical_hits(top.x, top.y).into_iter())
                    .filter(|(z, up)| up.z > 0.0 && *z > base && *z < top.z)
                    .map(|(z, _)| z)
                    .max_by(f32::total_cmp)
            });
            let z = land.flatten().unwrap_or(base);
            let s = Strut {
                a: top,
                b: Vec3::new(top.x, top.y, z),
                radius: member((top.z + z) * 0.5),
                lands: z > base,
            };
            (!s.collides(bvh)).then_some(s)
        };
        let needed: Vec<[i32; 3]> = tips.iter().map(|t| t.2).collect();
        // Simplify: drop interior members low down, but never disconnect a tip.
        if p.simplify_level >= 2 {
            let top = cells.values().copied().max().unwrap_or(0);
            let inner_col = |i: i32, j: i32| {
                i % 2 == 0
                    && j % 2 == 0
                    && [(0, 0), (-1, 0), (0, -1), (-1, -1)]
                        .iter()
                        .all(|(dx, dy)| cells.contains_key(&(i / 2 + dx, j / 2 + dy)))
            };
            let interior = |i: i32, j: i32| {
                let (x, y) = (i.div_euclid(2), j.div_euclid(2));
                [(-1, 0), (1, 0), (0, -1), (0, 1)]
                    .iter()
                    .all(|(dx, dy)| cells.contains_key(&(x + dx, y + dy)))
            };
            let mut thin = edges.clone();
            thin.retain(|&(a, b)| {
                let column = a[0] == b[0] && a[1] == b[1];
                if !column {
                    !(b[2].max(a[2]) <= top / 2 && interior(a[0].min(b[0]), a[1].min(b[1])))
                } else {
                    !(p.simplify_level >= 3
                        && b[2] <= top * 2 / 3
                        && inner_col(a[0], a[1])
                        && (a[0] / 2 + a[1] / 2) % 2 != 0)
                }
            });
            let (ok, _) = grounded(&thin, drop);
            if needed.iter().all(|n| ok.contains(n)) {
                edges = thin;
            }
        }
        let (ok, drops) = grounded(&edges, drop);
        // Keep only what carries a tip: walk from tips downwards.
        let mut down: BTreeMap<[i32; 3], Vec<[i32; 3]>> = BTreeMap::new();
        for &(a, b) in &edges {
            let (lo, hi) = if a[2] < b[2] { (a, b) } else { (b, a) };
            down.entry(hi).or_default().push(lo);
        }
        let mut used: BTreeSet<[i32; 3]> = BTreeSet::new();
        let mut stack: Vec<[i32; 3]> = needed.iter().filter(|n| ok.contains(*n)).copied().collect();
        while let Some(n) = stack.pop() {
            if used.insert(n) {
                stack.extend(
                    down.get(&n)
                        .into_iter()
                        .flatten()
                        .filter(|l| ok.contains(*l)),
                );
            }
        }
        for &(a, b) in &edges {
            if used.contains(&a) && used.contains(&b) {
                let (pa, pb) = (pos(a), pos(b));
                self.push(pa, pb, member((pa.z + pb.z) * 0.5));
            }
        }
        for n in &used {
            let q = pos(*n);
            self.joints.push((q, member(q.z)));
            if n[2] == 0 {
                self.foot(q);
            }
        }
        // Columns cut off from the plate stand on their drop.
        for s in drops
            .iter()
            .filter(|(n, _)| used.contains(*n))
            .map(|(_, s)| *s)
        {
            if !s.lands {
                self.foot(s.b);
            }
            self.struts.push(s);
        }
        for (id, h, n) in tips {
            if used.contains(&n) {
                self.push(h, pos(n), r);
            } else {
                rest.push((id, h));
            }
        }
        rest
    }
}

fn find(set: &mut [usize], mut i: usize) -> usize {
    while set[i] != i {
        set[i] = set[set[i]];
        i = set[i];
    }
    i
}

/// Lattice nodes with a path down that only ever goes down: to the plate
/// (level 0), or to the foot of a column that `drop` stands on the raft or the
/// part. A path that rises first leaves a member hanging until the layers above
/// it. Also returns the drops that ground something.
fn grounded(
    edges: &BTreeSet<([i32; 3], [i32; 3])>,
    drop: impl Fn([i32; 3]) -> Option<Strut>,
) -> (BTreeSet<[i32; 3]>, BTreeMap<[i32; 3], Strut>) {
    let mut up: BTreeMap<[i32; 3], Vec<[i32; 3]>> = BTreeMap::new();
    let mut lowest: BTreeMap<(i32, i32), [i32; 3]> = BTreeMap::new();
    for &(a, b) in edges {
        let (lo, hi) = if a[2] < b[2] { (a, b) } else { (b, a) };
        up.entry(lo).or_default().push(hi);
        let e = lowest.entry((lo[0], lo[1])).or_insert(lo);
        if lo[2] < e[2] {
            *e = lo;
        }
    }
    let climb = |seen: &mut BTreeSet<[i32; 3]>, mut stack: Vec<[i32; 3]>| {
        while let Some(n) = stack.pop() {
            if seen.insert(n) {
                stack.extend(up.get(&n).into_iter().flatten());
            }
        }
    };
    let mut seen = BTreeSet::new();
    climb(
        &mut seen,
        up.keys().filter(|n| n[2] == 0).copied().collect(),
    );
    // Only columns the plate does not already carry get a drop of their own.
    let drops: BTreeMap<[i32; 3], Strut> = (lowest.into_values())
        .filter(|n| !seen.contains(n))
        .filter_map(|n| Some((n, drop(n)?)))
        .collect();
    climb(&mut seen, drops.keys().copied().collect());
    (seen, drops)
}

/// Whether any head fits at a surface point and leaves room for a shaft.
pub(super) fn has_room(bvh: &Bvh, p: &SupportParams, pos: Vec3, normal: Vec3) -> bool {
    let a = Anchor {
        id: 0,
        pos,
        normal,
        kind: Kind::Overhang,
        tip_diameter: None,
        locked: false,
    };
    let router = Router::new(bvh, p);
    let room = router.radius() + 0.05;
    (router.heads(&a, &router.all_dirs(&a), room).next()).is_some()
}

/// A contact with the start and end joint of its head.
type Head<'a> = (&'a Anchor, Vec3, Vec3);

/// Builds the support geometry for `anchors` against the part.
pub(super) fn build(bvh: &Bvh, anchors: &[Anchor], p: &SupportParams) -> Supports {
    let mut router = Router::new(bvh, p);
    let mut mesh = Mesh::default();
    let mut lost: Vec<&Anchor> = Vec::new();
    let mut heads = Vec::new();
    let mut cones = Vec::new();
    let sides = p.strut_sides;

    let mut order: Vec<&Anchor> = anchors.iter().collect();
    order.sort_by_key(|a| a.id);
    let fits: Vec<_> = (order.par_iter())
        .map(|a| router.heads(a, &router.usual(a), 0.0).next())
        .collect();
    for (a, fit) in order.into_iter().zip(fits) {
        let Some((start, end)) = fit else {
            lost.push(a);
            continue;
        };
        cones.push((a, start, end));
        heads.push((a.id, end));
    }

    let high = |z: f32| z - p.base_height_mm >= p.cell_height_mm();
    let lattice = match p.mode {
        Mode::Lattice => true,
        // Heads too low for a node come back from `lattice` and become trees.
        Mode::Auto => heads.iter().filter(|h| high(h.1.z)).count() >= 12,
        _ => false,
    };
    let total = heads.len();
    let rest = if lattice {
        router.lattice(&heads, false)
    } else {
        heads
    };
    let mut built = lattice && rest.len() < total;
    let merge = matches!(p.mode, Mode::Auto | Mode::Tree | Mode::Lattice);
    let failed = router.trees(&rest, merge);
    lost.extend(anchors.iter().filter(|a| failed.contains(&a.id)));
    // A head without a shaft would float, so only routed ones are built.
    cones.retain(|(a, ..)| !failed.contains(&a.id));
    cones.extend(router.detours(&mut lost, merge));
    // Last, so that only contacts without any way to the plate mark the part.
    if p.allow_part_landing {
        if lattice {
            let fits: Vec<_> = (lost.iter())
                .filter_map(|&a| Some((a, router.heads(a, &router.usual(a), 0.0).next()?)))
                .collect();
            let heads: Vec<_> = fits.iter().map(|(a, (_, end))| (a.id, *end)).collect();
            let rest = router.lattice(&heads, true);
            built |= rest.len() < heads.len();
            for (a, (start, end)) in fits {
                if !rest.iter().any(|(id, _)| *id == a.id) {
                    cones.push((a, start, end));
                    lost.retain(|l| l.id != a.id);
                }
            }
        }
        let found: Vec<_> = lost.par_iter().map(|a| router.landing(a)).collect();
        let mut found = found.into_iter();
        lost.retain(|&a| {
            let Some(((start, end), struts)) = found.next().flatten() else {
                return true;
            };
            cones.push((a, start, end));
            router.joints.push((struts[0].b, struts[0].radius));
            router.struts.extend(struts);
            false
        });
    }
    for (a, start, end) in cones {
        let tip_r = router.tip_diameter(a) / 2.0;
        let base_r = (p.tip_base_diameter_mm / 2.0).max(tip_r);
        frustum(&mut mesh, start, end, tip_r, base_r, sides);
        if p.ball_diameter_mm > 0.0 {
            router.joints.push((a.pos, p.ball_diameter_mm / 2.0));
        }
        router.joints.push((end, router.radius()));
    }
    if p.mode != Mode::Grid {
        router.brace();
    }

    let unit = uv_sphere(1.0, sides.max(8) as usize, 6);
    for &(c, r) in &router.joints {
        let ball = unit.with_vertices(unit.vertices.iter().map(|v| *v * r + c).collect());
        append(&mut mesh, &ball);
    }
    for s in &router.struts {
        let end_r = if s.lands {
            p.tip_diameter_mm / 2.0
        } else {
            s.radius
        };
        frustum(&mut mesh, s.a, s.b, s.radius, end_r, sides);
    }
    // Tapered lattice members are thicker at the foot, so the foot cone meets
    // them at that width.
    let foot_top = router.radius() * (1.0 + if built { p.lattice_taper } else { 0.0 });
    for f in &router.feet {
        frustum(
            &mut mesh,
            f.extend(p.base_height_mm * 0.5),
            f.extend(p.base_height_mm + p.foot_height_mm),
            p.foot_radius_mm,
            foot_top,
            sides,
        );
    }
    base_plate(
        &mut mesh,
        &router.feet,
        p.base_offset_mm,
        p.base_height_mm,
        p.base_slot_angle_deg,
    );
    lost.sort_by_key(|a| a.id);
    let unrouted = (lost.into_iter())
        .map(|a| Unrouted {
            id: a.id,
            pos: a.pos,
        })
        .collect();
    Supports {
        mesh,
        struts: router.struts,
        lattice: built,
        unrouted,
    }
}
