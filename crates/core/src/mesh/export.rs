//! Mesh export (binary STL).

use std::path::Path;

use crate::error::{Error, Result};
use crate::mesh::Mesh;

/// Writes `mesh` as binary STL, replacing `path`.
pub fn export_stl(mesh: &Mesh, path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    let io = |e| Error::io(path.display().to_string(), e);
    let tris: Vec<stl_io::Triangle> = mesh
        .triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| mesh.vertices[i as usize]);
            stl_io::Triangle {
                normal: stl_io::Normal::new((b - a).cross(c - a).normalize_or_zero().to_array()),
                vertices: [a, b, c].map(|v| stl_io::Vertex::new(v.to_array())),
            }
        })
        .collect();
    let mut bytes = Vec::with_capacity(84 + 50 * tris.len());
    stl_io::write_stl(&mut bytes, tris.iter()).map_err(io)?;
    crate::export::write_atomic(path, &bytes)
}
