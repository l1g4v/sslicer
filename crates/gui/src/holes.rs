//! Placing, editing and removing drain holes. A hole is a draft until applied.

use eframe::egui::{self, Button, Color32, DragValue, Pos2, Rect, Stroke, Ui};
use glam::Vec3;
use sslicer_core::prep::hollow::DrainHole;
use sslicer_core::support::geom;

use crate::app::{ACCENT, App, Tool};

/// The hole being placed or changed.
#[derive(Clone, Copy)]
pub struct HoleDraft {
    pub part: u32,
    /// Index in the part's holes; `None` for a new one.
    pub index: Option<usize>,
    pub hole: DrainHole,
}

/// Where the hole meets the surface: holes start 1 mm outside it.
fn mouth(h: &DrainHole) -> Vec3 {
    h.position + h.direction.normalize_or_zero()
}

impl App {
    /// A click in the 3D view with the hole tool.
    pub fn click_hole(&mut self, rect: Rect, at: Pos2) {
        if let Some((part, index)) = self.pick_hole(rect, at) {
            self.select_hole(part, index);
            return;
        }
        // Cut faces have no triangle: holes start on real surfaces only.
        let Some((part, point, Some(tri))) = self.pick(rect, at) else {
            return;
        };
        let Ok(item) = self.project.get(part) else {
            return;
        };
        let m = &item.mesh;
        let n = geom::normal(&m.triangles[tri].map(|v| m.vertices[v as usize]));
        let old = self.hole.filter(|d| d.part == part);
        self.selected = Some(part);
        self.hole = Some(HoleDraft {
            part,
            index: old.and_then(|d| d.index),
            hole: DrainHole {
                position: point + n,
                direction: -n,
                diameter: old.map_or(self.hollow.drain_diameter, |d| d.hole.diameter),
                // Automatic depth passes the wall by 1 mm.
                depth: old.map_or(
                    self.hollow.drain_depth_mm.unwrap_or(self.hollow.wall + 2.0),
                    |d| d.hole.depth,
                ),
            },
        });
    }

    /// The hole whose mouth is under the pointer, unless it is cut away or
    /// behind the part.
    fn pick_hole(&self, rect: Rect, at: Pos2) -> Option<(u32, usize)> {
        let (eye, clip) = (self.camera.eye(), self.clip_z());
        let (part, index, p, _) = self
            .project
            .on_plate(self.plate)
            .flat_map(|i| {
                i.holes
                    .iter()
                    .enumerate()
                    .map(move |(n, h)| (i.id, n, mouth(h)))
            })
            .filter(|(_, _, p)| p.z <= clip)
            .filter_map(|(id, n, p)| {
                let d = self.camera.project(rect, p)?.distance(at);
                (d < 9.0).then_some((id, n, p, d))
            })
            .min_by(|a, b| a.3.total_cmp(&b.3))?;
        let hidden = self
            .pick(rect, at)
            .is_some_and(|(_, hit, _)| hit.distance(eye) + 1.5 < p.distance(eye));
        (!hidden).then_some((part, index))
    }

    fn select_hole(&mut self, part: u32, index: usize) {
        let Some(&hole) = self.project.get(part).ok().and_then(|i| i.holes.get(index)) else {
            return;
        };
        (self.tool, self.selected) = (Tool::Drain, Some(part));
        self.hole = Some(HoleDraft {
            part,
            index: Some(index),
            hole,
        });
    }

    /// Cuts the draft; it stays for correction if that fails.
    pub fn apply_hole(&mut self) {
        let Some(d) = self.hole else { return };
        let Ok(item) = self.project.get(d.part) else {
            return;
        };
        let mut holes = item.holes.clone();
        match d.index {
            Some(i) if i < holes.len() => holes[i] = d.hole,
            _ => holes.push(d.hole),
        }
        if self.edit(|p| p.set_holes(d.part, holes)).is_some() {
            self.hole = None;
        }
    }

    /// Removes the selected hole, or drops a new one that was not applied.
    pub fn delete_hole(&mut self) {
        let Some(d) = self.hole else { return };
        if let Some(i) = d.index
            && let Ok(item) = self.project.get(d.part)
        {
            let mut holes = item.holes.clone();
            if i < holes.len() {
                holes.remove(i);
            }
            if self.edit(|p| p.set_holes(d.part, holes)).is_none() {
                return;
            }
        }
        self.hole = None;
    }

    /// Hole list and the fields of the draft.
    pub fn hole_panel(&mut self, ui: &mut Ui, id: u32) {
        let Ok(item) = self.project.get(id) else {
            return;
        };
        let holes = item.holes.clone();
        let selected = self.hole.and_then(|d| d.index);
        let mut pick = None;
        for (i, h) in holes.iter().enumerate() {
            let p = mouth(h);
            let text = format!(
                "Hole {}: {:.1} mm wide, {:.1} mm deep at {:.0}, {:.0}, {:.0}",
                i + 1,
                h.diameter,
                h.depth,
                p.x,
                p.y,
                p.z
            );
            if ui
                .add(Button::selectable(selected == Some(i), text))
                .clicked()
            {
                pick = Some(i);
            }
        }
        if let Some(i) = pick {
            self.select_hole(id, i);
        }
        if let Some(d) = &mut self.hole {
            egui::Grid::new("hole").num_columns(2).show(ui, |ui| {
                // Wide ranges: bad sizes are reported on Apply, not silently changed.
                let h = &mut d.hole;
                for (label, v) in [("Diameter", &mut h.diameter), ("Depth", &mut h.depth)] {
                    let l = ui.label(label);
                    ui.add(DragValue::new(v).speed(0.1).suffix(" mm"))
                        .labelled_by(l.id);
                    ui.end_row();
                }
                let l = ui.label("Position");
                let mut p = mouth(h);
                ui.horizontal(|ui| {
                    for (v, axis) in [(&mut p.x, "X "), (&mut p.y, "Y "), (&mut p.z, "Z ")] {
                        ui.add(DragValue::new(v).speed(0.1).prefix(axis))
                            .labelled_by(l.id);
                    }
                });
                h.position += p - mouth(h);
                ui.end_row();
            });
            let (mut apply, mut delete, mut cancel) = (false, false, false);
            ui.horizontal(|ui| {
                apply = ui.button("Apply hole").clicked();
                if d.index.is_some() {
                    delete = ui.button("Delete hole").on_hover_text("Delete").clicked();
                }
                cancel = ui.button("Cancel").clicked();
            });
            ui.weak("Click the surface to move it. Applying removes this part's supports.");
            if apply {
                self.apply_hole();
            } else if delete {
                self.delete_hole();
            } else if cancel {
                self.hole = None;
            }
        }
        ui.weak(
            "Only holes listed here can be changed. Holes already in an imported model are \
             part of its surface.",
        );
    }

    /// Outlines of the applied holes and of the draft.
    pub fn hole_overlay(&self, painter: &egui::Painter, rect: Rect) {
        let clip = self.clip_z();
        let ring = |h: &DrainHole, c: Vec3, color: Color32| {
            let d = h.direction.normalize_or_zero();
            let u = d.any_orthonormal_vector() * h.diameter / 2.0;
            let v = d.cross(u);
            let points: Vec<Pos2> = (0..=32)
                .filter_map(|i| {
                    let (s, co) = (i as f32 / 32.0 * std::f32::consts::TAU).sin_cos();
                    let p = c + u * co + v * s;
                    (p.z <= clip + 1e-3)
                        .then(|| self.camera.project(rect, p))
                        .flatten()
                })
                .collect();
            painter.add(egui::Shape::line(points, Stroke::new(2.0, color)));
        };
        let editing = self.hole.and_then(|d| d.index.map(|i| (d.part, i)));
        for item in self.project.on_plate(self.plate) {
            for (i, h) in item.holes.iter().enumerate() {
                if editing != Some((item.id, i)) {
                    ring(h, mouth(h), ACCENT);
                }
            }
        }
        // Preview: a wire cylinder from the surface to the bottom of the hole.
        if let Some(HoleDraft { hole: h, .. }) = self.hole
            && h.validate().is_ok()
        {
            let end = h.position + h.direction.normalize() * h.depth;
            ring(&h, mouth(&h), Color32::WHITE);
            ring(&h, end, Color32::WHITE);
            if mouth(&h).z.max(end.z) <= clip
                && let (Some(a), Some(b)) = (
                    self.camera.project(rect, mouth(&h)),
                    self.camera.project(rect, end),
                )
            {
                painter.line_segment([a, b], Stroke::new(1.0, Color32::WHITE));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Step;
    use eframe::egui::{Context, vec2};

    #[test]
    fn place_select_resize_and_delete_in_both_views() {
        let mut app = App::new(&Context::default());
        let id = app
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(20.0), 0)))
            .unwrap();
        (app.tool, app.step) = (Tool::Drain, Step::Prepare);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0));
        let volume = |app: &App| sslicer_core::prep::volume(&app.item().unwrap().mesh);
        let full = volume(&app);
        for inspect in [None, Some(10.0)] {
            if let Some(z) = inspect {
                app.toggle_inspect();
                app.inspect_at(z);
                assert!(app.inspected_z().is_some());
            }
            // The top face, or with the top cut away, a side face below the cut.
            let target = match inspect {
                None => Vec3::new(3.0, 2.0, 20.0),
                Some(_) => Vec3::new(3.0, -10.0, 5.0),
            };
            let at = app.camera.project(rect, target).unwrap();
            app.click_hole(rect, at);
            let draft = app.hole.unwrap();
            assert!(mouth(&draft.hole).distance(target) < 0.1, "{target}");
            assert_eq!(volume(&app), full, "preview must not cut");
            app.apply_hole();
            let small = volume(&app);
            assert!(small < full);
            // Select it again in the view and widen it.
            app.click_hole(rect, at);
            assert_eq!(app.hole.unwrap().index, Some(0));
            app.hole.as_mut().unwrap().hole.diameter = 0.0;
            app.apply_hole();
            assert!(app.notice.is_some() && app.hole.is_some());
            assert_eq!(volume(&app), small);
            app.hole.as_mut().unwrap().hole.diameter = 5.0;
            app.apply_hole();
            assert!(volume(&app) < small);
            app.undo();
            assert_eq!(volume(&app), small);
            app.redo();
            app.click_hole(rect, at);
            app.delete_hole();
            assert!(app.project.get(id).unwrap().holes.is_empty());
            assert_eq!(volume(&app), full);
        }
        // A click on the cut face places nothing.
        let at = app.camera.project(rect, Vec3::new(0.0, 0.0, 10.0)).unwrap();
        app.click_hole(rect, at);
        assert!(app.hole.is_none());
    }
}
