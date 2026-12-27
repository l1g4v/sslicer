//! The 3D view: drawing, picking, the move/rotate/scale handles and support editing.

use std::sync::Arc;

use eframe::egui::{self, Color32, PointerButton, Pos2, Rect, Sense, Stroke, Ui};
use eframe::egui_wgpu;
use glam::{Mat4, Quat, Vec3};
use sslicer_core::support::{Kind, Region, SupportSet, geom};
use sslicer_core::{Mesh, Transform, uv_sphere};

use crate::app::{App, BAD, Step, Tool};
use crate::render::{Draw, Mark, Scene3d};

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const AXIS_COLORS: [Color32; 3] = [
    Color32::from_rgb(226, 88, 80),
    Color32::from_rgb(112, 190, 90),
    Color32::from_rgb(92, 148, 232),
];
const PART: [f32; 3] = [0.62, 0.66, 0.70];
const SELECTED: [f32; 3] = [0.44, 0.76, 0.72];
const SUPPORT: [f32; 3] = [0.80, 0.74, 0.58];
const PIECES: [[f32; 3]; 6] = [
    [0.44, 0.76, 0.72],
    [0.86, 0.72, 0.42],
    [0.55, 0.68, 0.90],
    [0.88, 0.58, 0.52],
    [0.66, 0.80, 0.48],
    [0.78, 0.78, 0.80],
];

/// What the primary button is dragging.
#[derive(Clone)]
pub enum Drag {
    Orbit,
    /// Sliding over the plate; `axis` limits it to X or Y.
    Move {
        from: Vec3,
        axis: Option<usize>,
    },
    Turn {
        axis: usize,
        from: f32,
    },
    Scale {
        axis: Option<usize>,
        from: f32,
    },
    Anchor(u32),
    /// Box selection of anchors, from this corner.
    Box(Pos2),
}

/// Anchor dots per colour, rebuilt when anchors or the selection change.
#[derive(Default)]
pub struct MarkerCache {
    key: Option<(SupportSet, Vec<u32>, Vec<u32>)>,
    meshes: Vec<(Arc<Mesh>, [f32; 3])>,
}

fn affine(t: Transform) -> Mat4 {
    Mat4::from(t.matrix())
}

/// Angle of `p` around `c` on the screen.
fn angle(c: Pos2, p: Pos2) -> f32 {
    (p.y - c.y).atan2(p.x - c.x)
}

/// First hit at or below `clip`, as the cut-open view shows it: `(distance,
/// triangle)`, or no triangle where the cut goes through solid.
fn raycast_below(mesh: &Mesh, o: Vec3, d: Vec3, clip: f32) -> Option<(f32, Option<usize>)> {
    // From above, the ray starts at the cut.
    let start = if o.z > clip {
        if d.z >= 0.0 {
            return None;
        }
        (clip - o.z) / d.z
    } else {
        0.0
    };
    let from = o + d * start;
    let (t, tri) = mesh.raycast(from, d)?;
    if from.z + d.z * t > clip {
        return None;
    }
    let corners = mesh.triangles[tri].map(|v| mesh.vertices[v as usize]);
    // Leaving through the back of a face means the ray began inside.
    if start > 0.0 && geom::normal(&corners).dot(d) > 0.0 {
        return Some((start, None));
    }
    Some((start + t, Some(tri)))
}

impl App {
    pub fn view3d(&mut self, ui: &mut Ui) {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        if rect.width() < 8.0 || rect.height() < 8.0 {
            return;
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Canvas, true, "3D view of the plate")
        });
        let ctx = ui.ctx().clone();
        let pointer = ctx.input(|i| i.pointer.clone());
        let shift = ctx.input(|i| i.modifiers.shift);

        // Camera: right drag orbits, middle or Shift+right drag pans, wheel zooms.
        if response.dragged_by(PointerButton::Middle)
            || (response.dragged_by(PointerButton::Secondary) && shift)
        {
            self.camera.pan(rect, response.drag_delta());
        } else if response.dragged_by(PointerButton::Secondary) {
            self.camera.orbit(response.drag_delta());
        }
        if response.contains_pointer() {
            let (scroll, pinch) = ctx.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            self.camera.zoom((scroll * 0.0025).exp() * pinch);
        }

        let mut preview = None;
        if self.job.is_none() {
            if response.drag_started_by(PointerButton::Primary)
                && let Some(at) = pointer.press_origin()
            {
                self.drag = Some(self.start_drag(rect, at, shift));
            }
            if let (Some(drag), Some(at)) = (self.drag.clone(), pointer.interact_pos()) {
                preview = self.drag_to(rect, &drag, at, response.drag_delta(), shift);
                if response.drag_stopped_by(PointerButton::Primary) {
                    self.drag = None;
                    self.finish_drag(rect, &drag, at, preview.take(), shift);
                }
            }
            if response.clicked_by(PointerButton::Primary)
                && let Some(at) = response.interact_pointer_pos()
            {
                self.click(rect, at, shift);
            }
            // Right-click removes a contact; a right drag still turns the view.
            let right_dragged = response.drag_started_by(PointerButton::Secondary)
                || response.dragged_by(PointerButton::Secondary)
                || response.drag_stopped_by(PointerButton::Secondary);
            if response.clicked_by(PointerButton::Secondary)
                && !right_dragged
                && let Some(at) = response.interact_pointer_pos()
            {
                self.remove_anchor_at(rect, at);
            }
        } else {
            self.drag = None;
            if response.dragged_by(PointerButton::Primary) {
                self.camera.orbit(response.drag_delta());
            }
        }

        let scene = self.scene(rect, preview);
        ui.painter()
            .rect_filled(rect, 0.0, Color32::from_rgb(30, 33, 37));
        ui.painter()
            .add(egui_wgpu::Callback::new_paint_callback(rect, scene));
        self.overlay(ui, rect, pointer.hover_pos(), preview);
    }

    /// Nearest visible part under the pointer: `(id, point, triangle)`. There is
    /// no triangle on a cut face, where the clipping height goes through solid.
    pub(crate) fn pick(&self, rect: Rect, at: Pos2) -> Option<(u32, Vec3, Option<usize>)> {
        let (o, d) = self.camera.ray(rect, at);
        let clip = self.clip_z();
        self.project
            .on_plate(self.plate)
            .filter_map(|i| raycast_below(&i.mesh, o, d, clip).map(|(t, tri)| (t, i.id, tri)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(t, id, tri)| (id, o + d * t, tri))
    }

    pub fn anchor_set(&self) -> Option<&SupportSet> {
        if self.step != Step::Support {
            return None;
        }
        match &self.draft {
            Some(d) if Some(d.part) == self.selected => Some(&d.set),
            _ => self.item()?.supports.as_ref().map(|s| &s.set),
        }
    }

    fn pick_anchor(&self, rect: Rect, at: Pos2) -> Option<u32> {
        let (eye, clip) = (self.camera.eye(), self.clip_z());
        let (id, pos, _) = self
            .anchor_set()?
            .anchors
            .iter()
            .filter(|a| a.pos.z <= clip)
            .filter_map(|a| {
                let d = self.camera.project(rect, a.pos)?.distance(at);
                (d < 9.0).then_some((a.id, a.pos, d))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))?;
        // Not through the part: the surface must not be clearly nearer.
        let hidden = self
            .pick(rect, at)
            .is_some_and(|(_, hit, _)| hit.distance(eye) + 1.5 < pos.distance(eye));
        (!hidden).then_some(id)
    }

    fn center(&self) -> Option<Vec3> {
        self.item()?.mesh.bounds().map(|b| b.center())
    }

    /// World length of the handles, constant on screen.
    fn handle_size(&self, c: Vec3) -> f32 {
        self.camera.eye().distance(c) * 0.13
    }

    fn ring(&self, rect: Rect, c: Vec3, axis: usize) -> Vec<Pos2> {
        let r = self.handle_size(c);
        let (u, v) = (AXES[(axis + 1) % 3], AXES[(axis + 2) % 3]);
        (0..=48)
            .filter_map(|i| {
                let (s, co) = (i as f32 / 48.0 * std::f32::consts::TAU).sin_cos();
                self.camera.project(rect, c + (u * co + v * s) * r)
            })
            .collect()
    }

    /// The handle under `at` for the current tool.
    fn pick_handle(&self, rect: Rect, at: Pos2) -> Option<usize> {
        if self.step != Step::Prepare || self.plan.is_some() {
            return None;
        }
        let c = self.center()?;
        let near = |i: usize| match self.tool {
            Tool::Move if i == 2 => f32::MAX,
            Tool::Move | Tool::Scale => self
                .camera
                .project(rect, c + AXES[i] * self.handle_size(c))
                .map_or(f32::MAX, |p| p.distance(at) - 4.0),
            Tool::Rotate => self
                .ring(rect, c, i)
                .windows(2)
                .map(|w| egui::emath::Rect::from_two_pos(w[0], w[1]).distance_to_pos(at))
                .fold(f32::MAX, f32::min),
            Tool::Drain | Tool::LayFlat => f32::MAX,
        };
        (0..3)
            .map(|i| (i, near(i)))
            .filter(|(_, d)| *d < 8.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    fn start_drag(&mut self, rect: Rect, at: Pos2, shift: bool) -> Drag {
        if self.step == Step::Support {
            if shift && self.anchor_set().is_some() {
                return Drag::Box(at);
            }
            if let Some(id) = self.pick_anchor(rect, at) {
                self.anchors = [id].into();
                return Drag::Anchor(id);
            }
            return Drag::Orbit;
        }
        if self.step != Step::Prepare || self.plan.is_some() {
            return Drag::Orbit;
        }
        if let (Some(axis), Some(c)) = (self.pick_handle(rect, at), self.center())
            && let Some(on_screen) = self.camera.project(rect, c)
        {
            match self.tool {
                Tool::Rotate => {
                    let from = angle(on_screen, at);
                    return Drag::Turn { axis, from };
                }
                Tool::Scale => {
                    let axis = (!self.scale_linked).then_some(axis);
                    let from = on_screen.distance(at).max(1.0);
                    return Drag::Scale { axis, from };
                }
                _ => {
                    if let Some(from) = self.camera.on_plane(rect, at, c.z) {
                        let axis = Some(axis);
                        return Drag::Move { from, axis };
                    }
                }
            }
        }
        if let Some((id, from, _)) = self.pick(rect, at) {
            if self.selected != Some(id) {
                self.selected = Some(id);
                self.orientations = None;
            }
            if matches!(self.tool, Tool::Move | Tool::LayFlat) {
                return Drag::Move { from, axis: None };
            }
        }
        Drag::Orbit
    }

    /// Follows the pointer; returns the transform to preview on the selected part.
    fn drag_to(
        &mut self,
        rect: Rect,
        drag: &Drag,
        at: Pos2,
        delta: egui::Vec2,
        shift: bool,
    ) -> Option<Transform> {
        match *drag {
            Drag::Orbit => {
                self.camera.orbit(delta);
                None
            }
            Drag::Move { from, axis } => {
                let mut d = self.camera.on_plane(rect, at, from.z)? - from;
                match axis {
                    Some(0) => d.y = 0.0,
                    Some(1) => d.x = 0.0,
                    _ => {}
                }
                Some(Transform::translation(d.with_z(0.0)))
            }
            Drag::Turn { axis, from } => {
                let c = self.center()?;
                let mut a = from - angle(self.camera.project(rect, c)?, at);
                // Seen from behind, the ring turns the other way.
                if (self.camera.eye() - c).dot(AXES[axis]) < 0.0 {
                    a = -a;
                }
                if shift {
                    let step = 15f32.to_radians();
                    a = (a / step).round() * step;
                }
                Some(Transform::rotate(AXES[axis], a))
            }
            Drag::Scale { axis, from } => {
                let c = self.camera.project(rect, self.center()?)?;
                let f = (c.distance(at) / from).clamp(0.05, 20.0);
                Some(match axis {
                    Some(i) => {
                        let mut s = Vec3::ONE;
                        s[i] = f;
                        Transform::scale_nonuniform(s)
                    }
                    None => Transform::scale(f),
                })
            }
            Drag::Anchor(_) | Drag::Box(_) => None,
        }
    }

    fn finish_drag(
        &mut self,
        rect: Rect,
        drag: &Drag,
        at: Pos2,
        preview: Option<Transform>,
        _shift: bool,
    ) {
        match *drag {
            Drag::Orbit => {}
            Drag::Move { .. } => {
                if let (Some(t), Some(id)) = (preview, self.selected) {
                    let d = t.matrix().translation;
                    self.edit(|p| p.move_by(id, d.x, d.y));
                }
            }
            Drag::Turn { .. } | Drag::Scale { .. } => {
                if let (Some(t), Some(id)) = (preview, self.selected) {
                    self.edit(|p| p.transform(id, t));
                }
            }
            Drag::Anchor(id) => {
                if let Some((part, point, Some(_))) = self.pick(rect, at)
                    && Some(part) == self.selected
                {
                    self.edit_anchors(|set| {
                        set.move_anchor(id, point);
                    });
                }
            }
            Drag::Box(from) => {
                let area = Rect::from_two_pos(from, at);
                let (camera, clip) = (self.camera, self.clip_z());
                self.anchors = self
                    .anchor_set()
                    .into_iter()
                    .flat_map(|s| &s.anchors)
                    .filter(|a| a.pos.z <= clip)
                    .filter(|a| {
                        camera
                            .project(rect, a.pos)
                            .is_some_and(|p| area.contains(p))
                    })
                    .map(|a| a.id)
                    .collect();
            }
        }
    }

    fn click(&mut self, rect: Rect, at: Pos2, shift: bool) {
        if self.step == Step::Support
            && let Some(id) = self.pick_anchor(rect, at)
        {
            if !shift {
                self.anchors.clear();
            }
            if !self.anchors.insert(id) {
                self.anchors.remove(&id);
            }
            return;
        }
        if self.tool == Tool::Drain && self.step == Step::Prepare {
            self.click_hole(rect, at);
            return;
        }
        if self.tool == Tool::LayFlat && self.step == Step::Prepare {
            if let Some((id, _, Some(tri))) = self.pick(rect, at) {
                let normal = self
                    .project
                    .on_plate(self.plate)
                    .find(|item| item.id == id)
                    .and_then(|item| {
                        let mesh = &item.mesh;
                        mesh.triangles
                            .get(tri)
                            .map(|t| geom::normal(&t.map(|v| mesh.vertices[v as usize])))
                    });
                if let Some(normal) = normal.filter(|n| *n != Vec3::ZERO) {
                    self.lay_flat(id, normal);
                    return;
                }
            }
        }
        let hit = self.pick(rect, at);
        match hit {
            Some((id, point, tri)) => {
                if self.selected == Some(id) && self.step == Step::Support && tri.is_some() {
                    let mut added = None;
                    self.edit_anchors(|set| added = Some(set.add(point)));
                    self.anchors = added.into_iter().collect();
                } else if self.selected != Some(id) {
                    if self.draft.is_some() {
                        return; // Apply or discard the edits first.
                    }
                    self.selected = Some(id);
                    self.anchors.clear();
                    self.orientations = None;
                }
            }
            None => self.anchors.clear(),
        }
    }

    /// Blocks automatic supports around the selected anchors and removes them.
    pub fn block_selected_anchors(&mut self) {
        let ids = std::mem::take(&mut self.anchors);
        self.edit_anchors(|set| {
            let points = set.anchors.iter().filter(|a| ids.contains(&a.id));
            let bounds = points.fold(None, |b: Option<(Vec3, Vec3)>, a| {
                let (lo, hi) = b.unwrap_or((a.pos, a.pos));
                Some((lo.min(a.pos), hi.max(a.pos)))
            });
            if let Some((lo, hi)) = bounds {
                let region = Region {
                    min: lo - 0.75,
                    max: hi + 0.75,
                };
                for id in set.select(region) {
                    set.delete(id);
                }
                set.zones.push(region);
            }
        });
    }

    /// Right-click removes the contact under the pointer.
    fn remove_anchor_at(&mut self, rect: Rect, at: Pos2) {
        if self.step != Step::Support {
            return;
        }
        if let Some(id) = self.pick_anchor(rect, at) {
            self.anchors.remove(&id);
            self.edit_anchors(|set| {
                set.delete(id);
            });
        }
    }

    fn markers(&mut self) -> Vec<(Arc<Mesh>, [f32; 3])> {
        let Some(set) = self.anchor_set() else {
            return Vec::new();
        };
        let selected: Vec<u32> = self.anchors.iter().copied().collect();
        // Problems are only known for supports that have been built.
        let failed: Vec<u32> = match (&self.draft, self.item().and_then(|i| i.supports.as_ref())) {
            (None, Some(s)) => s.report.unrouted.iter().map(|u| u.id).collect(),
            _ => Vec::new(),
        };
        let stale = self
            .markers
            .key
            .as_ref()
            .is_none_or(|(s, sel, bad)| s != set || *sel != selected || *bad != failed);
        if stale {
            let colors = [
                [1.0, 1.0, 1.0],    // selected
                [0.94, 0.30, 0.26], // could not be supported
                [0.95, 0.62, 0.22], // islands and lowest points
                [0.40, 0.62, 0.98], // placed by hand
                [0.36, 0.80, 0.52], // overhangs
            ];
            let dot = uv_sphere(0.45, 10, 6);
            let mut meshes = vec![Mesh::default(); colors.len()];
            for a in &set.anchors {
                let class = if selected.contains(&a.id) {
                    0
                } else if failed.contains(&a.id) {
                    1
                } else {
                    match a.kind {
                        Kind::Island | Kind::LocalMin => 2,
                        Kind::Manual => 3,
                        _ => 4,
                    }
                };
                let at = dot.transformed(&Transform::translation(a.pos));
                geom::append(&mut meshes[class], &at);
            }
            let key = Some((set.clone(), selected, failed));
            self.markers = MarkerCache {
                key,
                meshes: meshes.into_iter().map(Arc::new).zip(colors).collect(),
            };
        }
        self.markers.meshes.clone()
    }

    fn scene(&mut self, rect: Rect, preview: Option<Transform>) -> Scene3d {
        let mut draws = Vec::new();
        let slicing_view = self.step >= Step::Slice;
        let model = preview.map(|t| match self.drag {
            Some(Drag::Move { .. }) | None => affine(t),
            _ => {
                let c = self.center().unwrap_or_default();
                Mat4::from_translation(c) * affine(t) * Mat4::from_translation(-c)
            }
        });
        for item in self.project.on_plate(self.plate) {
            let is_selected = self.selected == Some(item.id);
            if let Some((id, plan, pieces)) = &self.plan
                && *id == item.id
            {
                // Pull the pieces apart so the cuts are visible.
                let c = item.mesh.bounds().map_or(Vec3::ZERO, |b| b.center());
                for (n, piece) in pieces.iter().enumerate() {
                    let away = plan.parts[n]
                        .bounds()
                        .map_or(Vec3::ZERO, |b| b.center() - c);
                    draws.push(Draw {
                        mesh: piece.clone(),
                        model: Mat4::from_translation(away * 0.15),
                        color: PIECES[n % PIECES.len()],
                        mark: Mark::Nothing,
                    });
                }
                continue;
            }
            let model = if is_selected { model } else { None }.unwrap_or(Mat4::IDENTITY);
            draws.push(Draw {
                mesh: item.mesh.clone(),
                model,
                color: if is_selected && !slicing_view {
                    SELECTED
                } else {
                    PART
                },
                mark: if self.step >= Step::Support && item.supports.is_none() {
                    Mark::OutsideAndOverhang
                } else {
                    Mark::Outside
                },
            });
            if let Some(s) = self.shown_supports(item) {
                draws.push(Draw {
                    mesh: s.mesh.clone(),
                    model,
                    color: SUPPORT,
                    mark: Mark::Outside,
                });
            }
        }
        for (mesh, color) in self.markers() {
            draws.push(Draw {
                mesh,
                model: Mat4::IDENTITY,
                color,
                mark: Mark::Nothing,
            });
        }

        let [x, y, z] = self.printer.volume_mm;
        let (hx, hy) = (x / 2.0, y / 2.0);
        let outside = self
            .project
            .on_plate(self.plate)
            .filter_map(|i| self.info_of(i.id))
            .any(|i| self.is_outside(&i.bounds));
        let corner = |i: usize, h: f32| {
            let (sx, sy) = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)][i % 4];
            Vec3::new(sx * hx, sy * hy, h)
        };
        let mut walls = Vec::new();
        for i in 0..4 {
            walls.extend([corner(i, z), corner(i + 1, z), corner(i, 0.0), corner(i, z)]);
        }
        let edge: Vec<Vec3> = (0..4)
            .flat_map(|i| [corner(i, 0.0), corner(i + 1, 0.0)])
            .collect();
        let mut grid = Vec::new();
        // Just under Z=0, so parts resting on the plate hide it.
        let below = -0.02;
        for i in -(hx / 10.0) as i32..=(hx / 10.0) as i32 {
            let gx = i as f32 * 10.0;
            grid.extend([Vec3::new(gx, -hy, below), Vec3::new(gx, hy, below)]);
        }
        for i in -(hy / 10.0) as i32..=(hy / 10.0) as i32 {
            let gy = i as f32 * 10.0;
            grid.extend([Vec3::new(-hx, gy, below), Vec3::new(hx, gy, below)]);
        }
        let wall_color = if outside {
            [0.86, 0.32, 0.28]
        } else {
            [0.36, 0.40, 0.44]
        };
        Scene3d {
            view: self.camera.matrix(rect),
            eye: self.camera.eye(),
            clip_z: self.clip_z(),
            volume: self.printer.volume_mm,
            draws,
            lines: vec![
                (grid, [0.20, 0.22, 0.245]),
                (edge, [0.55, 0.60, 0.65]),
                (walls, wall_color),
            ],
        }
    }

    /// Handles, box selection and hints, painted over the 3D scene.
    fn overlay(&self, ui: &Ui, rect: Rect, hover: Option<Pos2>, preview: Option<Transform>) {
        let painter = ui.painter_at(rect);
        // The front edge of the plate.
        if let Some(p) = self
            .camera
            .project(rect, Vec3::new(0.0, -self.printer.volume_mm[1] / 2.0, 0.0))
        {
            painter.text(
                p + egui::vec2(0.0, 6.0),
                egui::Align2::CENTER_TOP,
                "front",
                egui::FontId::proportional(12.0),
                Color32::from_gray(150),
            );
        }
        if self.step == Step::Prepare
            && self.plan.is_none()
            && let Some(mut c) = self.center()
        {
            if let (Some(t), Some(Drag::Move { .. })) = (preview, &self.drag) {
                c += Vec3::from(t.matrix().translation);
            }
            let active = match self.drag {
                Some(Drag::Turn { axis, .. }) => Some(axis),
                Some(Drag::Move { axis, .. } | Drag::Scale { axis, .. }) => axis,
                _ => hover
                    .filter(|p| rect.contains(*p))
                    .and_then(|p| self.pick_handle(rect, p)),
            };
            for (i, color) in AXIS_COLORS.iter().enumerate() {
                let width = if active == Some(i) { 4.0 } else { 2.0 };
                let stroke = Stroke::new(width, *color);
                match self.tool {
                    Tool::Move if i == 2 => {}
                    Tool::Move | Tool::Scale => {
                        let end = c + AXES[i] * self.handle_size(c);
                        if let (Some(a), Some(b)) =
                            (self.camera.project(rect, c), self.camera.project(rect, end))
                        {
                            painter.line_segment([a, b], stroke);
                            if self.tool == Tool::Move {
                                painter.circle_filled(b, 6.0, *color);
                            } else {
                                let square = Rect::from_center_size(b, egui::vec2(11.0, 11.0));
                                painter.rect_filled(square, 1.0, *color);
                            }
                        }
                    }
                    Tool::Rotate => {
                        painter.add(egui::Shape::line(self.ring(rect, c, i), stroke));
                    }
                    Tool::Drain | Tool::LayFlat => {}
                }
            }
            if let (Some(t), Some(at)) = (preview, hover) {
                let m = t.matrix();
                let text = match self.drag {
                    Some(Drag::Move { .. }) => {
                        let d = m.translation;
                        format!("X {:+.1}  Y {:+.1} mm", d.x, d.y)
                    }
                    Some(Drag::Turn { .. }) => {
                        let (_, a) = Quat::from_affine3a(&m).to_axis_angle();
                        format!("{:.0}°", a.to_degrees())
                    }
                    _ => {
                        let s = m.matrix3.determinant();
                        let linked = matches!(self.drag, Some(Drag::Scale { axis: None, .. }));
                        let f = if linked { s.cbrt() } else { s };
                        format!("{:.0} %", f * 100.0)
                    }
                };
                painter.text(
                    at + egui::vec2(16.0, -16.0),
                    egui::Align2::LEFT_BOTTOM,
                    text,
                    egui::FontId::proportional(15.0),
                    Color32::WHITE,
                );
            }
        }
        if let (Some(Drag::Box(from)), Some(at)) = (&self.drag, hover) {
            let area = Rect::from_two_pos(*from, at);
            painter.rect(
                area,
                0.0,
                Color32::from_white_alpha(20),
                Stroke::new(1.0, Color32::WHITE),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(Drag::Anchor(_)) = self.drag
            && let Some(at) = hover
        {
            painter.circle_stroke(at, 7.0, Stroke::new(2.0, Color32::WHITE));
        }
        if let Some(s) = &self.sliced
            && self.step >= Step::Slice
        {
            for (_, i) in &s.islands {
                if let Some(p) = self.camera.project(rect, i.pos) {
                    painter.circle_stroke(p, 8.0, Stroke::new(2.0, BAD));
                }
            }
        }
        if self.step == Step::Prepare && self.plan.is_none() {
            self.hole_overlay(&painter, rect);
        }
        let hint = match (self.step, self.tool) {
            _ if self.project.items.is_empty() => "",
            (Step::Prepare, Tool::Drain) => {
                "Click the surface to place a hole, or a hole to change it. Esc to stop."
            }
            (Step::Prepare, Tool::LayFlat) => {
                "Click a face: the part turns so that face points down. Esc to stop."
            }
            (Step::Support, _) if self.anchor_set().is_some() => {
                "Click: add or select   Drag: move   Right-click: remove   Shift+drag: several"
            }
            _ => "Right drag: turn view   Middle drag: pan   Wheel: zoom   F: focus part",
        };
        painter.text(
            rect.left_bottom() + egui::vec2(12.0, -10.0),
            egui::Align2::LEFT_BOTTOM,
            hint,
            egui::FontId::proportional(13.0),
            Color32::from_gray(170),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picking_ignores_what_the_cut_hides() {
        // 20 mm box with 3 mm walls, seen from straight above and below.
        let mesh = sslicer_core::hollow_box(20.0, 14.0);
        let hit = |x: f32, z: f32, dz: f32, clip: f32| {
            raycast_below(&mesh, Vec3::new(x, 0.3, z), Vec3::Z * dz, clip)
                .map(|(t, tri)| ((z + dz * t).round(), tri.is_some()))
        };
        assert_eq!(hit(1.0, 50.0, -1.0, f32::MAX), Some((20.0, true)));
        // Cut through the cavity: its floor, or the cut face of the wall.
        assert_eq!(hit(1.0, 50.0, -1.0, 10.0), Some((3.0, true)));
        assert_eq!(hit(8.5, 50.0, -1.0, 10.0), Some((10.0, false)));
        assert_eq!(hit(50.0, 50.0, -1.0, 10.0), None);
        // From below, and looking up at what is hidden.
        assert_eq!(hit(1.0, -50.0, 1.0, 10.0), Some((0.0, true)));
        assert_eq!(hit(1.0, 10.0, 1.0, 12.0), None);
        assert_eq!(hit(1.0, 50.0, 1.0, 10.0), None);
    }
}
