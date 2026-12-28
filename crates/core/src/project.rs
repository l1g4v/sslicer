//! A print job being prepared: the document shared by the GUI and the MCP server.
//!
//! A [`Project`] holds world-space parts, each with optional supports, spread
//! over one or more beds (build plates). A bed is a named slice of the build
//! volume holding its own parts; [`Project::beds`] lists them in order and
//! [`Project::active_bed`] marks the one being worked on. A project always
//! keeps at least one bed. Parts always rest on their bed's plate (Z=0) or
//! stand on their supports. Meshes are behind [`Arc`], so cloning a project is
//! cheap: callers run slow operations on a clone in a worker thread and swap it
//! in on success, which also gives snapshot undo.

mod file;
mod settings;

use std::path::Path;
use std::sync::Arc;

use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::export::{self, Writer};
use crate::mesh::export::export_stl;
use crate::mesh::import::import_scene;
use crate::mesh::{Aabb, Mesh};
use crate::prep::arrange::arrange;
use crate::prep::history::Snapshot;
use crate::prep::hollow::{DrainHole, HollowOptions, auto_holes, closed_cavities, drill, hollow};
use crate::prep::orient::{OrientWeights, Orientation, auto_orient};
use crate::prep::repair::{RepairOptions, RepairReport, repair};
use crate::prep::split::{SplitOptions, SplitPlan, apply_split, plan_split};
use crate::prep::{edge_defects, volume};
use crate::profile::{Format, Printer, Resin};
use crate::scene::{Scene, Transform};
use crate::slice::{JobCtx, Layer, Run, SliceOptions, SliceStats, slice};
use crate::support::{Cup, Island, Region, Report, SupportParams, SupportSet, Surface};
use crate::support::{find_cups, find_islands};
use crate::support::{geom, lift, validate_on};

pub use file::{EXTENSION, Setup};
pub use settings::Settings;

/// Generated supports of one part.
#[derive(Debug, Clone)]
pub struct Supported {
    /// Anchors and parameters; edit a copy and pass it to [`Project::set_supports`].
    pub set: SupportSet,
    /// Support geometry including the raft.
    pub mesh: Arc<Mesh>,
    /// True for the lattice structure, false for bars/trees.
    pub lattice: bool,
    /// Checks made when the supports were built.
    pub report: Report,
}

/// One part.
#[derive(Debug, Clone)]
pub struct Item {
    /// Stable id within the project.
    pub id: u32,
    /// Display name.
    pub name: String,
    /// World-space mesh, resting on the plate or lifted onto its supports.
    pub mesh: Arc<Mesh>,
    /// Supports, if generated.
    pub supports: Option<Arc<Supported>>,
    /// Plate index; each plate is sliced and exported on its own.
    pub plate: usize,
    /// Open and over-shared edges; not `(0, 0)` means the mesh needs repair.
    pub defects: (usize, usize),
    /// Editable holes, already cut into `mesh`; change them with
    /// [`Project::set_holes`].
    pub holes: Vec<DrainHole>,
    /// `mesh` without the holes; `None` when there are none.
    source: Option<Arc<Mesh>>,
}

impl Item {
    /// Bounds of the part and its supports.
    pub fn bounds(&self) -> Aabb {
        let part = self.mesh.bounds().unwrap_or(Aabb {
            min: Vec3::ZERO,
            max: Vec3::ZERO,
        });
        match self.supports.as_ref().and_then(|s| s.mesh.bounds()) {
            Some(b) => part.merge(b),
            None => part,
        }
    }

    /// The surface the holes are cut from; `mesh` itself when there are none.
    pub fn source(&self) -> &Arc<Mesh> {
        self.source.as_ref().unwrap_or(&self.mesh)
    }

    /// True when the item leaves the printer's build volume.
    pub fn out_of_bounds(&self, printer: &Printer) -> bool {
        !export::fits(&self.bounds(), printer)
    }

    /// Replaces the geometry; old supports no longer match, so they go.
    fn set_mesh(&mut self, mesh: Mesh) {
        self.defects = edge_defects(&mesh);
        self.mesh = Arc::new(lift(&mesh, 0.0));
        (self.supports, self.source, self.holes) = (None, None, Vec::new());
    }

    /// Cuts `holes` into `source` and rests the result on the plate. Removes
    /// supports. Nothing changes on error.
    fn compose(&mut self, source: Arc<Mesh>, holes: Vec<DrainHole>) -> Result<()> {
        if holes.is_empty() {
            self.mesh = source;
            self.source = None;
        } else {
            let mesh = drill(&source, &holes)?;
            if mesh.triangles.is_empty() {
                return Err(bad("the holes would remove the whole part"));
            }
            self.mesh = Arc::new(mesh);
            self.source = Some(source);
        }
        self.holes = holes;
        self.defects = edge_defects(&self.mesh);
        self.supports = None;
        self.rest_at(0.0);
        Ok(())
    }

    /// Moves mesh, source and holes up or down so the mesh starts at `z`.
    fn rest_at(&mut self, z: f32) {
        let dz = z - self.mesh.bounds().map_or(z, |b| b.min.z);
        if dz == 0.0 {
            return;
        }
        self.mesh = Arc::new(lift(&self.mesh, z));
        if let Some(s) = &mut self.source {
            let up = Vec3::Z * dz;
            *s = Arc::new(s.with_vertices(s.vertices.iter().map(|&v| v + up).collect()));
        }
        self.holes.iter_mut().for_each(|h| h.position.z += dz);
    }

    /// Moves part and supports by a translation in XY and/or a turn about Z.
    fn carry(&mut self, t: &Transform) {
        // Z is copied, not computed, so everything stays exactly on the plate.
        let at = |p: Vec3| t.apply_point(p).truncate().extend(p.z);
        let moved =
            |m: &Mesh| Arc::new(m.with_vertices(m.vertices.iter().map(|&v| at(v)).collect()));
        self.mesh = moved(&self.mesh);
        self.source = self.source.as_deref().map(moved);
        for h in &mut self.holes {
            h.position = at(h.position);
            h.direction = t.apply_vector(h.direction);
        }
        if let Some(old) = &self.supports {
            let mut s = Supported::clone(old);
            s.mesh = moved(&s.mesh);
            for a in &mut s.set.anchors {
                a.pos = at(a.pos);
                a.normal = t.apply_vector(a.normal);
            }
            s.set.tombstones.iter_mut().for_each(|p| *p = at(*p));
            for z in &mut s.set.zones {
                let (a, b) = (at(z.min), at(z.max));
                *z = Region {
                    min: a.min(b),
                    max: a.max(b),
                };
            }
            let r = &mut s.report;
            r.islands.iter_mut().for_each(|i| i.pos = at(i.pos));
            r.unsupported_minima.iter_mut().for_each(|p| *p = at(*p));
            r.no_room.iter_mut().for_each(|p| *p = at(*p));
            r.unrouted.iter_mut().for_each(|u| u.pos = at(u.pos));
            for c in &mut r.collisions {
                (c.a, c.b) = (at(c.a), at(c.b));
            }
            self.supports = Some(Arc::new(s));
        }
    }
}

/// One build plate ("bed") of a project. Each bed holds its own set of parts
/// and is sliced and exported on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bed {
    /// Display name; the user can rename it.
    pub name: String,
}

impl Bed {
    /// A bed with the given name.
    pub fn new(name: impl Into<String>) -> Self {
        Bed { name: name.into() }
    }

    /// A generated bed named "Bed N", counting from 1.
    pub fn numbered(n: usize) -> Self {
        Bed {
            name: format!("Bed {n}"),
        }
    }
}

/// Parts, supports and beds. See the module docs.
#[derive(Debug, Clone)]
pub struct Project {
    /// All parts, in import order. `Item.plate` is the index of the bed the
    /// part is on.
    pub items: Vec<Item>,
    /// The beds (build plates), in order; never empty.
    pub beds: Vec<Bed>,
    /// Index of the bed being worked on.
    pub active_bed: usize,
    next_id: u32,
}

impl Default for Project {
    fn default() -> Self {
        Project {
            items: Vec::new(),
            beds: vec![Bed::numbered(1)],
            active_bed: 0,
            next_id: 0,
        }
    }
}

impl Snapshot for Project {
    fn blocks(&self) -> Vec<(usize, usize)> {
        let meshes = self.items.iter().flat_map(|i| {
            let supports = i.supports.as_ref().map(|s| &s.mesh);
            [Some(&i.mesh), i.source.as_ref(), supports]
        });
        let blocks = meshes.flatten().flat_map(|m| {
            let (v, t) = (m.vertices.as_slice(), m.triangles.as_slice());
            [
                (v.as_ptr().addr(), size_of_val(v)),
                (t.as_ptr().addr(), size_of_val(t)),
            ]
        });
        blocks.collect()
    }
}

fn bad(message: impl Into<String>) -> Error {
    Error::Prep(message.into())
}

impl Project {
    /// The item with this id.
    pub fn get(&self, id: u32) -> Result<&Item> {
        self.items
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| bad(format!("no part with id {id}")))
    }

    fn get_mut(&mut self, id: u32) -> Result<&mut Item> {
        self.items
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| bad(format!("no part with id {id}")))
    }

    /// Items on one plate.
    pub fn on_plate(&self, plate: usize) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |i| i.plate == plate)
    }

    /// Number of beds (build plates) in the project, at least 1.
    pub fn plates(&self) -> usize {
        self.beds.len()
    }

    /// Adds a mesh, resting on the plate; returns its id. The bed for `plate`
    /// is created if it is not there yet, so a part never ends up without one.
    pub fn add(&mut self, name: impl Into<String>, mesh: Mesh, plate: usize) -> u32 {
        while self.beds.len() <= plate {
            self.beds.push(Bed::numbered(self.beds.len() + 1));
        }
        self.next_id += 1;
        let mut item = Item {
            id: self.next_id,
            name: name.into(),
            mesh: Arc::default(),
            supports: None,
            plate,
            defects: (0, 0),
            holes: Vec::new(),
            source: None,
        };
        item.set_mesh(mesh);
        self.items.push(item);
        self.next_id
    }

    /// Imports a model file centred on the plate, or beside what is already
    /// there. OBJ groups are kept together as one part; 3MF build items become
    /// separate parts in their relative positions.
    pub fn import(&mut self, path: &Path, plate: usize) -> Result<Vec<u32>> {
        let scene = import_scene(path)?;
        let mut meshes: Vec<(String, Mesh)> = scene
            .world_meshes()
            .map(|(name, mesh)| (name.to_string(), mesh))
            .collect();
        let is_obj = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("obj"));
        if is_obj && meshes.len() > 1 {
            let mut all = Mesh::default();
            meshes.iter().for_each(|(_, m)| geom::append(&mut all, m));
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            meshes = vec![(name.into_owned(), all)];
        }
        let group = scene
            .bounds()
            .ok_or_else(|| bad("the file contains no geometry"))?;
        let mut shift = -group.center().truncate();
        if let Some(b) = self.on_plate(plate).map(Item::bounds).reduce(Aabb::merge) {
            shift.x = b.max.x + 5.0 - group.min.x;
        }
        let t = Transform::translation(shift.extend(0.0));
        Ok(meshes
            .into_iter()
            .map(|(name, mesh)| self.add(name, mesh.transformed(&t), plate))
            .collect())
    }

    /// Removes a part.
    pub fn remove(&mut self, id: u32) -> Result<()> {
        self.get(id)?;
        self.items.retain(|i| i.id != id);
        Ok(())
    }

    /// Copies a part, with its supports, next to the original.
    pub fn duplicate(&mut self, id: u32) -> Result<u32> {
        let mut copy = self.get(id)?.clone();
        self.next_id += 1;
        copy.id = self.next_id;
        let step = copy.bounds().size().x + 5.0;
        copy.carry(&Transform::translation(Vec3::X * step));
        self.items.push(copy);
        Ok(self.next_id)
    }

    /// Puts a part on another bed. `bed` is an index into [`Project::beds`].
    /// It keeps its position, unless that would run into a part already there:
    /// then it goes beside them.
    pub fn move_to_bed(&mut self, id: u32, bed: usize) -> Result<()> {
        if bed >= self.beds.len() {
            return Err(bad(format!("bed {bed} does not exist")));
        }
        self.get(id)?;
        self.move_group(&[id], bed);
        Ok(())
    }

    /// Puts parts on a bed, keeping their layout. If any would run into a part
    /// already there, they all go beside those parts together.
    fn move_group(&mut self, ids: &[u32], bed: usize) {
        let (group, rest): (Vec<&Item>, Vec<&Item>) =
            self.items.iter().partition(|i| ids.contains(&i.id));
        let group: Vec<Aabb> = group.into_iter().map(Item::bounds).collect();
        let others: Vec<Aabb> = (rest.into_iter().filter(|i| i.plate == bed))
            .map(Item::bounds)
            .collect();
        let hits = group.iter().any(|b| {
            others.iter().any(|o| {
                b.min.x < o.max.x && o.min.x < b.max.x && b.min.y < o.max.y && o.min.y < b.max.y
            })
        });
        let merged = |all: Vec<Aabb>| all.into_iter().reduce(Aabb::merge);
        let shift = match (merged(group), merged(others)) {
            (Some(g), Some(o)) if hits => o.max.x + 5.0 - g.min.x,
            _ => 0.0,
        };
        for item in self.items.iter_mut().filter(|i| ids.contains(&i.id)) {
            item.carry(&Transform::translation(Vec3::X * shift));
            item.plate = bed;
        }
    }

    /// Adds a bed at the end and returns its index. `name` defaults to
    /// "Bed N", counting from 1.
    pub fn add_bed(&mut self, name: Option<String>) -> usize {
        let name = name
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Bed {}", self.beds.len() + 1));
        self.beds.push(Bed { name });
        self.beds.len() - 1
    }

    /// Renames a bed. The name must not be empty once trimmed.
    pub fn rename_bed(&mut self, bed: usize, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(bad("the bed name is empty"));
        }
        self.beds
            .get_mut(bed)
            .ok_or_else(|| bad(format!("bed {bed} does not exist")))?
            .name = name.to_string();
        Ok(())
    }

    /// Makes a bed the active one; the others stay as they are.
    pub fn set_active_bed(&mut self, bed: usize) -> Result<()> {
        if bed >= self.beds.len() {
            return Err(bad(format!("bed {bed} does not exist")));
        }
        self.active_bed = bed;
        Ok(())
    }

    /// Removes a bed and closes the gap in the numbering. Parts on it move to
    /// the first bed left, beside the parts there if they would run into them.
    /// The active bed stays active unless it is the one removed. A project
    /// always keeps at least one bed.
    pub fn remove_bed(&mut self, bed: usize) -> Result<()> {
        if self.beds.len() <= 1 {
            return Err(bad("a project must keep at least one bed"));
        }
        if bed >= self.beds.len() {
            return Err(bad(format!("bed {bed} does not exist")));
        }
        let ids: Vec<u32> = self.on_plate(bed).map(|i| i.id).collect();
        self.move_group(&ids, usize::from(bed == 0));
        self.beds.remove(bed);
        for item in self.items.iter_mut().filter(|i| i.plate > bed) {
            item.plate -= 1;
        }
        if self.active_bed > bed {
            self.active_bed -= 1;
        }
        self.active_bed = self.active_bed.min(self.beds.len() - 1);
        Ok(())
    }

    /// Slides a part (and its supports) over the plate.
    pub fn move_by(&mut self, id: u32, x: f32, y: f32) -> Result<()> {
        if !(x.is_finite() && y.is_finite() && x.abs().max(y.abs()) <= 1e4) {
            return Err(bad("move distance must be within 10000 mm"));
        }
        self.get_mut(id)?
            .carry(&Transform::translation(Vec3::new(x, y, 0.0)));
        Ok(())
    }

    /// Rotates, scales or mirrors a part about its centre and rests it on the
    /// plate again. Removes its supports.
    pub fn transform(&mut self, id: u32, t: Transform) -> Result<()> {
        let m = t.matrix().matrix3;
        let det = m.determinant().abs();
        if !(t.matrix().is_finite() && (1e-9..=1e9).contains(&det)) {
            return Err(bad("the rotation or scale is out of range"));
        }
        let item = self.get_mut(id)?;
        let c = item.mesh.bounds().map_or(Vec3::ZERO, |b| b.center());
        let about = Transform::translation(c)
            .then(t)
            .then(Transform::translation(-c));
        if item.holes.is_empty() {
            item.mesh = Arc::new(lift(&item.mesh.transformed(&about), 0.0));
            item.supports = None;
        } else {
            // Holes keep their width; their depth stretches with the part.
            let holes = item.holes.iter().map(|h| {
                let along = about.apply_vector(h.direction.normalize());
                DrainHole {
                    position: about.apply_point(h.position),
                    direction: along.normalize(),
                    depth: h.depth * along.length(),
                    ..*h
                }
            });
            let (source, holes) = (item.source().transformed(&about), holes.collect());
            item.compose(Arc::new(source), holes)?;
        }
        Ok(())
    }

    /// Scored orientations for a part, best first.
    pub fn orientations(&self, id: u32, weights: &OrientWeights) -> Result<Vec<Orientation>> {
        auto_orient(&self.get(id)?.mesh, weights)
    }

    /// Applies a rotation, e.g. from [`Project::orientations`].
    pub fn rotate(&mut self, id: u32, rotation: Quat) -> Result<()> {
        self.transform(id, Transform(glam::Affine3A::from_quat(rotation)))
    }

    /// Lays out every part, opening more beds when needed. Returns the number
    /// of beds used. Nothing changes on error.
    // ponytail: first-fit over bounding boxes; nest outlines when beds get crowded.
    pub fn arrange(&mut self, printer: &Printer, gap: f32) -> Result<usize> {
        if !(0.0..=100.0).contains(&gap) {
            return Err(bad("gap must be 0 to 100 mm"));
        }
        let size = [printer.volume_mm[0], printer.volume_mm[1]];
        let mut order: Vec<(usize, Aabb)> =
            (self.items.iter().map(Item::bounds)).enumerate().collect();
        let area = |b: &Aabb| b.size().x * b.size().y;
        order.sort_by(|a, b| area(&b.1).total_cmp(&area(&a.1)).then(a.0.cmp(&b.0)));
        let mut plates: Vec<(Scene, Vec<usize>)> = Vec::new();
        'items: for (i, b) in order {
            // Only the bounding box matters, so two corners stand in for the part.
            let corners = Mesh::new(vec![b.min, b.max], Vec::new());
            for (scene, members) in &mut plates {
                let mut trial = scene.clone();
                trial.add(&self.items[i].name, corners.clone());
                if arrange(&mut trial, size, gap).is_ok() {
                    *scene = trial;
                    members.push(i);
                    continue 'items;
                }
            }
            let mut scene = Scene::new();
            scene.add(&self.items[i].name, corners);
            arrange(&mut scene, size, gap)?;
            plates.push((scene, vec![i]));
        }
        // Make sure every plate the layout used has a bed to live in.
        while self.beds.len() < plates.len() {
            self.beds.push(Bed::numbered(self.beds.len() + 1));
        }
        for (plate, (scene, members)) in plates.iter().enumerate() {
            for (object, &i) in scene.objects.iter().zip(members) {
                self.items[i].carry(&object.transform);
                self.items[i].plate = plate;
            }
        }
        Ok(plates.len())
    }

    /// Basic mesh repair. Editable holes stay editable.
    pub fn repair(&mut self, id: u32, opts: &RepairOptions) -> Result<RepairReport> {
        opts.validate().map_err(Error::Prep)?;
        let item = self.get_mut(id)?;
        let (mesh, report) = repair(item.source(), opts)?;
        let holes = item.holes.clone();
        item.compose(Arc::new(mesh), holes)?;
        Ok(report)
    }

    /// Hollows a part and cuts drain holes, which join the part's editable
    /// holes. Returns `(cavities, new holes)`.
    pub fn hollow(
        &mut self,
        id: u32,
        opts: &HollowOptions,
        ctx: &JobCtx,
    ) -> Result<(usize, usize)> {
        let item = self.get_mut(id)?;
        let out = hollow(item.source(), opts, ctx)?;
        let counts = (out.cavities.len(), out.holes.len());
        let holes = [item.holes.as_slice(), &out.holes].concat();
        item.compose(Arc::new(out.shell), holes)?;
        Ok(counts)
    }

    /// Adds automatic drain holes to every cavity that is still closed. They join
    /// the part's editable holes. Removes supports. Nothing changes on error.
    /// Returns the number of new holes.
    pub fn add_drain_holes(&mut self, id: u32, opts: &HollowOptions) -> Result<usize> {
        opts.validate().map_err(Error::Prep)?;
        let mut item = self.get(id)?.clone();
        let cavities = closed_cavities(&item.mesh, opts);
        if cavities.is_empty() {
            return Err(bad("the part has no closed cavity to drain"));
        }
        let source = item.source().clone();
        let new = auto_holes(&source, &cavities, opts);
        let holes = [item.holes.as_slice(), &new].concat();
        item.compose(source, holes)?;
        if !closed_cavities(&item.mesh, opts).is_empty() {
            return Err(bad("a drain hole did not reach its cavity"));
        }
        *self.get_mut(id)? = item;
        Ok(new.len())
    }

    /// Adds one hole by hand.
    pub fn drill(&mut self, id: u32, hole: DrainHole) -> Result<()> {
        let mut holes = self.get(id)?.holes.clone();
        holes.push(hole);
        self.set_holes(id, holes)
    }

    /// Replaces the editable holes of a part, cutting them into the surface
    /// without holes. Removes supports. Nothing changes on error.
    pub fn set_holes(&mut self, id: u32, holes: Vec<DrainHole>) -> Result<()> {
        let item = self.get_mut(id)?;
        let source = item.source().clone();
        let full = volume(&source);
        for h in &holes {
            h.validate().map_err(Error::Prep)?;
            // New or changed holes must cut something.
            if !item.holes.contains(h) && (full - volume(&drill(&source, &[*h])?)).abs() < 1e-3 {
                return Err(bad("the hole does not touch the part"));
            }
        }
        item.compose(source, holes)
    }

    /// Plans a split into parts that fit the printer; changes nothing.
    pub fn plan_split(&self, id: u32, opts: &SplitOptions) -> Result<SplitPlan> {
        plan_split(&self.get(id)?.mesh, opts)
    }

    /// Replaces a part by the pieces of `plan`, which must have been made from
    /// the part as it is now. Pieces keep their positions: call
    /// [`Project::arrange`] next.
    pub fn apply_split(&mut self, id: u32, plan: &SplitPlan) -> Result<Vec<u32>> {
        let item = self.get(id)?.clone();
        let parts = apply_split(&item.mesh, plan)?;
        self.remove(id)?;
        Ok(parts
            .into_iter()
            .enumerate()
            .map(|(n, mesh)| self.add(format!("{} {}", item.name, n + 1), mesh, item.plate))
            .collect())
    }

    /// Generates supports. Manual and locked anchors, deletions and no-support
    /// zones of existing supports are kept; [`Project::clear_supports`] first to
    /// start over.
    pub fn generate_supports(&mut self, id: u32, mut params: SupportParams) -> Result<()> {
        params.fit_lift();
        params.validate().map_err(Error::Prep)?;
        let item = self.get(id)?;
        let part = lift(&item.mesh, params.z_lift_mm);
        let mut set = match &item.supports {
            Some(s) => {
                let mut set = s.set.clone();
                set.shift_z(params.z_lift_mm - s.set.params.z_lift_mm);
                set.params = params;
                set
            }
            None => SupportSet::new(params),
        };
        part.validate().map_err(|e| Error::Prep(e.to_string()))?;
        let on = Surface::new(&part);
        set.regenerate_on(&on, Region::ALL).map_err(Error::Prep)?;
        let built = Self::supported(&on, set);
        self.rest_on(id, part, built)
    }

    /// Rebuilds the support geometry from an edited anchor set.
    pub fn set_supports(&mut self, id: u32, set: SupportSet) -> Result<()> {
        set.validate().map_err(Error::Prep)?;
        let part = lift(&self.get(id)?.mesh, set.params.z_lift_mm);
        let built = Self::supported(&Surface::new(&part), set);
        self.rest_on(id, part, built)
    }

    fn supported(on: &Surface, set: SupportSet) -> Supported {
        let built = set.build_on(on);
        Supported {
            report: validate_on(on, &set, &built),
            set,
            mesh: Arc::new(built.mesh),
            lattice: built.lattice,
        }
    }

    fn rest_on(&mut self, id: u32, part: Mesh, supports: Supported) -> Result<()> {
        let item = self.get_mut(id)?;
        item.rest_at(supports.set.params.z_lift_mm);
        item.mesh = Arc::new(part);
        item.supports = Some(Arc::new(supports));
        Ok(())
    }

    /// Removes supports and puts the part back on the plate.
    pub fn clear_supports(&mut self, id: u32) -> Result<()> {
        let item = self.get_mut(id)?;
        if item.supports.take().is_some() {
            item.rest_at(0.0);
        }
        Ok(())
    }

    /// Unsupported islands on a plate at the given layer height, with the id of
    /// the part each belongs to.
    pub fn islands(&self, plate: usize, layer_height: f32, ctx: &JobCtx) -> Vec<(u32, Island)> {
        let mut out = Vec::new();
        for item in self.on_plate(plate) {
            if ctx.is_cancelled() {
                break;
            }
            let mut meshes = vec![Mesh::clone(&item.mesh)];
            let mut cell = SupportParams::default().cell_mm;
            if let Some(s) = &item.supports {
                meshes.push(Mesh::clone(&s.mesh));
                cell = s.set.params.cell_mm;
            }
            let (found, _) = find_islands(&meshes, cell, layer_height);
            out.extend(found.into_iter().map(|i| (item.id, i)));
        }
        out.sort_by_key(|(_, i)| i.layer);
        out
    }

    /// Suction cups on a plate, lowest first, with the id of their part.
    pub fn cups(&self, plate: usize, layer_height: f32, ctx: &JobCtx) -> Vec<(u32, Cup)> {
        let mut out = Vec::new();
        for item in self.on_plate(plate) {
            if ctx.is_cancelled() {
                break;
            }
            let mut meshes = vec![Mesh::clone(&item.mesh)];
            meshes.extend(item.supports.iter().map(|s| Mesh::clone(&s.mesh)));
            let found = find_cups(&meshes, layer_height);
            out.extend(found.into_iter().map(|c| (item.id, c)));
        }
        out.sort_by_key(|(_, c)| c.layer);
        out
    }

    /// The parts and supports of a plate as a slicer scene.
    pub fn scene(&self, plate: usize) -> Scene {
        let mut scene = Scene::new();
        for item in self.on_plate(plate) {
            scene.add(&item.name, Mesh::clone(&item.mesh));
            if let Some(s) = &item.supports {
                scene.add(format!("{} supports", item.name), Mesh::clone(&s.mesh));
            }
        }
        scene
    }

    /// Slices a plate and checks it for islands and suction cups. The result holds the exact
    /// pixels that [`Sliced::export`] writes.
    pub fn slice(
        &self,
        plate: usize,
        printer: &Printer,
        resin: &Resin,
        opts: &SliceOptions,
        ctx: &JobCtx,
    ) -> Result<Sliced> {
        printer.validate().map_err(Error::Prep)?;
        resin.validate().map_err(Error::Prep)?;
        let mut names = self
            .on_plate(plate)
            .filter(|i| i.out_of_bounds(printer))
            .map(|i| i.name.as_str());
        if let Some(first) = names.next() {
            let more = names.count();
            let and = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            return Err(bad(format!(
                "\"{first}\"{and} is outside the build volume of {}. Move, arrange or split it.",
                printer.name
            )));
        }
        let scene = self.scene(plate);
        if scene.is_empty() {
            return Err(bad("there is nothing on this plate to slice"));
        }
        let area = printer.pixel_area_mm2();
        let (mut layers, mut mm3) = (Vec::new(), 0.0f64);
        let stats = slice(&scene, printer, resin, opts, ctx, &mut |l: Layer| {
            mm3 += f64::from(l.area_mm2(area) * resin.layer_height);
            layers.push(pack(&l));
            Ok::<(), Error>(())
        })?;
        drop(scene);
        let islands = self.islands(plate, resin.layer_height, ctx);
        let cups = self.cups(plate, resin.layer_height, ctx);
        if ctx.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(Sliced {
            printer: printer.clone(),
            resin: resin.clone(),
            seconds: export::print_seconds(resin, stats.layer_count),
            volume_ml: (mm3 / 1000.0) as f32,
            stats,
            islands,
            cups,
            layers,
        })
    }

    /// Writes a plate, supports included, as one STL.
    pub fn export_stl(&self, plate: usize, path: &Path, overwrite: bool) -> Result<()> {
        let mut all = Mesh::default();
        for o in &self.scene(plate).objects {
            geom::append(&mut all, &o.mesh);
        }
        if all.is_empty() {
            return Err(bad("there is nothing on this plate to export"));
        }
        export::check_target(path, overwrite)?;
        export_stl(&all, path)
    }
}

/// `len << 8 | value`, merged across rows. Screens are under 2^16 pixels wide;
/// longer runs are split at 2^24 - 1.
fn pack(layer: &Layer) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for r in &layer.runs {
        if let Some(last) = out.last_mut()
            && *last as u8 == r.value
            && (*last >> 8) + r.len < 1 << 24
        {
            *last += r.len << 8;
            continue;
        }
        out.push(r.len << 8 | u32::from(r.value));
    }
    out.shrink_to_fit();
    out
}

/// A sliced plate: every layer, ready to preview and export.
// ponytail: layers stay in memory (4 bytes per run); spill to disk if plates get too big.
pub struct Sliced {
    /// Printer profile used.
    pub printer: Printer,
    /// Resin profile used.
    pub resin: Resin,
    /// Timing and layer count.
    pub stats: SliceStats,
    /// Resin volume, millilitres.
    pub volume_ml: f32,
    /// Estimated print time, seconds.
    pub seconds: f32,
    /// Unsupported islands with the id of their part, lowest first.
    pub islands: Vec<(u32, Island)>,
    /// Suction cups with the id of their part, lowest first.
    pub cups: Vec<(u32, Cup)>,
    layers: Vec<Vec<u32>>,
}

impl Sliced {
    /// Number of layers.
    pub fn len(&self) -> usize {
        self.layers.len()
    }

    /// True when there are no layers.
    pub fn is_empty(&self) -> bool {
        self.layers.is_empty()
    }

    /// Runs of a layer as `(length, grey)`, row-major over the whole screen;
    /// runs may continue from one row into the next.
    pub fn runs(&self, index: usize) -> impl Iterator<Item = (u32, u8)> + '_ {
        self.layers[index].iter().map(|&r| (r >> 8, r as u8))
    }

    /// One layer as produced by the slicer.
    pub fn layer(&self, index: usize) -> Layer {
        let width = self.printer.px[0];
        let (mut runs, mut column) = (Vec::new(), 0);
        for (mut len, value) in self.runs(index) {
            while len > 0 {
                let n = len.min(width - column);
                runs.push(Run { len: n, value });
                column = (column + n) % width;
                len -= n;
            }
        }
        Layer {
            index: index as u32,
            z_top_mm: (index + 1) as f32 * self.resin.layer_height,
            runs,
        }
    }

    /// Writes the print file; the extension selects the format.
    pub fn export(&self, path: &Path, overwrite: bool, ctx: &JobCtx) -> Result<Format> {
        let format = export::format_for_path(&self.printer, path)?;
        export::check_target(path, overwrite)?;
        let mut writer = Writer::new(&self.printer, &self.resin, format)?;
        for i in 0..self.len() {
            if ctx.is_cancelled() {
                return Err(Error::Cancelled);
            }
            writer.push(&self.layer(i))?;
            ctx.report((i + 1) as f32 / self.len() as f32);
        }
        writer.finish(path, overwrite)?;
        Ok(format)
    }
}
