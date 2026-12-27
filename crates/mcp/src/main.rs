//! `sslicer-mcp` - the slicer as an MCP server over stdio.
//!
//! Every tool calls [`sslicer_core::project::Project`], the same document the
//! GUI edits. Slow work runs on a copy in a blocking thread and is swapped in on
//! success, so a failed or cancelled call changes nothing.

mod sandbox;

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use glam::{EulerRot, Quat, Vec3};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt, tool, tool_handler, tool_router, transport,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use sslicer_core::prep::history::History;
use sslicer_core::prep::hollow::{DrainHole, HollowOptions};
use sslicer_core::prep::orient::OrientWeights;
use sslicer_core::prep::repair::RepairOptions;
use sslicer_core::prep::split::{PegOptions, SplitOptions, SplitPlan};
use sslicer_core::prep::volume;
use sslicer_core::project::{EXTENSION, Item, Project, Settings, Setup, Sliced};
use sslicer_core::support::{self, Region, SupportParams, geom};
use sslicer_core::{Device, JobCtx, Mesh, Printer, Resin, SliceOptions, Transform, profile};
use tokio::sync::Mutex;

use sandbox::Sandbox;

/// SLA slicer MCP server. Speaks MCP on stdin/stdout; logs go to stderr.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Folder the server may read and write (repeatable). Replaces the default
    /// projects folder in the user data directory.
    #[arg(long, value_name = "DIR")]
    allow_dir: Vec<PathBuf>,
}

#[derive(Default)]
struct State {
    project: Project,
    history: History<Project>,
    /// Pending split: part, the mesh it was planned on, plan, printer.
    plan: Option<(u32, Arc<Mesh>, SplitPlan, Printer)>,
    sliced: Option<Arc<Sliced>>,
}

#[derive(Clone)]
struct Server {
    state: Arc<Mutex<State>>,
    sandbox: Arc<Sandbox>,
    /// Modifier settings of the opened project, written back on save.
    settings: Arc<std::sync::Mutex<Option<Settings>>>,
}

type ToolResult = Result<CallToolResult, ErrorData>;
/// Failures the caller can act on; reported as tool errors, not protocol errors.
type Outcome<T> = Result<T, String>;

fn reply(outcome: Outcome<Value>) -> ToolResult {
    Ok(match outcome {
        Ok(value) => CallToolResult::structured(value),
        Err(message) => CallToolResult::error(vec![ContentBlock::text(message)]),
    })
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportArgs {
    /// .stl, .obj or .3mf file; relative paths start in the first allowed folder.
    path: String,
    /// Plate to put it on (default 0).
    #[serde(default)]
    plate: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BedArgs {
    /// What to do: "add", "rename", "remove", "active" or "move".
    action: String,
    /// Bed index (0-based) for rename, remove, active and move.
    #[serde(default)]
    bed: Option<usize>,
    /// Name for "add" (default "Bed N"), or the new name for "rename".
    #[serde(default)]
    name: Option<String>,
    /// Part id to move, for "move".
    #[serde(default)]
    part: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InspectArgs {
    /// Also list this part's support anchors.
    anchors_of: Option<u32>,
    /// Check the build volume of this printer.
    printer: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PartArgs {
    /// Part id.
    part: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TransformArgs {
    /// Part id.
    part: u32,
    /// Rotation in degrees about the X, then Y, then Z axis, through the part's centre.
    rotate_deg: Option<[f32; 3]>,
    /// Scale factors along X, Y, Z (0.001 to 1000).
    scale: Option<[f32; 3]>,
    /// Mirror along one axis.
    mirror: Option<Axis>,
    /// Slide over the plate, [x, y] in mm. Applied last.
    move_mm: Option<[f32; 2]>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OrientArgs {
    /// Part id.
    part: u32,
    /// Which candidate to apply, 0 = best (default).
    #[serde(default)]
    choice: usize,
    /// Only list the candidates, change nothing.
    #[serde(default)]
    preview: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArrangeArgs {
    /// Printer profile id.
    printer: String,
    /// Space between parts in mm (default 5).
    gap_mm: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HollowArgs {
    /// Part id.
    part: u32,
    /// Wall thickness in mm (default 2).
    wall_mm: Option<f32>,
    /// Grid size in mm; smaller is more exact and slower.
    voxel_mm: Option<f32>,
    /// Drain hole diameter in mm (default 3).
    drain_diameter_mm: Option<f32>,
    /// Drain holes per cavity, 0 to 10 (default 2). Without holes, resin stays trapped.
    drain_holes: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DrainArgs {
    /// Part id.
    part: u32,
    /// Start point [x, y, z] in mm, on or just outside the surface.
    position: [f32; 3],
    /// Direction into the part.
    direction: [f32; 3],
    /// Diameter in mm (default 3).
    diameter_mm: Option<f32>,
    /// Depth in mm; must reach the cavity.
    depth_mm: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SplitArgs {
    /// Part id.
    part: u32,
    /// Printer the pieces must fit.
    printer: String,
    /// Distance kept from the build volume edges in mm (default 2).
    margin_mm: Option<f32>,
    /// Add alignment pegs and sockets.
    #[serde(default)]
    pegs: bool,
    /// Peg diameter in mm (default 4).
    peg_diameter_mm: Option<f64>,
    /// Socket clearance per side in mm (default 0.15).
    peg_clearance_mm: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SupportArgs {
    /// Part id.
    part: u32,
    /// "light", "medium" (default) or "heavy".
    preset: Option<String>,
    /// "auto" (default), "lattice", "tree" or "bar".
    mode: Option<String>,
    /// Printer profile id; sets the peel force of its film.
    printer: Option<String>,
    /// Resin profile name; sets the layer height for the checks.
    resin: Option<String>,
    /// Let supports stand on the part where the plate cannot be reached.
    #[serde(default)]
    allow_part_landing: bool,
    /// Drop earlier edits. Otherwise manual and locked anchors, deletions and
    /// no-support zones are kept.
    #[serde(default)]
    start_over: bool,
    /// Any other parameter by name, for example {"tip_diameter_mm": 0.4}. See
    /// `support_parameters` in list_profiles.
    #[serde(default)]
    advanced: serde_json::Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveAnchor {
    anchor: u32,
    /// New surface point [x, y, z] in mm.
    to: [f32; 3],
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TipSize {
    anchor: u32,
    /// Contact diameter in mm; omit for the preset's size.
    diameter_mm: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Zone {
    min: [f32; 3],
    max: [f32; 3],
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditSupportArgs {
    /// Part id.
    part: u32,
    /// Remove all supports and put the part back on the plate.
    #[serde(default)]
    remove_all: bool,
    /// Surface points [x, y, z] in mm to support.
    #[serde(default)]
    add: Vec<[f32; 3]>,
    #[serde(default)]
    r#move: Vec<MoveAnchor>,
    /// Anchor ids to delete.
    #[serde(default)]
    delete: Vec<u32>,
    #[serde(default)]
    tips: Vec<TipSize>,
    /// Boxes where automatic supports are not placed; anchors inside are deleted.
    #[serde(default)]
    no_support_zones: Vec<Zone>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SliceArgs {
    /// Printer profile id.
    printer: String,
    /// Resin profile name (default "Standard 50µm").
    resin: Option<String>,
    /// Plate to slice (default 0).
    #[serde(default)]
    plate: usize,
    /// "auto" (default: GPU, else CPU), "gpu" or "cpu".
    device: Option<String>,
    /// 1, 2, 4 (default) or 8.
    antialias: Option<u32>,
    /// Overrides the resin's layer height, mm.
    layer_height_mm: Option<f32>,
    /// Overrides the resin's exposure, seconds.
    exposure_s: Option<f32>,
    /// Overrides the resin's bottom exposure, seconds.
    bottom_exposure_s: Option<f32>,
    /// Overrides the resin's number of bottom layers.
    bottom_layers: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IslandArgs {
    /// Plate to check (default 0).
    #[serde(default)]
    plate: usize,
    /// Layer height in mm (default 0.05).
    layer_height_mm: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    /// Output file. The extension picks the format: .goo, .ctb, .sl1 or .sl1s as
    /// the sliced printer accepts, or .stl for the unsliced plate.
    path: String,
    /// Replace an existing file.
    #[serde(default)]
    overwrite: bool,
    /// Plate for .stl (default 0). Print files use the plate that was sliced.
    #[serde(default)]
    plate: usize,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    /// File ending in .sslicer; relative paths start in the first allowed folder.
    path: String,
    /// Replace an existing file.
    #[serde(default)]
    overwrite: bool,
    /// Printer profile id to remember for the desktop app.
    printer: Option<String>,
    /// Resin profile name to remember for the desktop app.
    resin: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ListArgs {
    /// Printer id to filter the resins by.
    printer: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenArgs {
    /// A .sslicer file; relative paths start in the first allowed folder.
    path: String,
}

fn find_printer(id: &str) -> Outcome<Printer> {
    let all = profile::printers();
    let ids: Vec<_> = all.iter().map(|p| p.id.clone()).collect();
    all.into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| format!("unknown printer '{id}'; known: {}", ids.join(", ")))
}

fn find_resin(name: Option<&str>) -> Outcome<Resin> {
    let name = name.unwrap_or("Standard 50µm");
    let all = profile::resins();
    let names: Vec<_> = all.iter().map(|r| r.name.clone()).collect();
    all.into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| format!("unknown resin '{name}'; known: {}", names.join(", ")))
}

/// Parses a lowercase enum name with the type's own serde names.
fn named<T: serde::de::DeserializeOwned>(what: &str, name: &str) -> Outcome<T> {
    serde_json::from_value(json!(name)).map_err(|e| format!("{what}: {e}"))
}

fn point(p: [f32; 3]) -> Outcome<Vec3> {
    let v = Vec3::from(p);
    if v.is_finite() && v.abs().max_element() <= 1e4 {
        Ok(v)
    } else {
        Err(format!("{p:?} is not a usable position"))
    }
}

/// Two decimals are plenty for a reader, and keep replies short.
fn mm(v: Vec3) -> [f64; 3] {
    v.to_array().map(|x| (f64::from(x) * 100.0).round() / 100.0)
}

fn describe(item: &Item, printer: Option<&Printer>) -> Value {
    let b = item.bounds();
    let mut v = json!({
        "part": item.id,
        "name": item.name,
        "plate": item.plate,
        "triangles": item.mesh.triangle_count(),
        "volume_ml": volume(&item.mesh) / 1000.0,
        "min_mm": mm(b.min),
        "max_mm": mm(b.max),
        "size_mm": mm(b.size()),
        "watertight": item.defects == (0, 0),
    });
    if let Some(p) = printer {
        v["fits_printer"] = json!(!item.out_of_bounds(p));
    }
    if let Some(s) = &item.supports {
        let r = &s.report;
        v["supports"] = json!({
            "anchors": r.anchor_count,
            "structure": if s.lattice { "lattice" } else { "bar/tree" },
            "volume_ml": r.support_volume_mm3 / 1000.0,
            "unsupported_islands": r.islands.len(),
            "unsupported_low_points": r.unsupported_minima.len(),
            "weak_layers": r.weak_layers.len(),
            "collisions": r.collisions.len(),
            "anchors_without_support": r.unrouted.iter().map(|u| u.id).collect::<Vec<_>>(),
        });
    }
    v
}

fn scene_json(project: &Project, printer: Option<&Printer>) -> Value {
    json!({
        "plates": project.plates(),
        "beds": project.beds.iter().enumerate().map(|(i, b)| json!({
            "bed": i,
            "name": b.name,
            "active": i == project.active_bed,
        })).collect::<Vec<_>>(),
        "active_bed": project.active_bed,
        "parts": project.items.iter().map(|i| describe(i, printer)).collect::<Vec<_>>(),
    })
}

/// At most this many islands are listed; the count is always complete.
const MAX_LISTED: usize = 50;

fn islands_json(islands: &[(u32, support::Island)]) -> Value {
    json!({
        "count": islands.len(),
        "first": islands.iter().take(MAX_LISTED).map(|(part, i)| json!({
            "part": part,
            "layer": i.layer,
            "position_mm": mm(i.pos),
            "area_mm2": i.area_mm2,
        })).collect::<Vec<_>>(),
    })
}

fn cups_json(cups: &[(u32, support::Cup)]) -> Value {
    json!({
        "count": cups.len(),
        "first": cups.iter().take(MAX_LISTED).map(|(part, c)| json!({
            "part": part,
            "layer": c.layer,
            "position_mm": mm(c.pos),
            "area_mm2": c.area_mm2,
            "traps_resin": c.sealed,
        })).collect::<Vec<_>>(),
    })
}

/// Runs `work` off the async threads. When the client cancels, the job is told
/// to stop and the call returns at once; steps that cannot stop finish in the
/// background and their result is dropped.
async fn blocking<T: Send + 'static>(
    rc: &RequestContext<RoleServer>,
    work: impl FnOnce(&JobCtx) -> Outcome<T> + Send + 'static,
) -> Outcome<T> {
    let job = JobCtx::new();
    let inner = job.clone();
    let task = tokio::task::spawn_blocking(move || work(&inner));
    tokio::select! {
        done = task => done.unwrap_or_else(|_| Err("internal error; nothing was changed".into())),
        () = rc.ct.cancelled() => {
            job.cancel();
            Err("cancelled".into())
        }
    }
}

impl Server {
    /// Applies an edit to a copy of the project and keeps it on success.
    async fn edit(
        &self,
        rc: &RequestContext<RoleServer>,
        work: impl FnOnce(&mut Project) -> Outcome<Value> + Send + 'static,
    ) -> ToolResult {
        let mut state = self.state.lock().await;
        let mut project = state.project.clone();
        let done = blocking(rc, move |_| {
            let result = work(&mut project)?;
            let scene = scene_json(&project, None);
            Ok((project, result, scene))
        });
        reply(done.await.map(|(project, result, scene)| {
            let state = &mut *state;
            state.history.record(&state.project);
            state.project = project;
            (state.plan, state.sliced) = (None, None);
            json!({ "result": result, "scene": scene })
        }))
    }
}

#[tool_router]
impl Server {
    /// Load an STL, OBJ or 3MF model onto a plate. Units are millimetres.
    #[tool]
    async fn import_model(
        &self,
        Parameters(a): Parameters<ImportArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let path = match self.sandbox.read(&a.path) {
            Ok(path) => path,
            Err(e) => return reply(Err(e)),
        };
        self.edit(&rc, move |p| {
            // `plate` is the bed index; importing past the current beds creates
            // them, so only wildly out-of-range values are rejected.
            if a.plate > p.beds.len() + 31 {
                return Err(format!(
                    "plate {} is out of range; the project has {} beds",
                    a.plate,
                    p.beds.len()
                ));
            }
            let ids = p.import(&path, a.plate).map_err(text)?;
            Ok(json!({ "imported": ids }))
        })
        .await
    }

    /// Add, rename, remove or activate a bed, or move a part to another bed.
    /// A project always keeps at least one bed.
    #[tool]
    async fn manage_beds(
        &self,
        Parameters(a): Parameters<BedArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            match a.action.as_str() {
                "add" => {
                    let i = p.add_bed(a.name);
                    Ok(json!({ "bed": i, "name": p.beds[i].name.clone() }))
                }
                "rename" => {
                    let bed = a.bed.ok_or("rename needs a bed index")?;
                    let name = a.name.ok_or("rename needs a name")?;
                    p.rename_bed(bed, &name).map_err(text)?;
                    Ok(json!({ "bed": bed, "name": name }))
                }
                "remove" => {
                    let bed = a.bed.ok_or("remove needs a bed index")?;
                    p.remove_bed(bed).map_err(text)?;
                    Ok(json!({ "beds": p.plates() }))
                }
                "active" => {
                    let bed = a.bed.ok_or("active needs a bed index")?;
                    p.set_active_bed(bed).map_err(text)?;
                    Ok(json!({ "active_bed": bed }))
                }
                "move" => {
                    let part = a.part.ok_or("move needs a part id")?;
                    let bed = a.bed.ok_or("move needs a bed index")?;
                    p.move_to_bed(part, bed).map_err(text)?;
                    Ok(json!({ "part": part, "bed": bed }))
                }
                other => Err(format!(
                    "unknown action '{other}'; use add, rename, remove, active or move"
                )),
            }
        })
        .await
    }

    /// List parts, sizes, plates, supports and the current slice result.
    #[tool(annotations(read_only_hint = true))]
    async fn inspect_scene(&self, Parameters(a): Parameters<InspectArgs>) -> ToolResult {
        let state = self.state.lock().await;
        let run = || {
            let printer = a.printer.as_deref().map(find_printer).transpose()?;
            let mut v = scene_json(&state.project, printer.as_ref());
            v["sliced"] = json!(state.sliced.is_some());
            v["split_planned"] = json!(state.plan.is_some());
            if let Some(id) = a.anchors_of {
                let item = state.project.get(id).map_err(text)?;
                let anchors = item.supports.iter().flat_map(|s| &s.set.anchors);
                v["anchors"] = anchors
                    .map(|a| {
                        json!({
                            "anchor": a.id,
                            "position_mm": mm(a.pos),
                            "kind": format!("{:?}", a.kind),
                            "tip_diameter_mm": a.tip_diameter,
                        })
                    })
                    .collect();
            }
            Ok(v)
        };
        reply(run())
    }

    /// Rotate, scale, mirror or move a part. It always rests on the plate afterwards.
    /// Anything but a move removes the part's supports.
    #[tool]
    async fn transform(
        &self,
        Parameters(a): Parameters<TransformArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let mut t = Transform::identity();
            let mut shape = false;
            if let Some(r) = a.rotate_deg {
                if r.iter().any(|v| !v.is_finite()) {
                    return Err("rotate_deg must be finite".into());
                }
                let [x, y, z] = r.map(f32::to_radians);
                let q = Quat::from_euler(EulerRot::XYZEx, x, y, z);
                t = Transform(glam::Affine3A::from_quat(q)).then(t);
                shape = true;
            }
            if let Some(s) = a.scale {
                if s.iter().any(|v| !(0.001..=1000.0).contains(v)) {
                    return Err("scale factors must be 0.001 to 1000".into());
                }
                t = Transform::scale_nonuniform(s.into()).then(t);
                shape = true;
            }
            if let Some(axis) = a.mirror {
                let axis = match axis {
                    Axis::X => Vec3::X,
                    Axis::Y => Vec3::Y,
                    Axis::Z => Vec3::Z,
                };
                t = Transform::mirror(axis).then(t);
                shape = true;
            }
            if shape {
                p.transform(a.part, t).map_err(text)?;
            }
            if let Some([x, y]) = a.move_mm {
                p.move_by(a.part, x, y).map_err(text)?;
            } else if !shape {
                return Err("nothing to do: give rotate_deg, scale, mirror or move_mm".into());
            }
            Ok(json!({}))
        })
        .await
    }

    /// Find good print orientations (less support, small peak area) and apply one.
    #[tool]
    async fn orient(
        &self,
        Parameters(a): Parameters<OrientArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let list = |all: &[sslicer_core::prep::orient::Orientation]| -> Value {
            all.iter()
                .map(|o| {
                    json!({
                        "score": o.score,
                        "support_area_mm2": o.support_area,
                        "peak_layer_area_mm2": o.peak_area,
                        "height_mm": o.height,
                        "suction_area_mm2": o.suction_area,
                    })
                })
                .collect()
        };
        if a.preview {
            let project = self.state.lock().await.project.clone();
            let all = blocking(&rc, move |_| {
                project
                    .orientations(a.part, &OrientWeights::default())
                    .map_err(text)
            })
            .await;
            return reply(all.map(|all| json!({ "candidates": list(&all) })));
        }
        self.edit(&rc, move |p| {
            let all = p
                .orientations(a.part, &OrientWeights::default())
                .map_err(text)?;
            let pick = all
                .get(a.choice)
                .ok_or_else(|| format!("choice must be below {}", all.len()))?;
            p.rotate(a.part, pick.rotation).map_err(text)?;
            Ok(json!({ "applied": a.choice, "candidates": list(&all) }))
        })
        .await
    }

    /// Lay out all parts on as many plates as needed.
    #[tool]
    async fn arrange(
        &self,
        Parameters(a): Parameters<ArrangeArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let printer = find_printer(&a.printer)?;
            let plates = p.arrange(&printer, a.gap_mm.unwrap_or(5.0)).map_err(text)?;
            Ok(json!({ "plates": plates }))
        })
        .await
    }

    /// Fix small mesh faults: loose vertices, wrong winding, small holes.
    #[tool]
    async fn repair(
        &self,
        Parameters(a): Parameters<PartArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let r = p.repair(a.part, &RepairOptions::default()).map_err(text)?;
            Ok(json!({
                "vertices_merged": r.welded,
                "faces_removed": r.dropped,
                "faces_flipped": r.flipped,
                "holes_filled": r.holes_filled,
            }))
        })
        .await
    }

    /// Hollow a part and cut drain holes. Removes its supports.
    #[tool]
    async fn hollow(
        &self,
        Parameters(a): Parameters<HollowArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let d = HollowOptions::default();
            let opts = HollowOptions {
                wall: a.wall_mm.unwrap_or(d.wall),
                voxel: a.voxel_mm,
                drain_diameter: a.drain_diameter_mm.unwrap_or(d.drain_diameter),
                drain_holes: a.drain_holes.unwrap_or(d.drain_holes),
                ..d
            };
            let in_range = (0.2..=50.0).contains(&opts.wall)
                && opts.voxel.is_none_or(|v| (0.05..=10.0).contains(&v))
                && (0.5..=50.0).contains(&opts.drain_diameter)
                && opts.drain_holes <= 10;
            if !in_range {
                return Err(
                    "allowed: wall 0.2-50, voxel 0.05-10, drain diameter 0.5-50 mm, 0-10 holes"
                        .into(),
                );
            }
            let (cavities, holes) = p.hollow(a.part, &opts).map_err(text)?;
            Ok(json!({ "cavities": cavities, "drain_holes": holes }))
        })
        .await
    }

    /// Cut one drain hole at a chosen place. Removes the part's supports.
    #[tool]
    async fn add_drain_hole(
        &self,
        Parameters(a): Parameters<DrainArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let hole = DrainHole {
                position: point(a.position)?,
                direction: point(a.direction)?,
                diameter: a.diameter_mm.unwrap_or(3.0),
                depth: a.depth_mm,
            };
            if !((0.5..=50.0).contains(&hole.diameter) && (0.1..=1000.0).contains(&hole.depth)) {
                return Err("allowed: diameter 0.5-50 mm, depth 0.1-1000 mm".into());
            }
            p.drill(a.part, hole).map_err(text)?;
            Ok(json!({}))
        })
        .await
    }

    /// Plan how to cut an oversized part into pieces that fit. Changes nothing;
    /// follow with split_apply.
    #[tool]
    async fn split_plan(
        &self,
        Parameters(a): Parameters<SplitArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let mut state = self.state.lock().await;
        let project = state.project.clone();
        let part = a.part;
        let planned = blocking(&rc, move |_| {
            let printer = find_printer(&a.printer)?;
            let d = PegOptions::default();
            let pegs = PegOptions {
                diameter: a.peg_diameter_mm.unwrap_or(d.diameter),
                clearance: a.peg_clearance_mm.unwrap_or(d.clearance),
                ..d
            };
            let mut opts = SplitOptions::new(printer.volume_mm);
            opts.margin = a.margin_mm.unwrap_or(opts.margin);
            if !(0.0..=50.0).contains(&opts.margin)
                || !(1.0..=50.0).contains(&pegs.diameter)
                || !(0.0..=2.0).contains(&pegs.clearance)
            {
                return Err("allowed: margin 0-50, peg diameter 1-50, clearance 0-2 mm".into());
            }
            opts.pegs = a.pegs.then_some(pegs);
            let mesh = project.get(a.part).map_err(text)?.mesh.clone();
            let plan = project.plan_split(a.part, &opts).map_err(text)?;
            Ok((mesh, plan, printer))
        })
        .await;
        reply(planned.map(|(mesh, plan, printer)| {
            let size = |m: &Mesh| m.bounds().map(|b| mm(b.size()));
            let v = json!({
                "cuts": plan.cuts,
                "piece_sizes_mm": plan.parts.iter().map(size).collect::<Vec<_>>(),
                "pegs": plan.connectors.len(),
                "score": plan.score,
            });
            state.plan = Some((part, mesh, plan, printer));
            v
        }))
    }

    /// Apply the last split_plan and lay the pieces out, using several plates if needed.
    #[tool]
    async fn split_apply(&self, rc: RequestContext<RoleServer>) -> ToolResult {
        let Some((id, mesh, plan, printer)) = self.state.lock().await.plan.take() else {
            return reply(Err("no plan: call split_plan first".into()));
        };
        self.edit(&rc, move |p| {
            if !Arc::ptr_eq(&p.get(id).map_err(text)?.mesh, &mesh) {
                return Err("the part changed since split_plan; plan again".into());
            }
            let parts = p.apply_split(id, &plan).map_err(text)?;
            let plates = p.arrange(&printer, 5.0).map_err(text)?;
            Ok(json!({ "pieces": parts, "plates": plates }))
        })
        .await
    }

    /// Generate supports for a part and check them.
    #[tool]
    async fn generate_supports(
        &self,
        Parameters(a): Parameters<SupportArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            let preset = named("preset", a.preset.as_deref().unwrap_or("medium"))?;
            let mut params = SupportParams::preset(preset);
            if let Some(id) = &a.printer {
                params = params.with_film(find_printer(id)?.film);
            }
            params.layer_height_mm = find_resin(a.resin.as_deref())?.layer_height;
            params.allow_part_landing = a.allow_part_landing;
            if let Some(mode) = &a.mode {
                params.mode = named("mode", mode)?;
            }
            let mut value = serde_json::to_value(&params).map_err(text)?;
            for (key, new) in a.advanced {
                match value.get_mut(&key) {
                    Some(slot) => *slot = new,
                    None => return Err(format!("unknown support parameter '{key}'")),
                }
            }
            let params = serde_json::from_value(value).map_err(|e| format!("advanced: {e}"))?;
            if a.start_over {
                p.clear_supports(a.part).map_err(text)?;
            }
            p.generate_supports(a.part, params).map_err(text)?;
            Ok(json!({}))
        })
        .await
    }

    /// Add, move, delete or resize single supports, or block areas. Anchor ids and
    /// positions come from inspect_scene with anchors_of.
    #[tool]
    async fn edit_supports(
        &self,
        Parameters(a): Parameters<EditSupportArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            if a.remove_all {
                p.clear_supports(a.part).map_err(text)?;
                return Ok(json!({}));
            }
            let item = p.get(a.part).map_err(text)?;
            let supports = item
                .supports
                .as_ref()
                .ok_or("this part has no supports yet; call generate_supports first")?;
            let mut set = supports.set.clone();
            let bvh = geom::Bvh::new(&item.mesh);
            let on_surface = |at: [f32; 3]| {
                bvh.closest(point(at)?, 2.0)
                    .map(|(q, _)| q)
                    .ok_or_else(|| format!("{at:?} is more than 2 mm from the part's surface"))
            };
            let known = |ok: bool, id: u32| {
                if ok {
                    Ok(())
                } else {
                    Err(format!("no anchor with id {id}"))
                }
            };
            for zone in a.no_support_zones {
                let (u, v) = (point(zone.min)?, point(zone.max)?);
                let region = Region {
                    min: u.min(v),
                    max: u.max(v),
                };
                for id in set.select(region) {
                    set.delete(id);
                }
                set.zones.push(region);
            }
            for id in a.delete {
                known(set.delete(id), id)?;
            }
            for m in a.r#move {
                known(set.move_anchor(m.anchor, on_surface(m.to)?), m.anchor)?;
            }
            for t in a.tips {
                if t.diameter_mm
                    .is_some_and(|d| !(d >= 0.05 && d < set.params.tip_base_diameter_mm))
                {
                    return Err(format!(
                        "tip diameter must be 0.05 to {} mm",
                        set.params.tip_base_diameter_mm
                    ));
                }
                known(set.set_tip(t.anchor, t.diameter_mm), t.anchor)?;
            }
            let mut added = Vec::new();
            for at in a.add {
                added.push(set.add(on_surface(at)?));
            }
            p.set_supports(a.part, set).map_err(text)?;
            Ok(json!({ "added": added }))
        })
        .await
    }

    /// Slice a plate and check every layer for islands and suction cups (hollows
    /// that need a drain hole). Follow with export.
    #[tool]
    async fn slice(
        &self,
        Parameters(a): Parameters<SliceArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let mut state = self.state.lock().await;
        let project = state.project.clone();
        state.sliced = None;
        let sliced = blocking(&rc, move |job| {
            let printer = find_printer(&a.printer)?;
            let mut resin = find_resin(a.resin.as_deref())?;
            resin.layer_height = a.layer_height_mm.unwrap_or(resin.layer_height);
            resin.exposure = a.exposure_s.unwrap_or(resin.exposure);
            resin.bottom_exposure = a.bottom_exposure_s.unwrap_or(resin.bottom_exposure);
            resin.bottom_layers = a.bottom_layers.unwrap_or(resin.bottom_layers);
            let opts = SliceOptions {
                device: match a.device.as_deref().unwrap_or("auto") {
                    "auto" => Device::Auto,
                    "gpu" => Device::Gpu,
                    "cpu" => Device::Cpu,
                    other => return Err(format!("unknown device '{other}'")),
                },
                antialias: a.antialias.unwrap_or(4),
            };
            if !matches!(opts.antialias, 1 | 2 | 4 | 8) {
                return Err("antialias must be 1, 2, 4 or 8".into());
            }
            project
                .slice(a.plate, &printer, &resin, &opts, job)
                .map_err(text)
        })
        .await;
        reply(sliced.map(|s| {
            let v = json!({
                "layers": s.len(),
                "layer_height_mm": s.resin.layer_height,
                "resin_ml": s.volume_ml,
                "estimated_minutes": (s.seconds / 60.0).round(),
                "device": s.stats.backend.description(),
                "slicing_seconds": s.stats.duration.as_secs_f32(),
                "islands": islands_json(&s.islands),
                "suction_cups": cups_json(&s.cups),
                "export_formats": s.printer.formats.iter()
                    .map(|f| f.extension()).collect::<Vec<_>>(),
                "note": "Profiles and files are untested on real printers.",
            });
            state.sliced = Some(Arc::new(s));
            v
        }))
    }

    /// Find regions that would start printing in mid-air, without slicing.
    #[tool(annotations(read_only_hint = true))]
    async fn check_islands(
        &self,
        Parameters(a): Parameters<IslandArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let project = self.state.lock().await.project.clone();
        let height = a.layer_height_mm.unwrap_or(0.05);
        if !(0.01..=0.3).contains(&height) {
            return reply(Err("layer_height_mm must be 0.01 to 0.3".into()));
        }
        let found = blocking(&rc, move |job| Ok(project.islands(a.plate, height, job))).await;
        reply(found.map(|f| islands_json(&f)))
    }

    /// List printers, resins and support parameters with their defaults. Give a
    /// printer id to get the resin profiles that suit it, best first; without one
    /// only the machine-independent resins are listed.
    #[tool(annotations(read_only_hint = true))]
    async fn list_profiles(&self, Parameters(a): Parameters<ListArgs>) -> ToolResult {
        let printer = match a.printer.as_deref().map(find_printer).transpose() {
            Ok(p) => p,
            Err(e) => return reply(Err(e)),
        };
        let all = profile::resins();
        let resins = match &printer {
            Some(p) => profile::resins_for(&all, p),
            None => (all.iter())
                .filter(|r| r.origin.printer.is_none() && r.origin.printer_class.is_none())
                .collect(),
        };
        reply(Ok(json!({
            "printers": profile::printers().iter().map(|p| json!({
                "id": p.id,
                "name": p.name,
                "pixels": p.px,
                "volume_mm": p.volume_mm,
                "formats": p.formats.iter().map(|f| f.extension()).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "resins": resins.iter().map(|r| json!({
                "name": r.name,
                "layer_height_mm": r.layer_height,
                "exposure_s": r.exposure,
                "bottom_exposure_s": r.bottom_exposure,
                "bottom_layers": r.bottom_layers,
                "info": r.info(),
            })).collect::<Vec<_>>(),
            "support_parameters": SupportParams::default(),
            "allowed_folders": self.sandbox.roots(),
            "note": "No profile has been tested on a real printer.",
        })))
    }

    /// Write the sliced plate as a print file, or the plate as .stl. Existing files
    /// are kept unless overwrite is true.
    #[tool]
    async fn export(
        &self,
        Parameters(a): Parameters<ExportArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let path = match self.sandbox.write(&a.path, a.overwrite) {
            Ok(path) => path,
            Err(e) => return reply(Err(e)),
        };
        let state = self.state.lock().await;
        let shown = path.display().to_string();
        let is_stl = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("stl"));
        let written = if is_stl {
            let project = state.project.clone();
            blocking(&rc, move |_| {
                project
                    .export_stl(a.plate, &path, a.overwrite)
                    .map_err(text)?;
                Ok("Stl".to_string())
            })
            .await
        } else {
            let Some(sliced) = state.sliced.clone() else {
                return reply(Err("nothing is sliced: call slice first".into()));
            };
            blocking(&rc, move |job| {
                let format = sliced.export(&path, a.overwrite, job).map_err(text)?;
                Ok(format!("{format:?}"))
            })
            .await
        };
        reply(written.map(|format| {
            let bytes = std::fs::metadata(&shown).map(|m| m.len()).unwrap_or(0);
            json!({ "path": shown, "format": format, "bytes": bytes })
        }))
    }

    /// Save parts, plates and editable supports to a .sslicer project. The desktop
    /// app opens it too.
    #[tool]
    async fn save_project(
        &self,
        Parameters(a): Parameters<SaveArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let target = || {
            let path = self.sandbox.write(&a.path, a.overwrite)?;
            if !(path.extension()).is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION)) {
                return Err(format!("the file name must end in .{EXTENSION}"));
            }
            let setup = Setup {
                printer: (a.printer.as_deref())
                    .map(|p| find_printer(p).map(|p| p.id))
                    .transpose()?,
                resin: (a.resin.as_deref())
                    .map(|r| find_resin(Some(r)))
                    .transpose()?,
                settings: self.settings.lock().map_err(text)?.clone(),
            };
            Ok((path, setup))
        };
        let (path, setup) = match target() {
            Ok(t) => t,
            Err(e) => return reply(Err(e)),
        };
        let project = self.state.lock().await.project.clone();
        let done = blocking(&rc, move |_| {
            project.save(&setup, &path, a.overwrite).map_err(text)?;
            Ok(json!({ "path": path.display().to_string() }))
        });
        reply(done.await)
    }

    /// Open a .sslicer project. It replaces the current scene; undo brings that back.
    #[tool]
    async fn open_project(
        &self,
        Parameters(a): Parameters<OpenArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        let path = match self.sandbox.read(&a.path) {
            Ok(path) => path,
            Err(e) => return reply(Err(e)),
        };
        let settings = self.settings.clone();
        self.edit(&rc, move |p| {
            let (project, setup) = Project::open(&path).map_err(text)?;
            *settings.lock().map_err(text)? = setup.settings;
            *p = project;
            Ok(json!({ "printer": setup.printer, "resin": setup.resin.map(|r| r.name) }))
        })
        .await
    }

    /// Remove a part from the project.
    #[tool]
    async fn remove_part(
        &self,
        Parameters(a): Parameters<PartArgs>,
        rc: RequestContext<RoleServer>,
    ) -> ToolResult {
        self.edit(&rc, move |p| {
            p.remove(a.part).map_err(text)?;
            Ok(json!({}))
        })
        .await
    }

    /// Undo the last change to the scene.
    #[tool]
    async fn undo(&self) -> ToolResult {
        let mut state = self.state.lock().await;
        let state = &mut *state;
        if !state.history.undo(&mut state.project) {
            return reply(Err("nothing to undo".into()));
        }
        (state.plan, state.sliced) = (None, None);
        reply(Ok(json!({ "scene": scene_json(&state.project, None) })))
    }
}

#[tool_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("sslicer", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Prepares models for resin (SLA/MSLA) printers. Usual order: list_profiles, \
                 import_model, orient, hollow (optional), split_plan and split_apply if too big, \
                 generate_supports, arrange, slice, export. Units are mm; the plate is Z=0 with \
                 its centre at X=Y=0. Files are only read and written in the allowed folders.",
            )
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Stderr)
        .init();
    let sandbox = Sandbox::new(&args.allow_dir)?;
    for root in sandbox.roots() {
        eprintln!("sslicer-mcp: allowed folder {}", root.display());
    }
    let server = Server {
        state: Arc::default(),
        sandbox: Arc::new(sandbox),
        settings: Default::default(),
    };
    server.serve(transport::stdio()).await?.waiting().await?;
    Ok(())
}
