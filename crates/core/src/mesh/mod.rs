//! Mesh data model: vertices, triangles, validation and simple queries.
//!
//! Coordinates are in millimetres, Z up. The mesh is a plain indexed triangle
//! list; orientation convention is counter-clockwise when viewed from outside
//! (right-hand rule for the face normal).

pub mod export;
pub mod import;
pub mod primitives;

use std::sync::Arc;

use glam::Vec3;
use rayon::prelude::*;

use crate::error::MeshError;

/// An indexed triangle mesh in millimetres.
///
/// `vertices` are positions; `triangles` index into them, counter-clockwise
/// seen from outside the solid.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    /// Vertex positions in mm.
    pub vertices: Vec<Vec3>,
    /// Triangle index triples into [`Mesh::vertices`]. Copies share the list,
    /// so moving a part only stores new vertices; edit it with
    /// [`Mesh::triangles_mut`].
    pub triangles: Arc<Vec<[u32; 3]>>,
}

impl Mesh {
    /// Builds a mesh from vertex positions and triangle indices.
    pub fn new(vertices: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> Self {
        Mesh {
            vertices,
            triangles: Arc::new(triangles),
        }
    }

    /// The same triangles with the vertices moved to other places.
    pub fn with_vertices(&self, vertices: Vec<Vec3>) -> Self {
        Mesh {
            vertices,
            triangles: self.triangles.clone(),
        }
    }

    /// The triangle list for editing; a list shared with copies is copied first.
    pub fn triangles_mut(&mut self) -> &mut Vec<[u32; 3]> {
        Arc::make_mut(&mut self.triangles)
    }

    /// Number of vertices.
    pub fn vertex_count(&self) -> usize {
        self.vertices.len()
    }

    /// Number of triangles.
    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    /// True when the mesh has neither vertices nor triangles.
    pub fn is_empty(&self) -> bool {
        self.vertices.is_empty() && self.triangles.is_empty()
    }

    /// Validates the mesh structure.
    ///
    /// Checks for: at least one vertex and one triangle, finite coordinates,
    /// in-range triangle indices, and the maximum triangle count.
    pub fn validate(&self) -> std::result::Result<(), MeshError> {
        use crate::error::MAX_TRIANGLES;
        if self.vertices.is_empty() {
            return Err(MeshError::NoVertices);
        }
        if self.triangles.is_empty() {
            return Err(MeshError::NoTriangles);
        }
        if self.triangles.len() > MAX_TRIANGLES {
            return Err(MeshError::TooManyTriangles {
                count: self.triangles.len(),
                limit: MAX_TRIANGLES,
            });
        }
        for (i, v) in self.vertices.iter().enumerate() {
            if !v.x.is_finite() || !v.y.is_finite() || !v.z.is_finite() {
                return Err(MeshError::NonFiniteVertex { index: i });
            }
        }
        let n = self.vertices.len();
        for (t, tri) in self.triangles.iter().enumerate() {
            for &idx in tri {
                if idx as usize >= n {
                    return Err(MeshError::IndexOutOfBounds {
                        triangle: t,
                        index: idx as usize,
                        count: n,
                    });
                }
            }
        }
        Ok(())
    }

    /// Axis-aligned bounding box of the mesh, or `None` when empty.
    pub fn bounds(&self) -> Option<Aabb> {
        if self.vertices.is_empty() {
            return None;
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for v in &self.vertices {
            min = min.min(*v);
            max = max.max(*v);
        }
        Some(Aabb { min, max })
    }

    /// Total surface area in mm².
    pub fn surface_area(&self) -> f32 {
        let mut area = 0.0;
        for [a, b, c] in self.triangles.iter() {
            let va = self.vertices[*a as usize];
            let vb = self.vertices[*b as usize];
            let vc = self.vertices[*c as usize];
            area += 0.5 * (vb - va).cross(vc - va).length();
        }
        area
    }

    /// First surface hit of a ray: `(distance in units of dir, triangle index)`.
    pub fn raycast(&self, origin: Vec3, dir: Vec3) -> Option<(f32, usize)> {
        self.triangles
            .par_iter()
            .enumerate()
            .filter_map(|(i, t)| {
                let [a, b, c] = t.map(|v| self.vertices[v as usize]);
                let (e1, e2) = (b - a, c - a);
                let h = dir.cross(e2);
                let det = e1.dot(h);
                if det.abs() < 1e-12 {
                    return None;
                }
                let s = origin - a;
                let u = s.dot(h) / det;
                let q = s.cross(e1);
                let v = dir.dot(q) / det;
                let d = e2.dot(q) / det;
                (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && d > 0.0).then_some((d, i))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
    }

    /// Returns a new mesh with every vertex transformed by `t`.
    pub fn transformed(&self, t: &crate::scene::Transform) -> Mesh {
        Mesh {
            vertices: self.vertices.iter().map(|v| t.apply_point(*v)).collect(),
            // A mirroring transform would turn the mesh inside out.
            triangles: if t.matrix().matrix3.determinant() < 0.0 {
                Arc::new(self.triangles.iter().map(|&[a, b, c]| [a, c, b]).collect())
            } else {
                self.triangles.clone()
            },
        }
    }
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    /// Minimum corner.
    pub min: Vec3,
    /// Maximum corner.
    pub max: Vec3,
}

impl Aabb {
    /// Merges two boxes into their union.
    pub fn merge(self, other: Self) -> Self {
        Aabb {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    /// Centre point.
    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Side lengths.
    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }
}
