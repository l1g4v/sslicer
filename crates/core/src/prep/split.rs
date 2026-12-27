//! Plane cuts and smart splitting of oversized models (spec 2.1).
//!
//! Flow: [`plan_split`] returns a [`SplitPlan`] with preview parts; the input is
//! not modified; [`apply_split`] replays the plan and adds the connectors.
//! Pieces keep the model's orientation; a piece "fits" if it fits the volume as
//! is or turned 90° about Z.

use glam::{DQuat, DVec3, Vec3};
use manifold3d::{CrossSection, JoinType, Manifold};
use serde::{Deserialize, Serialize};

use super::{bodies, rod, solid, to_mesh};
use crate::error::{Error, Result};
use crate::mesh::Mesh;

/// Candidate offset spacing (mm).
const STEP: f64 = 5.0;
const BEAM: usize = 4;
/// Candidates per part that are really cut after cheap ranking.
const TRIES: usize = 8;

/// The plane `normal · p = offset`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Plane {
    /// Unit normal.
    pub normal: [f64; 3],
    /// Offset along the normal (mm).
    pub offset: f64,
}

/// Alignment peg/socket dimensions (mm).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PegOptions {
    /// Peg diameter.
    pub diameter: f64,
    /// Peg length beyond the cut face.
    pub length: f64,
    /// Socket clearance per side, and extra socket depth.
    pub clearance: f64,
}

impl Default for PegOptions {
    fn default() -> Self {
        PegOptions {
            diameter: 4.0,
            length: 4.0,
            clearance: 0.15,
        }
    }
}

/// Split parameters.
#[derive(Debug, Clone)]
pub struct SplitOptions {
    /// Build volume `[x, y, z]` (mm), e.g. `Printer::volume_mm`.
    pub volume: [f32; 3],
    /// Clearance kept on every side of the volume (mm).
    pub margin: f32,
    /// Cuts leaving a region thinner than this are rejected (mm).
    pub min_section: f32,
    /// Add alignment pegs and sockets.
    pub pegs: Option<PegOptions>,
    /// Give up beyond this many parts.
    pub max_parts: usize,
}

impl SplitOptions {
    /// Defaults (2 mm margin, 2 mm minimum section, no pegs) for a volume.
    pub fn new(volume: [f32; 3]) -> Self {
        SplitOptions {
            volume,
            margin: 2.0,
            min_section: 2.0,
            pegs: None,
            max_parts: 64,
        }
    }
}

impl PegOptions {
    /// Checks the dimensions, returning a clear message for bad input.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let mm = |name: &str, v: f64, lo: f64, hi: f64| -> std::result::Result<(), String> {
            if !v.is_finite() || !(lo..=hi).contains(&v) {
                return Err(format!("{name} must be between {lo} and {hi} mm"));
            }
            Ok(())
        };
        mm("peg diameter", self.diameter, 0.5, 50.0)?;
        mm("peg length", self.length, 0.5, 50.0)?;
        mm("peg clearance", self.clearance, 0.0, 2.0)
    }
}

/// The tunable split settings saved with a project. The build volume comes
/// from the printer, so it is not stored here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitSettings {
    /// Clearance kept on every side of the volume (mm).
    pub margin_mm: f32,
    /// Cuts leaving a region thinner than this are rejected (mm).
    pub min_section_mm: f32,
    /// Give up beyond this many parts.
    pub max_parts: usize,
    /// Alignment pegs and sockets, if wanted.
    pub pegs: Option<PegOptions>,
}

impl Default for SplitSettings {
    fn default() -> Self {
        SplitSettings {
            margin_mm: 2.0,
            min_section_mm: 2.0,
            max_parts: 64,
            pegs: None,
        }
    }
}

impl SplitSettings {
    /// Split options for a printer's build volume.
    pub fn to_options(&self, volume: [f32; 3]) -> SplitOptions {
        SplitOptions {
            volume,
            margin: self.margin_mm,
            min_section: self.min_section_mm,
            pegs: self.pegs,
            max_parts: self.max_parts,
        }
    }

    /// Checks the settings, returning a clear message for bad input.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if !self.margin_mm.is_finite() || !(0.0..=50.0).contains(&self.margin_mm) {
            return Err("margin must be between 0 and 50 mm".into());
        }
        if !self.min_section_mm.is_finite() || !(0.5..=50.0).contains(&self.min_section_mm) {
            return Err("minimum section must be between 0.5 and 50 mm".into());
        }
        if !(1..=256).contains(&self.max_parts) {
            return Err("max parts must be between 1 and 256".into());
        }
        if let Some(p) = &self.pegs {
            p.validate()?;
        }
        Ok(())
    }
}

/// One planned cut and its score terms.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cut {
    /// Index of the part (in the list at this step) being cut. The part is
    /// removed and its pieces are appended.
    pub part: usize,
    /// Cutting plane.
    pub plane: Plane,
    /// Cut face area (mm²).
    pub area: f64,
    /// Fraction of the cut face thinner than `min_section`.
    pub thin: f64,
    /// Visible seam length: outer outline of the cut face (mm).
    pub seam: f64,
}

/// A peg on part `peg` and its socket in part `socket`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connector {
    /// Point on the cut face.
    pub position: [f64; 3],
    /// Peg direction (unit).
    pub axis: [f64; 3],
    /// Final index of the part carrying the peg.
    pub peg: usize,
    /// Final index of the part with the socket.
    pub socket: usize,
}

/// A previewable, not yet applied split.
#[derive(Debug, Clone)]
pub struct SplitPlan {
    /// Cuts in order.
    pub cuts: Vec<Cut>,
    /// Preview parts, without connectors.
    pub parts: Vec<Mesh>,
    /// Planned connectors.
    pub connectors: Vec<Connector>,
    /// Peg dimensions, if requested.
    pub pegs: Option<PegOptions>,
    /// Total score; lower is better.
    pub score: f64,
}

/// Cuts `mesh` by a plane into capped, watertight pieces. Errors if the plane
/// misses the model.
pub fn plane_cut(mesh: &Mesh, plane: Plane) -> Result<Vec<Mesh>> {
    let n = DVec3::from_array(plane.normal);
    let len = n.length();
    if !(len.is_finite() && len > 1e-9 && plane.offset.is_finite()) {
        return Err(Error::Prep("invalid cut plane".into()));
    }
    cut(&solid(mesh)?, (n / len).to_array(), plane.offset / len)
        .ok_or_else(|| Error::Prep("cut plane does not cross the model".into()))
}

fn cut(m: &Manifold, normal: [f64; 3], offset: f64) -> Option<Vec<Mesh>> {
    let (a, b) = m.split_by_plane(normal, offset);
    if a.volume() < 1e-3 || b.volume() < 1e-3 {
        return None;
    }
    // Negative side first.
    Some([b, a].iter().flat_map(|h| bodies(&to_mesh(h))).collect())
}

struct Part {
    mesh: Mesh,
    size: Vec3,
    /// Lower bound on the number of printable pieces.
    need: usize,
}

impl Part {
    fn new(mesh: Mesh, limit: Vec3) -> Part {
        let size = mesh.bounds().map_or(Vec3::ZERO, |b| b.size());
        Part {
            need: need(size, limit),
            mesh,
            size,
        }
    }
}

fn need(size: Vec3, limit: Vec3) -> usize {
    let n = |s: f32, l: f32| ((s - 1e-3) / l).ceil().max(1.0) as usize;
    let xy = (n(size.x, limit.x) * n(size.y, limit.y)).min(n(size.y, limit.x) * n(size.x, limit.y));
    xy.saturating_mul(n(size.z, limit.z))
}

struct State {
    parts: Vec<std::rc::Rc<Part>>,
    cuts: Vec<Cut>,
    /// Candidate peg positions per cut.
    anchors: Vec<Vec<DVec3>>,
    cost: f64,
}

impl State {
    fn estimate(&self) -> f64 {
        let parts: usize = self.parts.iter().map(|p| p.need).sum();
        self.cost + 10.0 * parts as f64
    }

    fn done(&self) -> bool {
        self.parts.iter().all(|p| p.need == 1)
    }
}

/// Cross-section of a part on a candidate plane.
struct Section {
    area: f64,
    thin: f64,
    seam: f64,
    anchors: Vec<DVec3>,
    /// Outline points in model space.
    outline: Vec<Vec3>,
}

/// `None` if the plane misses or leaves a region thinner than `min_section`.
fn section(m: &Manifold, n: DVec3, offset: f64, opts: &SplitOptions) -> Option<Section> {
    // Turn the plane normal onto +Z so the kernel can slice it.
    let q = DQuat::from_rotation_arc(n, DVec3::Z);
    let t = glam::DAffine3::from_quat(q).to_cols_array();
    let polys = m.transform(&t).slice_at_z(offset);
    let all = CrossSection::from_polygons(&polys);
    let area = all.area();
    if area < 1e-6 {
        return None;
    }
    let half = f64::from(opts.min_section) / 2.0 - 0.05;
    let mut opened = 0.0;
    for region in all.decompose() {
        let core = region.offset(-half, JoinType::Miter, 2.0, 0);
        if core.is_empty() {
            return None;
        }
        opened += core
            .offset(half, JoinType::Miter, 2.0, 0)
            .area()
            .min(region.area());
    }
    let back = q.inverse();
    let lift = |p: &[f64; 2]| back * DVec3::new(p[0], p[1], offset);
    let seam = polys
        .iter()
        .filter(|p| CrossSection::from_simple_polygon(p).area() > 0.0)
        .map(|p| {
            (0..p.len())
                .map(|i| lift(&p[i]).distance(lift(&p[(i + 1) % p.len()])))
                .sum::<f64>()
        })
        .sum();
    let mut anchors = Vec::new();
    if let Some(peg) = opts.pegs {
        // Keep 1 mm of wall around each socket; two pegs per region, far apart.
        let inset = peg.diameter / 2.0 + peg.clearance + 1.0;
        for region in all.offset(-inset, JoinType::Miter, 2.0, 0).decompose() {
            let pts: Vec<[f64; 2]> = region.to_polygons().into_iter().flatten().collect();
            let dist = |a: &[f64; 2], b: &[f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
            let far = |from: [f64; 2]| {
                pts.iter()
                    .copied()
                    .max_by(|a, b| dist(a, &from).total_cmp(&dist(b, &from)))
            };
            let Some(a) = pts.first().and_then(|&p| far(p)) else {
                continue;
            };
            anchors.push(lift(&a));
            if let Some(b) = far(a)
                && dist(&a, &b) > 2.0 * peg.diameter
            {
                anchors.push(lift(&b));
            }
        }
    }
    Some(Section {
        area,
        thin: (1.0 - opened / area).max(0.0),
        seam,
        anchors,
        outline: polys.iter().flatten().map(|p| lift(p).as_vec3()).collect(),
    })
}

/// X, Y, Z plus the principal axes of the vertex cloud that differ from them.
fn axes(mesh: &Mesh) -> Vec<DVec3> {
    let count = mesh.vertices.len() as f64;
    let mean = mesh.vertices.iter().map(|v| v.as_dvec3()).sum::<DVec3>() / count;
    let mut cov = glam::DMat3::ZERO;
    for v in &mesh.vertices {
        let d = v.as_dvec3() - mean;
        cov += glam::DMat3::from_cols(d * d.x, d * d.y, d * d.z);
    }
    let mut out = vec![DVec3::X, DVec3::Y, DVec3::Z];
    // Power iteration, deflating each axis found.
    for _ in 0..2 {
        let mut v = DVec3::new(0.62, 0.53, 0.58);
        for _ in 0..50 {
            v = (cov * v).normalize_or_zero();
        }
        if v == DVec3::ZERO {
            break;
        }
        let lambda = v.dot(cov * v);
        cov -= glam::DMat3::from_cols(v * v.x, v * v.y, v * v.z) * lambda;
        if out.iter().all(|a| a.dot(v).abs() < 0.996) {
            out.push(v);
        }
    }
    out
}

/// Best children of `state`, made by cutting its most oversized part.
fn expand(state: &State, limit: Vec3, opts: &SplitOptions) -> Result<Vec<State>> {
    let Some((index, part)) = state
        .parts
        .iter()
        .enumerate()
        .max_by_key(|(i, p)| (p.need, std::cmp::Reverse(*i)))
    else {
        return Ok(Vec::new());
    };
    let m = solid(&part.mesh)?;
    let ref_area = f64::from(
        part.size.x * part.size.y + part.size.y * part.size.z + part.size.x * part.size.z,
    ) / 3.0;
    let ref_len = ref_area.sqrt() * 4.0;
    let min = f64::from(opts.min_section);

    let mut ranked = Vec::new();
    for n in axes(&part.mesh) {
        let proj: Vec<f64> = part
            .mesh
            .vertices
            .iter()
            .map(|v| v.as_dvec3().dot(n))
            .collect();
        let lo = proj.iter().copied().fold(f64::MAX, f64::min);
        let hi = proj.iter().copied().fold(f64::MIN, f64::max);
        let mut offsets: Vec<f64> = (1..)
            .map(|k| lo + STEP * f64::from(k))
            .take_while(|&o| o < hi - min)
            .collect();
        // Cuts that leave exactly one full build length on either end.
        for l in limit.to_array() {
            offsets.extend([lo + f64::from(l) - 0.01, hi - f64::from(l) + 0.01]);
        }
        offsets.push((lo + hi) / 2.0);
        for offset in offsets {
            if offset < lo + min || offset > hi - min {
                continue;
            }
            let Some(s) = section(&m, n, offset, opts) else {
                continue;
            };
            let cost = s.area / ref_area + 2.0 * s.thin + s.seam / ref_len;
            // Exact bounds of both halves without cutting.
            let mut boxes = [(Vec3::MAX, Vec3::MIN); 2];
            let mut grow = |side: usize, p: Vec3| {
                boxes[side] = (boxes[side].0.min(p), boxes[side].1.max(p));
            };
            for (v, d) in part.mesh.vertices.iter().zip(&proj) {
                grow(usize::from(*d > offset), *v);
            }
            for &p in &s.outline {
                grow(0, p);
                grow(1, p);
            }
            let pieces: usize = boxes.iter().map(|(a, b)| need(*b - *a, limit)).sum();
            ranked.push((10.0 * pieces as f64 + cost, cost, n, offset, s));
        }
    }
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = Vec::new();
    for (_, cost, n, offset, s) in ranked.into_iter().take(TRIES) {
        let Some(pieces) = cut(&m, n.to_array(), offset) else {
            continue;
        };
        let mut parts = state.parts.clone();
        parts.remove(index);
        parts.extend(
            pieces
                .into_iter()
                .map(|p| std::rc::Rc::new(Part::new(p, limit))),
        );
        let mut cuts = state.cuts.clone();
        cuts.push(Cut {
            part: index,
            plane: Plane {
                normal: n.to_array(),
                offset,
            },
            area: s.area,
            thin: s.thin,
            seam: s.seam,
        });
        let mut anchors = state.anchors.clone();
        anchors.push(s.anchors);
        out.push(State {
            parts,
            cuts,
            anchors,
            cost: state.cost + cost,
        });
    }
    Ok(out)
}

/// Plans cuts so every part fits the build volume. A model that already fits
/// yields a plan with no cuts.
pub fn plan_split(mesh: &Mesh, opts: &SplitOptions) -> Result<SplitPlan> {
    solid(mesh)?;
    if opts.pegs.is_some_and(|p| {
        !(p.diameter > 0.0 && p.length > 0.0 && p.clearance >= 0.0)
            || !(p.diameter + p.length + p.clearance).is_finite()
    }) {
        return Err(Error::Prep("invalid peg dimensions".into()));
    }
    if !(opts.margin >= 0.0 && opts.min_section >= 0.1) {
        return Err(Error::Prep(
            "margin must be >= 0 and min_section >= 0.1".into(),
        ));
    }
    // Pegs stick out of a cut face, so reserve their length on every axis.
    let peg = opts.pegs.map_or(0.0, |p| p.length as f32);
    let limit = Vec3::from_array(opts.volume) - Vec3::splat(2.0 * opts.margin + peg);
    if !(limit.min_element() > opts.min_section && limit.is_finite()) {
        return Err(Error::Unsplittable(format!(
            "build volume minus margin and pegs leaves {limit} mm"
        )));
    }
    let whole = mesh.bounds().map_or(Vec3::ZERO, |b| b.size());
    let parts = if need(whole, limit) == 1 {
        vec![mesh.clone()]
    } else {
        bodies(mesh)
    };
    let start = State {
        parts: parts
            .into_iter()
            .map(|p| std::rc::Rc::new(Part::new(p, limit)))
            .collect(),
        cuts: Vec::new(),
        anchors: Vec::new(),
        cost: 0.0,
    };
    let too_many = || Error::Unsplittable(format!("needs more than {} parts", opts.max_parts));
    if start
        .parts
        .iter()
        .map(|p| p.need)
        .fold(0, usize::saturating_add)
        > opts.max_parts
    {
        return Err(too_many());
    }

    let mut beam = vec![start];
    while !beam.iter().all(State::done) {
        let mut next = Vec::new();
        for state in beam {
            if state.done() {
                next.push(state);
            } else if state.parts.len() < opts.max_parts {
                next.extend(expand(&state, limit, opts)?);
            }
        }
        next.retain(|s| s.parts.len() <= opts.max_parts);
        next.sort_by(|a, b| a.estimate().total_cmp(&b.estimate()));
        next.truncate(BEAM);
        if next.is_empty() {
            return Err(Error::Unsplittable(format!(
                "no cut avoids sections thinner than {} mm within {} parts",
                opts.min_section, opts.max_parts
            )));
        }
        beam = next;
    }
    let best = beam
        .into_iter()
        .min_by(|a, b| a.estimate().total_cmp(&b.estimate()))
        .ok_or_else(too_many)?;
    let score = best.estimate();
    let parts: Vec<Mesh> = best.parts.iter().map(|p| p.mesh.clone()).collect();
    let connectors = match opts.pegs {
        Some(peg) => connectors(&parts, &best.cuts, &best.anchors, peg)?,
        None => Vec::new(),
    };
    Ok(SplitPlan {
        cuts: best.cuts,
        parts,
        connectors,
        pegs: opts.pegs,
        score,
    })
}

/// Keeps anchors where both neighbouring parts have room for peg and socket.
fn connectors(
    parts: &[Mesh],
    cuts: &[Cut],
    anchors: &[Vec<DVec3>],
    peg: PegOptions,
) -> Result<Vec<Connector>> {
    let solids: Vec<Manifold> = parts.iter().map(solid).collect::<Result<_>>()?;
    let find = |p: DVec3| {
        solids
            .iter()
            .position(|s| s.winding_number(p.to_array()) != 0)
    };
    let holds = |part: usize, probe: &Manifold| {
        probe.intersection(&solids[part]).volume() > probe.volume() * 0.999
    };
    let r = peg.diameter / 2.0 + peg.clearance + 0.5;
    let mut out: Vec<Connector> = Vec::new();
    for (cut, points) in cuts.iter().zip(anchors) {
        let n = DVec3::from_array(cut.plane.normal);
        for &p in points {
            let (Some(a), Some(b)) = (find(p - n * 0.05), find(p + n * 0.05)) else {
                continue;
            };
            let base = rod(p - n * 1.5, p - n * 0.01, peg.diameter / 2.0);
            let room = rod(p + n * 0.01, p + n * (peg.length + peg.clearance + 0.5), r);
            let clear = out
                .iter()
                .all(|c| DVec3::from_array(c.position).distance(p) > 2.0 * r + peg.length);
            if a != b && clear && holds(a, &base) && holds(b, &room) {
                out.push(Connector {
                    position: p.to_array(),
                    axis: n.to_array(),
                    peg: a,
                    socket: b,
                });
            }
        }
    }
    Ok(out)
}

/// Replays `plan` on `mesh` and returns the printable parts.
pub fn apply_split(mesh: &Mesh, plan: &SplitPlan) -> Result<Vec<Mesh>> {
    solid(mesh)?;
    let mismatch = || Error::Prep("split plan does not match this mesh".into());
    let mut parts = if plan.cuts.is_empty() && plan.parts.len() == 1 {
        vec![mesh.clone()]
    } else {
        bodies(mesh)
    };
    for c in &plan.cuts {
        if c.part >= parts.len() {
            return Err(mismatch());
        }
        let old = parts.remove(c.part);
        parts.extend(plane_cut(&old, c.plane)?);
    }
    if parts.len() != plan.parts.len() {
        return Err(mismatch());
    }
    let Some(peg) = plan.pegs else {
        return Ok(parts);
    };
    let mut solids: Vec<Manifold> = parts.iter().map(solid).collect::<Result<_>>()?;
    for c in &plan.connectors {
        if c.peg >= solids.len() || c.socket >= solids.len() {
            return Err(mismatch());
        }
        let (p, n) = (DVec3::from_array(c.position), DVec3::from_array(c.axis));
        let pin = rod(p - n, p + n * peg.length, peg.diameter / 2.0);
        let hole = rod(
            p - n * 0.05,
            p + n * (peg.length + peg.clearance),
            peg.diameter / 2.0 + peg.clearance,
        );
        solids[c.peg] = solids[c.peg].union(&pin);
        solids[c.socket] = solids[c.socket].difference(&hole);
    }
    Ok(solids.iter().map(to_mesh).collect())
}
