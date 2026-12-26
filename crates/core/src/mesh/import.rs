//! Mesh import: STL (binary + ASCII), OBJ and 3MF.
//!
//! Every importer validates the result and returns a clear [`Error`] for
//! malformed files. File size and triangle-count limits come from
//! [`crate::error`].

use std::fs::File;
use std::path::Path;

use glam::Vec3;

use crate::error::{Error, MAX_FILE_SIZE, MAX_TRIANGLES, MeshError, Result};
use crate::mesh::Mesh;
use crate::scene::{Scene, Transform};

/// Imports a file into a [`Scene`], dispatching on the extension.
///
/// - `.stl` → one object named after the file.
/// - `.obj` → one object per `o`/`g` group.
/// - `.3mf` → one object per build item, with units and (nested) component
///   transforms applied.
pub fn import_scene(path: impl AsRef<Path>) -> Result<Scene> {
    let path = path.as_ref();
    check_file(path)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "stl" => {
            let mesh = import_stl(path)?;
            let mut scene = Scene::new();
            scene.add(file_stem(path), mesh);
            Ok(scene)
        }
        "obj" => import_obj(path),
        "3mf" => import_3mf(path),
        other => Err(Error::UnsupportedFormat {
            path: path.display().to_string(),
            ext: other.to_string(),
        }),
    }
}

/// Imports an STL file (binary or ASCII) into a single [`Mesh`].
pub fn import_stl(path: impl AsRef<Path>) -> Result<Mesh> {
    let path = path.as_ref();
    check_file(path)?;
    let mut file = open(path)?;
    let indexed =
        stl_io::read_stl(&mut file).map_err(|e| Error::io(path.display().to_string(), e))?;
    let mesh = mesh_from_indexed_stl(path, &indexed)?;
    mesh.validate_context(path)?;
    Ok(mesh)
}

/// Imports an OBJ file into a [`Scene`], one object per group.
pub fn import_obj(path: impl AsRef<Path>) -> Result<Scene> {
    let path = path.as_ref();
    check_file(path)?;
    // Materials are not used, and a file must not make us open the paths it names.
    let no_materials = |_: &Path| Ok(Default::default());
    let mut reader = std::io::BufReader::new(open(path)?);
    let loaded = tobj::load_obj_buf(&mut reader, &tobj::GPU_LOAD_OPTIONS, no_materials);
    let (models, _materials) = loaded.map_err(|e| {
        Error::io(
            path.display().to_string(),
            std::io::Error::other(e.to_string()),
        )
    })?;
    let mut scene = Scene::new();
    if models.is_empty() {
        return Err(Error::Mesh {
            path: path.display().to_string(),
            source: MeshError::NoVertices,
        });
    }
    for (i, model) in models.into_iter().enumerate() {
        let mesh = mesh_from_tobj(model.mesh)?;
        mesh.validate_context(path)?;
        let name = if model.name.trim().is_empty() {
            format!("object_{}", i + 1)
        } else {
            model.name.clone()
        };
        scene.add(name, mesh);
    }
    Ok(scene)
}

/// Imports a 3MF file into a [`Scene`], one object per build item.
///
/// Unit scale, build-item transforms and nested component transforms are all
/// applied, so the resulting meshes are in world-space millimetres.
pub fn import_3mf(path: impl AsRef<Path>) -> Result<Scene> {
    let path = path.as_ref();
    check_file(path)?;
    let file = open(path)?;
    let models = threemf::read(file).map_err(|e| {
        Error::io(
            path.display().to_string(),
            std::io::Error::other(e.to_string()),
        )
    })?;
    let mut scene = Scene::new();
    let path_str = path.display().to_string();
    for model in models.into_iter() {
        let scale = unit_scale(&model.unit);
        // Index resources by object id for fast component lookup.
        let mut by_id: std::collections::HashMap<usize, &threemf::model::Object> =
            std::collections::HashMap::new();
        for obj in &model.resources.object {
            by_id.insert(obj.id, obj);
        }
        if model.build.item.is_empty() {
            // No build items: fall back to all resource objects that have meshes.
            for obj in &model.resources.object {
                if obj.mesh.is_some() {
                    let mut mesh = Mesh::default();
                    resolve_object(
                        obj,
                        Transform::identity(),
                        scale,
                        &by_id,
                        &path_str,
                        &mut mesh,
                    )?;
                    mesh.validate_context(path)?;
                    let name = obj
                        .name
                        .clone()
                        .unwrap_or_else(|| format!("object_{}", obj.id));
                    scene.add(name, mesh);
                }
            }
        } else {
            for (bi, item) in model.build.item.iter().enumerate() {
                let obj = by_id
                    .get(&item.objectid)
                    .ok_or_else(|| Error::Missing3DfObject {
                        path: path_str.clone(),
                        id: item.objectid,
                    })?;
                let t = item
                    .transform
                    .map(transform_from_3mf)
                    .unwrap_or_else(Transform::identity);
                let mut mesh = Mesh::default();
                resolve_object(obj, t, scale, &by_id, &path_str, &mut mesh)?;
                mesh.validate_context(path)?;
                let name = item
                    .partnumber
                    .clone()
                    .or_else(|| obj.name.clone())
                    .unwrap_or_else(|| format!("item_{}", bi + 1));
                scene.add(name, mesh);
            }
        }
    }
    if scene.is_empty() {
        return Err(Error::Mesh {
            path: path_str,
            source: MeshError::NoVertices,
        });
    }
    Ok(scene)
}

/// Recursively resolves a 3MF object (mesh and/or components) into `out`,
/// applying `transform` and the unit `scale`.
fn resolve_object(
    obj: &threemf::model::Object,
    transform: Transform,
    scale: f32,
    by_id: &std::collections::HashMap<usize, &threemf::model::Object>,
    path: &str,
    out: &mut Mesh,
) -> Result<()> {
    if let Some(mesh) = &obj.mesh {
        let base = out.vertices.len() as u32;
        for v in &mesh.vertices.vertex {
            let p = Vec3::new(v.x as f32, v.y as f32, v.z as f32);
            out.vertices.push(transform.apply_point(p) * scale);
        }
        let n_local = mesh.vertices.vertex.len();
        for t in &mesh.triangles.triangle {
            if t.v1 >= n_local || t.v2 >= n_local || t.v3 >= n_local {
                return Err(Error::Mesh {
                    path: path.to_string(),
                    source: MeshError::IndexOutOfBounds {
                        triangle: out.triangles.len(),
                        index: t.v1.max(t.v2).max(t.v3),
                        count: n_local,
                    },
                });
            }
            out.triangles
                .push([base + t.v1 as u32, base + t.v2 as u32, base + t.v3 as u32]);
        }
    }
    if let Some(components) = &obj.components {
        for c in &components.component {
            let child = by_id
                .get(&c.objectid)
                .ok_or_else(|| Error::Missing3DfObject {
                    path: path.to_string(),
                    id: c.objectid,
                })?;
            let ct = c
                .transform
                .map(transform_from_3mf)
                .unwrap_or_else(Transform::identity);
            resolve_object(child, transform.then(ct), scale, by_id, path, out)?;
        }
    }
    Ok(())
}

/// Converts a 3MF unit to a millimetre scale factor.
fn unit_scale(unit: &threemf::model::Unit) -> f32 {
    match unit {
        threemf::model::Unit::Micron => 0.001,
        threemf::model::Unit::Millimeter => 1.0,
        threemf::model::Unit::Centimeter => 10.0,
        threemf::model::Unit::Inch => 25.4,
        threemf::model::Unit::Foot => 304.8,
        threemf::model::Unit::Meter => 1000.0,
    }
}

/// Converts a 3MF `[f64; 12]` row-major 3×4 transform into a [`Transform`].
fn transform_from_3mf(t: [f64; 12]) -> Transform {
    use glam::{Mat4, Vec4};
    let m = Mat4::from_cols(
        Vec4::new(t[0] as f32, t[4] as f32, t[8] as f32, 0.0),
        Vec4::new(t[1] as f32, t[5] as f32, t[9] as f32, 0.0),
        Vec4::new(t[2] as f32, t[6] as f32, t[10] as f32, 0.0),
        Vec4::new(t[3] as f32, t[7] as f32, t[11] as f32, 1.0),
    );
    Transform(glam::Affine3A::from_mat4(m))
}

/// Converts an [`stl_io::IndexedMesh`] into our [`Mesh`].
fn mesh_from_indexed_stl(path: &Path, indexed: &stl_io::IndexedMesh) -> Result<Mesh> {
    let vertices: Vec<Vec3> = indexed
        .vertices
        .iter()
        .map(|v| Vec3::new(v.0[0], v.0[1], v.0[2]))
        .collect();
    let triangles: Vec<[u32; 3]> = indexed
        .faces
        .iter()
        .map(|f| {
            [
                f.vertices[0] as u32,
                f.vertices[1] as u32,
                f.vertices[2] as u32,
            ]
        })
        .collect();
    let _ = path;
    Ok(Mesh::new(vertices, triangles))
}

/// Converts a [`tobj::Mesh`] into our [`Mesh`].
fn mesh_from_tobj(tobj_mesh: tobj::Mesh) -> Result<Mesh> {
    let vertices: Vec<Vec3> = tobj_mesh
        .positions
        .chunks(3)
        .map(|c| Vec3::new(c[0], c[1], c[2]))
        .collect();
    let mut triangles = Vec::with_capacity(tobj_mesh.indices.len() / 3);
    for chunk in tobj_mesh.indices.chunks(3) {
        if chunk.len() == 3 {
            triangles.push([chunk[0], chunk[1], chunk[2]]);
        }
    }
    if triangles.is_empty() && !tobj_mesh.indices.is_empty() {
        return Err(Error::Mesh {
            path: String::new(),
            source: MeshError::NoTriangles,
        });
    }
    Ok(Mesh::new(vertices, triangles))
}

/// Checks that the file exists, is non-empty and within the size limit.
fn check_file(path: &Path) -> Result<()> {
    let meta = std::fs::metadata(path).map_err(|e| Error::io(path.display().to_string(), e))?;
    if meta.len() == 0 {
        return Err(Error::EmptyFile {
            path: path.display().to_string(),
        });
    }
    if meta.len() > MAX_FILE_SIZE {
        return Err(Error::FileTooLarge {
            path: path.display().to_string(),
            size: meta.len(),
            limit: MAX_FILE_SIZE,
        });
    }
    Ok(())
}

/// Opens a file for reading.
fn open(path: &Path) -> Result<File> {
    File::open(path).map_err(|e| Error::io(path.display().to_string(), e))
}

/// File stem used as a default object name.
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("model")
        .to_string()
}

/// Extension trait adding path-context validation to [`Mesh`].
trait MeshValidateContext {
    fn validate_context(&self, path: &std::path::Path) -> Result<()>;
}

impl MeshValidateContext for Mesh {
    fn validate_context(&self, path: &std::path::Path) -> Result<()> {
        self.validate().map_err(|e| Error::Mesh {
            path: path.display().to_string(),
            source: e,
        })
    }
}

// Keep the triangle limit referenced so the constant is part of the public
// surface even when a future change stops using it directly here.
const _ASSERT_MAX_TRIANGLES: usize = MAX_TRIANGLES;
