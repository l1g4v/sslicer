//! Inspect mode: cuts the 3D view open at a height and shows that layer's
//! cross-section. View state only; the project and print files never change.
//!
//! Other tools should read [`App::inspected_z`] (the height, `None` when off) or
//! [`App::clip_z`] (what the 3D view hides), and pick with `App::pick`, which
//! already ignores hidden surfaces.

use std::sync::Arc;

use eframe::egui::{self, Align, Button, Color32, DragValue, Layout, Slider, TextureHandle, Ui};
use sslicer_core::slice::layer_span;
use sslicer_core::{Mesh, Resin};

use crate::app::{App, Step, Tool};
use crate::layer::{self, View};
use crate::panels::layer_canvas;

/// Heights and layers of what stands on the plate. Layers count from 0 and are
/// the ones the slicer makes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levels {
    pub bottom: f32,
    pub top: f32,
    pub count: usize,
    first: i64,
    layer_height: f32,
}

impl Levels {
    pub fn new(bottom: f32, top: f32, resin: &Resin) -> Option<Self> {
        let layer_height = resin.layer_height;
        let (first, count) = layer_span(bottom, top, layer_height)?;
        Some(Levels {
            bottom,
            top,
            count: count as usize,
            first,
            layer_height,
        })
    }

    pub fn clamp(&self, z: f32) -> f32 {
        z.max(self.bottom).min(self.top)
    }

    /// The layer a cut at `z` goes through; a cut between two layers shows the lower.
    pub fn layer(&self, z: f32) -> usize {
        // f64 and the tolerance keep a layer's own top from rounding into the next.
        let above = (f64::from(z) / f64::from(self.layer_height) - 0.01).ceil() as i64;
        (above - 1 - self.first).clamp(0, self.count as i64 - 1) as usize
    }

    /// Top of a layer, where the cut leaves it whole.
    pub fn top_of(&self, layer: usize) -> f32 {
        let n = self.first + layer.min(self.count - 1) as i64 + 1;
        self.clamp(n as f32 * self.layer_height)
    }

    /// Where the slicer samples a layer: its middle.
    pub fn sample(&self, layer: usize) -> f32 {
        ((self.first + layer as i64) as f32 + 0.5) * self.layer_height
    }
}

/// What the section texture was drawn from.
struct Drawn {
    meshes: Vec<Arc<Mesh>>,
    z: f32,
    view: View,
    size: [usize; 2],
}

pub struct Inspector {
    pub on: bool,
    /// Wanted height; read [`App::inspected_z`], which keeps it on the part.
    z: f32,
    view: View,
    texture: Option<(TextureHandle, Drawn)>,
}

impl Default for Inspector {
    fn default() -> Self {
        Inspector {
            on: false,
            z: f32::MAX,
            view: View::FIT,
            texture: None,
        }
    }
}

impl App {
    /// The sliced layers are on screen; they have their own height control.
    pub fn layer_preview(&self) -> bool {
        self.sliced.is_some() && self.step >= Step::Slice
    }

    /// Heights that can be inspected now, if any.
    pub fn levels(&self) -> Option<Levels> {
        if self.layer_preview() || self.plan.is_some() {
            return None;
        }
        let bounds = self
            .project
            .on_plate(self.plate)
            .filter_map(|i| self.info_of(i.id))
            .map(|i| i.bounds)
            .reduce(|a, b| a.merge(b))?;
        Levels::new(bounds.min.z, bounds.max.z, &self.resin)
    }

    /// Height of the cut in mm while inspecting.
    pub fn inspected_z(&self) -> Option<f32> {
        let levels = self.inspect.on.then(|| self.levels())??;
        Some(levels.clamp(self.inspect.z))
    }

    /// The 3D view hides everything above this height.
    pub fn clip_z(&self) -> f32 {
        match &self.sliced {
            Some(s) if self.layer_preview() => (self.layer + 1) as f32 * s.resin.layer_height,
            // The margin keeps flat faces exactly at the cut from flickering.
            _ => self.inspected_z().map_or(f32::MAX, |z| z + 1e-3),
        }
    }

    pub fn inspect_at(&mut self, z: f32) {
        self.inspect.z = self.levels().map_or(z, |l| l.clamp(z));
    }

    pub fn toggle_inspect(&mut self) {
        let Some(levels) = self.levels() else { return };
        let i = &mut self.inspect;
        i.on = !i.on;
        i.texture = None;
        i.view = View::FIT;
        if i.z <= levels.bottom || i.z > levels.top {
            i.z = levels.top_of(levels.count / 2);
        }
    }

    /// Moves the cut by whole layers.
    pub fn step_inspect(&mut self, by: isize) {
        if let (Some(levels), Some(z)) = (self.levels(), self.inspected_z()) {
            self.inspect.z = levels.top_of(levels.layer(z).saturating_add_signed(by));
        }
    }

    /// Everything the 3D view shows of the plate, uncut.
    fn shown_meshes(&self) -> Vec<Arc<Mesh>> {
        let mut meshes = Vec::new();
        for item in self.project.on_plate(self.plate) {
            meshes.push(item.mesh.clone());
            if let Some(s) = self.shown_supports(item) {
                meshes.push(s.mesh.clone());
            }
        }
        meshes
    }

    /// The strip above the 3D view: placement tools, the inspect toggle with
    /// its height controls, and the preset views. Shown whenever the bed has a
    /// part.
    pub fn inspect_bar(&mut self, ui: &mut Ui) {
        if self.project.on_plate(self.plate).next().is_none() {
            return; // Nothing to place or look at.
        }
        let levels = self.levels();
        egui::Panel::top("inspect").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal_wrapped(|ui| {
                // Placement tools, Prepare only.
                if self.step == Step::Prepare {
                    for (tool, name, key) in [
                        (Tool::Move, "Move", "M"),
                        (Tool::Rotate, "Rotate", "R"),
                        (Tool::Scale, "Scale", "S"),
                        (Tool::LayFlat, "Lay flat", "L"),
                    ] {
                        let button = Button::selectable(self.tool == tool, name)
                            .frame_when_inactive(true)
                            .min_size(egui::vec2(0.0, 28.0));
                        if ui.add(button).on_hover_text(key).clicked() {
                            self.tool = tool;
                        }
                    }
                    ui.separator();
                }
                // Inspect inside, when there are heights to cut.
                if let Some(levels) = levels {
                    let toggle = Button::selectable(self.inspect.on, "Inspect inside");
                    if ui
                        .add(toggle.frame_when_inactive(true))
                        .on_hover_text("Cut the view open at a height (I)")
                        .clicked()
                    {
                        self.toggle_inspect();
                    }
                    if let Some(mut z) = self.inspected_z() {
                        let l = ui.label("Height");
                        let height = DragValue::new(&mut z)
                            .range(levels.bottom..=levels.top)
                            .speed(levels.layer_height)
                            .max_decimals(3)
                            .suffix(" mm");
                        if ui.add(height).labelled_by(l.id).changed() {
                            self.inspect_at(z);
                        }
                        if ui.button("Down").on_hover_text("One layer down").clicked() {
                            self.step_inspect(-1);
                        }
                        let mut shown = levels.layer(z) + 1;
                        ui.spacing_mut().slider_width = (ui.available_width() - 210.0).max(60.0);
                        let slider =
                            ui.add(Slider::new(&mut shown, 1..=levels.count).show_value(false));
                        if ui.button("Up").on_hover_text("One layer up").clicked() {
                            self.step_inspect(1);
                        }
                        let l = ui.label(format!("Layer {shown} of {}", levels.count));
                        if slider.labelled_by(l.id).changed() {
                            self.inspect_at(levels.top_of(shown - 1));
                        }
                    }
                }
                // Preset views, on the right.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("View", |ui| {
                        let views = std::iter::once(("Default", 0usize)).chain(
                            crate::camera::VIEWS
                                .iter()
                                .enumerate()
                                .map(|(i, (name, _, _))| (*name, i + 1)),
                        );
                        for (name, n) in views {
                            if ui.button(format!("{name} ({n})")).clicked() {
                                self.set_view(n);
                                ui.close();
                            }
                        }
                    });
                });
            });
            ui.add_space(2.0);
        });
    }

    /// The cross-section, as the slicer would fill it.
    pub fn section_panel(&mut self, ui: &mut Ui) {
        let (Some(levels), Some(z)) = (self.levels(), self.inspected_z()) else {
            return;
        };
        let z = levels.sample(levels.layer(z));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Cross-section");
            if ui.button("Show all").clicked() {
                self.inspect.view = View::FIT;
            }
        });
        let meshes = self.shown_meshes();
        let bounds = meshes
            .iter()
            .filter_map(|m| m.bounds())
            .reduce(|a, b| a.merge(b));
        let Some(bounds) = bounds else { return };
        let (center, extent) = (bounds.center(), bounds.size());
        let fit = |[w, h]: [usize; 2]| View {
            center: [center.x, center.y],
            scale: (extent.x / w as f32).max(extent.y / h as f32).max(1e-3) * 1.1,
        };
        // A vertical slider at the right edge, no ticks; layer 1 at the bottom,
        // so both layer controls look the same.
        let height = ui.available_height();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut shown = levels.layer(z) + 1;
            let slider = ui.add_sized(
                egui::vec2(40.0, height),
                Slider::new(&mut shown, 1..=levels.count)
                    .vertical()
                    .show_value(false),
            );
            if slider.changed() {
                self.inspect_at(levels.top_of(shown - 1));
            }
            let Some((response, size)) =
                layer_canvas(ui, "Cross-section preview", &mut self.inspect.view, fit)
            else {
                return;
            };
            let (rect, view) = (response.rect, self.inspect.view);
            let fresh = self.inspect.texture.as_ref().is_some_and(|(_, d)| {
                (d.z, d.view, d.size) == (z, view, size)
                    && d.meshes.len() == meshes.len()
                    && d.meshes.iter().zip(&meshes).all(|(a, b)| Arc::ptr_eq(a, b))
            });
            if !fresh {
                let image = layer::section(&meshes, z, view, size);
                let texture =
                    ui.ctx()
                        .load_texture("section", image, egui::TextureOptions::NEAREST);
                let drawn = Drawn {
                    meshes,
                    z,
                    view,
                    size,
                };
                self.inspect.texture = Some((texture, drawn));
            }
            if let Some((texture, _)) = &self.inspect.texture {
                let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
                ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
            }
            let hint = match response.hover_pos() {
                Some(at) => {
                    let off = (at - rect.center()) * ui.ctx().pixels_per_point() * view.scale;
                    let (x, y) = (view.center[0] + off.x, view.center[1] - off.y);
                    format!("X {x:.2}  Y {y:.2} mm")
                }
                None => "Seen from above. Drag to pan, wheel to zoom.".into(),
            };
            ui.painter_at(rect).text(
                rect.left_bottom() + egui::vec2(10.0, -8.0),
                egui::Align2::LEFT_BOTTOM,
                hint,
                egui::FontId::proportional(13.0),
                Color32::from_gray(170),
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sslicer_core::{cube, profile};

    fn levels(bottom: f32, top: f32, layer_height: f32) -> Levels {
        let mut resin = profile::builtin_resins()[0].clone();
        resin.layer_height = layer_height;
        Levels::new(bottom, top, &resin).unwrap()
    }

    #[test]
    fn heights_and_layers_convert_both_ways() {
        // Tall and fine enough for f32 rounding to matter.
        for (top, lh) in [(10.0, 0.05), (48.0, 0.03), (245.0, 0.01), (20.02, 0.05)] {
            let l = levels(0.0, top, lh);
            for n in 0..l.count {
                assert_eq!(l.layer(l.top_of(n)), n, "{top} {lh}");
                assert_eq!(l.layer(l.sample(n).min(top)), n, "{top} {lh}");
            }
            assert_eq!(l.top_of(l.count - 1), top);
        }
        let l = levels(0.0, 10.0, 0.05);
        assert_eq!(l.count, 200);
        assert_eq!((l.layer(0.05), l.layer(0.06)), (0, 1));
    }

    #[test]
    fn heights_and_layers_stay_in_bounds() {
        let l = levels(0.0, 10.0, 0.05);
        assert_eq!((l.clamp(-3.0), l.clamp(99.0)), (0.0, 10.0));
        assert_eq!((l.layer(-3.0), l.layer(0.0), l.layer(99.0)), (0, 0, 199));
        assert_eq!(l.top_of(5000), 10.0);
        // A part above the plate: layers count from its lowest one.
        let l = levels(5.02, 10.0, 0.05);
        assert_eq!((l.layer(5.02), l.count), (0, 100));
        assert_eq!(l.layer(10.0), 99);
        // Nothing to inspect.
        let mut resin = profile::builtin_resins()[0].clone();
        assert!(Levels::new(0.0, f32::NAN, &resin).is_none());
        resin.layer_height = 0.0;
        assert!(Levels::new(0.0, 10.0, &resin).is_none());
    }

    #[test]
    fn numbers_match_the_print_file() {
        let mut project = sslicer_core::project::Project::default();
        project.add("cube", cube(3.02), 0);
        let mut resin = profile::builtin_resins()[0].clone();
        resin.layer_height = 0.1;
        let opts = sslicer_core::SliceOptions {
            device: sslicer_core::Device::Cpu,
            antialias: 1,
        };
        let printer = &profile::builtin_printers()[0];
        let sliced = project
            .slice(0, printer, &resin, &opts, &sslicer_core::JobCtx::new())
            .unwrap();
        let l = Levels::new(0.0, 3.02, &resin).unwrap();
        assert_eq!(l.count, sliced.len());
    }
}
