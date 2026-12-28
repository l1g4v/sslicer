//! Bars, the step panel and the layer preview.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Button, Color32, ComboBox, Context, DragValue, Grid, Key, Layout, RichText, Sense,
    Slider, Stroke, TextEdit, Ui,
};
use glam::{EulerRot, Quat, Vec3};
use sslicer_core::mesh::Aabb;
use sslicer_core::prep::hollow::HollowOptions;
use sslicer_core::prep::orient::OrientWeights;
use sslicer_core::prep::repair::RepairOptions;
use sslicer_core::prep::split::{PegOptions, SplitSettings};
use sslicer_core::project::Settings;
use sslicer_core::support::{Cross, Mode, Preset, SupportParams};
use sslicer_core::{SliceGrid, Transform};

use crate::app::{ACCENT, App, BAD, Notice, ProblemKind, STEPS, Step, Tool, WARN};
use crate::layer;

/// Where a problem can be shown: a part, a spot in the 3D view, a layer or
/// a suction cup.
#[derive(Clone)]
pub(crate) enum Go {
    Part(u32),
    Spot(Vec3),
    Layer(usize),
    Cup(usize, Vec3),
    /// A part's contact: focus it and select it while it exists.
    Anchor(u32, u32, Vec3),
}

/// One row of the problem list.
pub(crate) struct Problem {
    /// Plain-language description.
    pub(crate) text: String,
    /// Part and kind with several positions to step through; `None` shows
    /// one "Show" button or none.
    pub(crate) kind: Option<(u32, ProblemKind)>,
    /// Positions to step through, in order.
    pub(crate) spots: Vec<Go>,
}

fn heading(ui: &mut Ui, text: &str) -> egui::Rect {
    ui.add_space(4.0);
    ui.label(RichText::new(text).strong().size(16.0)).rect
}

/// The main action of a step.
fn primary(ui: &mut Ui, enabled: bool, text: &str) -> egui::Response {
    let button = Button::new(RichText::new(text).strong().color(Color32::WHITE))
        .fill(Color32::from_rgb(24, 118, 110))
        .min_size(egui::vec2(0.0, 34.0));
    ui.vertical_centered_justified(|ui| ui.add_enabled(enabled, button))
        .inner
}

/// One labelled number in a two-column grid.
fn number(ui: &mut Ui, label: &str, v: &mut f32, lo: f32, hi: f32, unit: &str) -> bool {
    let l = ui.label(label);
    let speed = ((hi - lo) / 400.0).clamp(0.005, 0.5);
    let changed = ui
        .add(
            DragValue::new(v)
                .range(lo..=hi)
                .speed(speed)
                .max_decimals(3)
                .suffix(unit.to_string()),
        )
        .labelled_by(l.id)
        .changed();
    ui.end_row();
    changed
}

/// [`number`] with a tooltip on its label.
fn help_number(
    ui: &mut Ui,
    label: &str,
    help: &str,
    v: &mut f32,
    lo: f32,
    hi: f32,
    unit: &str,
) -> bool {
    let l = ui.label(label).on_hover_text(help);
    let speed = ((hi - lo) / 400.0).clamp(0.005, 0.5);
    let changed = ui
        .add(
            DragValue::new(v)
                .range(lo..=hi)
                .speed(speed)
                .max_decimals(3)
                .suffix(unit.to_string()),
        )
        .on_hover_text(help)
        .labelled_by(l.id)
        .changed();
    ui.end_row();
    changed
}

/// [`help_number`] with a mark: the label turns accent-coloured and a small
/// Reset appears when the value differs from `default`.
#[allow(clippy::too_many_arguments)]
fn marked_number(
    ui: &mut Ui,
    label: &str,
    help: &str,
    v: &mut f32,
    lo: f32,
    hi: f32,
    unit: &str,
    default: f32,
) {
    let changed = *v != default;
    let l = ui
        .label(RichText::new(label).color(mark_color(ui, changed)))
        .on_hover_text(help);
    ui.horizontal(|ui| {
        let speed = ((hi - lo) / 400.0).clamp(0.005, 0.5);
        ui.add(
            DragValue::new(v)
                .range(lo..=hi)
                .speed(speed)
                .max_decimals(3)
                .suffix(unit.to_string()),
        )
        .on_hover_text(help)
        .labelled_by(l.id);
        if changed
            && ui
                .small_button("Reset")
                .on_hover_text(format!("Back to {default}"))
                .clicked()
        {
            *v = default;
        }
    });
    ui.end_row();
}

/// [`marked_number`] for a whole number.
fn marked_count(ui: &mut Ui, label: &str, help: &str, v: &mut u32, lo: u32, hi: u32, default: u32) {
    let changed = *v != default;
    let l = ui
        .label(RichText::new(label).color(mark_color(ui, changed)))
        .on_hover_text(help);
    ui.horizontal(|ui| {
        ui.add(DragValue::new(v).range(lo..=hi))
            .on_hover_text(help)
            .labelled_by(l.id);
        if changed
            && ui
                .small_button("Reset")
                .on_hover_text(format!("Back to {default}"))
                .clicked()
        {
            *v = default;
        }
    });
    ui.end_row();
}

/// Accent when a value is changed, plain text otherwise.
fn mark_color(ui: &Ui, changed: bool) -> Color32 {
    if changed {
        ACCENT
    } else {
        ui.visuals().text_color()
    }
}

/// A group heading with its changed count, for example "Contact tip (2 changed)".
fn group_heading(name: &str, changed: usize) -> String {
    if changed == 0 {
        name.to_string()
    } else {
        format!("{name} ({changed} changed)")
    }
}

/// A length that is automatic until ticked; `start` is the value it begins at.
fn optional(
    ui: &mut Ui,
    label: &str,
    help: &str,
    v: &mut Option<f32>,
    start: f32,
    lo: f32,
    hi: f32,
) {
    let l = ui.label(label).on_hover_text(help);
    ui.horizontal(|ui| {
        let mut set = v.is_some();
        if ui.checkbox(&mut set, "").labelled_by(l.id).changed() {
            *v = set.then_some(start);
        }
        match v {
            Some(v) => {
                ui.add(
                    DragValue::new(v)
                        .range(lo..=hi)
                        .speed(0.05)
                        .max_decimals(3)
                        .suffix(" mm"),
                )
                .on_hover_text(help);
            }
            None => {
                ui.weak("automatic");
            }
        }
    });
    ui.end_row();
}

/// A number that reports its new value once, when dragging or typing ends, so an
/// edit is one undo step.
fn settled(
    ui: &mut Ui,
    current: f32,
    style: impl FnOnce(DragValue<'_>) -> DragValue<'_>,
) -> egui::InnerResponse<Option<f32>> {
    let id = ui.next_auto_id();
    let mut v = ui.data(|d| d.get_temp(id)).unwrap_or(current);
    let r = ui.add(style(DragValue::new(&mut v)).update_while_editing(false));
    if r.dragged() {
        ui.data_mut(|d| d.insert_temp(id, v));
        return egui::InnerResponse::new(None, r);
    }
    ui.data_mut(|d| d.remove::<f32>(id));
    let done = (r.drag_stopped() || r.changed()) && v != current;
    egui::InnerResponse::new(done.then_some(v), r)
}

/// Space for a picture of a layer that can be dragged and zoomed. Returns its
/// area and size in image pixels. `fit` gives the view that shows everything.
pub fn layer_canvas(
    ui: &mut Ui,
    name: &str,
    view: &mut layer::View,
    fit: impl Fn([usize; 2]) -> layer::View,
) -> Option<(egui::Response, [usize; 2])> {
    let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    if rect.width() < 8.0 || rect.height() < 8.0 {
        return None;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    let ppp = ui.ctx().pixels_per_point();
    let size = [
        ((rect.width() * ppp) as usize).clamp(8, 4096),
        ((rect.height() * ppp) as usize).clamp(8, 4096),
    ];
    let whole = fit(size);
    if view.scale <= 0.0 {
        *view = whole;
    }
    if response.dragged() {
        let d = response.drag_delta() * ppp * view.scale;
        view.center[0] -= d.x;
        view.center[1] += d.y;
    }
    if let Some(at) = response.hover_pos() {
        let zoom = ui.input(|i| (i.smooth_scroll_delta().y * 0.004).exp() * i.zoom_delta());
        if zoom != 1.0 {
            let scale = (view.scale / zoom).clamp(0.001, whole.scale * 1.5);
            // Keep the point under the pointer in place.
            let off = (at - rect.center()) * ppp;
            view.center[0] += off.x * (view.scale - scale);
            view.center[1] -= off.y * (view.scale - scale);
            view.scale = scale;
        }
    }
    Some((response, size))
}

fn duration(seconds: f32) -> String {
    let m = (seconds / 60.0).round() as u32;
    if m < 60 {
        format!("{m} min")
    } else {
        format!("{} h {} min", m / 60, m % 60)
    }
}

impl App {
    pub fn top_bar(&mut self, ui: &mut Ui) {
        egui::Panel::top("steps").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                for (n, (step, name)) in STEPS.into_iter().enumerate() {
                    let text = RichText::new(format!("{}  {name}", n + 1)).size(15.0);
                    let button = Button::selectable(self.step == step, text)
                        .min_size(egui::vec2(98.0, 32.0));
                    let why = if step == Step::Export {
                        "Slice the plate first"
                    } else {
                        "Open a model first"
                    };
                    if ui
                        .add_enabled(self.can_open(step), button)
                        .on_disabled_hover_text(why)
                        .clicked()
                    {
                        self.go_to(&ui.ctx().clone(), step);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Help").on_hover_text("F1").clicked() {
                        self.show_help = !self.show_help;
                    }
                    let can_save = self.job.is_none() && !self.project.items.is_empty();
                    if ui
                        .add_enabled(can_save, Button::new("Save project"))
                        .on_hover_text("Ctrl+S, or Ctrl+Shift+S for another file")
                        .clicked()
                    {
                        self.save_project(&ui.ctx().clone(), false);
                    }
                    ui.add_enabled_ui(self.job.is_none(), |ui| {
                        if ui
                            .add_enabled(self.can_redo(), Button::new("Redo"))
                            .on_hover_text("Ctrl+Shift+Z")
                            .clicked()
                        {
                            self.redo();
                        }
                        if ui
                            .add_enabled(self.can_undo(), Button::new("Undo"))
                            .on_hover_text("Ctrl+Z")
                            .clicked()
                        {
                            self.undo();
                        }
                    });
                });
            });
            ui.add_space(2.0);
        });
    }

    pub fn status_bar(&mut self, ui: &mut Ui) {
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                if let Some(job) = &self.job {
                    ui.label(format!("{}…", job.label));
                    if self.quit_after_save {
                        ui.label("The window closes after saving.");
                    }
                    match job.progress() {
                        Some(f) => {
                            ui.add(
                                egui::ProgressBar::new(f)
                                    .desired_width(260.0)
                                    .fill(ACCENT)
                                    .show_percentage(),
                            );
                        }
                        None => {
                            ui.spinner();
                        }
                    }
                    if ui.button("Cancel").on_hover_text("Esc").clicked() {
                        self.cancel();
                    }
                    return;
                }
                let mut close = false;
                match &self.notice {
                    Some(n) => {
                        let (text, color) = match n {
                            Notice::Info(t) => (t, ui.visuals().text_color()),
                            Notice::Error(t) => (t, BAD),
                        };
                        close = ui.button("Close").clicked();
                        ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
                    }
                    None => {
                        let parts = self.project.on_plate(self.plate).count();
                        ui.weak(format!(
                            "{}   {}   {parts} part{} on this plate",
                            self.printer.name,
                            self.resin.name,
                            if parts == 1 { "" } else { "s" },
                        ));
                    }
                }
                if close {
                    self.notice = None;
                }
            });
            ui.add_space(3.0);
        });
    }

    pub fn side_panel(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::left("panel")
            .resizable(false)
            .exact_size(330.0)
            .show(ui, |ui| {
                self.panel_footer(ui, &ctx);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.goto_warnings {
                            if let Some(rect) = self.warnings_rect {
                                ui.scroll_to_rect(rect, Some(Align::Center));
                            }
                            self.goto_warnings = false;
                        }
                        ui.add_space(6.0);
                        ui.add_enabled_ui(self.job.is_none(), |ui| {
                            self.profile_picker(ui);
                            ui.separator();
                            self.beds_panel(ui);
                            ui.separator();
                            // The problems sit above the step's own controls,
                            // so "Show" in the footer has somewhere to go.
                            self.warnings(ui, &ctx);
                            match self.step {
                                Step::Import => self.import_step(ui, &ctx),
                                Step::Prepare => self.prepare_step(ui, &ctx),
                                Step::Support => self.support_step(ui, &ctx),
                                Step::Slice => self.slice_step(ui, &ctx),
                                Step::Export => self.export_step(ui, &ctx),
                            }
                        });
                        ui.add_space(12.0);
                    });
            });
    }

    /// Fixed footer under the scrolling panel: the problem count, the step's
    /// main button and "Next", always on screen.
    fn panel_footer(&mut self, ui: &mut Ui, ctx: &Context) {
        egui::Panel::bottom("footer").show(ui, |ui| {
            let problems = self.problems().len();
            if problems > 0 {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        WARN,
                        format!("{problems} problem{}", if problems == 1 { "" } else { "s" }),
                    );
                    if ui
                        .button("Show")
                        .on_hover_text("Scroll to the problem list")
                        .clicked()
                    {
                        self.goto_warnings = true;
                    }
                });
            }
            // As the panel above: no new work while a job runs.
            let idle = self.job.is_none();
            let row = |ui: &mut Ui| {
                match self.step {
                    Step::Import => {
                        if primary(ui, true, "Choose files").clicked() {
                            self.open_dialog(ctx);
                        }
                    }
                    Step::Prepare => {}
                    Step::Support => {
                        if self.draft.is_some() {
                            if primary(ui, true, "Apply edits").clicked() {
                                self.apply_draft(ctx);
                            }
                            if ui.button("Discard edits").clicked() {
                                self.draft = None;
                                self.anchors.clear();
                            }
                        } else {
                            let has = self.item().is_some_and(|i| i.supports.is_some());
                            let text = if has {
                                "Generate again"
                            } else {
                                "Generate supports"
                            };
                            if primary(ui, self.selected.is_some(), text)
                                .on_hover_text("Supports placed or moved by hand are kept")
                                .clicked()
                            {
                                self.generate_supports(ctx, false);
                            }
                        }
                    }
                    Step::Slice => {
                        if self.sliced.is_some() {
                            if ui.button("Slice again").clicked() {
                                self.slice(ctx);
                            }
                        } else if primary(ui, true, "Slice this plate").clicked() {
                            self.slice(ctx);
                        }
                    }
                    Step::Export => {
                        if primary(ui, !self.export_path.trim().is_empty(), "Save print file")
                            .clicked()
                        {
                            self.export(ctx, false);
                        }
                    }
                }
                // "Next", highlighted once this step's own work is done.
                let next = match self.step {
                    Step::Import => {
                        (!self.project.items.is_empty()).then_some((Step::Prepare, true))
                    }
                    Step::Prepare => Some((Step::Support, true)),
                    Step::Support => Some((
                        Step::Slice,
                        self.item().is_some_and(|i| i.supports.is_some()) && self.draft.is_none(),
                    )),
                    Step::Slice => self.sliced.is_some().then_some((Step::Export, true)),
                    Step::Export => None,
                };
                if let Some((step, ready)) = next {
                    self.next_button(ui, ctx, step, ready);
                }
            };
            ui.add_enabled_ui(idle, row);
            ui.add_space(4.0);
        });
    }

    /// The "Next: ..." button; `ready` highlights it once the step is done.
    fn next_button(&mut self, ui: &mut Ui, ctx: &Context, step: Step, ready: bool) {
        let name = STEPS.iter().find(|s| s.0 == step).map_or("", |s| s.1);
        let text = format!("Next: {name}");
        let clicked = if ready {
            primary(ui, true, &text).clicked()
        } else {
            ui.add(Button::new(text).min_size(egui::vec2(0.0, 34.0)))
                .clicked()
        };
        if clicked {
            self.go_to(ctx, step);
        }
    }

    /// Bed management: pick the bed to work on, add, rename or remove beds and
    /// move the selected part between them. A project always keeps one bed.
    fn beds_panel(&mut self, ui: &mut Ui) {
        heading(ui, "Beds");
        let beds: Vec<(usize, String)> = self
            .project
            .beds
            .iter()
            .enumerate()
            .map(|(i, b)| (i, b.name.clone()))
            .collect();
        // Pick the bed to work on.
        ui.horizontal_wrapped(|ui| {
            for (i, name) in &beds {
                if ui
                    .selectable_label(self.plate == *i, name.as_str())
                    .on_hover_text(format!("Work on bed {}", i + 1))
                    .clicked()
                {
                    self.show_plate(*i);
                    self.renaming_bed = false;
                    self.confirm_remove_bed = false;
                }
            }
        });
        let active = self.plate;
        let active_name = self.project.beds[active].name.clone();
        let parts = self.project.on_plate(active).count();
        ui.horizontal(|ui| {
            if ui
                .button("+ Bed")
                .on_hover_text("Add an empty bed")
                .clicked()
                && let Some(idx) = self.edit(|p| Ok(p.add_bed(None)))
            {
                self.show_plate(idx);
            }
            if ui.button("Rename").clicked() {
                self.bed_name = active_name.clone();
                self.renaming_bed = true;
                self.confirm_remove_bed = false;
            }
            ui.add_enabled_ui(self.project.beds.len() > 1, |ui| {
                if ui
                    .button("Remove")
                    .on_hover_text("Remove the active bed")
                    .clicked()
                {
                    if parts == 0 {
                        self.edit(|p| p.remove_bed(active));
                        self.confirm_remove_bed = false;
                    } else {
                        self.renaming_bed = false;
                        self.confirm_remove_bed = true;
                    }
                }
            });
        });
        if self.renaming_bed {
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut self.bed_name)
                        .hint_text("Bed name")
                        .desired_width(170.0),
                );
                let ok = !self.bed_name.trim().is_empty();
                let enter = ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.add_enabled(ok, Button::new("OK")).clicked() || enter) && ok {
                    let name = self.bed_name.trim().to_string();
                    if self.edit(|p| p.rename_bed(active, &name)).is_some() {
                        self.renaming_bed = false;
                    }
                }
                if ui.button("Cancel").clicked() {
                    self.renaming_bed = false;
                }
            });
        }
        if self.confirm_remove_bed {
            ui.horizontal_wrapped(|ui| {
                let first = &beds[usize::from(active == 0)].1;
                ui.label(format!(
                    "Remove \"{active_name}\"? Its {parts} {} to \"{first}\".",
                    if parts == 1 {
                        "part moves"
                    } else {
                        "parts move"
                    }
                ));
                if ui.button("Remove bed").clicked()
                    && self.edit(|p| p.remove_bed(active)).is_some()
                {
                    self.confirm_remove_bed = false;
                }
                if ui.button("Keep").clicked() {
                    self.confirm_remove_bed = false;
                }
            });
        }
        if let Some(id) = self.selected
            && self.project.beds.len() > 1
        {
            ui.horizontal_wrapped(|ui| {
                ui.label("Move the selected part to:");
                for (i, name) in &beds {
                    if *i != active
                        && ui
                            .button(name.as_str())
                            .on_hover_text(format!("Move the part to {name}"))
                            .clicked()
                    {
                        let part = self.project.get(id).ok().map(|it| it.name.clone());
                        if self.edit(|p| p.move_to_bed(id, *i)).is_some() {
                            self.notice = Some(Notice::Info(format!(
                                "Moved {} to \"{name}\".",
                                part.unwrap_or_else(|| "the part".to_string())
                            )));
                        }
                    }
                }
            });
        }
    }

    fn part_list(&mut self, ui: &mut Ui) {
        let mut pick = None;
        for item in self.project.on_plate(self.plate) {
            let Some(info) = self.info_of(item.id) else {
                continue;
            };
            let s = info.bounds.size();
            let mut text = format!(
                "{}\n{:.1} x {:.1} x {:.1} mm, {:.1} ml",
                item.name, s.x, s.y, s.z, info.volume_ml
            );
            if item.supports.is_some() {
                text += ", with supports";
            }
            let button = Button::selectable(self.selected == Some(item.id), text)
                .min_size(egui::vec2(ui.available_width(), 0.0));
            if ui.add(button).clicked() {
                pick = Some(item.id);
            }
        }
        if let Some(id) = pick
            && self.selected != Some(id)
        {
            if self.draft.is_some() {
                self.notice = Some(Notice::Info(
                    "Apply or discard the support edits first.".into(),
                ));
                return;
            }
            self.selected = Some(id);
            self.anchors.clear();
            self.orientations = None;
            self.plan = None;
        }
    }

    fn import_step(&mut self, ui: &mut Ui, ctx: &Context) {
        heading(ui, "Open a model");
        ui.label(
            "STL, OBJ or 3MF in millimetres, or a saved project. You can also drop files on the \
             window.",
        );
        ui.horizontal(|ui| {
            let field = TextEdit::singleline(&mut self.import_path)
                .hint_text("or type a file path")
                .desired_width(ui.available_width() - 66.0);
            let entered = ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let ready = !self.import_path.trim().is_empty();
            if (ui.add_enabled(ready, Button::new("Open")).clicked() || entered) && ready {
                let path = PathBuf::from(self.import_path.trim());
                self.import_path.clear();
                self.import(ctx, vec![path]);
            }
        });
        if !self.project.items.is_empty() {
            heading(ui, "On this plate");
            self.part_list(ui);
        }
    }

    fn prepare_step(&mut self, ui: &mut Ui, ctx: &Context) {
        heading(ui, "Parts");
        self.part_list(ui);
        let Some(id) = self.selected else {
            ui.weak("Select a part to change it.");
            return;
        };
        ui.horizontal(|ui| {
            if ui.button("Duplicate").on_hover_text("Ctrl+D").clicked() {
                self.selected = self.edit(|p| p.duplicate(id)).or(self.selected);
            }
            if ui.button("Remove").on_hover_text("Delete").clicked() {
                self.edit(|p| p.remove(id));
            }
            if ui
                .button("Arrange all")
                .on_hover_text("Lay out all parts, on several plates if needed")
                .clicked()
            {
                let printer = self.printer.clone();
                let gap = self.arrange_gap;
                self.edit(|p| p.arrange(&printer, gap));
            }
        });
        ui.collapsing("Advanced arranging", |ui| {
            Grid::new("arrange").num_columns(2).show(ui, |ui| {
                help_number(
                    ui,
                    "Gap",
                    "Space left between parts by Arrange",
                    &mut self.arrange_gap,
                    0.0,
                    100.0,
                    " mm",
                );
            });
            if ui.button("Reset to defaults").clicked() {
                self.arrange_gap = Settings::default().arrange_gap_mm;
            }
        });
        let Some(item) = self.item() else { return };
        let (broken, supported) = (item.defects != (0, 0), item.supports.is_some());
        if broken {
            ui.colored_label(WARN, "The surface has gaps or loose edges.");
            ui.collapsing("Advanced repair", |ui| self.repair_params(ui));
            if ui.button("Repair").clicked() {
                let opts = self.repair;
                self.spawn_edit(
                    ctx,
                    "Repairing",
                    move |p, _| p.repair(id, &opts),
                    |app, r| {
                        app.notice = Some(Notice::Info(format!(
                            "Repaired: {} points merged, {} faces removed, {} flipped, {} holes \
                             filled.",
                            r.welded, r.dropped, r.flipped, r.holes_filled
                        )));
                    },
                );
            }
        }

        heading(ui, "Place");
        if supported && self.tool != Tool::Move {
            ui.weak("Turning or resizing removes this part's supports.");
        }
        match self.tool {
            Tool::Move | Tool::LayFlat => self.move_fields(ui, id),
            Tool::Rotate => self.rotate_fields(ui, ctx, id),
            Tool::Scale => self.scale_fields(ui, id),
            Tool::Drain => {}
        }

        ui.add_space(4.0);
        let holes =
            egui::CollapsingHeader::new("Hollow and drain holes").open(self.hole.map(|_| true));
        holes.show(ui, |ui| {
            Grid::new("hollow").num_columns(2).show(ui, |ui| {
                number(ui, "Wall", &mut self.hollow.wall, 0.4, 20.0, " mm");
            });
            ui.collapsing("Advanced hollowing", |ui| self.hollow_params(ui));
            if let Err(e) = self.hollow.validate() {
                ui.colored_label(BAD, e);
            }
            if ui.button("Hollow part").clicked() {
                // Holes mark the surface, so they are a step of their own.
                let opts = HollowOptions {
                    drain_holes: 0,
                    ..self.hollow
                };
                self.spawn_edit(
                    ctx,
                    "Hollowing",
                    move |p, job| p.hollow(id, &opts, job),
                    |app, (cavities, _)| {
                        app.notice = Some(Notice::Info(format!(
                            "Hollowed. Cavities: {cavities}. Each needs a drain hole, or liquid \
                             resin stays trapped inside."
                        )));
                    },
                );
            }
            ui.separator();
            Grid::new("drain").num_columns(2).show(ui, |ui| {
                number(
                    ui,
                    "Hole width",
                    &mut self.hollow.drain_diameter,
                    1.0,
                    20.0,
                    " mm",
                );
                let l = ui.label("Holes per cavity");
                ui.add(DragValue::new(&mut self.hollow.drain_holes).range(1..=6))
                    .labelled_by(l.id);
                ui.end_row();
            });
            ui.horizontal_wrapped(|ui| {
                let auto = ui.button("Auto generate drain holes").on_hover_text(
                    "Drains every cavity that is still closed. Each hole can be moved or deleted. \
                     Removes this part's supports.",
                );
                if auto.clicked() {
                    let opts = self.hollow;
                    self.spawn_edit(
                        ctx,
                        "Adding drain holes",
                        move |p, _| p.add_drain_holes(id, &opts),
                        |app, n| {
                            app.notice = Some(Notice::Info(format!("Drain holes added: {n}.")));
                        },
                    );
                }
                let placing = self.tool == Tool::Drain;
                let button = Button::selectable(placing, "Place a hole").frame_when_inactive(true);
                if ui.add(button).clicked() {
                    self.tool = if placing { Tool::Move } else { Tool::Drain };
                }
            });
            self.hole_panel(ui, id);
        });
        let outside = self.info_of(id).is_some_and(|i| {
            let (s, v) = (i.bounds.size(), self.printer.volume_mm);
            s.x > v[0] || s.y > v[1] || s.z > v[2]
        });
        egui::CollapsingHeader::new("Split into pieces")
            .open((outside && self.plan.is_none()).then_some(true))
            .show(ui, |ui| self.split_fields(ui, ctx, id, outside));
    }

    fn move_fields(&mut self, ui: &mut Ui, id: u32) {
        let Some(info) = self.info_of(id) else { return };
        let c = info.bounds.center();
        let mut to = [c.x, c.y];
        let mut done = false;
        ui.horizontal(|ui| {
            for (v, name) in to.iter_mut().zip(["X ", "Y "]) {
                let set = settled(ui, *v, |d| d.prefix(name).suffix(" mm").max_decimals(2));
                if let Some(new) = set.inner {
                    (*v, done) = (new, true);
                }
            }
            if ui.button("Centre").clicked() {
                (to, done) = ([0.0; 2], true);
            }
        });
        if done {
            self.edit(|p| p.move_by(id, to[0] - c.x, to[1] - c.y));
        }
    }

    fn rotate_fields(&mut self, ui: &mut Ui, ctx: &Context, id: u32) {
        let mut turn = None;
        ui.horizontal(|ui| {
            ui.label("Turn by");
            for (v, name) in self.rotate_by.iter_mut().zip(["X ", "Y ", "Z "]) {
                ui.add(
                    DragValue::new(v)
                        .prefix(name)
                        .suffix("°")
                        .range(-360.0..=360.0),
                );
            }
            if ui.button("Apply").clicked() {
                turn = Some(std::mem::take(&mut self.rotate_by));
            }
        });
        ui.horizontal(|ui| {
            ui.label("Quarter turn");
            for (i, name) in ["X", "Y", "Z"].into_iter().enumerate() {
                if ui.button(name).clicked() {
                    let mut r = [0.0; 3];
                    r[i] = 90.0;
                    turn = Some(r);
                }
            }
        });
        if let Some(r) = turn {
            let [x, y, z] = r.map(f32::to_radians);
            self.edit(|p| p.rotate(id, Quat::from_euler(EulerRot::XYZEx, x, y, z)));
        }
        ui.collapsing("Advanced orientation", |ui| {
            let before = self.orient;
            let w = &mut self.orient;
            Grid::new("orient").num_columns(2).show(ui, |ui| {
                for (label, help, v) in [
                    (
                        "Less support",
                        "Weight of the overhanging area",
                        &mut w.support_area,
                    ),
                    (
                        "Less peel",
                        "Weight of the largest cross-section",
                        &mut w.peak_area,
                    ),
                    ("Lower height", "Weight of the print height", &mut w.height),
                    (
                        "Less suction",
                        "Weight of the trapped area",
                        &mut w.suction_area,
                    ),
                ] {
                    help_number(ui, label, help, v, 0.0, 1.0, "");
                }
            });
            if ui.button("Reset to defaults").clicked() {
                *w = OrientWeights::default();
            }
            if let Err(e) = w.validate() {
                ui.colored_label(BAD, e);
            }
            if *w != before {
                self.orientations = None;
            }
        });
        if ui
            .button("Find a good orientation")
            .on_hover_text("Less support area and smaller layers")
            .clicked()
        {
            let (project, weights) = (self.project.clone(), self.orient);
            self.spawn(ctx, "Comparing orientations", move |_| {
                let all = project.orientations(id, &weights)?;
                Ok(Box::new(move |app: &mut App| {
                    app.orientations = Some((id, all));
                }))
            });
        }
        let mut apply = None;
        if let Some((part, all)) = &self.orientations
            && *part == id
        {
            for (n, o) in all.iter().enumerate() {
                let text = format!(
                    "{}. support {:.0} mm², layer {:.0} mm², height {:.0} mm",
                    n + 1,
                    o.support_area,
                    o.peak_area,
                    o.height
                );
                if ui.button(text).clicked() {
                    apply = Some(o.rotation);
                }
            }
        }
        if let Some(r) = apply {
            self.edit(|p| p.rotate(id, r));
        }
    }

    fn scale_fields(&mut self, ui: &mut Ui, id: u32) {
        let mut apply = false;
        ui.horizontal(|ui| {
            let linked = self.scale_linked;
            for (i, name) in ["X ", "Y ", "Z "].into_iter().enumerate() {
                let r = ui.add(
                    DragValue::new(&mut self.scale_percent[i])
                        .prefix(name)
                        .suffix(" %")
                        .range(1.0..=10000.0)
                        .max_decimals(1),
                );
                if r.changed() && linked {
                    self.scale_percent = [self.scale_percent[i]; 3];
                }
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.scale_linked, "Keep proportions");
            apply = ui.button("Apply").clicked();
        });
        if apply {
            let s = Vec3::from(std::mem::replace(&mut self.scale_percent, [100.0; 3])) / 100.0;
            self.edit(|p| p.transform(id, Transform::scale_nonuniform(s)));
        }
        ui.horizontal(|ui| {
            ui.label("Mirror");
            for (name, axis) in [("X", Vec3::X), ("Y", Vec3::Y), ("Z", Vec3::Z)] {
                if ui.button(name).clicked() {
                    self.edit(|p| p.transform(id, Transform::mirror(axis)));
                }
            }
        });
    }

    fn hollow_params(&mut self, ui: &mut Ui) {
        let h = &mut self.hollow;
        Grid::new("hollow-advanced").num_columns(2).show(ui, |ui| {
            optional(
                ui,
                "Precision (voxel)",
                "Cell size of the cavity surface; smaller is finer and slower",
                &mut h.voxel,
                (h.wall / 4.0).min(0.5),
                0.05,
                10.0,
            );
            optional(
                ui,
                "Hole depth",
                "Length of each drain hole; automatic breaks through the wall",
                &mut h.drain_depth_mm,
                h.wall + 2.0,
                0.5,
                200.0,
            );
            help_number(
                ui,
                "Smallest cavity",
                "Hollows with less volume than this stay solid",
                &mut h.min_cavity_mm3,
                0.0,
                10000.0,
                " mm³",
            );
            let l = ui.label("Infill");
            ui.checkbox(&mut h.infill.enabled, "Struts in the cavity")
                .on_hover_text("A lattice along all three axes that stiffens the shell")
                .labelled_by(l.id);
            ui.end_row();
            if h.infill.enabled {
                help_number(
                    ui,
                    "Infill spacing",
                    "Distance between struts",
                    &mut h.infill.spacing_mm,
                    1.0,
                    50.0,
                    " mm",
                );
                help_number(
                    ui,
                    "Strut width",
                    "Thickness of each strut; below the spacing",
                    &mut h.infill.strut_diameter_mm,
                    0.2,
                    10.0,
                    " mm",
                );
            }
        });
        if ui.button("Reset to defaults").clicked() {
            *h = HollowOptions::default();
        }
    }

    fn repair_params(&mut self, ui: &mut Ui) {
        let r = &mut self.repair;
        Grid::new("repair").num_columns(2).show(ui, |ui| {
            let l = ui.label("Merge distance");
            ui.add(
                DragValue::new(&mut r.weld)
                    .range(0.000_001..=1.0)
                    .speed(0.0005)
                    .max_decimals(6)
                    .suffix(" mm"),
            )
            .on_hover_text("Points closer than this become one")
            .labelled_by(l.id);
            ui.end_row();
            let l = ui.label("Largest hole");
            ui.add(
                DragValue::new(&mut r.max_hole_edges)
                    .range(3..=1000)
                    .suffix(" edges"),
            )
            .on_hover_text("Holes with a longer outline are left open")
            .labelled_by(l.id);
            ui.end_row();
        });
        if ui.button("Reset to defaults").clicked() {
            *r = RepairOptions::default();
        }
    }

    fn split_params(&mut self, ui: &mut Ui) {
        let s = &mut self.split;
        let before = s.clone();
        Grid::new("split").num_columns(2).show(ui, |ui| {
            help_number(
                ui,
                "Margin",
                "Room kept free on every side of the build volume",
                &mut s.margin_mm,
                0.0,
                50.0,
                " mm",
            );
            help_number(
                ui,
                "Thinnest section",
                "No cut may leave a region thinner than this",
                &mut s.min_section_mm,
                0.5,
                50.0,
                " mm",
            );
            let l = ui.label("Most pieces");
            ui.add(DragValue::new(&mut s.max_parts).range(1..=256))
                .on_hover_text("Planning gives up beyond this many")
                .labelled_by(l.id);
            ui.end_row();
            if let Some(p) = &mut s.pegs {
                for (label, help, v, lo) in [
                    ("Peg width", "Diameter of each peg", &mut p.diameter, 0.5),
                    (
                        "Peg length",
                        "Length beyond the cut face",
                        &mut p.length,
                        0.5,
                    ),
                    (
                        "Peg clearance",
                        "Gap per side between peg and socket",
                        &mut p.clearance,
                        0.0,
                    ),
                ] {
                    let l = ui.label(label);
                    ui.add(
                        DragValue::new(v)
                            .range(lo..=if lo == 0.0 { 2.0 } else { 50.0 })
                            .speed(0.02)
                            .suffix(" mm"),
                    )
                    .on_hover_text(help)
                    .labelled_by(l.id);
                    ui.end_row();
                }
            }
        });
        if ui.button("Reset to defaults").clicked() {
            let pegs = s.pegs.map(|_| PegOptions::default());
            *s = SplitSettings {
                pegs,
                ..SplitSettings::default()
            };
        }
        // A planned cut no longer matches changed settings.
        if *s != before {
            self.plan = None;
        }
    }

    fn split_fields(&mut self, ui: &mut Ui, ctx: &Context, id: u32, outside: bool) {
        if outside {
            ui.colored_label(WARN, "This part is larger than the build volume.");
        } else {
            ui.weak("The part fits, so no cuts are needed.");
        }
        let mut pegs = self.split.pegs.is_some();
        if ui.checkbox(&mut pegs, "Add alignment pegs").changed() {
            self.split.pegs = pegs.then(PegOptions::default);
            self.plan = None;
        }
        ui.collapsing("Advanced splitting", |ui| self.split_params(ui));
        if ui
            .add_enabled(outside, Button::new("Preview cuts"))
            .clicked()
        {
            if let Err(e) = self.split.validate() {
                self.notice = Some(Notice::Error(e));
                return;
            }
            let opts = self.split.to_options(self.printer.volume_mm);
            let project = self.project.clone();
            self.spawn(ctx, "Planning cuts", move |_| {
                let plan = project.plan_split(id, &opts)?;
                let pieces = plan.parts.iter().cloned().map(Arc::new).collect();
                Ok(Box::new(move |app: &mut App| {
                    app.plan = Some((id, plan, pieces));
                }))
            });
        }
        let Some((part, plan, _)) = &self.plan else {
            return;
        };
        if *part != id {
            return;
        }
        ui.label(format!(
            "{} cuts, {} pieces, {} pegs",
            plan.cuts.len(),
            plan.parts.len(),
            plan.connectors.len()
        ));
        let mut apply = false;
        let mut discard = false;
        ui.horizontal(|ui| {
            apply = ui.button("Split and arrange").clicked();
            discard = ui.button("Discard").clicked();
        });
        if apply && let Some((id, plan, _)) = self.plan.take() {
            let (printer, gap) = (self.printer.clone(), self.arrange_gap);
            self.spawn_edit(
                ctx,
                "Splitting",
                move |p, _| {
                    p.apply_split(id, &plan)?;
                    p.arrange(&printer, gap)
                },
                |app, plates| {
                    app.show_plate(0);
                    app.notice = Some(Notice::Info(format!(
                        "The pieces are on {plates} plates. Slice and export each one."
                    )));
                },
            );
        } else if discard {
            self.plan = None;
        }
    }

    fn support_step(&mut self, ui: &mut Ui, ctx: &Context) {
        heading(ui, "Supports");
        let old = self.preset;
        ui.horizontal(|ui| {
            for (preset, name) in [
                (Preset::Light, "Light"),
                (Preset::Medium, "Medium"),
                (Preset::Heavy, "Heavy"),
            ] {
                let button = Button::selectable(self.preset == preset, name)
                    .frame_when_inactive(true)
                    .min_size(egui::vec2(82.0, 28.0));
                if ui.add(button).clicked() {
                    self.preset = preset;
                }
            }
        });
        if self.preset != old {
            let mode = self.params.mode;
            self.params = SupportParams::preset(self.preset).with_film(self.printer.film);
            self.params.mode = mode;
        }
        ui.horizontal(|ui| {
            for (mode, name, what) in [
                (
                    Mode::Auto,
                    "Auto",
                    "Lattice where there is room, tree elsewhere",
                ),
                (
                    Mode::Lattice,
                    "Lattice",
                    "Stiff scaffold of crossed diamonds",
                ),
                (Mode::Tree, "Tree", "Bars that merge on the way down"),
                (Mode::Bar, "Bars", "One braced bar per contact"),
            ] {
                let button = Button::selectable(self.params.mode == mode, name)
                    .frame_when_inactive(true)
                    .min_size(egui::vec2(58.0, 28.0));
                if ui.add(button).on_hover_text(what).clicked() {
                    self.params.mode = mode;
                }
            }
        });
        let mut fitted = self.params.clone();
        fitted.fit_lift();
        if fitted.z_lift_mm > self.params.z_lift_mm {
            ui.weak(format!(
                "Lattice raises the part to {:.0} mm so one cell fits below.",
                fitted.z_lift_mm
            ));
        }
        ui.collapsing("Advanced", |ui| self.support_params(ui));

        let has = self.item().is_some_and(|i| i.supports.is_some());
        let several = self.project.on_plate(self.plate).count() > 1;
        if self.draft.is_some() {
            ui.colored_label(WARN, "Support edits are not applied yet.");
        }
        if several && self.draft.is_none() && ui.button("Generate for all parts").clicked() {
            self.generate_supports(ctx, true);
        }
        if several {
            heading(ui, "Part");
            self.part_list(ui);
        }
        if has {
            if !self.anchors.is_empty() {
                self.anchor_fields(ui);
            }
            if self.draft.is_none()
                && let Some(s) = self.item().and_then(|i| i.supports.clone())
            {
                heading(ui, "Result");
                ui.label(format!(
                    "{} contact points, {}, {:.2} ml",
                    s.report.anchor_count,
                    if s.lattice { "lattice" } else { "bars" },
                    s.report.support_volume_mm3 / 1000.0
                ));
                ui.horizontal(|ui| {
                    for (color, name) in [
                        ([242, 158, 56], "island"),
                        ([92, 204, 133], "overhang"),
                        ([102, 158, 250], "by hand"),
                        ([240, 77, 66], "failed"),
                    ] {
                        let [r, g, b] = color;
                        let (at, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                        ui.painter()
                            .circle_filled(at.center(), 4.0, Color32::from_rgb(r, g, b));
                        ui.weak(name);
                    }
                });
                if ui.button("Remove supports").clicked()
                    && let Some(id) = self.selected
                {
                    self.edit(|p| p.clear_supports(id));
                }
            }
        } else {
            ui.weak("Orange areas overhang and may need support.");
        }
    }

    fn anchor_fields(&mut self, ui: &mut Ui) {
        heading(ui, "Selected contacts");
        let ids = self.anchors.clone();
        let Some(set) = self.anchor_set() else { return };
        let picked = || set.anchors.iter().filter(|a| ids.contains(&a.id));
        let Some(first) = picked().next() else { return };
        let mut tip = first.tip_diameter.unwrap_or(set.params.tip_diameter_mm);
        let mut locked = picked().all(|a| a.locked);
        let max = set.params.tip_base_diameter_mm - 0.05;
        ui.label(format!("{} selected", ids.len()));
        let (mut new_tip, mut lock) = (false, false);
        Grid::new("anchor").num_columns(2).show(ui, |ui| {
            let l = ui.label("Contact width");
            let r = settled(ui, tip, |d| d.range(0.1..=max).speed(0.01).suffix(" mm"));
            r.response.labelled_by(l.id);
            if let Some(v) = r.inner {
                (tip, new_tip) = (v, true);
            }
            ui.end_row();
            lock = ui
                .checkbox(&mut locked, "Keep when generating again")
                .changed();
            ui.end_row();
        });
        if new_tip {
            self.edit_anchors(|s| {
                for &id in &ids {
                    s.set_tip(id, Some(tip));
                }
            });
        }
        if lock {
            self.edit_anchors(|s| {
                for &id in &ids {
                    s.set_locked(id, locked);
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button("Delete").on_hover_text("Delete").clicked() {
                self.delete_anchors();
            }
            if ui
                .button("No supports here")
                .on_hover_text("Delete these and keep the area free of automatic supports")
                .clicked()
            {
                self.block_selected_anchors();
            }
        });
    }

    fn support_params(&mut self, ui: &mut Ui) {
        let p = &mut self.params;
        let d = SupportParams::preset(self.preset).with_film(self.printer.film);
        // Lattice settings do nothing for trees and bars, so hide them there.
        let lattice = matches!(p.mode, Mode::Auto | Mode::Lattice);

        let n = usize::from(p.critical_angle_deg != d.critical_angle_deg)
            + usize::from(p.anchor_distance_mm != d.anchor_distance_mm)
            + usize::from(p.border_anchor_distance_mm != d.border_anchor_distance_mm)
            + usize::from(p.lowest_anchor_distance_mm != d.lowest_anchor_distance_mm)
            + usize::from(p.reinforce_height_mm != d.reinforce_height_mm)
            + usize::from(p.z_lift_mm != d.z_lift_mm);
        egui::CollapsingHeader::new(group_heading("Placement", n))
            .id_salt("Placement")
            .default_open(true)
            .show(ui, |ui| {
                Grid::new("support-placement")
                    .num_columns(2)
                    .show(ui, |ui| {
                        marked_number(
                            ui,
                            "Overhang angle",
                            "Faces flatter than this get supports",
                            &mut p.critical_angle_deg,
                            5.0,
                            85.0,
                            "°",
                            d.critical_angle_deg,
                        );
                        marked_number(
                            ui,
                            "Contact spacing",
                            "Distance between contacts on overhangs",
                            &mut p.anchor_distance_mm,
                            0.5,
                            10.0,
                            " mm",
                            d.anchor_distance_mm,
                        );
                        marked_number(
                            ui,
                            "Edge spacing",
                            "Distance between contacts along edges",
                            &mut p.border_anchor_distance_mm,
                            0.5,
                            10.0,
                            " mm",
                            d.border_anchor_distance_mm,
                        );
                        marked_number(
                            ui,
                            "Lowest spacing",
                            "Distance between contacts where the print starts",
                            &mut p.lowest_anchor_distance_mm,
                            0.3,
                            10.0,
                            " mm",
                            d.lowest_anchor_distance_mm,
                        );
                        marked_number(
                            ui,
                            "Lowest zone",
                            "Height treated as where the print starts",
                            &mut p.reinforce_height_mm,
                            0.0,
                            20.0,
                            " mm",
                            d.reinforce_height_mm,
                        );
                        marked_number(
                            ui,
                            "Lift",
                            "Gap between the plate and the part",
                            &mut p.z_lift_mm,
                            0.0,
                            50.0,
                            " mm",
                            d.z_lift_mm,
                        );
                    });
            });

        let n = usize::from(p.tip_diameter_mm != d.tip_diameter_mm)
            + usize::from(p.tip_depth_mm != d.tip_depth_mm)
            + usize::from(p.ball_diameter_mm != d.ball_diameter_mm)
            + usize::from(p.tip_length_mm != d.tip_length_mm)
            + usize::from(p.tip_base_diameter_mm != d.tip_base_diameter_mm)
            + usize::from(p.head_max_tilt_deg != d.head_max_tilt_deg);
        egui::CollapsingHeader::new(group_heading("Contact tip", n))
            .id_salt("Contact tip")
            .show(ui, |ui| {
                Grid::new("support-tip").num_columns(2).show(ui, |ui| {
                    marked_number(
                        ui,
                        "Contact width",
                        "Tip diameter at the part",
                        &mut p.tip_diameter_mm,
                        0.1,
                        2.0,
                        " mm",
                        d.tip_diameter_mm,
                    );
                    marked_number(
                        ui,
                        "Contact depth",
                        "How far the tip sinks into the part",
                        &mut p.tip_depth_mm,
                        0.0,
                        1.0,
                        " mm",
                        d.tip_depth_mm,
                    );
                    marked_number(
                        ui,
                        "Contact ball",
                        "Ball at the contact; 0 = none",
                        &mut p.ball_diameter_mm,
                        0.0,
                        3.0,
                        " mm",
                        d.ball_diameter_mm,
                    );
                    marked_number(
                        ui,
                        "Tip length",
                        "Length of the tapered tip",
                        &mut p.tip_length_mm,
                        0.5,
                        10.0,
                        " mm",
                        d.tip_length_mm,
                    );
                    marked_number(
                        ui,
                        "Tip base width",
                        "Tip diameter where it meets the bar",
                        &mut p.tip_base_diameter_mm,
                        0.2,
                        5.0,
                        " mm",
                        d.tip_base_diameter_mm,
                    );
                    marked_number(
                        ui,
                        "Head tilt",
                        "How far a contact may lean from straight down",
                        &mut p.head_max_tilt_deg,
                        0.0,
                        90.0,
                        "°",
                        d.head_max_tilt_deg,
                    );
                });
            });

        let n = usize::from(p.strut_diameter_mm != d.strut_diameter_mm)
            + usize::from(p.strut_sides != d.strut_sides)
            + usize::from(p.cross != d.cross)
            + usize::from(p.merge_distance_mm != d.merge_distance_mm)
            + usize::from(p.clearance_mm != d.clearance_mm)
            + usize::from(p.allow_part_landing != d.allow_part_landing);
        egui::CollapsingHeader::new(group_heading("Bars", n))
            .id_salt("Bars")
            .show(ui, |ui| {
                Grid::new("support-bars").num_columns(2).show(ui, |ui| {
                    marked_number(
                        ui,
                        "Bar width",
                        "Pillar diameter",
                        &mut p.strut_diameter_mm,
                        0.3,
                        6.0,
                        " mm",
                        d.strut_diameter_mm,
                    );
                    marked_count(
                        ui,
                        "Bar sides",
                        "Facets around each bar",
                        &mut p.strut_sides,
                        3,
                        64,
                        d.strut_sides,
                    );
                    let changed = p.cross != d.cross;
                    let l = ui
                        .label(RichText::new("Bar bracing").color(mark_color(ui, changed)))
                        .on_hover_text("How nearby contacts are braced together");
                    ui.horizontal(|ui| {
                        ComboBox::from_id_salt("cross")
                            .selected_text(match p.cross {
                                Cross::Mst => "Shortest links",
                                Cross::Min2 => "Two nearest",
                                Cross::Border => "Outer ring",
                                Cross::Off => "None",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut p.cross, Cross::Mst, "Shortest links");
                                ui.selectable_value(&mut p.cross, Cross::Min2, "Two nearest");
                                ui.selectable_value(&mut p.cross, Cross::Border, "Outer ring");
                                ui.selectable_value(&mut p.cross, Cross::Off, "None");
                            })
                            .response
                            .labelled_by(l.id);
                        if changed
                            && ui
                                .small_button("Reset")
                                .on_hover_text("Back to the preset bracing")
                                .clicked()
                        {
                            p.cross = d.cross;
                        }
                    });
                    ui.end_row();
                    marked_number(
                        ui,
                        "Merge distance",
                        "Bars this close (horizontally) may join or be braced",
                        &mut p.merge_distance_mm,
                        1.0,
                        100.0,
                        " mm",
                        d.merge_distance_mm,
                    );
                    marked_number(
                        ui,
                        "Clearance",
                        "Room kept between bars and the part",
                        &mut p.clearance_mm,
                        0.1,
                        5.0,
                        " mm",
                        d.clearance_mm,
                    );
                    let changed = p.allow_part_landing != d.allow_part_landing;
                    let l = ui
                        .label(RichText::new("Supports on the part").color(mark_color(ui, changed)))
                        .on_hover_text("Let supports stand on the part when needed");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut p.allow_part_landing, "")
                            .on_hover_text("Let supports stand on the part when needed")
                            .labelled_by(l.id);
                        if changed
                            && ui
                                .small_button("Reset")
                                .on_hover_text("Back to the preset")
                                .clicked()
                        {
                            p.allow_part_landing = d.allow_part_landing;
                        }
                    });
                    ui.end_row();
                });
            });

        if lattice {
            let n = usize::from(p.diamond_width_mm != d.diamond_width_mm)
                + usize::from(p.diamond_angle_deg != d.diamond_angle_deg)
                + usize::from(p.branch_max_mm != d.branch_max_mm)
                + usize::from(p.height_width_ratio != d.height_width_ratio)
                + usize::from(p.max_extend != d.max_extend)
                + usize::from(p.lattice_rotate_deg != d.lattice_rotate_deg)
                + usize::from(p.lattice_taper != d.lattice_taper)
                + usize::from(p.branch_min_mm != d.branch_min_mm);
            egui::CollapsingHeader::new(group_heading("Lattice", n))
                .id_salt("Lattice")
                .show(ui, |ui| {
                    Grid::new("support-lattice").num_columns(2).show(ui, |ui| {
                        marked_number(
                            ui,
                            "Lattice cell",
                            "Width of one lattice diamond",
                            &mut p.diamond_width_mm,
                            4.0,
                            40.0,
                            " mm",
                            d.diamond_width_mm,
                        );
                        marked_number(
                            ui,
                            "Lattice angle",
                            "Slope of the lattice diagonals",
                            &mut p.diamond_angle_deg,
                            30.0,
                            80.0,
                            "°",
                            d.diamond_angle_deg,
                        );
                        marked_number(
                            ui,
                            "Lattice rotation",
                            "Turns the diamond grid around the Z axis",
                            &mut p.lattice_rotate_deg,
                            0.0,
                            90.0,
                            "°",
                            d.lattice_rotate_deg,
                        );
                        marked_number(
                            ui,
                            "Lattice reach",
                            "Longest branch from a lattice node to a contact",
                            &mut p.branch_max_mm,
                            1.0,
                            100.0,
                            " mm",
                            d.branch_max_mm,
                        );
                        marked_number(
                            ui,
                            "Shortest branch",
                            "Tip branches shorter than this are avoided when a longer node fits",
                            &mut p.branch_min_mm,
                            0.0,
                            20.0,
                            " mm",
                            d.branch_min_mm,
                        );
                        marked_number(
                            ui,
                            "Lattice taper",
                            "Extra thickness at the foot: 0 = uniform, 1 = the bottom is twice the top",
                            &mut p.lattice_taper,
                            0.0,
                            1.5,
                            "",
                            d.lattice_taper,
                        );
                        marked_count(
                            ui,
                            "Lattice widening",
                            "Cells of height per extra ring at the foot",
                            &mut p.height_width_ratio,
                            1,
                            100,
                            d.height_width_ratio,
                        );
                        marked_count(
                            ui,
                            "Widening rings",
                            "Most extra rings; only tall lattices grow them",
                            &mut p.max_extend,
                            0,
                            20,
                            d.max_extend,
                        );
                    });
                });
        }

        let n = usize::from(p.foot_radius_mm != d.foot_radius_mm)
            + usize::from(p.foot_height_mm != d.foot_height_mm)
            + usize::from(p.base_height_mm != d.base_height_mm)
            + usize::from(p.base_offset_mm != d.base_offset_mm)
            + usize::from(p.base_slot_angle_deg != d.base_slot_angle_deg);
        egui::CollapsingHeader::new(group_heading("Foot and raft", n))
            .id_salt("Foot and raft")
            .show(ui, |ui| {
                Grid::new("support-foot").num_columns(2).show(ui, |ui| {
                    marked_number(
                        ui,
                        "Foot radius",
                        "Base size of each pillar",
                        &mut p.foot_radius_mm,
                        0.2,
                        10.0,
                        " mm",
                        d.foot_radius_mm,
                    );
                    marked_number(
                        ui,
                        "Foot height",
                        "Height of the cone where each bar meets the raft",
                        &mut p.foot_height_mm,
                        0.0,
                        20.0,
                        " mm",
                        d.foot_height_mm,
                    );
                    marked_number(
                        ui,
                        "Raft height",
                        "Thickness of the base plate under the supports; 0 = no raft",
                        &mut p.base_height_mm,
                        0.0,
                        5.0,
                        " mm",
                        d.base_height_mm,
                    );
                    marked_number(
                        ui,
                        "Raft margin",
                        "How far the raft reaches past the feet",
                        &mut p.base_offset_mm,
                        0.0,
                        20.0,
                        " mm",
                        d.base_offset_mm,
                    );
                    marked_number(
                        ui,
                        "Raft edge angle",
                        "Slope of the raft rim; lower makes prying it off easier",
                        &mut p.base_slot_angle_deg,
                        5.0,
                        90.0,
                        "°",
                        d.base_slot_angle_deg,
                    );
                });
            });

        let n = usize::from(p.sigma_film_kpa != d.sigma_film_kpa)
            + usize::from(p.tau_tip_mpa != d.tau_tip_mpa)
            + usize::from(p.safety_factor != d.safety_factor)
            + usize::from(p.cell_mm != d.cell_mm);
        egui::CollapsingHeader::new(group_heading("Strength and detection", n))
            .id_salt("Strength and detection")
            .show(ui, |ui| {
                Grid::new("support-strength").num_columns(2).show(ui, |ui| {
                    marked_number(
                        ui,
                        "Film peel stress",
                        "Higher adds more contacts under large areas",
                        &mut p.sigma_film_kpa,
                        0.0,
                        1000.0,
                        " kPa",
                        d.sigma_film_kpa,
                    );
                    marked_number(
                        ui,
                        "Tip strength",
                        "Stress one contact holds; lower adds more contacts",
                        &mut p.tau_tip_mpa,
                        0.1,
                        100.0,
                        " MPa",
                        d.tau_tip_mpa,
                    );
                    marked_number(
                        ui,
                        "Safety factor",
                        "Multiplies the expected peel force",
                        &mut p.safety_factor,
                        0.1,
                        10.0,
                        "",
                        d.safety_factor,
                    );
                    marked_number(
                        ui,
                        "Detection cell",
                        "Pixel size used to find floating regions; smaller is slower",
                        &mut p.cell_mm,
                        0.02,
                        1.0,
                        " mm",
                        d.cell_mm,
                    );
                });
            });

        if ui.button("Reset to defaults").clicked() {
            *p = SupportParams::preset(self.preset).with_film(self.printer.film);
        }
        if let Err(e) = p.validate() {
            ui.colored_label(BAD, e);
        }
    }

    fn slice_step(&mut self, ui: &mut Ui, _ctx: &Context) {
        heading(ui, "Slice");
        let mut stale = false;
        ui.collapsing("Advanced", |ui| {
            ui.horizontal(|ui| {
                ui.label("Edge smoothing");
                for n in [1, 2, 4, 8] {
                    let name = if n == 1 {
                        "off".into()
                    } else {
                        format!("{n}x")
                    };
                    stale |= ui
                        .selectable_value(&mut self.options.antialias, n, name)
                        .changed();
                }
            });
            stale |= crate::profiles::resin_form(ui, &mut self.resin);
            for p in self.resin.problems() {
                ui.colored_label(BAD, p);
            }
            if ui
                .button("Save as profile")
                .on_hover_text("Keeps these values for other projects")
                .clicked()
            {
                self.edit_resin();
            }
        });
        if stale {
            self.clear_slices();
        }
        self.slice_result(ui);
    }

    fn slice_result(&mut self, ui: &mut Ui) {
        let Some(s) = &self.sliced else { return };
        heading(ui, "Result");
        Grid::new("result").num_columns(2).show(ui, |ui| {
            for (name, value) in [
                ("Layers", s.len().to_string()),
                ("Resin", format!("{:.1} ml", s.volume_ml)),
                ("Print time", format!("about {}", duration(s.seconds))),
                (
                    "Sliced in",
                    format!("{:.1} s", s.stats.duration.as_secs_f32()),
                ),
            ] {
                ui.label(name);
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
    }

    fn export_step(&mut self, ui: &mut Ui, ctx: &Context) {
        heading(ui, "Save the print file");
        ui.label("File");
        let edited = ui
            .add(TextEdit::singleline(&mut self.export_path).desired_width(f32::INFINITY))
            .changed();
        if edited {
            self.overwrite = false;
        }
        let exts: Vec<_> = self
            .printer
            .formats
            .iter()
            .map(|f| format!(".{}", f.extension()))
            .collect();
        ui.weak(format!("This printer reads {}", exts.join(" or ")));
        if ui.button("Browse").clicked() {
            self.save_dialog(ctx);
        }
        let path = PathBuf::from(self.export_path.trim());
        let stl = path.with_extension("stl");
        // Always there, so the Save button below never moves under the pointer.
        let exists = path.is_file() || stl.is_file();
        let replace = egui::Checkbox::new(&mut self.overwrite, "Replace the existing file");
        ui.add_enabled(exists, replace);
        if ui
            .button("Save plate as STL")
            .on_hover_text("Parts and supports as one mesh")
            .clicked()
        {
            self.export(ctx, true);
        }
        if ui
            .button("Export all beds")
            .on_hover_text("Every bed with parts, as its own STL file beside this one")
            .clicked()
        {
            self.export_all_beds(ctx);
        }
        self.slice_result(ui);
        ui.add_space(6.0);
        ui.colored_label(
            WARN,
            "No printer has been tested with these files yet. Watch the first layers of your \
             first print.",
        );
    }

    /// The problems of the current plate, in plain words, each with the places
    /// that show it. Built without drawing, so the footer can count them.
    pub(crate) fn problems(&self) -> Vec<Problem> {
        let mut list: Vec<Problem> = Vec::new();
        for item in self.project.on_plate(self.plate) {
            let Some(info) = self.info_of(item.id) else {
                continue;
            };
            let name = &item.name;
            if self.is_outside(&info.bounds) {
                list.push(Problem {
                    text: format!("{name} is outside the build volume."),
                    kind: None,
                    spots: vec![Go::Part(item.id)],
                });
            }
            if item.mesh.triangle_count() > self.max_triangles {
                list.push(Problem {
                    text: format!("{name} is too detailed to show, but it can be sliced."),
                    kind: None,
                    spots: Vec::new(),
                });
            }
            // A few mm² of overhang (engraving, small chamfers) print fine.
            if self.step >= Step::Slice && item.supports.is_none() && info.overhang > 5.0 {
                list.push(Problem {
                    text: format!("{name} has overhangs but no supports."),
                    kind: None,
                    spots: vec![Go::Part(item.id)],
                });
            }
            let Some(s) = item.supports.as_ref().filter(|_| self.draft.is_none()) else {
                continue;
            };
            let r = &s.report;
            if self.step >= Step::Support {
                let mut add = |kind, n, one, many, spots| {
                    if n > 0 {
                        let what = if n == 1 { one } else { many };
                        list.push(Problem {
                            text: format!("{name}: {n} {what}."),
                            kind: Some((item.id, kind)),
                            spots,
                        });
                    }
                };
                add(
                    ProblemKind::Islands,
                    r.islands.len(),
                    "area starts in mid-air",
                    "areas start in mid-air",
                    r.islands.iter().map(|i| Go::Spot(i.pos)).collect(),
                );
                add(
                    ProblemKind::LowPoints,
                    r.unsupported_minima.len(),
                    "low point has no support",
                    "low points have no support",
                    r.unsupported_minima.iter().copied().map(Go::Spot).collect(),
                );
                add(
                    ProblemKind::NoRoom,
                    r.no_room.len(),
                    "overhang has no room for supports",
                    "overhangs have no room for supports",
                    r.no_room.iter().copied().map(Go::Spot).collect(),
                );
                add(
                    ProblemKind::Unrouted,
                    r.unrouted.len(),
                    "contact could not reach the plate",
                    "contacts could not reach the plate",
                    (r.unrouted.iter())
                        .map(|u| Go::Anchor(item.id, u.id, u.pos))
                        .collect(),
                );
                add(
                    ProblemKind::Collisions,
                    r.collisions.len(),
                    "support touches the part",
                    "supports touch the part",
                    r.collisions.iter().map(|c| Go::Spot(c.a)).collect(),
                );
                if !r.weak_layers.is_empty() {
                    let n = r.weak_layers.len();
                    list.push(Problem {
                        text: format!(
                            "{name}: {n} {}.",
                            if n == 1 {
                                "layer may tear off its supports"
                            } else {
                                "layers may tear off their supports"
                            }
                        ),
                        kind: None,
                        spots: Vec::new(),
                    });
                }
            }
        }
        // Parts on one bed whose boxes overlap would print fused. Boxes
        // overestimate, so the warning says "may".
        // ponytail: bounding boxes overestimate; an outline test would settle
        // false alarms if they annoy.
        if self.step > Step::Import {
            let placed: Vec<(u32, String, Aabb)> = self
                .project
                .on_plate(self.plate)
                .filter_map(|i| {
                    self.info_of(i.id)
                        .map(|info| (i.id, i.name.clone(), info.bounds))
                })
                .collect();
            let overlaps = 0.01;
            let deep = |lo: f32, hi: f32, other_lo: f32, other_hi: f32| {
                hi.min(other_hi) - lo.max(other_lo) > overlaps
            };
            for (i, (id_a, name_a, a)) in placed.iter().enumerate() {
                for (_id_b, name_b, b) in &placed[i + 1..] {
                    if deep(a.min.x, a.max.x, b.min.x, b.max.x)
                        && deep(a.min.y, a.max.y, b.min.y, b.max.y)
                        && deep(a.min.z, a.max.z, b.min.z, b.max.z)
                    {
                        list.push(Problem {
                            text: format!(
                                "{name_a} and {name_b} may overlap. Use Arrange all in Prepare."
                            ),
                            kind: None,
                            spots: vec![Go::Part(*id_a)],
                        });
                    }
                }
            }
        }
        if let Some(s) = &self.sliced
            && self.step >= Step::Slice
            && let Some((_, first)) = s.islands.first()
        {
            let n = s.islands.len();
            list.push(Problem {
                text: format!(
                    "{n} {} in mid-air, first at layer {}.",
                    if n == 1 { "area starts" } else { "areas start" },
                    first.layer + 1
                ),
                kind: None,
                spots: vec![Go::Layer(first.layer as usize)],
            });
        }
        if let Some(s) = &self.sliced
            && self.step >= Step::Slice
        {
            for (_, c) in &s.cups {
                let what = if c.sealed {
                    "A closed hollow traps liquid resin"
                } else {
                    "A hollow open only to the film acts as a suction cup"
                };
                list.push(Problem {
                    text: format!(
                        "{what} ({:.0} mm²). Add a drain hole at its lowest end.",
                        c.area_mm2
                    ),
                    kind: None,
                    spots: vec![Go::Cup(c.layer as usize, c.pos)],
                });
            }
        }
        list
    }

    /// Problems in plain words, each with a button that shows it. Kinds with
    /// several positions step through them, "2 of 5" and all.
    fn warnings(&mut self, ui: &mut Ui, _ctx: &Context) {
        let list = self.problems();
        if list.is_empty() {
            return;
        }
        ui.add_space(8.0);
        self.warnings_rect = Some(heading(ui, "Check these"));
        let mut go = None;
        for problem in list {
            ui.horizontal_wrapped(|ui| {
                let Problem { text, kind, spots } = problem;
                match (kind, spots.len()) {
                    (Some(kind), n) if n > 1 => {
                        // Move only on a click: the camera is free otherwise.
                        let mut step = 0;
                        ui.horizontal(|ui| {
                            if ui
                                .button("Previous")
                                .on_hover_text("The position before this one")
                                .clicked()
                            {
                                step = -1;
                            }
                            // "-" until the first one has been visited.
                            let at = self.problem_pos.get(&kind);
                            let at = at.map_or("-".into(), |i| (i + 1).to_string());
                            ui.label(format!("{at} of {n}"));
                            if ui
                                .button("Next")
                                .on_hover_text("The position after this one")
                                .clicked()
                            {
                                step = 1;
                            }
                        });
                        if step != 0 {
                            go = spots.get(self.cycle_problem(kind, step, n)).cloned();
                        }
                    }
                    _ => {
                        if let Some(spot) = spots.first()
                            && ui.button("Show").clicked()
                        {
                            go = Some(spot.clone());
                        }
                    }
                }
                ui.colored_label(WARN, text);
            });
        }
        match go {
            Some(Go::Part(id)) => {
                if self.draft.is_none() {
                    self.selected = Some(id);
                }
                self.focus_selected();
            }
            Some(Go::Spot(p)) => {
                self.camera.focus(p, 12.0);
                // Problems hang under the part: look up at them.
                self.camera.pitch = -0.25;
            }
            Some(Go::Layer(n)) => self.show_layer_problem(n),
            Some(Go::Cup(n, p)) => self.show_layer_at(n, p),
            Some(Go::Anchor(part, id, p)) => {
                if self.draft.is_none() && self.selected != Some(part) {
                    self.selected = Some(part);
                    self.anchors.clear();
                    self.orientations = None;
                }
                self.camera.focus(p, 12.0);
                self.camera.pitch = -0.25;
                // Select the contact while it still exists.
                let exists = self.selected == Some(part)
                    && self
                        .anchor_set()
                        .is_some_and(|s| s.anchors.iter().any(|a| a.id == id));
                if exists {
                    self.anchors = [id].into();
                }
            }
            None => {}
        }
    }

    fn show_layer_problem(&mut self, n: usize) {
        self.layer = n;
        if let Some(s) = &self.sliced
            && let Some((_, i)) = s.islands.iter().find(|(_, i)| i.layer as usize == n)
        {
            self.show_layer_at(n, i.pos);
        }
    }

    fn show_layer_at(&mut self, n: usize, p: Vec3) {
        self.layer = n;
        self.layer_view = layer::View {
            center: [p.x, p.y],
            scale: 0.04,
        };
        self.camera.focus(p, 20.0);
    }

    pub fn main_area(&mut self, ui: &mut Ui) {
        self.inspect_bar(ui);
        if self.inspected_z().is_some() {
            egui::Panel::right("section")
                .resizable(true)
                .default_size(ui.available_width() * 0.42)
                .min_size(200.0)
                .max_size(ui.available_width() * 0.6)
                .show(ui, |ui| self.section_panel(ui));
        }
        if self.layer_preview() {
            egui::Panel::right("layer")
                .resizable(true)
                .default_size(ui.available_width() * 0.55)
                .min_size(300.0)
                // Leave at least 240 px for the 3D view beside it, and the margins.
                .max_size((ui.available_width() - 260.0).max(300.0))
                .show(ui, |ui| self.layer_panel(ui));
        }
        self.view3d(ui);
        if self.project.items.is_empty() && self.job.is_none() {
            let at = ui.max_rect().center_top() + egui::vec2(0.0, 40.0);
            ui.painter().text(
                at,
                egui::Align2::CENTER_TOP,
                "Drop an STL, OBJ or 3MF file here",
                egui::FontId::proportional(19.0),
                Color32::from_gray(190),
            );
        }
    }

    fn layer_panel(&mut self, ui: &mut Ui) {
        let Some(s) = self.sliced.clone() else { return };
        let last = s.len() - 1;
        self.layer = self.layer.min(last);
        ui.add_space(4.0);
        // Layer number and fine steps, above the slider.
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("Layer");
            if ui.button("-").on_hover_text("Down").clicked() {
                self.layer = self.layer.saturating_sub(1);
            }
            let mut shown = self.layer + 1;
            let field = DragValue::new(&mut shown)
                .range(1..=last + 1)
                .speed(1)
                .max_decimals(0);
            if ui.add(field).labelled_by(l.id).changed() {
                self.layer = shown.saturating_sub(1);
            }
            if ui.button("+").on_hover_text("Up").clicked() {
                self.layer = (self.layer + 1).min(last);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.weak(format!(
                    "{:.2} mm",
                    (self.layer + 1) as f32 * s.resin.layer_height
                ));
            });
        });
        // Island and cup steps, above the slider.
        ui.horizontal_wrapped(|ui| {
            if s.islands.is_empty() {
                ui.label("No unsupported areas found.");
            } else {
                let here = self.layer as u32;
                let before = s.islands.iter().rev().find(|(_, i)| i.layer < here);
                let after = s.islands.iter().find(|(_, i)| i.layer > here);
                let on = s.islands.iter().filter(|(_, i)| i.layer == here).count();
                ui.colored_label(
                    WARN,
                    format!("{} in mid-air, {on} on this layer", s.islands.len()),
                );
                let mut to = None;
                if ui
                    .add_enabled(before.is_some(), Button::new("Previous"))
                    .clicked()
                {
                    to = before;
                }
                if ui
                    .add_enabled(after.is_some(), Button::new("Next"))
                    .clicked()
                {
                    to = after;
                }
                if let Some((_, i)) = to {
                    self.show_layer_problem(i.layer as usize);
                }
            }
            if ui.button("Whole plate").clicked() {
                self.layer_view.scale = 0.0;
            }
        });

        // A full-height vertical slider at the right edge, layer 1 at the
        // bottom, with a tick at each island and suction cup.
        let height = ui.available_height().max(120.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut shown = self.layer + 1;
            ui.spacing_mut().slider_width = height;
            let slider = ui.add_sized(
                egui::vec2(40.0, height),
                Slider::new(&mut shown, 1..=last + 1)
                    .vertical()
                    .show_value(false),
            );
            if slider.changed() {
                self.layer = shown.saturating_sub(1);
            }
            // Ticks: BAD for islands, WARN for cups; a click goes there.
            // One per layer; an island hides a cup.
            let marks: BTreeMap<usize, (Color32, Vec3)> = (s.cups.iter())
                .map(|(_, c)| (c.layer as usize, (WARN, c.pos)))
                .chain((s.islands.iter()).map(|(_, i)| (i.layer as usize, (BAD, i.pos))))
                .collect();
            let rect = slider.rect;
            for (layer, (color, pos)) in marks {
                let t = if last > 0 {
                    layer as f32 / last as f32
                } else {
                    0.0
                };
                let at = egui::pos2(rect.left() + 8.0, rect.bottom() - t * rect.height());
                ui.painter().circle_filled(at, 3.0, color);
                let hit =
                    egui::Rect::from_min_size(at - egui::vec2(7.0, 7.0), egui::vec2(14.0, 14.0));
                let name = format!("Problem at layer {}", layer + 1);
                let tick = ui.interact(hit, ui.scope_id().with(("tick", layer)), Sense::click());
                tick.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if tick.on_hover_text(&name).clicked() {
                    self.show_layer_at(layer, pos);
                }
            }
            let [vx, vy, _] = s.printer.volume_mm;
            let fit = |[w, h]: [usize; 2]| layer::View {
                center: [0.0; 2],
                scale: (vx / w as f32).max(vy / h as f32) * 1.04,
            };
            if let Some((response, size)) =
                layer_canvas(ui, "Layer preview", &mut self.layer_view, fit)
            {
                let ppp = ui.ctx().pixels_per_point();
                let (rect, view) = (response.rect, self.layer_view);
                let fresh = matches!(&self.layer_texture,
                    Some((_, l, v, z)) if *l == self.layer && *v == view && *z == size);
                if !fresh {
                    let image = layer::render(&s, self.layer, view, size);
                    let texture =
                        ui.ctx()
                            .load_texture("layer", image, egui::TextureOptions::NEAREST);
                    self.layer_texture = Some((texture, self.layer, view, size));
                }
                if let Some((texture, ..)) = &self.layer_texture {
                    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                    ui.painter().image(texture.id(), rect, uv, Color32::WHITE);
                }
                let painter = ui.painter_at(rect);
                let to_screen = |p: Vec3| {
                    rect.center()
                        + egui::vec2(p.x - view.center[0], view.center[1] - p.y)
                            / (view.scale * ppp)
                };
                for (_, i) in s
                    .islands
                    .iter()
                    .filter(|(_, i)| i.layer as usize == self.layer)
                {
                    let r = (i.area_mm2.sqrt() / (view.scale * ppp)).max(10.0);
                    painter.circle_stroke(to_screen(i.pos), r, Stroke::new(2.0, BAD));
                }
                let px = SliceGrid::from_printer(&s.printer).pitch_x;
                painter.text(
                    rect.left_bottom() + egui::vec2(10.0, -8.0),
                    egui::Align2::LEFT_BOTTOM,
                    format!(
                        "Seen from above. Printer pixel {:.0} µm. Drag to pan, wheel to zoom.",
                        px * 1000.0
                    ),
                    egui::FontId::proportional(13.0),
                    Color32::from_gray(170),
                );
            }
        });
    }

    pub fn help(&mut self, ctx: &Context) {
        if !self.show_help {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("help")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Keyboard and mouse");
            Grid::new("keys")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    for (key, what) in [
                        ("Ctrl+O", "Open models or a project"),
                        (
                            "Ctrl+S, Ctrl+Shift+S",
                            "Save the project, save it elsewhere",
                        ),
                        ("Ctrl+1 to Ctrl+5", "Go to a step"),
                        (
                            "0 to 6",
                            "Preset views: default, top, bottom, front, back, left, right",
                        ),
                        ("Ctrl+Z, Ctrl+Shift+Z", "Undo, redo"),
                        ("Ctrl+D, Delete", "Duplicate, remove the part"),
                        ("M, R, S, L", "Move, rotate, scale, lay flat (Prepare)"),
                        ("Shift while rotating", "15° steps"),
                        ("Delete", "Remove selected contacts (Support)"),
                        ("Ctrl+A", "Select all contacts (Support)"),
                        ("Enter", "Apply support edits (Support)"),
                        ("Right-click", "Remove a contact (Support)"),
                        (
                            "Up, Down, Page Up, Page Down",
                            "Change layer (Slice); Shift moves five at a time",
                        ),
                        (
                            "I",
                            "Inspect inside; Up, Down, Page Up, Page Down move the cut",
                        ),
                        ("F, Home", "Focus the part, reset the view"),
                        ("Tab, Space", "Walk through the controls, press one"),
                        ("Esc", "Cancel a task, or leave the current tool"),
                        ("Right drag, middle drag, wheel", "Turn, pan, zoom"),
                    ] {
                        ui.label(RichText::new(key).strong());
                        ui.label(what);
                        ui.end_row();
                    }
                });
            ui.button("Close").clicked()
        });
        if modal.inner || modal.should_close() {
            self.show_help = false;
        }
    }
}
