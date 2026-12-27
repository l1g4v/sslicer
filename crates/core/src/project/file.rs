//! Project files (`.sslicer`): an uncompressed ZIP with `project.toml` and one
//! binary mesh per part. Support geometry is rebuilt from its anchors on open.

use std::io::{Cursor, Read, Seek, Write};
use std::path::Path;

use glam::Vec3;
use serde::{Deserialize, Serialize};
use zip::write::{SimpleFileOptions, ZipWriter};

use super::{Item, Project, Settings, bad};
use crate::error::{Error, MAX_FILE_SIZE, Result};
use crate::export::{check_target, write_atomic};
use crate::mesh::Mesh;
use crate::prep::hollow::DrainHole;
use crate::profile::Resin;
use crate::support::SupportSet;

/// File extension without the dot.
pub const EXTENSION: &str = "sslicer";
const VERSION: u32 = 1;
/// Projects with editable holes: older builds would silently drop them. 2 is
/// left to the multi-plate format.
const HOLES_VERSION: u32 = 3;

/// Choices saved next to the parts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    /// Printer profile id.
    pub printer: Option<String>,
    /// Resin profile with any changes made to it.
    pub resin: Option<Resin>,
    /// Modifier options; absent in older projects.
    #[serde(default)]
    pub settings: Option<Settings>,
}

#[derive(Serialize, Deserialize)]
struct Head {
    version: u32,
    #[serde(default)]
    setup: Setup,
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Serialize, Deserialize)]
struct Part {
    id: u32,
    name: String,
    plate: usize,
    supports: Option<SupportSet>,
    /// Cut into the stored mesh again on open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holes: Vec<DrainHole>,
}

fn mesh_name(index: usize) -> String {
    format!("mesh/{index}.bin")
}

/// Vertex count, vertices, triangles; little endian.
fn encode(mesh: &Mesh) -> Vec<u8> {
    let mut out = (mesh.vertices.len() as u32).to_le_bytes().to_vec();
    out.extend((mesh.vertices.iter()).flat_map(|v| v.to_array().map(f32::to_le_bytes).concat()));
    out.extend((mesh.triangles.iter()).flat_map(|t| t.map(u32::to_le_bytes).concat()));
    out
}

fn decode(bytes: &[u8]) -> Option<Mesh> {
    let (count, rest) = bytes.split_first_chunk::<4>()?;
    let split = (u32::from_le_bytes(*count) as usize).checked_mul(12)?;
    let (vertices, triangles) = rest.split_at_checked(split)?;
    let (vertices, _) = vertices.as_chunks::<4>().0.as_chunks::<3>();
    let (triangles, extra) = triangles.as_chunks::<12>();
    if !extra.is_empty() {
        return None;
    }
    let mesh = Mesh::new(
        (vertices.iter())
            .map(|v| Vec3::from(v.map(f32::from_le_bytes)))
            .collect(),
        (triangles
            .as_flattened()
            .as_chunks::<4>()
            .0
            .as_chunks::<3>()
            .0
            .iter())
        .map(|t| t.map(u32::from_le_bytes))
        .collect(),
    );
    let sane =
        mesh.validate().is_ok() && (mesh.vertices.iter()).all(|v| v.abs().max_element() <= 1e5);
    sane.then_some(mesh)
}

impl Project {
    /// Saves everything needed to go on later.
    pub fn save(&self, setup: &Setup, path: &Path, overwrite: bool) -> Result<()> {
        check_target(path, overwrite)?;
        if let Some(s) = &setup.settings {
            s.validate().map_err(bad)?;
        }
        let head = Head {
            version: if self.items.iter().any(|i| !i.holes.is_empty()) {
                HOLES_VERSION
            } else {
                VERSION
            },
            setup: setup.clone(),
            parts: (self.items.iter())
                .map(|i| Part {
                    id: i.id,
                    name: i.name.clone(),
                    plate: i.plate,
                    supports: i.supports.as_ref().map(|s| s.set.clone()),
                    holes: i.holes.clone(),
                })
                .collect(),
        };
        let fail = |e: &dyn std::fmt::Display| bad(format!("cannot save the project: {e}"));
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut add = |name: &str, data: &[u8]| -> Result<()> {
            zip.start_file(name, stored).map_err(|e| fail(&e))?;
            zip.write_all(data).map_err(|e| fail(&e))
        };
        let text = toml::to_string(&head).map_err(|e| fail(&e))?;
        add("project.toml", text.as_bytes())?;
        for (n, item) in self.items.iter().enumerate() {
            add(&mesh_name(n), &encode(item.source()))?;
        }
        let bytes = zip.finish().map_err(|e| fail(&e))?.into_inner();
        write_atomic(path, &bytes)
    }

    /// Opens a saved project and rebuilds its supports.
    pub fn open(path: &Path) -> Result<(Project, Setup)> {
        let io = |e| Error::io(path.display().to_string(), e);
        let broken = |what: &str| bad(format!("{}: {what}", path.display()));
        let file = std::fs::File::open(path).map_err(io)?;
        let size = file.metadata().map_err(io)?.len();
        if size > MAX_FILE_SIZE {
            return Err(Error::FileTooLarge {
                path: path.display().to_string(),
                size,
                limit: MAX_FILE_SIZE,
            });
        }
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
            .map_err(|_| broken("not an sslicer project"))?;
        // Entries are stored as they are, so together they cannot exceed the file.
        let mut left = size;
        let head = read(&mut zip, "project.toml", &mut left)
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| broken("not an sslicer project"))?;
        let head: Head =
            toml::from_str(&head).map_err(|e| broken(&format!("damaged project: {e}")))?;
        if ![VERSION, HOLES_VERSION].contains(&head.version) {
            return Err(broken("made by a newer version of sslicer"));
        }
        if let Some(resin) = &head.setup.resin {
            resin.validate().map_err(|e| broken(&e))?;
        }
        if let Some(s) = &head.setup.settings {
            s.validate().map_err(|e| broken(&e))?;
        }
        let mut project = Project::default();
        let count = head.parts.len();
        for (n, part) in head.parts.into_iter().enumerate() {
            let mesh = read(&mut zip, &mesh_name(n), &mut left)
                .and_then(|b| decode(&b))
                .ok_or_else(|| broken(&format!("the mesh of \"{}\" is damaged", part.name)))?;
            let min_z = mesh.bounds().map_or(0.0, |b| b.min.z);
            if part.plate > count || part.id >= u32::MAX / 2 || project.get(part.id).is_ok() {
                return Err(broken("damaged project: bad part id or plate"));
            }
            let mut item = Item {
                id: part.id,
                name: part.name,
                mesh: Default::default(),
                supports: None,
                plate: part.plate,
                defects: (0, 0),
                holes: Vec::new(),
                source: None,
            };
            item.set_mesh(mesh);
            if !part.holes.is_empty() {
                for h in &part.holes {
                    h.validate().map_err(|e| broken(&e))?;
                }
                // `set_mesh` rested the mesh on the plate; the holes follow.
                let dz = item.mesh.bounds().map_or(0.0, |b| b.min.z) - min_z;
                let holes = part.holes.iter().map(|h| DrainHole {
                    position: h.position + Vec3::Z * dz,
                    ..*h
                });
                item.compose(item.mesh.clone(), holes.collect())?;
            }
            project.items.push(item);
            project.next_id = project.next_id.max(part.id);
            if let Some(set) = part.supports {
                project.set_supports(part.id, set)?;
            }
        }
        Ok((project, head.setup))
    }
}

/// One entry, taking its size from the budget `left`.
fn read<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    left: &mut u64,
) -> Option<Vec<u8>> {
    let entry = zip.by_name(name).ok()?;
    *left = left.checked_sub(entry.size())?;
    let mut out = Vec::new();
    let size = entry.size();
    entry.take(size).read_to_end(&mut out).ok()?;
    Some(out)
}
