//! Model preparation: repair, placement, orientation, hollowing and splitting.
//!
//! Every operation takes `&Mesh` and returns new geometry, so the input is
//! never modified, including on error. Booleans, plane cuts and level sets are
//! done by `manifold3d`.
//!
//! Self-intersections are not detected: the manifold check is topological.

pub mod arrange;
pub mod history;
pub mod hollow;
pub mod orient;
pub mod repair;
pub mod split;

use std::collections::HashMap;

use glam::{DAffine3, DQuat, DVec3, Vec3};
use manifold3d::Manifold;

use crate::error::{Error, Result};
use crate::mesh::Mesh;

/// Number of `(open, over-shared)` directed edges. `(0, 0)` means watertight
/// and consistently wound.
pub fn edge_defects(mesh: &Mesh) -> (usize, usize) {
    let mut edges: HashMap<(u32, u32), u32> = HashMap::new();
    for t in mesh.triangles.iter() {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
        }
    }
    let open = edges
        .keys()
        .filter(|(a, b)| !edges.contains_key(&(*b, *a)))
        .count();
    (open, edges.values().filter(|&&n| n > 1).count())
}

/// Enclosed volume in mm³ (negative when wound inside out).
pub fn volume(mesh: &Mesh) -> f64 {
    mesh.triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize].as_dvec3());
            a.dot(b.cross(c)) / 6.0
        })
        .sum()
}

/// Converts to a kernel solid, rejecting anything that is not a closed manifold.
pub(crate) fn solid(mesh: &Mesh) -> Result<Manifold> {
    mesh.validate()
        .map_err(|e| Error::Prep(format!("invalid mesh: {e}")))?;
    let (open_edges, shared_edges) = edge_defects(mesh);
    let bad = |detail: String| Error::NotManifold {
        open_edges,
        shared_edges,
        detail,
    };
    if open_edges + shared_edges > 0 {
        return Err(bad(String::new()));
    }
    if volume(mesh) <= 0.0 {
        return Err(bad(", zero or inverted volume".into()));
    }
    let verts: Vec<f64> = mesh
        .vertices
        .iter()
        .flat_map(|v| v.as_dvec3().to_array())
        .collect();
    let tris: Vec<u64> = mesh.triangles.iter().flatten().map(|&i| i.into()).collect();
    let m = Manifold::from_mesh_f64(&verts, 3, &tris).map_err(|e| bad(format!(", {e}")))?;
    Ok(m)
}

pub(crate) fn to_mesh(m: &Manifold) -> Mesh {
    let (verts, n, tris) = m.to_mesh_f64();
    Mesh::new(
        verts
            .chunks(n)
            .map(|v| Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32))
            .collect(),
        tris.chunks(3)
            .map(|t| [t[0] as u32, t[1] as u32, t[2] as u32])
            .collect(),
    )
}

/// A cylinder of `radius` running from `from` to `to`.
pub(crate) fn rod(from: DVec3, to: DVec3, radius: f64) -> Manifold {
    let d = to - from;
    let rot = DQuat::from_rotation_arc(DVec3::Z, d.normalize());
    let t = DAffine3::from_rotation_translation(rot, from);
    Manifold::cylinder(d.length(), radius, radius, 48, false).transform(&t.to_cols_array())
}

/// Triangle indices grouped by edge-connected shell.
pub(crate) fn shells(mesh: &Mesh) -> Vec<Vec<usize>> {
    fn root(p: &mut [u32], mut i: u32) -> u32 {
        while p[i as usize] != i {
            p[i as usize] = p[p[i as usize] as usize];
            i = p[i as usize];
        }
        i
    }
    let mut parent: Vec<u32> = (0..mesh.vertices.len() as u32).collect();
    for t in mesh.triangles.iter() {
        for k in 1..3 {
            let (a, b) = (root(&mut parent, t[0]), root(&mut parent, t[k]));
            parent[a as usize] = b;
        }
    }
    let mut index = HashMap::new();
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, t) in mesh.triangles.iter().enumerate() {
        let r = root(&mut parent, t[0]);
        let k = *index.entry(r).or_insert_with(|| {
            out.push(Vec::new());
            out.len() - 1
        });
        out[k].push(i);
    }
    out
}

/// Ray-parity test of `p` against the given triangles (ray direction is skewed
/// so it does not run along axis-aligned edges).
pub(crate) fn inside(mesh: &Mesh, tris: &[usize], p: Vec3) -> bool {
    let dir = Vec3::new(0.531_7, 0.287_3, 0.796_9);
    let mut hits = 0;
    for &i in tris {
        let [a, b, c] = mesh.triangles[i].map(|v| mesh.vertices[v as usize]);
        let (e1, e2) = (b - a, c - a);
        let h = dir.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-12 {
            continue;
        }
        let s = p - a;
        let u = s.dot(h) / det;
        let q = s.cross(e1);
        let v = dir.dot(q) / det;
        if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && e2.dot(q) / det > 0.0 {
            hits += 1;
        }
    }
    hits % 2 == 1
}

/// Copies the listed triangles into a standalone mesh.
pub(crate) fn submesh(mesh: &Mesh, tris: impl IntoIterator<Item = usize>) -> Mesh {
    let mut map = HashMap::new();
    let mut out = Mesh::default();
    for i in tris {
        let t = mesh.triangles[i].map(|v| {
            *map.entry(v).or_insert_with(|| {
                out.vertices.push(mesh.vertices[v as usize]);
                out.vertices.len() as u32 - 1
            })
        });
        out.triangles_mut().push(t);
    }
    out
}

/// Splits a mesh into separate bodies; each inner (cavity) shell stays with the
/// body that contains it.
pub fn bodies(mesh: &Mesh) -> Vec<Mesh> {
    let shells = shells(mesh);
    if shells.len() < 2 {
        return vec![mesh.clone()];
    }
    let volumes: Vec<f64> = shells
        .iter()
        .map(|s| volume(&submesh(mesh, s.iter().copied())))
        .collect();
    let mut groups: Vec<(usize, Vec<usize>)> = (0..shells.len())
        .filter(|&i| volumes[i] > 0.0)
        .map(|i| (i, shells[i].clone()))
        .collect();
    for i in (0..shells.len()).filter(|&i| volumes[i] <= 0.0) {
        let p = mesh.vertices[mesh.triangles[shells[i][0]][0] as usize];
        // Smallest enclosing outer shell owns the cavity.
        if let Some((_, g)) = groups
            .iter_mut()
            .filter(|(o, _)| inside(mesh, &shells[*o], p))
            .min_by(|a, b| volumes[a.0].total_cmp(&volumes[b.0]))
        {
            g.extend(&shells[i]);
        }
    }
    groups.into_iter().map(|(_, g)| submesh(mesh, g)).collect()
}
