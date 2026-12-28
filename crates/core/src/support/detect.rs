//! Slice-driven detection: raster layers, connected components, islands,
//! local minima and down-facing surface samples.

use std::collections::HashMap;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use super::Near;
use super::geom::{Bvh, normal};
use crate::mesh::Mesh;
use crate::slice::{
    SliceGrid,
    geometry::{Segment, Sweep},
};

/// Raster over the XY extent of the meshes.
pub struct Raster {
    grid: SliceGrid,
    centre: Vec2,
    pub lh: f32,
}

/// One 8-connected region of a layer.
#[derive(Clone, Default)]
pub struct Comp {
    /// Number of cells.
    pub count: usize,
    /// Indices of the previous layer's components it overlaps, ascending.
    pub below: Vec<u32>,
}

/// Filled cells `start..end` within one row.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    start: u32,
    end: u32,
    /// Index into [`LayerComps::comps`].
    comp: u32,
}

/// One layer, kept as spans: parts have far fewer edges than cells.
pub struct LayerComps {
    pub k: u32,
    /// In scan order.
    spans: Vec<Span>,
    pub comps: Vec<Comp>,
}

impl LayerComps {
    /// Cells of component `i` in scan order.
    pub fn cells(&self, i: usize) -> impl Iterator<Item = u32> + '_ {
        (self.spans.iter())
            .filter(move |s| s.comp as usize == i)
            .flat_map(|s| s.start..s.end)
    }

    /// Fills in `below` from the layer underneath.
    fn link(&mut self, under: &[Span]) {
        let mut first = 0;
        for s in &self.spans {
            while first < under.len() && under[first].end <= s.start {
                first += 1;
            }
            let below = &mut self.comps[s.comp as usize].below;
            for u in under[first..].iter().take_while(|u| u.start < s.end) {
                if below.last() != Some(&u.comp) {
                    below.push(u.comp);
                }
            }
        }
        for c in &mut self.comps {
            c.below.sort_unstable();
            c.below.dedup();
        }
    }
}

impl Raster {
    pub fn new(meshes: &[Mesh], cell: f32, lh: f32) -> Option<Raster> {
        let b = meshes
            .iter()
            .filter_map(Mesh::bounds)
            .reduce(|a, b| a.merge(b))?;
        let centre = b.center().truncate();
        // ponytail: cell count capped at 4096 per side; tile the raster if parts outgrow 200 mm.
        let cell = cell.max(b.size().x.max(b.size().y) / 4000.0);
        let width = (b.size().x / cell).ceil() as u32 + 4;
        let height = (b.size().y / cell).ceil() as u32 + 4;
        let grid = SliceGrid {
            width,
            height,
            pitch_x: cell,
            pitch_y: cell,
            mirror_x: false,
            mirror_y: false,
        };
        Some(Raster { grid, centre, lh })
    }

    pub fn cell(&self) -> f32 {
        self.grid.pitch_x
    }

    pub fn cell_area(&self) -> f32 {
        self.cell() * self.cell()
    }

    /// World XY of a cell centre.
    pub fn pos(&self, c: u32) -> Vec2 {
        self.centre
            + Vec2::new(
                self.grid.col_center_x(c % self.grid.width),
                self.grid.row_center_y(c / self.grid.width),
            )
    }

    /// Cell containing `p`, clamped to the raster.
    pub fn at(&self, p: Vec2) -> u32 {
        let p = p - self.centre;
        let col = self
            .grid
            .world_x_to_col(p.x)
            .round()
            .clamp(0.0, (self.grid.width - 1) as f32) as u32;
        let row = self
            .grid
            .world_y_to_row(p.y)
            .round()
            .clamp(0.0, (self.grid.height - 1) as f32) as u32;
        row * self.grid.width + col
    }

    /// Component of the first filled cell within `radius` cells (square) of `c`.
    pub fn near(&self, layer: &LayerComps, c: u32, radius: u32) -> Option<usize> {
        let (w, h) = (self.grid.width, self.grid.height);
        let (x, y) = (c % w, c / w);
        let (left, right) = (x.saturating_sub(radius), (x + radius).min(w - 1));
        (y.saturating_sub(radius)..=(y + radius).min(h - 1)).find_map(|row| {
            let i = layer.spans.partition_point(|s| s.end <= row * w + left);
            let s = layer.spans.get(i)?;
            (s.start <= row * w + right).then_some(s.comp as usize)
        })
    }

    /// Streams the layers from Z=0 upwards with their connected components.
    pub fn for_each_layer(&self, meshes: &[Mesh], f: impl FnMut(&LayerComps)) {
        self.walk(meshes, false, f);
    }

    /// The same for the empty space. Component 0 is always the outside: the
    /// raster has an empty margin.
    pub fn for_each_gap(&self, meshes: &[Mesh], f: impl FnMut(&LayerComps)) {
        self.walk(meshes, true, f);
    }

    fn walk(&self, meshes: &[Mesh], empty: bool, mut f: impl FnMut(&LayerComps)) {
        let mut sweep = Sweep::new(meshes, self.centre.extend(0.0));
        let top = meshes
            .iter()
            .filter_map(Mesh::bounds)
            .map(|b| b.max.z)
            .fold(0.0f32, f32::max);
        let count = (top / self.lh).ceil().max(0.0) as u32;
        let z_of = |k: u32| (k as f32 + 0.5) * self.lh;

        const BLOCK: u32 = 16;
        let blocks: Vec<u32> = (0..count).step_by(BLOCK as usize).collect();
        let mut prev: Vec<Span> = Vec::new();
        for group in blocks.chunks(2 * rayon::current_num_threads().max(4)) {
            let near: Vec<Vec<u32>> = group
                .iter()
                .map(|&k| sweep.between(z_of(k), z_of((k + BLOCK).min(count) - 1)))
                .collect();
            let mut layers: Vec<LayerComps> = group
                .par_iter()
                .zip(near)
                .flat_map_iter(|(&k, near)| {
                    let mut layers: Vec<LayerComps> = Vec::with_capacity(BLOCK as usize);
                    for k in k..(k + BLOCK).min(count) {
                        let mut spans = self.fill(sweep.segments(&near, z_of(k)));
                        if empty {
                            spans = self.gaps(&spans);
                        }
                        let mut layer = self.label(k, spans, !empty);
                        if let Some(under) = layers.last() {
                            layer.link(&under.spans);
                        }
                        layers.push(layer);
                    }
                    layers
                })
                .collect();
            for i in 0..layers.len() {
                // The other layers of a block are linked already.
                if (i as u32).is_multiple_of(BLOCK) {
                    let under = if i == 0 {
                        std::mem::take(&mut prev)
                    } else {
                        std::mem::take(&mut layers[i - 1].spans)
                    };
                    layers[i].link(&under);
                }
                f(&layers[i]);
            }
            prev = layers.pop().map(|l| l.spans).unwrap_or_default();
        }
    }

    /// Cells at least half covered, as `start..end` in scan order. The same
    /// cells as [`crate::slice::cpu::rasterize_layer`] without anti-aliasing.
    fn fill(&self, segments: impl Iterator<Item = Segment>) -> Vec<(u32, u32)> {
        let grid = &self.grid;
        let mut hits: Vec<(u32, f32, i32)> = Vec::new();
        for seg in segments {
            let (a, b) = (grid.world_y_to_row(seg.y0), grid.world_y_to_row(seg.y1));
            // One spare row on each side absorbs rounding; crosses_y decides.
            let first = (a.min(b) - 1.0).floor().max(0.0) as u32;
            let last = (a.max(b) + 2.0).ceil().clamp(0.0, grid.height as f32) as u32;
            for row in first..last {
                let y = grid.row_center_y(row) + grid.pitch_y * 0.5 - 0.5 * grid.pitch_y;
                if seg.crosses_y(y) {
                    let turn = if seg.upward() { 1 } else { -1 };
                    hits.push((row, grid.world_x_to_col(seg.cross_x(y)), turn));
                }
            }
        }
        // Group by row; `ends[row]` is where the next hit of that row goes.
        let mut ends = vec![0u32; grid.height as usize + 1];
        hits.iter().for_each(|h| ends[h.0 as usize + 1] += 1);
        (1..ends.len()).for_each(|i| ends[i] += ends[i - 1]);
        let mut sorted = vec![(0.0f32, 0i32); hits.len()];
        for (row, col, turn) in hits {
            let at = &mut ends[row as usize];
            sorted[*at as usize] = (col, turn);
            *at += 1;
        }

        let right = grid.width as f32 - 0.5;
        let mut out: Vec<(u32, u32)> = Vec::new();
        let mut done = 0;
        for (row, &end) in (0..grid.height).zip(&ends) {
            let line = &mut sorted[done..end as usize];
            done = end as usize;
            line.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let row = row * grid.width;
            let from = out.len();
            let mut add = |start: u32, end: u32| match out[from..].last_mut() {
                Some(s) if s.1 == row + start => s.1 = row + end,
                _ if start < end => out.push((row + start, row + end)),
                _ => {}
            };
            // A cell on an edge may be covered from several intervals.
            let mut edge = (u32::MAX, 0.0f32);
            let mut winding = 0;
            for (i, &(col, turn)) in line.iter().enumerate() {
                winding += turn;
                let a = col.max(-0.5);
                let b = line.get(i + 1).map_or(right, |h| h.0.min(right));
                if winding == 0 || b <= a {
                    continue;
                }
                let first = ((a - 0.5).floor() + 1.0).max(0.0) as u32;
                let last = ((b + 0.5).ceil() - 1.0).clamp(0.0, right) as u32;
                let part = |c: u32| {
                    let c = c as f32;
                    (b.min(c + 0.5) - a.max(c - 0.5)).max(0.0)
                };
                if edge.0 != first {
                    if edge.1 >= 0.5 {
                        add(edge.0, edge.0 + 1);
                    }
                    edge = (first, 0.0);
                }
                edge.1 += part(first);
                if last > first {
                    if edge.1 >= 0.5 {
                        add(first, first + 1);
                    }
                    add(first + 1, last);
                    edge = (last, part(last));
                }
            }
            if edge.1 >= 0.5 {
                add(edge.0, edge.0 + 1);
            }
        }
        out
    }

    /// The cells between `spans`.
    fn gaps(&self, spans: &[(u32, u32)]) -> Vec<(u32, u32)> {
        let w = self.grid.width;
        let (mut out, mut i) = (Vec::new(), 0);
        for row in 0..self.grid.height {
            let (mut from, end) = (row * w, (row + 1) * w);
            while i < spans.len() && spans[i].0 < end {
                if spans[i].0 > from {
                    out.push((from, spans[i].0));
                }
                from = spans[i].1;
                i += 1;
            }
            if from < end {
                out.push((from, end));
            }
        }
        out
    }

    /// Connected components, numbered in scan order; `below` is left empty.
    /// Solid joins over corners (`diagonal`), so gaps must not.
    fn label(&self, k: u32, runs: Vec<(u32, u32)>, diagonal: bool) -> LayerComps {
        let reach = u32::from(diagonal);
        fn root(set: &mut [u32], mut i: u32) -> u32 {
            while set[i as usize] != i {
                set[i as usize] = set[set[i as usize] as usize];
                i = set[i as usize];
            }
            i
        }
        let width = self.grid.width;
        // Runs are joined when they touch one in the row above.
        let mut set: Vec<u32> = (0..runs.len() as u32).collect();
        let (mut above, mut row_start, mut row) = (0, 0, 0);
        for (id, &(start, end)) in runs.iter().enumerate() {
            if start / width != row {
                // After an empty row nothing above can touch.
                above = if start / width == row + 1 {
                    row_start
                } else {
                    id
                };
                (row_start, row) = (id, start / width);
            }
            while above < row_start && runs[above].1 + width + reach <= start {
                above += 1;
            }
            let mut a = above;
            while a < row_start && runs[a].0 + width < end + reach {
                let (p, q) = (root(&mut set, a as u32), root(&mut set, id as u32));
                // The lowest index wins, which keeps scan order.
                set[p.max(q) as usize] = p.min(q);
                a += 1;
            }
        }
        let mut comps: Vec<Comp> = Vec::new();
        let mut spans: Vec<Span> = Vec::with_capacity(runs.len());
        for (i, &(start, end)) in runs.iter().enumerate() {
            let r = root(&mut set, i as u32) as usize;
            let comp = if r == i {
                comps.push(Comp::default());
                comps.len() as u32 - 1
            } else {
                spans[r].comp
            };
            comps[comp as usize].count += (end - start) as usize;
            spans.push(Span { start, end, comp });
        }
        LayerComps { k, spans, comps }
    }
}

/// A point on a surface that may need support.
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub pos: Vec3,
    /// Outward surface normal.
    pub normal: Vec3,
    /// Minimum spacing to other anchors at this point.
    pub spacing: f32,
    pub border: bool,
}

impl Sample {
    pub fn kind(&self) -> super::Kind {
        if self.border {
            super::Kind::Border
        } else {
            super::Kind::Overhang
        }
    }
}

/// Cosine of 30 degrees: faces closer than this form one smooth surface.
const SMOOTH_COS: f32 = 0.866;

fn key(v: Vec3) -> [i32; 3] {
    [v.x, v.y, v.z].map(|c| (c * 1e4).round() as i32)
}

fn by_zyx(a: &Vec3, b: &Vec3) -> std::cmp::Ordering {
    a.z.total_cmp(&b.z)
        .then(a.y.total_cmp(&b.y))
        .then(a.x.total_cmp(&b.x))
}

/// Down-facing, not on the plate and not buried in another shell.
pub fn exposed(bvh: &Bvh, p: Vec3, n: Vec3) -> bool {
    p.z > 0.1 && !bvh.inside(p + n * 0.02)
}

/// Whether the part itself holds a down-facing point: a wall or a bend within
/// `reach`, which is solid just under the plane of the face. A gap below that is
/// thinner than 0.1 mm counts as solid; resin cures through it.
pub fn held_by_wall(bvh: &Bvh, p: Vec3, n: Vec3, reach: f32) -> bool {
    (1..=5).any(|ring| {
        (0..16).any(|i| {
            let to = Vec2::from_angle(std::f32::consts::TAU * i as f32 / 16.0);
            let to = to * reach * ring as f32 / 5.0;
            let plane = -n.truncate().dot(to) / n.z;
            bvh.inside(p + to.extend(plane - 0.1))
        })
    })
}

/// A lowest point of the surface.
#[derive(Debug, Clone, Copy)]
pub struct Minimum {
    pub pos: Vec3,
    pub normal: Vec3,
    /// A tip, as opposed to a flat face or a long ridge.
    pub point: bool,
}

/// Lowest points: welded vertex patches whose neighbours are all higher.
pub fn local_minima(mesh: &Mesh, bvh: &Bvh) -> Vec<Minimum> {
    // Weld by position; `ids` maps mesh vertices to welded ones.
    let mut welded: HashMap<[i32; 3], u32> = HashMap::with_capacity(mesh.vertices.len());
    let mut ids = vec![u32::MAX; mesh.vertices.len()];
    let mut pos = Vec::new();
    let mut normals: Vec<Vec3> = Vec::new();
    let mut corners: Vec<[usize; 3]> = Vec::with_capacity(mesh.triangles.len());
    for t in mesh.triangles.iter() {
        let v = t.map(|i| mesh.vertices[i as usize]);
        let n = (v[1] - v[0]).cross(v[2] - v[0]);
        let w = t.map(|i| {
            let id = &mut ids[i as usize];
            if *id == u32::MAX {
                let p = mesh.vertices[i as usize];
                *id = *welded.entry(key(p)).or_insert_with(|| {
                    pos.push(p);
                    normals.push(Vec3::ZERO);
                    pos.len() as u32 - 1
                });
            }
            *id as usize
        });
        w.iter().for_each(|&i| normals[i] += n);
        corners.push(w);
    }
    // Neighbours of `i` are `edges[at[i]..at[i + 1]]`.
    let mut at = vec![0usize; pos.len() + 1];
    corners.iter().flatten().for_each(|&i| at[i + 1] += 2);
    (1..at.len()).for_each(|i| at[i] += at[i - 1]);
    let mut edges = vec![0u32; at[pos.len()]];
    let mut fill = at.clone();
    for w in &corners {
        for i in 0..3 {
            for (a, b) in [(w[i], w[(i + 1) % 3]), (w[(i + 1) % 3], w[i])] {
                edges[fill[a]] = b as u32;
                fill[a] += 1;
            }
        }
    }
    let mut seen = vec![false; pos.len()];
    let mut out = Vec::new();
    for s in 0..pos.len() {
        if seen[s] {
            continue;
        }
        seen[s] = true;
        let (mut patch, mut stack, mut min) = (vec![], vec![s], true);
        while let Some(i) = stack.pop() {
            patch.push(i);
            for &j in &edges[at[i]..at[i + 1]] {
                let j = j as usize;
                let dz = pos[j].z - pos[s].z;
                if dz < -1e-4 {
                    min = false;
                } else if dz <= 1e-4 && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        if !min {
            continue;
        }
        let c = patch.iter().map(|&i| pos[i]).sum::<Vec3>() / patch.len() as f32;
        let best = *patch
            .iter()
            .min_by(|&&a, &&b| {
                pos[a]
                    .distance_squared(c)
                    .total_cmp(&pos[b].distance_squared(c))
                    .then(by_zyx(&pos[a], &pos[b]))
            })
            .expect("patch holds s");
        let n = normals[best].normalize_or_zero();
        // A seam between overlapping shells has solid just below and inward.
        let inward = -Vec3::new(n.x, n.y, 0.0).normalize_or_zero() * 0.02 - Vec3::Z * 0.02;
        if n.z < 0.0 && exposed(bvh, pos[best], n) && !bvh.inside(pos[best] + inward) {
            let point = patch.iter().all(|&i| pos[i].distance(pos[best]) < 1.0);
            out.push(Minimum {
                pos: pos[best],
                normal: n,
                point,
            });
        }
    }
    out.sort_by(|a, b| by_zyx(&a.pos, &b.pos));
    out
}

/// Candidate points on faces flatter than the critical angle, borders first,
/// each group ordered by (z, y, x). Spacing is tighter around lowest points.
/// Leaves out points closer to an anchor in `near` than their spacing, or than
/// `spacing` if given. Some lie inside another shell: check with [`exposed`].
pub fn overhang_samples(
    mesh: &Mesh,
    p: &super::SupportParams,
    minima: &[Minimum],
    near: &Near,
    spacing: Option<f32>,
) -> Vec<Sample> {
    type Edge = ([[i32; 3]; 2], [Vec3; 3]);
    let min_down = p.critical_angle_deg.to_radians().cos();
    let is_down = |n: Vec3| -n.z > min_down + 1e-4;
    let edge = |v: &[Vec3; 3], i: usize| {
        let mut k = [key(v[i]), key(v[(i + 1) % 3])];
        k.sort_unstable();
        k
    };
    let faces: Vec<([Vec3; 3], Vec3)> = (mesh.triangles.par_iter())
        .map(|t| {
            let v = t.map(|i| mesh.vertices[i as usize]);
            (v, normal(&v))
        })
        .collect();
    // Edges of the down-facing region: used by exactly one down face.
    let mut edges: Vec<Edge> = (faces.par_iter())
        .filter(|(_, n)| is_down(*n))
        .flat_map_iter(|(v, n)| (0..3).map(move |i| (edge(v, i), [v[i], v[(i + 1) % 3], *n])))
        .collect();
    edges.par_sort_by_key(|e| e.0);
    let edges: Vec<Edge> = (edges.chunk_by(|a, b| a.0 == b.0))
        .filter(|same| same.len() == 1)
        .map(|same| same[0])
        .collect();
    // Where a curved surface merely passes the critical angle there is no edge.
    let mut passed: Vec<usize> = (faces.par_iter())
        .filter(|(_, n)| !is_down(*n))
        .flat_map_iter(|(v, n)| (0..3).map(move |i| (edge(v, i), n)))
        .filter_map(|(k, n)| {
            let i = edges.binary_search_by_key(&k, |e| e.0).ok()?;
            (edges[i].1[2].dot(*n) > SMOOTH_COS).then_some(i)
        })
        .collect();
    passed.sort_unstable();

    let crit = p.critical_angle_deg;
    // Only the tip the print starts on is reinforced: it has little area to hold
    // on to. Elsewhere the load pass adds contacts where the peel force asks.
    let start = mesh.bounds().map_or(0.0, |b| b.min.z) + p.reinforce_height_mm;
    let tips: Vec<Vec3> = minima
        .iter()
        .filter(|m| m.point && m.pos.z <= start)
        .map(|m| m.pos)
        .collect();
    // The free points of one face or edge.
    let free = |points: &mut dyn Iterator<Item = Vec3>, normal: Vec3, border: bool| {
        let tilt = (-normal.z).clamp(-1.0, 1.0).acos().to_degrees();
        let base = if border {
            p.border_anchor_distance_mm
        } else {
            p.anchor_distance_mm
        };
        let wide = base * (1.0 + 0.5 * (tilt / crit).clamp(0.0, 1.0));
        // What blocks one point mostly blocks the next one too.
        let mut last = Vec3::INFINITY;
        let mut out = Vec::new();
        for pos in points {
            let near_tip = tips
                .iter()
                .any(|t| t.distance(pos) <= p.reinforce_height_mm);
            let own = if near_tip {
                p.lowest_anchor_distance_mm.min(base)
            } else {
                wide
            };
            let gap = spacing.unwrap_or(own);
            if last.distance_squared(pos) < gap * gap {
                continue;
            }
            if let Some(a) = near.blocker(pos, gap) {
                last = a;
                continue;
            }
            out.push(Sample {
                pos,
                normal,
                spacing: own,
                border,
            });
        }
        out
    };
    let step = p.lowest_anchor_distance_mm / 4.0;
    let mut out: Vec<Sample> = (faces.par_iter())
        .filter(|(_, n)| is_down(*n))
        .flat_map_iter(|&(v, n)| {
            let sides = [0, 1, 2].map(|i| v[i].distance(v[(i + 1) % 3]));
            let longest = sides[0].max(sides[1]).max(sides[2]);
            let height = (v[1] - v[0]).cross(v[2] - v[0]).length() / longest;
            let count = |length: f32| (length / step).ceil() as usize;
            if longest > 8.0 * height {
                // As many points across a sliver as along it could be 100 million
                // for one part, so lay them in rows along its longest side.
                let i = sides.iter().position(|s| *s == longest).unwrap_or(0);
                let (a, b, tip) = (v[i], v[(i + 1) % 3], v[(i + 2) % 3]);
                let rows = count(height).clamp(1, 64);
                let mut points = (0..rows).flat_map(|row| {
                    // The first row is the side itself: any higher misses the ends.
                    let up = row as f32 / rows as f32;
                    let (from, to) = (a.lerp(tip, up), b.lerp(tip, up));
                    let m = count(from.distance(to)).clamp(1, 4096);
                    (0..m).map(move |i| from.lerp(to, (i as f32 + 0.5) / m as f32))
                });
                return free(&mut points, n, false);
            }
            let m = count(longest).clamp(1, 512);
            // Cell centroids of a barycentric subdivision.
            let mut points = (0..m)
                .flat_map(|i| (0..m - i).map(move |j| (i, j)))
                .flat_map(|(i, j)| {
                    let halves = if i + j + 1 >= m { 1 } else { 2 };
                    [1.0 / 3.0, 2.0 / 3.0]
                        .into_iter()
                        .take(halves)
                        .map(move |off| (i as f32 + off, j as f32 + off))
                })
                .map(|(i, j)| {
                    v[0] + (v[1] - v[0]) * (i / m as f32) + (v[2] - v[0]) * (j / m as f32)
                });
            free(&mut points, n, false)
        })
        .collect();
    let borders: Vec<Sample> = (edges.par_iter().enumerate())
        .filter(|(i, _)| passed.binary_search(i).is_err())
        .flat_map_iter(|(_, &(_, [a, b, n]))| {
            let step = p.border_anchor_distance_mm / 4.0;
            let m = ((a.distance(b) / step).ceil() as usize).clamp(1, 4096);
            free(
                &mut (0..=m).map(|i| a.lerp(b, i as f32 / m as f32)),
                n,
                true,
            )
        })
        .collect();
    out.extend(borders);
    out.par_sort_by(|a, b| b.border.cmp(&a.border).then(by_zyx(&a.pos, &b.pos)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice::{cpu::rasterize_layer, geometry::cross_section};
    use crate::support::geom::append;
    use crate::{Transform, uv_sphere};

    /// A long thin face needs points along it, not a grid as fine across it.
    #[test]
    fn slivers_get_few_points_without_gaps() {
        let (a, b, c) = (
            Vec3::new(0.0, 0.0, 5.0),
            Vec3::new(200.0, 0.0, 5.0),
            Vec3::new(90.0, 0.05, 5.0),
        );
        let mesh = Mesh {
            vertices: vec![a, b, c],
            triangles: vec![[0, 2, 1]].into(),
        };
        let p = super::super::SupportParams::default();
        let near = Near::new(6.0, &[]);
        let samples = overhang_samples(&mesh, &p, &[], &near, None);
        let inner: Vec<Vec3> = (samples.iter().filter(|s| !s.border))
            .map(|s| s.pos)
            .collect();
        assert!(inner.len() < 2_000, "{}", inner.len());
        for x in 0..=2000 {
            let q = Vec3::new(x as f32 / 10.0, 0.0, 5.0);
            assert!(inner.iter().any(|s| s.distance(q) < 0.3), "{q}");
        }
    }

    /// The span layers must hold the cells the pixel rasterizer fills, joined
    /// and linked as a plain flood fill over pixels would.
    #[test]
    fn spans_match_the_pixel_raster() {
        let turn = Transform::rotate(Vec3::new(0.3, 0.5, 0.8), 0.7);
        let mut mesh = uv_sphere(3.0, 24, 12).transformed(&turn);
        for (r, at) in [
            (2.0, Vec3::new(2.5, 1.0, 1.0)),
            (0.4, Vec3::new(-4.0, 3.0, 0.5)),
            (0.12, Vec3::new(4.0, -3.0, 0.2)),
        ] {
            let ball = uv_sphere(r, 16, 8);
            let moved = ball.vertices.iter().map(|v| *v + at).collect();
            append(&mut mesh, &ball.with_vertices(moved));
        }
        // A cavity, whose winding is reversed.
        let mut hole = uv_sphere(1.5, 16, 8);
        hole.triangles_mut().iter_mut().for_each(|t| t.swap(1, 2));
        append(&mut mesh, &hole);
        mesh.vertices.iter_mut().for_each(|v| v.z += 3.3);

        for (cell, empty) in [(0.05, false), (0.13, false), (0.05, true), (0.13, true)] {
            let raster = Raster::new(std::slice::from_ref(&mesh), cell, 0.07).unwrap();
            let centre = raster.centre.extend(0.0);
            let moved = mesh.vertices.iter().map(|v| *v - centre).collect();
            let shifted = [mesh.with_vertices(moved)];
            let (w, h) = (raster.grid.width as usize, raster.grid.height as usize);
            let mut prev = vec![0u32; w * h];
            let mut seen = 0;
            raster.walk(std::slice::from_ref(&mesh), empty, |layer| {
                let mut grey = vec![0u8; w * h];
                let segs = cross_section(&shifted, (layer.k as f32 + 0.5) * raster.lh);
                rasterize_layer(&segs, &raster.grid, 1, &mut grey);
                let mut labels = vec![0u32; w * h];
                for (i, comp) in layer.comps.iter().enumerate() {
                    let cells: Vec<usize> = layer.cells(i).map(|c| c as usize).collect();
                    assert_eq!(cells.len(), comp.count);
                    cells.iter().for_each(|&c| labels[c] = i as u32 + 1);
                    let mut below: Vec<u32> = cells.iter().map(|&c| prev[c]).collect();
                    below.sort_unstable();
                    below.dedup();
                    below.retain(|&b| b != 0);
                    assert!(
                        below.iter().eq(comp
                            .below
                            .iter()
                            .map(|b| b + 1)
                            .collect::<Vec<_>>()
                            .iter())
                    );
                }
                for c in 0..w * h {
                    assert_eq!(labels[c] != 0, (grey[c] != 0) != empty, "layer {}", layer.k);
                    // Touching cells share a component; corners count for solid only.
                    let (x, y) = (c % w, c / w);
                    for (dx, dy, joined) in [(1, 0, true), (0, 1, true), (1, 1, !empty)] {
                        if joined && x + dx < w && y + dy < h {
                            let n = labels[c + dx + dy * w];
                            assert!(labels[c] == 0 || n == 0 || labels[c] == n);
                        }
                    }
                }
                prev = labels;
                seen += 1;
            });
            assert!(seen > 80);
        }
    }
}
