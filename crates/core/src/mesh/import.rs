//! Mesh import: STL (binary + ASCII), OBJ and 3MF.
//!
//! Every importer validates the result and returns a clear [`Error`] for
//! malformed files. File size and triangle-count limits come from
//! [`crate::error`].

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use glam::Vec3;

use crate::error::{Error, MAX_3MF_UNCOMPRESSED, MAX_FILE_SIZE, MAX_TRIANGLES, MeshError, Result};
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
    let mut reader = BufReader::new(open(path)?);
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
/// applied, so the resulting meshes are in world-space millimetres. Objects may
/// live in other model parts of the archive (production extension `p:path`), as
/// Bambu Studio and OrcaSlicer write them.
pub fn import_3mf(path: impl AsRef<Path>) -> Result<Scene> {
    let path = path.as_ref();
    check_file(path)?;
    let package = Package::read(path)?;
    let root = &package.parts[&package.root];
    let unit = Transform::scale(root.unit.millimetres());
    let mut scene = Scene::new();
    let mut add = |id, part: &Option<String>, t, name: Option<&String>, fallback| -> Result<()> {
        let mut mesh = Mesh::default();
        let part = part.as_deref().map_or(package.root.clone(), part_key);
        let obj = package.resolve(&part, id, unit.then(t), &mut Vec::new(), &mut mesh)?;
        mesh.validate_context(path)?;
        let name = name.or(obj.name.as_ref()).cloned().unwrap_or(fallback);
        scene.add(name, mesh);
        Ok(())
    };
    // Only the root part's build counts; other parts just supply objects.
    for (i, item) in root.build.item.iter().enumerate() {
        let t = transform_from_3mf(item.transform);
        let fallback = format!("item_{}", i + 1);
        add(
            item.objectid,
            &item.path,
            t,
            item.partnumber.as_ref(),
            fallback,
        )?;
    }
    if root.build.item.is_empty() {
        // No build items: fall back to all resource objects that have meshes.
        for obj in root.resources.object.iter().filter(|o| o.mesh.is_some()) {
            let fallback = format!("object_{}", obj.id);
            add(obj.id, &None, Transform::identity(), None, fallback)?;
        }
    }
    if scene.is_empty() {
        return Err(Error::Mesh {
            path: path.display().to_string(),
            source: MeshError::NoVertices,
        });
    }
    Ok(scene)
}

/// The subset of the 3MF XML the importer uses. Attribute and element names are
/// matched without their namespace prefix, so `path` is `p:path`.
mod xml {
    use serde::Deserialize;

    #[derive(Deserialize)]
    pub struct Relationships {
        #[serde(rename = "Relationship", default)]
        pub relationship: Vec<Relationship>,
    }

    #[derive(Deserialize)]
    pub struct Relationship {
        #[serde(rename = "@Target")]
        pub target: String,
        #[serde(rename = "@Type")]
        pub kind: String,
    }

    #[derive(Deserialize)]
    pub struct Model {
        #[serde(rename = "@unit", default)]
        pub unit: Unit,
        pub resources: Resources,
        pub build: Build,
    }

    #[derive(Deserialize, Default, Clone, Copy)]
    #[serde(rename_all = "lowercase")]
    pub enum Unit {
        Micron,
        #[default]
        Millimeter,
        Centimeter,
        Inch,
        Foot,
        Meter,
    }

    impl Unit {
        pub fn millimetres(self) -> f32 {
            match self {
                Unit::Micron => 0.001,
                Unit::Millimeter => 1.0,
                Unit::Centimeter => 10.0,
                Unit::Inch => 25.4,
                Unit::Foot => 304.8,
                Unit::Meter => 1000.0,
            }
        }
    }

    #[derive(Deserialize)]
    pub struct Resources {
        #[serde(default)]
        pub object: Vec<Object>,
    }

    #[derive(Deserialize)]
    pub struct Object {
        #[serde(rename = "@id")]
        pub id: usize,
        #[serde(rename = "@name")]
        pub name: Option<String>,
        pub mesh: Option<Mesh>,
        pub components: Option<Components>,
    }

    #[derive(Deserialize)]
    pub struct Components {
        #[serde(default)]
        pub component: Vec<Reference>,
    }

    #[derive(Deserialize)]
    pub struct Build {
        #[serde(default)]
        pub item: Vec<Reference>,
    }

    /// A build item or a component.
    #[derive(Deserialize)]
    pub struct Reference {
        #[serde(rename = "@objectid")]
        pub objectid: usize,
        #[serde(rename = "@path")]
        pub path: Option<String>,
        #[serde(rename = "@transform")]
        pub transform: Option<[f32; 12]>,
        #[serde(rename = "@partnumber")]
        pub partnumber: Option<String>,
    }

    #[derive(Deserialize)]
    pub struct Mesh {
        pub vertices: Vertices,
        pub triangles: Triangles,
    }

    #[derive(Deserialize)]
    pub struct Vertices {
        #[serde(default)]
        pub vertex: Vec<Vertex>,
    }

    #[derive(Deserialize)]
    pub struct Vertex {
        #[serde(rename = "@x")]
        pub x: f32,
        #[serde(rename = "@y")]
        pub y: f32,
        #[serde(rename = "@z")]
        pub z: f32,
    }

    #[derive(Deserialize)]
    pub struct Triangles {
        #[serde(default)]
        pub triangle: Vec<Triangle>,
    }

    #[derive(Deserialize)]
    pub struct Triangle {
        #[serde(rename = "@v1")]
        pub v1: usize,
        #[serde(rename = "@v2")]
        pub v2: usize,
        #[serde(rename = "@v3")]
        pub v3: usize,
    }
}

/// The model parts of a 3MF archive that the root part needs, by [`part_key`].
struct Package {
    /// The 3MF file, for error messages.
    path: String,
    root: String,
    parts: HashMap<String, xml::Model>,
}

impl Package {
    fn read(path: &Path) -> Result<Self> {
        let path_str = path.display().to_string();
        let fail = |e: String| Error::io(path_str.clone(), std::io::Error::other(e));
        let mut zip =
            zip::ZipArchive::new(BufReader::new(open(path)?)).map_err(|e| fail(e.to_string()))?;
        let mut budget = MAX_3MF_UNCOMPRESSED;

        const MODEL_REL: &str = "http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel";
        let rels: xml::Relationships =
            read_part(&mut zip, "_rels/.rels", &mut budget).map_err(fail)?;
        let root = rels
            .relationship
            .iter()
            .find(|r| r.kind == MODEL_REL)
            .map(|r| part_key(&r.target))
            .ok_or_else(|| fail("the archive names no 3D model part".into()))?;

        let mut parts = HashMap::new();
        let mut wanted = vec![root.clone()];
        while let Some(part) = wanted.pop() {
            if parts.contains_key(&part) {
                continue;
            }
            let model: xml::Model = read_part(&mut zip, &part, &mut budget).map_err(fail)?;
            let components = model.resources.object.iter().flat_map(|o| &o.components);
            let references = components
                .flat_map(|c| &c.component)
                .chain(&model.build.item);
            wanted.extend(references.filter_map(|r| r.path.as_deref().map(part_key)));
            parts.insert(part, model);
        }
        Ok(Package {
            path: path_str,
            root,
            parts,
        })
    }

    /// Appends object `id` of `part` (mesh and/or components) to `out` and
    /// returns it. `parents` holds the objects being resolved, to stop cycles.
    fn resolve<'a>(
        &'a self,
        part: &str,
        id: usize,
        transform: Transform,
        parents: &mut Vec<(String, usize)>,
        out: &mut Mesh,
    ) -> Result<&'a xml::Object> {
        // Object ids are only unique within one part.
        let model = &self.parts[part];
        let obj = model
            .resources
            .object
            .iter()
            .find(|o| o.id == id)
            .ok_or_else(|| Error::Missing3DfObject {
                path: self.path.clone(),
                part: part.to_string(),
                id,
            })?;
        if parents.iter().any(|(p, i)| p == part && *i == id) {
            return Err(Error::io(
                self.path.clone(),
                std::io::Error::other(format!("object id {id} in part '{part}' contains itself")),
            ));
        }
        if let Some(mesh) = &obj.mesh {
            self.append(mesh, transform, out)?;
        }
        parents.push((part.to_string(), id));
        for c in obj.components.iter().flat_map(|c| &c.component) {
            let child = c.path.as_deref().map_or(part.to_string(), part_key);
            // A part may use another unit than the one referring to it.
            let unit = self.parts[&child].unit.millimetres() / model.unit.millimetres();
            let t = transform
                .then(transform_from_3mf(c.transform))
                .then(Transform::scale(unit));
            self.resolve(&child, c.objectid, t, parents, out)?;
        }
        parents.pop();
        Ok(obj)
    }

    fn append(&self, mesh: &xml::Mesh, transform: Transform, out: &mut Mesh) -> Result<()> {
        let fail = |source| Error::Mesh {
            path: self.path.clone(),
            source,
        };
        let base = out.vertices.len() as u32;
        let count = mesh.vertices.vertex.len();
        // Checked here as well as in `validate`: nested components can multiply
        // a small file into a huge mesh.
        let total = out.triangles.len() + mesh.triangles.triangle.len();
        if total > MAX_TRIANGLES || out.vertices.len() + count > 3 * MAX_TRIANGLES {
            return Err(fail(MeshError::TooManyTriangles {
                count: total,
                limit: MAX_TRIANGLES,
            }));
        }
        let vertices = mesh.vertices.vertex.iter();
        out.vertices
            .extend(vertices.map(|v| transform.apply_point(Vec3::new(v.x, v.y, v.z))));
        for t in &mesh.triangles.triangle {
            let index = t.v1.max(t.v2).max(t.v3);
            if index >= count {
                return Err(fail(MeshError::IndexOutOfBounds {
                    triangle: out.triangles.len(),
                    index,
                    count,
                }));
            }
            out.triangles_mut()
                .push([t.v1, t.v2, t.v3].map(|v| base + v as u32));
        }
        Ok(())
    }
}

/// Part names are absolute; ZIP entries have no leading slash.
fn part_key(name: &str) -> String {
    name.trim_start_matches('/').to_string()
}

/// Parses one XML part of a 3MF archive, taking its size off `budget`.
fn read_part<T: serde::de::DeserializeOwned>(
    zip: &mut zip::ZipArchive<BufReader<File>>,
    part: &str,
    budget: &mut u64,
) -> std::result::Result<T, String> {
    // OPC part names are case-insensitive.
    let index = (0..zip.len())
        .find(|&i| matches!(zip.name_for_index(i), Some(Ok(n)) if part_key(&n).eq_ignore_ascii_case(part)))
        .ok_or_else(|| format!("part '{part}' is missing from the archive"))?;
    let file = zip.by_index(index).map_err(|e| format!("{part}: {e}"))?;
    let size = file.size();
    *budget = budget
        .checked_sub(size)
        .ok_or_else(|| format!("the archive unpacks to more than {MAX_3MF_UNCOMPRESSED} bytes"))?;
    // `take`: the size in the ZIP header may be a lie.
    quick_xml::de::from_reader(BufReader::new(file.take(size))).map_err(|e| format!("{part}: {e}"))
}

/// Converts a 3MF transform into a [`Transform`]. 3MF lists a 4x3 matrix for row
/// vectors, so each group of three is one of our columns, translation last.
fn transform_from_3mf(t: Option<[f32; 12]>) -> Transform {
    t.map_or(Transform::identity(), |t| {
        Transform(glam::Affine3A::from_cols_array(&t))
    })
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
