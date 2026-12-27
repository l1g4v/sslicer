//! Basic mesh repair: weld, drop degenerate/duplicate faces, fix winding,
//! fill small holes.

use std::collections::{HashMap, HashSet};

use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};

use super::{edge_defects, inside, shells, submesh, volume};
use crate::error::{Error, Result};
use crate::mesh::Mesh;

/// Repair parameters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepairOptions {
    /// Vertices closer than this (mm) are merged.
    pub weld: f32,
    /// Largest hole boundary (edge count) that gets filled.
    pub max_hole_edges: usize,
}

impl Default for RepairOptions {
    fn default() -> Self {
        RepairOptions {
            weld: 1e-4,
            max_hole_edges: 64,
        }
    }
}

impl RepairOptions {
    /// Checks the parameters, returning a clear message for bad input.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !self.weld.is_finite() || !(0.000_001..=1.0).contains(&self.weld) {
            return Err("weld tolerance must be between 0.000001 and 1 mm".into());
        }
        if !(3..=1000).contains(&self.max_hole_edges) {
            return Err("max hole edges must be between 3 and 1000".into());
        }
        Ok(())
    }
}

/// What [`repair`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Vertices merged away.
    pub welded: usize,
    /// Degenerate or duplicate faces removed.
    pub dropped: usize,
    /// Faces whose winding was reversed.
    pub flipped: usize,
    /// Holes closed.
    pub holes_filled: usize,
}

/// Returns a repaired copy of `mesh`, or [`Error::NotManifold`] if basic repair
/// is not enough.
pub fn repair(mesh: &Mesh, opts: &RepairOptions) -> Result<(Mesh, RepairReport)> {
    mesh.validate()
        .map_err(|e| Error::Prep(format!("invalid mesh: {e}")))?;
    let mut report = RepairReport::default();
    let mut out = weld(mesh, opts.weld.max(1e-6), &mut report);

    // Degenerate and duplicate faces. An opposite-wound pair is a zero
    // thickness flap, so both go.
    let mut seen: HashMap<[u32; 3], Vec<usize>> = HashMap::new();
    for (i, t) in out.triangles.iter().enumerate() {
        if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
            let mut key = *t;
            key.sort_unstable();
            seen.entry(key).or_default().push(i);
        }
    }
    let even = |t: [u32; 3]| {
        let min = (0..3).min_by_key(|&k| t[k]).unwrap_or(0);
        t[(min + 1) % 3] < t[(min + 2) % 3]
    };
    let mut keep: Vec<usize> = seen
        .values()
        .filter(|g| {
            g.iter()
                .all(|&i| even(out.triangles[i]) == even(out.triangles[g[0]]))
        })
        .map(|g| g[0])
        .collect();
    keep.sort_unstable();
    report.dropped = out.triangles.len() - keep.len();
    *out.triangles_mut() = keep.iter().map(|&i| out.triangles[i]).collect();

    orient_consistently(&mut out, &mut report);
    fill_holes(&mut out, opts.max_hole_edges, &mut report);
    orient_outward(&mut out, &mut report);

    let (open_edges, shared_edges) = edge_defects(&out);
    if out.triangles.is_empty() || open_edges + shared_edges > 0 {
        return Err(Error::NotManifold {
            open_edges,
            shared_edges,
            detail: ", beyond basic repair".into(),
        });
    }
    let used = 0..out.triangles.len();
    Ok((submesh(&out, used), report))
}

fn weld(mesh: &Mesh, tol: f32, report: &mut RepairReport) -> Mesh {
    let mut grid: HashMap<IVec3, Vec<u32>> = HashMap::new();
    let mut vertices: Vec<Vec3> = Vec::new();
    let map: Vec<u32> = mesh
        .vertices
        .iter()
        .map(|&v| {
            let cell = (v / tol).floor().as_ivec3();
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let near = grid.get(&cell.saturating_add(IVec3::new(dx, dy, dz)));
                        if let Some(&i) = near
                            .into_iter()
                            .flatten()
                            .find(|&&i| vertices[i as usize].distance(v) <= tol)
                        {
                            report.welded += 1;
                            return i;
                        }
                    }
                }
            }
            vertices.push(v);
            let i = vertices.len() as u32 - 1;
            grid.entry(cell).or_default().push(i);
            i
        })
        .collect();
    let triangles = mesh
        .triangles
        .iter()
        .map(|t| t.map(|i| map[i as usize]))
        .collect();
    Mesh::new(vertices, triangles)
}

/// Flood-fills winding across edges shared by exactly two faces.
fn orient_consistently(mesh: &mut Mesh, report: &mut RepairReport) {
    let mut edges: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (i, t) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).or_default().push(i);
        }
    }
    let mut done = vec![false; mesh.triangles.len()];
    for seed in 0..mesh.triangles.len() {
        if done[seed] {
            continue;
        }
        done[seed] = true;
        let mut stack = vec![seed];
        while let Some(i) = stack.pop() {
            let t = mesh.triangles[i];
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                let pair = &edges[&(a.min(b), a.max(b))];
                if pair.len() != 2 {
                    continue;
                }
                for &j in pair {
                    if done[j] {
                        continue;
                    }
                    let u = mesh.triangles[j];
                    // A consistent neighbour walks the edge as b -> a.
                    if (0..3).any(|k| u[k] == a && u[(k + 1) % 3] == b) {
                        mesh.triangles_mut()[j].swap(1, 2);
                        report.flipped += 1;
                    }
                    done[j] = true;
                    stack.push(j);
                }
            }
        }
    }
}

// ponytail: centroid fan; fine for small, near-planar holes only.
fn fill_holes(mesh: &mut Mesh, max_edges: usize, report: &mut RepairReport) {
    let directed: HashSet<(u32, u32)> = mesh
        .triangles
        .iter()
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .collect();
    // Patch edges run opposite to the open edge they close.
    let mut next: HashMap<u32, u32> = directed
        .iter()
        .filter(|(a, b)| !directed.contains(&(*b, *a)))
        .map(|&(a, b)| (b, a))
        .collect();
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    for start in starts {
        let mut ring = vec![start];
        let mut at = start;
        while let Some(n) = next.remove(&at) {
            if n == start {
                if ring.len() >= 3 && ring.len() <= max_edges {
                    let sum: Vec3 = ring.iter().map(|&i| mesh.vertices[i as usize]).sum();
                    let hub = if ring.len() == 3 {
                        None
                    } else {
                        mesh.vertices.push(sum / ring.len() as f32);
                        Some(mesh.vertices.len() as u32 - 1)
                    };
                    match hub {
                        None => mesh.triangles_mut().push([ring[0], ring[1], ring[2]]),
                        Some(c) => {
                            for k in 0..ring.len() {
                                mesh.triangles_mut()
                                    .push([ring[k], ring[(k + 1) % ring.len()], c]);
                            }
                        }
                    }
                    report.holes_filled += 1;
                }
                break;
            }
            ring.push(n);
            at = n;
        }
    }
}

/// Outer shells get positive volume, nested cavity shells negative.
fn orient_outward(mesh: &mut Mesh, report: &mut RepairReport) {
    let shells = shells(mesh);
    for (i, shell) in shells.iter().enumerate() {
        let p = mesh.vertices[mesh.triangles[shell[0]][0] as usize];
        let depth = shells
            .iter()
            .enumerate()
            .filter(|(j, other)| *j != i && inside(mesh, other, p))
            .count();
        let v = volume(&submesh(mesh, shell.iter().copied()));
        if (v < 0.0) != (depth % 2 == 1) {
            for &t in shell {
                mesh.triangles_mut()[t].swap(1, 2);
            }
            report.flipped += shell.len();
        }
    }
}
