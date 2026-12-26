//! Slice-driven detection: raster layers, connected components, islands,
//! local minima and down-facing surface samples.

use std::collections::BTreeMap;

use glam::{Vec2, Vec3};
use rayon::prelude::*;

use super::geom::{Bvh, normal};
use crate::mesh::Mesh;
use crate::slice::{SliceGrid, cpu::rasterize_layer, geometry::cross_section};

/// Raster over the XY extent of the meshes.
pub struct Raster {
    grid: SliceGrid,
    centre: Vec2,
    pub lh: f32,
}

/// One 8-connected region of a layer.
pub struct Comp {
    pub cells: Vec<u32>,
    /// Labels (index + 1) of the previous layer's components it overlaps.
    pub below: Vec<u32>,
}

/// One layer: `labels[cell]` is 0 for empty, else `comps` index + 1.
pub struct LayerComps {
    pub k: u32,
    pub labels: Vec<u32>,
    pub comps: Vec<Comp>,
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

    /// Cells within `radius` cells (square) of `c`.
    pub fn around(&self, c: u32, radius: i64) -> impl Iterator<Item = u32> + '_ {
        let (w, h) = (self.grid.width as i64, self.grid.height as i64);
        let (x, y) = (c as i64 % w, c as i64 / w);
        (-radius..=radius).flat_map(move |dy| {
            (-radius..=radius).filter_map(move |dx| {
                let (nx, ny) = (x + dx, y + dy);
                (nx >= 0 && ny >= 0 && nx < w && ny < h).then(|| (ny * w + nx) as u32)
            })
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
        let top = meshes
            .iter()
            .filter_map(Mesh::bounds)
            .map(|b| b.max.z)
            .fold(0.0f32, f32::max);
        let count = (top / self.lh).ceil().max(0.0) as u32;
        let shifted: Vec<Mesh> = meshes
            .iter()
            .map(|m| {
                Mesh::new(
                    m.vertices
                        .iter()
                        .map(|v| *v - self.centre.extend(0.0))
                        .collect(),
                    m.triangles.clone(),
                )
            })
            .collect();
        let size = (self.grid.width * self.grid.height) as usize;
        let mut prev = vec![0u32; size];
        let ks: Vec<u32> = (0..count).collect();
        for chunk in ks.chunks(32) {
            let layers: Vec<LayerComps> = chunk
                .par_iter()
                .map(|&k| {
                    let mut grey = vec![0u8; size];
                    let segs = cross_section(&shifted, (k as f32 + 0.5) * self.lh);
                    if !segs.is_empty() {
                        rasterize_layer(&segs, &self.grid, 1, &mut grey);
                    }
                    if empty {
                        grey.iter_mut().for_each(|g| *g = !*g);
                    }
                    self.label(k, &grey, !empty)
                })
                .collect();
            for mut layer in layers {
                for comp in &mut layer.comps {
                    for &c in &comp.cells {
                        let p = prev[c as usize];
                        if p != 0 && comp.below.last() != Some(&p) {
                            comp.below.push(p);
                        }
                    }
                    comp.below.sort_unstable();
                    comp.below.dedup();
                }
                f(&layer);
                prev = layer.labels;
            }
        }
    }

    /// Connected components, numbered in scan order; `below` is left empty.
    /// Solid joins over corners (`diagonal`), so gaps must not.
    fn label(&self, k: u32, mask: &[u8], diagonal: bool) -> LayerComps {
        let reach = usize::from(diagonal);
        fn root(set: &mut [usize], mut i: usize) -> usize {
            while set[i] != i {
                set[i] = set[set[i]];
                i = set[i];
            }
            i
        }
        let width = self.grid.width as usize;
        // Filled runs `start..end` (cell indices), joined when they touch the row above.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut set: Vec<usize> = Vec::new();
        let (mut above, mut row_start) = (0, 0);
        for (y, row) in mask.chunks(width).enumerate() {
            let mut x = 0;
            while x < width {
                if row[x] == 0 {
                    x += 1;
                    continue;
                }
                let from = x;
                while x < width && row[x] != 0 {
                    x += 1;
                }
                let (start, end) = (y * width + from, y * width + x);
                let id = runs.len();
                runs.push((start, end));
                set.push(id);
                // Skip runs above that end before this one.
                while above < row_start && runs[above].1 + width + reach <= start {
                    above += 1;
                }
                let mut a = above;
                while a < row_start && runs[a].0 + width < end + reach {
                    let (p, q) = (root(&mut set, a), root(&mut set, id));
                    // The lowest index wins, which keeps scan order.
                    set[p.max(q)] = p.min(q);
                    a += 1;
                }
            }
            above = row_start;
            row_start = runs.len();
        }
        let mut labels = vec![0u32; mask.len()];
        let mut comps: Vec<Comp> = Vec::new();
        let mut id_of = vec![0u32; runs.len()];
        for (i, &(start, end)) in runs.iter().enumerate() {
            let r = root(&mut set, i);
            if r == i {
                comps.push(Comp {
                    cells: Vec::new(),
                    below: Vec::new(),
                });
                id_of[i] = comps.len() as u32;
            }
            let id = id_of[r];
            labels[start..end].fill(id);
            comps[id as usize - 1]
                .cells
                .extend(start as u32..end as u32);
        }
        LayerComps { k, labels, comps }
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
fn exposed(bvh: &Bvh, p: Vec3, n: Vec3) -> bool {
    p.z > 0.1 && !bvh.inside(p + n * 0.02)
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
    let mut ids: BTreeMap<[i32; 3], usize> = BTreeMap::new();
    let mut pos = Vec::new();
    let mut normals: Vec<Vec3> = Vec::new();
    let mut edges: Vec<Vec<usize>> = Vec::new();
    for t in &mesh.triangles {
        let v = t.map(|i| mesh.vertices[i as usize]);
        let n = (v[1] - v[0]).cross(v[2] - v[0]);
        let w = v.map(|p| {
            *ids.entry(key(p)).or_insert_with(|| {
                pos.push(p);
                normals.push(Vec3::ZERO);
                edges.push(Vec::new());
                pos.len() - 1
            })
        });
        for i in 0..3 {
            normals[w[i]] += n;
            edges[w[i]].push(w[(i + 1) % 3]);
            edges[w[(i + 1) % 3]].push(w[i]);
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
            for &j in &edges[i] {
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
pub fn overhang_samples(
    mesh: &Mesh,
    bvh: &Bvh,
    p: &super::SupportParams,
    minima: &[Minimum],
) -> Vec<Sample> {
    let min_down = p.critical_angle_deg.to_radians().cos();
    let tri = |t: &[u32; 3]| t.map(|i| mesh.vertices[i as usize]);
    let is_down = |n: Vec3| -n.z > min_down + 1e-4;
    // Edges of the down-facing region: used by exactly one down face.
    let mut edges: BTreeMap<[[i32; 3]; 2], (u32, Vec3, Vec3, Vec3)> = BTreeMap::new();
    let mut out = Vec::new();
    for t in &mesh.triangles {
        let v = tri(t);
        let n = normal(&v);
        if !is_down(n) {
            continue;
        }
        for i in 0..3 {
            let (a, b) = (v[i], v[(i + 1) % 3]);
            let mut k = [key(a), key(b)];
            k.sort_unstable();
            edges.entry(k).or_insert((0, a, b, n)).0 += 1;
        }
        let longest = (v[1] - v[0])
            .length()
            .max((v[2] - v[1]).length())
            .max((v[0] - v[2]).length());
        let step = p.lowest_anchor_distance_mm / 4.0;
        let m = ((longest / step).ceil() as usize).clamp(1, 512);
        // Cell centroids of a barycentric subdivision.
        for i in 0..m {
            for j in 0..m - i {
                for off in [1.0 / 3.0, 2.0 / 3.0] {
                    if off > 0.5 && i + j + 1 >= m {
                        continue;
                    }
                    let (u, w) = ((i as f32 + off) / m as f32, (j as f32 + off) / m as f32);
                    let q = v[0] + (v[1] - v[0]) * u + (v[2] - v[0]) * w;
                    out.push(Sample {
                        pos: q,
                        normal: n,
                        spacing: 0.0,
                        border: false,
                    });
                }
            }
        }
    }
    // Where a curved surface merely passes the critical angle there is no edge.
    for v in mesh.triangles.iter().map(tri) {
        let n = normal(&v);
        for i in 0..3 {
            let mut k = [key(v[i]), key(v[(i + 1) % 3])];
            k.sort_unstable();
            if !is_down(n)
                && let Some(e) = edges.get_mut(&k)
                && e.3.dot(n) > SMOOTH_COS
            {
                e.0 += 1;
            }
        }
    }
    for (count, a, b, n) in edges.into_values() {
        if count != 1 {
            continue;
        }
        let m =
            ((a.distance(b) / (p.border_anchor_distance_mm / 4.0)).ceil() as usize).clamp(1, 4096);
        for i in 0..=m {
            out.push(Sample {
                pos: a.lerp(b, i as f32 / m as f32),
                normal: n,
                spacing: 0.0,
                border: true,
            });
        }
    }
    let crit = p.critical_angle_deg;
    // Only the tip the print starts on is reinforced: it has little area to hold
    // on to. Elsewhere the load pass adds contacts where the peel force asks.
    let start = mesh.bounds().map_or(0.0, |b| b.min.z) + p.reinforce_height_mm;
    let tips: Vec<Vec3> = minima
        .iter()
        .filter(|m| m.point && m.pos.z <= start)
        .map(|m| m.pos)
        .collect();
    out.retain(|s| exposed(bvh, s.pos, s.normal));
    for s in &mut out {
        let tilt = (-s.normal.z).clamp(-1.0, 1.0).acos().to_degrees();
        let base = if s.border {
            p.border_anchor_distance_mm
        } else {
            p.anchor_distance_mm
        };
        let near_tip = tips
            .iter()
            .any(|t| t.distance(s.pos) <= p.reinforce_height_mm);
        s.spacing = if near_tip {
            p.lowest_anchor_distance_mm.min(base)
        } else {
            base * (1.0 + 0.5 * (tilt / crit).clamp(0.0, 1.0))
        };
    }
    out.sort_by(|a, b| b.border.cmp(&a.border).then(by_zyx(&a.pos, &b.pos)));
    out
}
