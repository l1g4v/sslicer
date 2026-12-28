//! Ways round the part to the plate, for contacts that have no short one.
//!
//! The space around the part is cut into small cubes. Going up from the plate,
//! each cube learns its cheapest step down, so a single sweep tells for every
//! contact whether there is a way and which one.

use glam::Vec3;
use rayon::prelude::*;

use super::geom::Bvh;

/// Cube size, mm. Half of it finds hardly any more ways.
const CELL: f32 = 0.5;
/// Cubes are sorted into free and blocked in groups of this many a side.
const BLOCK: usize = 8;

const BLOCKED: u8 = 0;
/// Room for a shaft, but not for the full clearance.
const NARROW: u8 = 1;
const OPEN: u8 = 2;

/// Sideways moves of a step down. Straight down comes last, so of two equal ways
/// the one that ends in the longest upright shaft wins.
const STEPS: [(i32, i32); 9] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
    (0, 0),
];

pub(super) struct Ways {
    origin: Vec3,
    cell: f32,
    n: [usize; 3],
    /// Per cube: 0 without a way, else 1 + the index in [`STEPS`].
    step: Vec<u8>,
    /// Length of the way in cubes; narrow ones count four times.
    cost: Vec<f32>,
    narrow: Vec<bool>,
}

impl Ways {
    /// Ways for shafts of radius `r` from anywhere below `top` to the height `base`.
    pub fn new(bvh: &Bvh, base: f32, top: f32, r: f32, clearance: f32) -> Option<Ways> {
        let bb = bvh.bounds()?;
        let margin = r + clearance.max(0.05) + 2.0 * CELL;
        let min = (bb.min - Vec3::splat(margin)).with_z(base);
        let size = (bb.max + Vec3::splat(margin)).with_z(top.max(base)) - min;
        // ponytail: larger cubes for parts over 5 litres keep this below 300 MB;
        // store only the cubes near the part if their narrow gaps matter.
        let cell = CELL.max((size.element_product() / 4e7).cbrt());
        let n = [0, 1, 2].map(|i| (size[i] / cell).ceil() as usize + 1);
        let row = n[0] * n[1];

        // Enough room at two neighbours to fit the shaft between them as well.
        let half_step = cell * 3f32.sqrt() / 2.0;
        let room = [0.05, clearance.max(0.05)].map(|c| (r + c).hypot(half_step));
        let mut step = vec![BLOCKED; row * n[2]];
        step.par_chunks_mut(row * BLOCK)
            .enumerate()
            .for_each(|(i, cubes)| {
                let mut slab = Slab {
                    bvh,
                    origin: min + Vec3::Z * (i * BLOCK) as f32 * cell,
                    cell,
                    n: [n[0], n[1], cubes.len() / row],
                    room,
                    cubes,
                };
                for y in (0..n[1]).step_by(BLOCK) {
                    for x in (0..n[0]).step_by(BLOCK) {
                        slab.fill([x, y, 0], BLOCK);
                    }
                }
            });
        let narrow: Vec<bool> = step.par_iter().map(|&s| s == NARROW).collect();

        let mut cost = vec![f32::INFINITY; row * n[2]];
        for z in 0..n[2] {
            let (below, here) = cost.split_at_mut(z * row);
            let below = &below[z.saturating_sub(1) * row..];
            // Diagonal steps are steeper than 45 degrees. One in three keeps the
            // whole way near 45 in every direction.
            let steps = STEPS
                .iter()
                .enumerate()
                .filter(|(i, _)| z % 3 == 0 || !(4..8).contains(i));
            (here[..row].par_iter_mut())
                .zip(&mut step[z * row..][..row])
                .enumerate()
                .for_each(|(i, (cost, step))| {
                    let state = std::mem::replace(step, 0);
                    let (x, y) = (i % n[0], i / n[0]);
                    if state == BLOCKED {
                        return;
                    }
                    if z == 0 {
                        let at = min + Vec3::new(x as f32, y as f32, 0.0) * cell;
                        if bb.min.z > base || !bvh.inside(at) {
                            (*cost, *step) = (0.0, STEPS.len() as u8);
                        }
                        return;
                    }
                    let weight = if state == NARROW { 4.0 } else { 1.0 };
                    for (s, &(dx, dy)) in steps.clone() {
                        let (x, y) = (x as i32 + dx, y as i32 + dy);
                        if x < 0 || y < 0 || x >= n[0] as i32 || y >= n[1] as i32 {
                            continue;
                        }
                        let len = ((1 + dx * dx + dy * dy) as f32).sqrt() * weight;
                        let new = below[y as usize * n[0] + x as usize] + len;
                        // The margin keeps rounding from overruling the order.
                        if new < *cost - 1e-2 {
                            (*cost, *step) = (new, 1 + s as u8);
                        }
                    }
                });
        }
        Some(Ways {
            origin: min,
            cell,
            n,
            step,
            cost,
            narrow,
        })
    }

    fn index(&self, c: [usize; 3]) -> usize {
        (c[2] * self.n[1] + c[1]) * self.n[0] + c[0]
    }

    fn pos(&self, c: [usize; 3]) -> Vec3 {
        self.origin + Vec3::from_array(c.map(|v| v as f32)) * self.cell
    }

    /// Cheapest way from `from` whose first piece `fits`: points down to the
    /// plate, each with whether it is narrow there.
    pub fn from(&self, from: Vec3, fits: impl Fn(Vec3, Vec3) -> bool) -> Option<Vec<(Vec3, bool)>> {
        let at = (from - self.origin) / self.cell;
        let reach = (3.0 / self.cell) as i32;
        let around = |i: usize| {
            let c = at[i].round() as i32;
            (c - reach).max(0) as usize..((c + reach + 1).max(0) as usize).min(self.n[i])
        };
        let mut starts = Vec::new();
        for z in around(2) {
            for y in around(1) {
                for x in around(0) {
                    let c = [x, y, z];
                    let (i, q) = (self.index(c), self.pos(c));
                    // At most 45 degrees, like every other branch.
                    let flat = q.truncate().distance(from.truncate());
                    if self.step[i] > 0 && q.z < from.z && flat <= from.z - q.z {
                        starts.push((self.cost[i] + q.distance(from) / self.cell, c));
                    }
                }
            }
        }
        starts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let (_, mut c) = starts.into_iter().find(|&(_, c)| fits(from, self.pos(c)))?;
        let mut way = vec![(from, true)];
        loop {
            let i = self.index(c);
            way.push((self.pos(c), self.narrow[i]));
            if c[2] == 0 {
                return Some(way);
            }
            let (dx, dy) = STEPS[self.step[i] as usize - 1];
            c = [
                (c[0] as i32 + dx) as usize,
                (c[1] as i32 + dy) as usize,
                c[2] - 1,
            ];
        }
    }
}

/// Up to [`BLOCK`] layers of cubes.
struct Slab<'a> {
    bvh: &'a Bvh,
    origin: Vec3,
    cell: f32,
    n: [usize; 3],
    /// Distance from the part that makes a cube narrow, and open.
    room: [f32; 2],
    cubes: &'a mut [u8],
}

impl Slab<'_> {
    /// Sorts a group of `size` cubes a side, halving it only near the part.
    fn fill(&mut self, at: [usize; 3], size: usize) {
        if (0..3).any(|i| at[i] >= self.n[i]) {
            return;
        }
        let half = (size - 1) as f32 / 2.0;
        let mid = Vec3::from_array(at.map(|v| v as f32 + half)) * self.cell + self.origin;
        let far = half * self.cell * 3f32.sqrt();
        let state = if !self.bvh.near(mid, self.room[1] + far) {
            OPEN
        } else if size > 1 {
            let h = size / 2;
            for i in 0..8 {
                let to = [
                    at[0] + (i & 1) * h,
                    at[1] + (i >> 1 & 1) * h,
                    at[2] + (i >> 2) * h,
                ];
                self.fill(to, h);
            }
            return;
        } else if !self.bvh.near(mid, self.room[0]) {
            NARROW
        } else {
            return;
        };
        let end = [0, 1, 2].map(|i| (at[i] + size).min(self.n[i]));
        for z in at[2]..end[2] {
            for y in at[1]..end[1] {
                let row = (z * self.n[1] + y) * self.n[0];
                self.cubes[row + at[0]..row + end[0]].fill(state);
            }
        }
    }
}
