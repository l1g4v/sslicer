//! Automatic and manual supports (spec sections 3 and 4).
//!
//! [`SupportSet`] holds the *anchors* (contact points) as source data; heads,
//! shafts, lattice and raft are derived by [`SupportSet::build`].
//! The part mesh must be in world space with the plate at Z=0, normally lifted
//! by `params.z_lift_mm` (see [`lift`]).
//!
//! ```no_run
//! use sslicer_core::{cube, support::*};
//! let params = SupportParams::preset(Preset::Medium);
//! let part = lift(&cube(20.0), params.z_lift_mm);
//! let mut set = SupportSet::generate(&part, params).unwrap();
//! let id = set.add(glam::Vec3::new(0.0, 0.0, 5.0));
//! set.delete(id);
//! let supports = set.build(&part);
//! let report = validate(&part, &set, &supports);
//! assert!(report.islands.is_empty());
//! ```

mod detect;
mod detour;
pub mod geom;
mod params;
mod route;

use std::collections::HashMap;

use glam::{IVec3, Vec2, Vec3};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::mesh::Mesh;
use detect::{LayerComps, Minimum, Raster, Sample};
use geom::Bvh;

pub use params::{Cross, Mode, Preset, SupportParams};
pub use route::Strut;

/// Islands smaller than this are reported as ignored (spec 4.1).
pub const TINY_ISLAND_MM2: f32 = 0.04;

/// Why an anchor exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Island,
    LocalMin,
    Overhang,
    Border,
    /// Added by the peel-load pass.
    Load,
    Manual,
}

/// One contact point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub id: u32,
    pub pos: Vec3,
    /// Outward surface normal; zero means "look it up at build time".
    pub normal: Vec3,
    pub kind: Kind,
    /// Survives [`SupportSet::regenerate`]. Manual anchors always do.
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub tip_diameter: Option<f32>,
}

/// Axis-aligned box used for selection, regeneration and no-support zones.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Region {
    pub min: Vec3,
    pub max: Vec3,
}

impl Region {
    pub const ALL: Region = Region {
        min: Vec3::splat(-1e6),
        max: Vec3::splat(1e6),
    };

    pub fn contains(&self, p: Vec3) -> bool {
        p.cmpge(self.min).all() && p.cmple(self.max).all()
    }
}

/// Editable support document (serde, so it can be saved as TOML/JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupportSet {
    pub params: SupportParams,
    #[serde(default)]
    pub anchors: Vec<Anchor>,
    /// Deleted automatic anchors; they do not come back until [`SupportSet::reset_region`].
    #[serde(default)]
    pub tombstones: Vec<Vec3>,
    /// No-support zones.
    #[serde(default)]
    pub zones: Vec<Region>,
    #[serde(default)]
    next_id: u32,
}

/// An anchor that got no support.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Unrouted {
    pub id: u32,
    pub pos: Vec3,
}

/// Derived geometry. `mesh` is a set of closed shells that the non-zero slicer
/// unions with the part; append or add it to the scene as its own object.
#[derive(Debug, Clone)]
pub struct Supports {
    pub mesh: Mesh,
    pub struts: Vec<Strut>,
    /// A Tango-style lattice was built.
    pub lattice: bool,
    pub unrouted: Vec<Unrouted>,
}

/// An island of the part that nothing holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Island {
    pub layer: u32,
    pub pos: Vec3,
    pub area_mm2: f32,
}

/// Post-generation check. Empty lists mean the print passed that check.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Unsupported islands of at least [`TINY_ISLAND_MM2`].
    pub islands: Vec<Island>,
    pub tiny_islands: usize,
    /// Local minima with no routed anchor within 0.5 mm.
    pub unsupported_minima: Vec<Vec3>,
    /// Struts that intersect the part (never intended).
    pub collisions: Vec<Strut>,
    /// Layers where holding capacity is below peel demand: `(layer, demand N, capacity N)`.
    pub weak_layers: Vec<(u32, f32, f32)>,
    pub unrouted: Vec<Unrouted>,
    /// Overhangs with too little room below for a contact and nothing nearby
    /// that holds them, one position each.
    pub no_room: Vec<Vec3>,
    pub anchor_count: usize,
    /// Union volume of supports and raft, mm³.
    pub support_volume_mm3: f32,
}

impl crate::prep::history::Snapshot for SupportSet {}

/// A part prepared for support work. Reuse it for [`SupportSet::regenerate_on`],
/// [`SupportSet::build_on`] and [`validate_on`] while the part does not change.
pub struct Surface<'a> {
    part: &'a Mesh,
    bvh: Bvh,
    minima: Vec<Minimum>,
}

impl<'a> Surface<'a> {
    /// The part must pass [`Mesh::validate`].
    pub fn new(part: &'a Mesh) -> Surface<'a> {
        let bvh = Bvh::new(part);
        let minima = detect::local_minima(part, &bvh);
        Surface { part, bvh, minima }
    }
}

/// Anchor positions by cube, so that spacing checks look only nearby.
struct Near {
    side: f32,
    cubes: HashMap<IVec3, Vec<Vec3>>,
}

impl Near {
    fn new(side: f32, anchors: &[Anchor]) -> Near {
        let mut near = Near {
            side,
            cubes: HashMap::new(),
        };
        anchors.iter().for_each(|a| near.insert(a.pos));
        near
    }

    fn cube(&self, p: Vec3) -> IVec3 {
        (p / self.side).floor().as_ivec3()
    }

    fn insert(&mut self, p: Vec3) {
        self.cubes.entry(self.cube(p)).or_default().push(p);
    }

    /// A position for which `hit` holds; it must not hold beyond `spacing` of `p`.
    fn find(&self, p: Vec3, spacing: f32, hit: impl Fn(Vec3) -> bool) -> Option<Vec3> {
        // The margin covers rounding at the border of a cube.
        let reach = Vec3::splat(spacing + 1e-3);
        let (lo, hi) = (self.cube(p - reach), self.cube(p + reach));
        (lo.x..=hi.x)
            .flat_map(|x| (lo.y..=hi.y).map(move |y| (x, y)))
            .flat_map(|(x, y)| (lo.z..=hi.z).map(move |z| IVec3::new(x, y, z)))
            .filter_map(|c| self.cubes.get(&c))
            .flatten()
            .copied()
            .find(|a| hit(*a))
    }

    /// An anchor closer to `p` than `spacing`.
    fn blocker(&self, p: Vec3, spacing: f32) -> Option<Vec3> {
        self.find(p, spacing, |a| a.distance_squared(p) < spacing * spacing)
    }

    fn any(&self, p: Vec3, spacing: f32) -> bool {
        self.blocker(p, spacing).is_some()
    }
}

/// One position for each group of `points` that lie within about `side`.
fn areas(points: &[Vec3], side: f32) -> Vec<Vec3> {
    let mut near = Near::new(side, &[]);
    points.iter().for_each(|p| near.insert(*p));
    let mut out = Vec::new();
    for p in points {
        let (mut stack, mut area) = (vec![near.cube(*p)], Vec::new());
        while let Some(c) = stack.pop() {
            let Some(here) = near.cubes.remove(&c) else {
                continue;
            };
            area.extend(here);
            stack.extend((0..27).map(|i| c + IVec3::new(i % 3, i / 3 % 3, i / 9) - IVec3::ONE));
        }
        let mean = area.iter().sum::<Vec3>() / area.len().max(1) as f32;
        let far = |p: &Vec3| p.distance_squared(mean);
        out.extend(area.into_iter().min_by(|a, b| far(a).total_cmp(&far(b))));
    }
    out
}

/// Translates the part so its lowest point sits at `z`.
pub fn lift(part: &Mesh, z: f32) -> Mesh {
    let dz = part.bounds().map_or(0.0, |b| z - b.min.z);
    part.with_vertices(part.vertices.iter().map(|v| *v + Vec3::Z * dz).collect())
}

impl SupportSet {
    pub fn new(params: SupportParams) -> SupportSet {
        SupportSet {
            params,
            anchors: Vec::new(),
            tombstones: Vec::new(),
            zones: Vec::new(),
            next_id: 0,
        }
    }

    /// Checks parameters and anchors, e.g. of a set read from a file.
    pub fn validate(&self) -> Result<(), String> {
        self.params.validate()?;
        let mut ids: Vec<u32> = self.anchors.iter().map(|a| a.id).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != self.anchors.len() || ids.last().is_some_and(|&i| i >= self.next_id) {
            return Err("support ids are not unique".into());
        }
        let tips = self.anchors.iter().filter_map(|a| a.tip_diameter);
        if !(self.anchors.iter()).all(|a| a.pos.abs().max_element() <= 1e4 && a.pos.is_finite())
            || !tips.into_iter().all(|d| (0.01..=10.0).contains(&d))
        {
            return Err("a support position or width is out of range".into());
        }
        Ok(())
    }

    /// Automatic placement over the whole part.
    pub fn generate(part: &Mesh, params: SupportParams) -> Result<SupportSet, String> {
        let mut set = SupportSet::new(params);
        set.regenerate(part, Region::ALL)?;
        Ok(set)
    }

    fn insert(&mut self, pos: Vec3, normal: Vec3, kind: Kind) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.anchors.push(Anchor {
            id,
            pos,
            normal,
            kind,
            locked: false,
            tip_diameter: None,
        });
        id
    }

    /// Adds a manual anchor at a surface point; returns its id.
    pub fn add(&mut self, pos: Vec3) -> u32 {
        self.insert(pos, Vec3::ZERO, Kind::Manual)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Anchor> {
        self.anchors.iter_mut().find(|a| a.id == id)
    }

    /// Moves an anchor; it becomes manual. False for an unknown id.
    pub fn move_anchor(&mut self, id: u32, pos: Vec3) -> bool {
        self.get_mut(id)
            .map(|a| (a.pos, a.normal, a.kind) = (pos, Vec3::ZERO, Kind::Manual))
            .is_some()
    }

    /// Sets or clears the per-anchor tip diameter.
    pub fn set_tip(&mut self, id: u32, diameter: Option<f32>) -> bool {
        self.get_mut(id)
            .map(|a| (a.tip_diameter, a.locked) = (diameter, true))
            .is_some()
    }

    pub fn set_locked(&mut self, id: u32, locked: bool) -> bool {
        self.get_mut(id).map(|a| a.locked = locked).is_some()
    }

    pub fn delete(&mut self, id: u32) -> bool {
        let Some(i) = self.anchors.iter().position(|a| a.id == id) else {
            return false;
        };
        let a = self.anchors.remove(i);
        if a.kind != Kind::Manual {
            self.tombstones.push(a.pos);
        }
        true
    }

    /// Moves everything up or down with the part, e.g. for a new lift.
    pub fn shift_z(&mut self, dz: f32) {
        self.anchors.iter_mut().for_each(|a| a.pos.z += dz);
        self.tombstones.iter_mut().for_each(|p| p.z += dz);
        for z in &mut self.zones {
            z.min.z += dz;
            z.max.z += dz;
        }
    }

    /// Ids of the anchors inside `region` (box select).
    pub fn select(&self, region: Region) -> Vec<u32> {
        self.anchors
            .iter()
            .filter(|a| region.contains(a.pos))
            .map(|a| a.id)
            .collect()
    }

    /// Forgets deletions inside `region`.
    pub fn reset_region(&mut self, region: Region) {
        self.tombstones.retain(|p| !region.contains(*p));
    }

    /// Replaces unlocked automatic anchors inside `region`. Manual and locked
    /// anchors, and everything outside, are untouched.
    pub fn regenerate(&mut self, part: &Mesh, region: Region) -> Result<(), String> {
        self.params.validate()?;
        part.validate().map_err(|e| e.to_string())?;
        self.regenerate_on(&Surface::new(part), region)
    }

    /// [`SupportSet::regenerate`] on a prepared part.
    pub fn regenerate_on(&mut self, on: &Surface, region: Region) -> Result<(), String> {
        self.params.validate()?;
        self.anchors
            .retain(|a| a.locked || a.kind == Kind::Manual || !region.contains(a.pos));
        let p = self.params.clone();
        let mut near = self.near();
        if p.mode == Mode::Grid {
            self.grid_baseline(on, &mut near, region);
            return Ok(());
        }
        for m in &on.minima {
            self.try_add(
                &on.bvh,
                &mut near,
                region,
                m.pos,
                m.normal,
                Kind::LocalMin,
                0.5,
            );
        }
        self.islands(on, &mut near, region);
        let samples = detect::overhang_samples(on.part, &p, &on.minima, &near, None);
        // Few candidates pass the spacing check, but those that do are costly.
        // Look ahead in parallel, then add in order: anchors only ever block more.
        for ahead in samples.chunks(2048) {
            let open: Vec<bool> = ahead
                .par_iter()
                .with_min_len(64)
                .map(|s| {
                    !self.blocked(region, s.pos)
                        && !near.any(s.pos, s.spacing)
                        && self.fits(&on.bvh, s.pos, s.normal, Kind::Overhang, false)
                })
                .collect();
            for (s, _) in ahead.iter().zip(open).filter(|(_, open)| *open) {
                if !near.any(s.pos, s.spacing) {
                    self.insert(s.pos, s.normal, s.kind());
                    near.insert(s.pos);
                }
            }
        }
        // Low gaps take short heads, but only where nothing else holds the part.
        for (s, fits) in self.bare(on, &near, region, samples) {
            if fits && !near.any(s.pos, s.spacing) {
                self.insert(s.pos, s.normal, s.kind());
                near.insert(s.pos);
            }
        }
        self.load_pass(on, &mut near, region);
        // ponytail: no prune pass; greedy spacing rarely over-places. Add if contact counts matter more.
        Ok(())
    }

    /// The samples that no contact and no wall holds, each with whether a contact
    /// has room there.
    fn bare(
        &self,
        on: &Surface,
        near: &Near,
        region: Region,
        samples: Vec<Sample>,
    ) -> Vec<(Sample, bool)> {
        // Halfway between two contacts nothing holds the part either.
        let reach = self.params.anchor_distance_mm / 2.0;
        (samples.into_par_iter())
            .filter(|s| {
                !self.blocked(region, s.pos)
                    && !near.any(s.pos, s.spacing)
                    && detect::exposed(&on.bvh, s.pos, s.normal)
                    && !detect::held_by_wall(&on.bvh, s.pos, s.normal, reach)
            })
            .map(|s| (s, self.fits(&on.bvh, s.pos, s.normal, s.kind(), true)))
            .collect()
    }

    fn near(&self) -> Near {
        let p = &self.params;
        // No smaller than the widest check, or that check would visit many cubes.
        let widest = (p.anchor_distance_mm)
            .max(p.border_anchor_distance_mm)
            .max(p.lowest_anchor_distance_mm);
        Near::new(3.0 * widest, &self.anchors)
    }

    fn blocked(&self, region: Region, pos: Vec3) -> bool {
        !region.contains(pos)
            || self.zones.iter().any(|z| z.contains(pos))
            || self.tombstones.iter().any(|t| t.distance(pos) < 0.5)
    }

    /// Whether a contact head has room at a surface point: one of full length, or
    /// any if `short`.
    fn fits(&self, bvh: &Bvh, pos: Vec3, n: Vec3, kind: Kind, short: bool) -> bool {
        // A head needs open space below the contact.
        let probe =
            pos + (n + Vec3::NEG_Z).normalize_or(Vec3::NEG_Z) * self.params.tip_length_mm * 0.35;
        if probe.z < self.params.base_height_mm
            || bvh.inside(probe)
            || bvh.capsule_hits(probe, probe, 0.2)
        {
            return false;
        }
        // Spread anchors must leave room for a shaft beside walls.
        if matches!(kind, Kind::Overhang | Kind::Border | Kind::Load) {
            let end =
                pos + (n + Vec3::NEG_Z * 2.0).normalize_or(Vec3::NEG_Z) * self.params.tip_length_mm;
            let clear = !bvh.capsule_hits(end, end, self.params.strut_diameter_mm / 2.0 + 0.05);
            // An end that is clear because it lies inside the solid proves nothing.
            return detect::exposed(bvh, pos, n)
                && (clear && !bvh.inside(end)
                    || (clear || short) && route::has_room(bvh, &self.params, pos, n));
        }
        true
    }

    /// Adds an anchor unless one is within `spacing` or its head cannot fit.
    #[allow(clippy::too_many_arguments)]
    fn try_add(
        &mut self,
        bvh: &Bvh,
        near: &mut Near,
        region: Region,
        pos: Vec3,
        n: Vec3,
        kind: Kind,
        spacing: f32,
    ) -> bool {
        if self.blocked(region, pos)
            || near.any(pos, spacing)
            || !self.fits(bvh, pos, n, kind, true)
        {
            return false;
        }
        self.insert(pos, n, kind);
        near.insert(pos);
        true
    }

    /// One anchor (or a few) for every region that starts in mid-air.
    fn islands(&mut self, on: &Surface, near: &mut Near, region: Region) {
        let p = self.params.clone();
        let meshes = std::slice::from_ref(on.part);
        let Some(raster) = Raster::new(meshes, p.cell_mm, p.layer_height_mm) else {
            return;
        };
        raster.for_each_layer(meshes, |layer| {
            if layer.k == 0 {
                return;
            }
            let z = (layer.k as f32 + 0.5) * raster.lh;
            for (i, comp) in layer.comps.iter().enumerate() {
                if !comp.below.is_empty()
                    || (comp.count as f32) * raster.cell_area() < TINY_ISLAND_MM2
                {
                    continue;
                }
                let cells = || layer.cells(i).map(|c| raster.pos(c));
                let mean = cells().sum::<Vec2>() / comp.count as f32;
                let extent = cells().map(|q| q.distance(mean)).fold(0.0, f32::max) * 2.0;
                // Centre of mass, or the nearest cell when it falls outside.
                let nearest = |to: Vec2| {
                    cells()
                        .min_by(|a, b| a.distance_squared(to).total_cmp(&b.distance_squared(to)))
                        .expect("component has cells")
                };
                let mut wanted = vec![nearest(mean)];
                if extent > 1.65 {
                    // Spread over the footprint, one per anchor spacing.
                    let gap = p.anchor_distance_mm;
                    let mut placed = Near::new(2.0 * gap, &[]);
                    placed.insert(wanted[0].extend(0.0));
                    // What blocks one cell mostly blocks the next one too.
                    let mut last = wanted[0];
                    for q in cells() {
                        if last.distance(q) < gap {
                            continue;
                        }
                        let at = q.extend(0.0);
                        match placed.find(at, gap, |w| w.truncate().distance(q) < gap) {
                            Some(w) => last = w.truncate(),
                            None => {
                                last = q;
                                wanted.push(q);
                                placed.insert(at);
                            }
                        }
                    }
                }
                for q in wanted {
                    let hit = on.bvh.vertical_hits(q.x, q.y).into_iter().rfind(|(hz, n)| {
                        n.z < 0.0 && *hz <= z + 1e-4 && *hz > z - 2.0 * raster.lh - 0.1
                    });
                    if let Some((hz, n)) = hit {
                        self.try_add(
                            &on.bvh,
                            near,
                            region,
                            q.extend(hz),
                            n,
                            Kind::Island,
                            p.lowest_anchor_distance_mm,
                        );
                    }
                }
            }
        });
    }

    /// Adds anchors (then bigger tips) until every body can resist peel.
    fn load_pass(&mut self, on: &Surface, near: &mut Near, region: Region) {
        let spacing = self.params.lowest_anchor_distance_mm / 2.0;
        // Candidates are many, so collect them only when some body needs them.
        if load_walk(on.part, &self.params, &self.anchors, None).is_empty() {
            return;
        }
        let p = &self.params;
        let samples = detect::overhang_samples(on.part, p, &on.minima, near, Some(spacing));
        for (_, demand, capacity, body) in
            load_walk(on.part, &self.params, &self.anchors, Some(&samples))
        {
            // Re-walk is unnecessary: each body lists its own candidates.
            let mut have = capacity;
            for s in body.candidates {
                if have >= demand {
                    break;
                }
                let s = &samples[s];
                if self.try_add(&on.bvh, near, region, s.pos, s.normal, Kind::Load, spacing) {
                    have += tip_capacity(&self.params, None);
                }
            }
            if have < demand {
                let d = self.params.tip_diameter_mm * 1.5;
                for a in self
                    .anchors
                    .iter_mut()
                    .filter(|a| body.anchors.iter().any(|b| b.0 == a.id))
                {
                    if !a.locked && a.kind != Kind::Manual && region.contains(a.pos) {
                        a.tip_diameter = Some(d.min(self.params.tip_base_diameter_mm));
                    }
                }
            }
        }
    }

    /// Baseline for comparison: 2 mm XY grid on every face below the critical angle.
    fn grid_baseline(&mut self, on: &Surface, near: &mut Near, region: Region) {
        let Some(b) = on.part.bounds() else { return };
        let min_down = self.params.critical_angle_deg.to_radians().cos();
        let (i0, i1) = (
            (b.min.x / 2.0).floor() as i32,
            (b.max.x / 2.0).ceil() as i32,
        );
        let (j0, j1) = (
            (b.min.y / 2.0).floor() as i32,
            (b.max.y / 2.0).ceil() as i32,
        );
        for j in j0..=j1 {
            for i in i0..=i1 {
                for (z, n) in on.bvh.vertical_hits(i as f32 * 2.0, j as f32 * 2.0) {
                    let pos = Vec3::new(i as f32 * 2.0, j as f32 * 2.0, z);
                    if -n.z > min_down + 1e-4 && !on.bvh.inside(pos + n * 0.02) {
                        self.try_add(&on.bvh, near, region, pos, n, Kind::Overhang, 0.1);
                    }
                }
            }
        }
    }

    /// Derives the geometry. Manual anchors, and others the surface has moved
    /// away from, snap to it. Anchors over 2 mm off the part come back in
    /// [`Supports::unrouted`]: their tips would touch nothing.
    pub fn build(&self, part: &Mesh) -> Supports {
        self.build_with(&Bvh::new(part))
    }

    /// [`SupportSet::build`] on a prepared part.
    pub fn build_on(&self, on: &Surface) -> Supports {
        self.build_with(&on.bvh)
    }

    fn build_with(&self, bvh: &Bvh) -> Supports {
        let (mut anchors, mut off) = (Vec::new(), Vec::new());
        let at: Vec<_> = (self.anchors.par_iter())
            .map(|a| bvh.closest(a.pos, 2.0))
            .collect();
        for (a, at) in self.anchors.iter().zip(at) {
            let Some((q, n)) = at else {
                off.push(Unrouted {
                    id: a.id,
                    pos: a.pos,
                });
                continue;
            };
            let mut a = a.clone();
            // Half the tip depth still leaves the tip sunk into the part.
            if a.normal == Vec3::ZERO || q.distance(a.pos) > self.params.tip_depth_mm / 2.0 {
                (a.pos, a.normal) = (q, n);
            }
            anchors.push(a);
        }
        let mut out = route::build(bvh, &anchors, &self.params);
        out.unrouted.extend(off);
        out.unrouted.sort_by_key(|u| u.id);
        out
    }
}

fn tip_capacity(p: &SupportParams, d: Option<f32>) -> f32 {
    let d = d.unwrap_or(p.tip_diameter_mm);
    // MPa * mm² = N
    p.tau_tip_mpa * std::f32::consts::PI * d * d / 4.0
}

#[derive(Default, Clone)]
struct Body {
    /// Ids and what each tip holds, N.
    anchors: Vec<(u32, f32)>,
    /// Sum over `anchors`.
    capacity: f32,
    candidates: Vec<usize>,
    plate: bool,
}

/// `(layer, cell, sample index, anchor id and capacity)` waiting for its layer.
type Pending = (u32, u32, Option<usize>, Option<(u32, f32)>);

/// Walks the layers bottom-up tracking connected bodies (spec 4.4). Returns the
/// worst short layer per body: `(layer, demand N, capacity N, body)`.
fn load_walk(
    part: &Mesh,
    p: &SupportParams,
    anchors: &[Anchor],
    samples: Option<&[Sample]>,
) -> Vec<(u32, f32, f32, Body)> {
    let meshes = std::slice::from_ref(part);
    let Some(raster) = Raster::new(meshes, p.cell_mm.max(0.1), p.layer_height_mm) else {
        return Vec::new();
    };
    let layer_of = |z: f32| (z / raster.lh).floor().max(0.0) as u32;
    let mut queue: Vec<Pending> = anchors
        .par_iter()
        .map(|a| {
            (
                layer_of(a.pos.z),
                raster.at(a.pos.truncate()),
                None,
                Some((a.id, tip_capacity(p, a.tip_diameter))),
            )
        })
        .chain(
            samples
                .unwrap_or_default()
                .par_iter()
                .enumerate()
                .map(|(i, s)| {
                    (
                        layer_of(s.pos.z),
                        raster.at(s.pos.truncate()),
                        Some(i),
                        None,
                    )
                }),
        )
        .collect();
    queue.par_sort_by_key(|q| q.0);

    let mut set: Vec<usize> = Vec::new();
    let mut bodies: Vec<Body> = Vec::new();
    let mut prev_body: Vec<usize> = Vec::new();
    let mut worst: std::collections::BTreeMap<usize, (u32, f32, f32)> = Default::default();
    let find = |set: &mut Vec<usize>, mut i: usize| {
        while set[i] != i {
            set[i] = set[set[i]];
            i = set[i];
        }
        i
    };
    let mut next = 0;
    let mut pending: Vec<usize> = Vec::new();
    raster.for_each_layer(meshes, |layer| {
        let mut cur = Vec::with_capacity(layer.comps.len());
        for comp in &layer.comps {
            let mut id = None;
            for &b in &comp.below {
                let r = find(&mut set, prev_body[b as usize]);
                match id {
                    None => id = Some(r),
                    Some(keep) if keep != r => {
                        set[r] = keep;
                        let other = std::mem::take(&mut bodies[r]);
                        for a in other.anchors {
                            bodies[keep].capacity += a.1;
                            bodies[keep].anchors.push(a);
                        }
                        bodies[keep].candidates.extend(other.candidates);
                        bodies[keep].plate |= other.plate;
                    }
                    _ => {}
                }
            }
            let id = id.unwrap_or_else(|| {
                set.push(set.len());
                bodies.push(Body {
                    plate: layer.k == 0,
                    ..Default::default()
                });
                set.len() - 1
            });
            cur.push(id);
        }
        // Attach anchors and candidates whose layer has been reached.
        while next < queue.len() && queue[next].0 <= layer.k {
            pending.push(next);
            next += 1;
        }
        pending.retain(|&i| {
            let (k, cell, sample, anchor) = queue[i];
            let Some(comp) = raster.near(layer, cell, 3) else {
                return layer.k < k + 8;
            };
            let body = find(&mut set, cur[comp]);
            if let Some(s) = sample {
                bodies[body].candidates.push(s);
            }
            if let Some(a) = anchor {
                bodies[body].capacity += a.1;
                bodies[body].anchors.push(a);
            }
            false
        });
        let mut area: std::collections::BTreeMap<usize, f32> = Default::default();
        for (i, comp) in layer.comps.iter().enumerate() {
            let r = find(&mut set, cur[i]);
            *area.entry(r).or_default() += comp.count as f32 * raster.cell_area();
        }
        for (body, a) in area {
            if bodies[body].plate {
                continue;
            }
            // kPa * mm² = mN
            let demand = p.sigma_film_kpa * a * 1e-3 * p.safety_factor;
            let cap = bodies[body].capacity;
            if cap < demand && worst.get(&body).is_none_or(|w| demand - cap > w.1 - w.2) {
                worst.insert(body, (layer.k, demand, cap));
            }
        }
        prev_body = cur;
    });
    let mut out: Vec<_> = worst
        .into_iter()
        .filter(|(b, _)| find(&mut set, *b) == *b && !bodies[*b].plate)
        .map(|(b, (k, d, c))| (k, d, c, bodies[b].clone()))
        .collect();
    out.sort_by_key(|w| w.0);
    out
}

/// The cell nearest the centroid, which may lie outside a bent region.
fn middle(raster: &Raster, layer: &LayerComps, comp: usize) -> Vec2 {
    let at = || layer.cells(comp).map(|c| raster.pos(c));
    let mean = at().sum::<Vec2>() / layer.comps[comp].count as f32;
    at().min_by(|a, b| {
        a.distance_squared(mean)
            .total_cmp(&b.distance_squared(mean))
    })
    .unwrap_or(mean)
}

/// Regions of the union of `meshes` that start in mid-air, lowest first, and the
/// number of ignored ones under [`TINY_ISLAND_MM2`].
pub fn find_islands(meshes: &[Mesh], cell_mm: f32, layer_height: f32) -> (Vec<Island>, usize) {
    let (mut islands, mut tiny) = (Vec::new(), 0);
    let Some(raster) = Raster::new(meshes, cell_mm, layer_height) else {
        return (islands, tiny);
    };
    raster.for_each_layer(meshes, |layer| {
        if layer.k == 0 {
            return;
        }
        for (i, comp) in layer.comps.iter().enumerate() {
            if !comp.below.is_empty() {
                continue;
            }
            let area_mm2 = comp.count as f32 * raster.cell_area();
            if area_mm2 < TINY_ISLAND_MM2 {
                tiny += 1;
                continue;
            }
            let c = middle(&raster, layer, i);
            islands.push(Island {
                layer: layer.k,
                pos: c.extend((layer.k as f32 + 0.5) * raster.lh),
                area_mm2,
            });
        }
    });
    (islands, tiny)
}

/// A hollow that opens only towards the film. It pulls a vacuum on every lift
/// and can tear the part or the film.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cup {
    /// Layer where the hollow starts, which is where a vent helps most.
    pub layer: u32,
    /// A point in the hollow at that layer.
    pub pos: Vec3,
    /// Largest closed cross-section.
    pub area_mm2: f32,
    /// It never opens, so liquid resin stays inside.
    pub sealed: bool,
}

/// Cups smaller than this are not worth a warning.
const MIN_CUP_MM2: f32 = 10.0;
const MIN_CUP_HEIGHT_MM: f32 = 0.5;

/// Suction cups in the union of `meshes`, lowest first. The plate closes what
/// stands on it.
pub fn find_cups(meshes: &[Mesh], layer_height: f32) -> Vec<Cup> {
    #[derive(Clone, Copy)]
    struct Space {
        open: bool,
        /// First layer and a place in it.
        first: (u32, Vec2),
        last: u32,
        /// Cells of the largest closed cross-section.
        peak: usize,
    }
    fn root(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    // ponytail: vents narrower than 0.2 mm count as closed; resin barely flows there.
    let Some(raster) = Raster::new(meshes, 0.2, layer_height) else {
        return Vec::new();
    };
    // Spaces that touch between layers share a root in `up`.
    let (mut up, mut spaces): (Vec<usize>, Vec<Space>) = Default::default();
    let mut prev: Vec<usize> = Vec::new();
    let mut top = 0;
    raster.for_each_gap(meshes, |layer| {
        top = layer.k;
        let mut cur = Vec::with_capacity(layer.comps.len());
        for (i, comp) in layer.comps.iter().enumerate() {
            let id = up.len();
            up.push(id);
            let starts = i != 0 && comp.below.is_empty();
            spaces.push(Space {
                open: i == 0,
                first: (
                    layer.k,
                    if starts {
                        middle(&raster, layer, i)
                    } else {
                        Vec2::ZERO // Replaced by the space below.
                    },
                ),
                last: layer.k,
                peak: 0,
            });
            for &b in &comp.below {
                let old = root(&mut up, prev[b as usize]);
                let new = root(&mut up, id);
                if old != new {
                    up[new] = old;
                    let from = spaces[new];
                    let to = &mut spaces[old];
                    to.open |= from.open;
                    if from.first.0 < to.first.0 {
                        to.first = from.first;
                    }
                    to.last = layer.k;
                    to.peak = to.peak.max(from.peak);
                }
            }
            cur.push(id);
        }
        // Only now is it known which spaces are open at this layer.
        for (comp, &id) in layer.comps.iter().zip(&cur) {
            let s = &mut spaces[root(&mut up, id)];
            if !s.open {
                s.peak = s.peak.max(comp.count);
            }
        }
        prev = cur;
    });
    let mut cups: Vec<Cup> = (0..up.len())
        .filter(|&i| up[i] == i)
        .map(|i| spaces[i])
        .filter(|s| {
            s.peak as f32 * raster.cell_area() >= MIN_CUP_MM2
                && (s.last + 1 - s.first.0) as f32 * raster.lh >= MIN_CUP_HEIGHT_MM
        })
        .map(|s| Cup {
            layer: s.first.0,
            pos: (s.first.1).extend((s.first.0 as f32 + 0.5) * raster.lh),
            area_mm2: s.peak as f32 * raster.cell_area(),
            sealed: !s.open && s.last < top,
        })
        .collect();
    cups.sort_by_key(|c| c.layer);
    cups
}

/// Re-slices part plus supports and checks islands, minima, collisions and load.
pub fn validate(part: &Mesh, set: &SupportSet, supports: &Supports) -> Report {
    validate_on(&Surface::new(part), set, supports)
}

/// [`validate`] on a prepared part.
pub fn validate_on(on: &Surface, set: &SupportSet, supports: &Supports) -> Report {
    let (p, part, bvh) = (&set.params, on.part, &on.bvh);
    let unrouted: Vec<u32> = supports.unrouted.iter().map(|u| u.id).collect();
    let held: Vec<Anchor> = set
        .anchors
        .iter()
        .filter(|a| !unrouted.contains(&a.id))
        .cloned()
        .collect();
    let mut report = Report {
        unrouted: supports.unrouted.clone(),
        anchor_count: set.anchors.len(),
        ..Default::default()
    };

    let both = [part.clone(), supports.mesh.clone()];
    (report.islands, report.tiny_islands) = find_islands(&both, p.cell_mm, p.layer_height_mm);
    if !supports.mesh.is_empty() {
        let only = std::slice::from_ref(&supports.mesh);
        if let Some(raster) = Raster::new(only, p.cell_mm.max(0.1), p.layer_height_mm) {
            raster.for_each_layer(only, |layer| {
                let cells: usize = layer.comps.iter().map(|c| c.count).sum();
                report.support_volume_mm3 += cells as f32 * raster.cell_area() * raster.lh;
            });
        }
    }
    report.unsupported_minima = (on.minima.iter())
        .map(|m| m.pos)
        .filter(|m| !held.iter().any(|a| a.pos.distance(*m) <= 0.5))
        .collect();
    let near = set.near();
    let samples = detect::overhang_samples(part, p, &on.minima, &near, None);
    // Where a contact would fit, it was deleted or never asked for.
    let bare: Vec<Vec3> = (set.bare(on, &near, Region::ALL, samples).iter())
        .filter(|(_, fits)| !fits)
        .map(|(s, _)| s.pos)
        .collect();
    report.no_room = areas(&bare, p.lowest_anchor_distance_mm);
    report.collisions = supports
        .struts
        .par_iter()
        .filter(|s| s.collides(bvh))
        .copied()
        .collect();
    report.weak_layers = load_walk(part, p, &held, None)
        .into_iter()
        .map(|w| (w.0, w.1, w.2))
        .collect();
    report
}
