//! Picking, making and changing printer and resin profiles.

use eframe::egui::{
    self, Button, ComboBox, Context, DragValue, Grid, Response, ScrollArea, TextEdit, Ui,
};
use sslicer_core::profile::{self, Film, Format, Motion, Printer, Profile, Resin};

use crate::app::{App, BAD, Notice, sentence};

/// The profile being edited. Nothing changes until it is saved.
pub struct Editor<P> {
    draft: P,
    /// Key of the saved profile it replaces; `None` makes a new one.
    saved: Option<String>,
    /// The built-in values it started from.
    original: Option<P>,
    /// Shown on top.
    title: String,
    error: Option<String>,
}

/// The open profile window.
pub enum Dialog {
    Printer(Box<Editor<Printer>>),
    Resin(Box<Editor<Resin>>),
    DeletePrinter,
    DeleteResin,
}

/// What a menu asks for.
#[derive(Clone, Copy, PartialEq)]
enum Act {
    Edit,
    Duplicate,
    New,
    Delete,
}

impl<P: Profile> Editor<P> {
    fn new(current: &P, all: &[P], act: Act) -> Self {
        let kind = P::KIND;
        let builtin = current.is_builtin();
        let (draft, saved, title) = match act {
            Act::New => (P::blank(all), None, format!("New {kind} profile")),
            Act::Edit if !builtin => {
                let saved = is_saved(current, all).then(|| current.key().to_string());
                (current.clone(), saved, format!("Edit {kind} profile"))
            }
            _ => {
                let title = format!("Copy of {}", current.name());
                (current.copy(all), None, title)
            }
        };
        Editor {
            original: draft.original(),
            draft,
            saved,
            title,
            error: None,
        }
    }

    /// Returns the saved profile, or `None` in the outer option while open.
    fn show(
        &mut self,
        ctx: &Context,
        can_save: bool,
        form: impl FnOnce(&mut Ui, &mut P),
    ) -> Option<Option<P>> {
        let mut done = None;
        let modal = egui::Modal::new(egui::Id::unique("profile")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(&self.title);
            if self.saved.is_none() && self.draft.base().is_some() {
                ui.weak("Built-in profiles never change. This is saved as your own copy.");
            }
            let height = (ctx.content_rect().height() - 260.0).max(120.0);
            ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| form(ui, &mut self.draft));
            ui.separator();
            let problems = self.draft.check();
            for p in problems.iter().take(4) {
                ui.colored_label(BAD, p);
            }
            if problems.len() > 4 {
                ui.colored_label(BAD, format!("And {} more.", problems.len() - 4));
            }
            if let Some(e) = &self.error {
                ui.colored_label(BAD, e);
            }
            ui.horizontal(|ui| {
                let ok = can_save && problems.is_empty();
                if ui
                    .add_enabled(ok, Button::new("Save profile"))
                    .on_disabled_hover_text("Correct the values first")
                    .clicked()
                {
                    match self.draft.save(self.saved.as_deref()) {
                        Ok(p) => done = Some(Some(p)),
                        Err(e) => self.error = Some(sentence(&e.to_string())),
                    }
                }
                if ui.button("Discard changes").clicked() {
                    done = Some(None);
                }
                if let Some(o) = &self.original
                    && ui
                        .add_enabled(self.draft != *o, Button::new("Reset to built-in"))
                        .on_hover_text("Brings back the original values; the name stays")
                        .clicked()
                {
                    self.draft = o.clone();
                    self.error = None;
                }
            });
        });
        // A click beside the window must not throw the edits away; Esc may.
        if done.is_none() && modal.should_close() && !modal.backdrop_response.clicked() {
            done = Some(None);
        }
        done
    }
}

fn is_saved<P: Profile>(p: &P, all: &[P]) -> bool {
    !p.is_builtin() && all.iter().any(|o| o.key() == p.key())
}

fn menu<P: Profile>(ui: &mut Ui, text: &str, current: &P, all: &[P]) -> Option<Act> {
    ui.menu_button(text, |ui| {
        let mut act = None;
        for (a, name) in [
            (Act::Edit, "Edit"),
            (Act::Duplicate, "Duplicate"),
            (Act::New, "New"),
            (Act::Delete, "Delete"),
        ] {
            let on = a != Act::Delete || is_saved(current, all);
            if ui
                .add_enabled(on, Button::new(format!("{name} {}", P::KIND)))
                .on_disabled_hover_text("Only your own saved profiles can be deleted")
                .clicked()
            {
                act = Some(a);
            }
        }
        act
    })
    .inner
    .flatten()
}

pub fn default_printer(all: &[Printer]) -> Printer {
    let mars = all.iter().find(|p| p.id == "elegoo-mars-5-ultra");
    mars.unwrap_or(&all[0]).clone()
}

/// The standard generic resin, which suits every printer.
pub fn default_resin(all: &[Resin], printer: &Printer) -> Resin {
    let fit = profile::resins_for(all, printer);
    let standard = fit.iter().find(|r| r.name.starts_with("Standard"));
    standard.or(fit.first()).map_or(&all[0], |r| r).clone()
}

impl App {
    pub fn profile_picker(&mut self, ui: &mut Ui) {
        let mut printer = None;
        let mut resin = None;
        Grid::new("profiles").num_columns(2).show(ui, |ui| {
            let l = ui.label("Printer");
            ComboBox::from_id_salt("printer")
                .width(260.0)
                .selected_text(&self.printer.name)
                .show_ui(ui, |ui| {
                    for p in &self.printers {
                        let [x, y, z] = p.volume_mm;
                        if ui
                            .selectable_label(p.id == self.printer.id, &p.name)
                            .on_hover_text(format!("{x:.0} x {y:.0} x {z:.0} mm"))
                            .clicked()
                        {
                            printer = Some(p.clone());
                        }
                    }
                })
                .response
                .labelled_by(l.id);
            ui.end_row();
            let l = ui.label("Resin");
            ComboBox::from_id_salt("resin")
                .width(260.0)
                .selected_text(self.resin.label())
                .show_ui(ui, |ui| {
                    for r in profile::resins_for(&self.resins, &self.printer) {
                        if ui
                            .selectable_label(r.name == self.resin.name, r.label())
                            .on_hover_text(r.info())
                            .clicked()
                        {
                            resin = Some(r.clone());
                        }
                    }
                })
                .response
                .on_hover_text(self.resin.info())
                .labelled_by(l.id);
            ui.end_row();
        });
        ui.horizontal(|ui| {
            match menu(ui, "Printer profile", &self.printer, &self.printers) {
                Some(Act::Delete) => self.dialog = Some(Dialog::DeletePrinter),
                Some(act) => {
                    let e = Editor::new(&self.printer, &self.printers, act);
                    self.dialog = Some(Dialog::Printer(Box::new(e)));
                }
                None => {}
            }
            match menu(ui, "Resin profile", &self.resin, &self.resins) {
                Some(Act::Delete) => self.dialog = Some(Dialog::DeleteResin),
                Some(Act::Edit) => self.edit_resin(),
                Some(act) => {
                    let e = Editor::new(&self.resin, &self.resins, act);
                    self.dialog = Some(Dialog::Resin(Box::new(e)));
                }
                None => {}
            }
        });
        if let Some(w) = self.resin.exposure_warning() {
            ui.weak(w);
        }
        if let Some(p) = printer {
            self.set_printer(p);
        }
        if let Some(r) = resin {
            self.resin = r;
            self.clear_slices();
        }
    }

    /// Opens the current resin, with any changes made in the Slice step.
    pub fn edit_resin(&mut self) {
        let e = Editor::new(&self.resin, &self.resins, Act::Edit);
        self.dialog = Some(Dialog::Resin(Box::new(e)));
    }

    pub fn profile_dialog(&mut self, ctx: &Context) {
        // Taken out so the window can change the rest of the app.
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let idle = self.job.is_none();
        let open = match &mut dialog {
            Dialog::Printer(e) => match e.show(ctx, idle, printer_form) {
                Some(saved) => {
                    if let Some(p) = saved {
                        self.printers = profile::printers();
                        self.notice = Some(Notice::Info(format!("Saved printer \"{}\".", p.name)));
                        self.set_printer(p);
                    }
                    false
                }
                None => true,
            },
            Dialog::Resin(e) => {
                let form = |ui: &mut Ui, r: &mut Resin| {
                    name_field(ui, &mut r.name);
                    resin_form(ui, r);
                };
                match e.show(ctx, idle, form) {
                    Some(saved) => {
                        if let Some(r) = saved {
                            self.resins = profile::resins();
                            self.notice =
                                Some(Notice::Info(format!("Saved resin \"{}\".", r.name)));
                            self.resin = r;
                            self.clear_slices();
                        }
                        false
                    }
                    None => true,
                }
            }
            Dialog::DeletePrinter => match confirm(ctx, &self.printer.name, idle) {
                Some(yes) => {
                    if yes {
                        self.delete_printer();
                    }
                    false
                }
                None => true,
            },
            Dialog::DeleteResin => match confirm(ctx, &self.resin.name, idle) {
                Some(yes) => {
                    if yes {
                        self.delete_resin();
                    }
                    false
                }
                None => true,
            },
        };
        if open {
            self.dialog = Some(dialog);
        }
    }

    /// Deletes the printer in use and goes back to the one it was copied from.
    fn delete_printer(&mut self) {
        let gone = self.printer.clone();
        if let Err(e) = gone.delete() {
            self.notice = Some(Notice::Error(sentence(&e.to_string())));
            return;
        }
        self.printers = profile::printers();
        let base = self
            .printers
            .iter()
            .find(|p| Some(&p.id) == gone.base.as_ref());
        let next = base.map_or_else(|| default_printer(&self.printers), Clone::clone);
        let mut text = format!("Deleted \"{}\". Now using {}.", gone.name, next.name);
        let resin = self.resin.name.clone();
        self.set_printer(next);
        if self.resin.name != resin {
            text += &format!(" Resin changed to {}.", self.resin.label());
        }
        self.notice = Some(Notice::Info(text));
    }

    /// Deletes the resin in use and goes back to the one it was copied from.
    fn delete_resin(&mut self) {
        let gone = self.resin.clone();
        if let Err(e) = gone.delete() {
            self.notice = Some(Notice::Error(sentence(&e.to_string())));
            return;
        }
        self.resins = profile::resins();
        let base = (self.resins.iter())
            .find(|r| Some(&r.name) == gone.origin.base.as_ref() && r.fit(&self.printer).is_some());
        self.resin = base.map_or_else(|| default_resin(&self.resins, &self.printer), Clone::clone);
        self.clear_slices();
        self.notice = Some(Notice::Info(format!(
            "Deleted \"{}\". Now using {}.",
            gone.name,
            self.resin.label()
        )));
    }
}

/// `Some(true)` to delete, `Some(false)` to keep, `None` while open.
fn confirm(ctx: &Context, name: &str, idle: bool) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("delete-profile")).show(ctx, |ui| {
        ui.heading(format!("Delete \"{name}\"?"));
        ui.label("This cannot be undone.");
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(idle, Button::new("Delete profile"))
                .clicked()
            {
                answer = Some(true);
            }
            if ui.button("Keep it").clicked() {
                answer = Some(false);
            }
        });
    });
    answer.or(modal.should_close().then_some(false))
}

/// A number that keeps bad input, so the form can say what is wrong with it.
fn number(ui: &mut Ui, label: &str, v: &mut f32, speed: f32, unit: &str) -> Response {
    let l = ui.label(label);
    let drag = DragValue::new(v).speed(speed).max_decimals(3);
    let r = ui.add(drag.suffix(format!(" {unit}"))).labelled_by(l.id);
    ui.end_row();
    r
}

fn count(ui: &mut Ui, label: &str, v: &mut u32, unit: &str) -> bool {
    let l = ui.label(label);
    let r = ui.add(DragValue::new(v).speed(0.2).suffix(unit));
    ui.end_row();
    r.labelled_by(l.id).changed()
}

fn name_field(ui: &mut Ui, name: &mut String) {
    ui.horizontal(|ui| {
        let l = ui.label("Name");
        ui.add(TextEdit::singleline(name).desired_width(280.0))
            .labelled_by(l.id);
    });
}

fn printer_form(ui: &mut Ui, p: &mut Printer) {
    name_field(ui, &mut p.name);
    Grid::new("printer-fields").num_columns(2).show(ui, |ui| {
        for (label, v) in ["Build width", "Build depth", "Build height"]
            .iter()
            .zip(&mut p.volume_mm)
        {
            number(ui, label, v, 0.5, "mm");
        }
        for (label, v) in ["Screen width", "Screen height"].iter().zip(&mut p.px) {
            count(ui, label, v, " px");
        }
        let pitch = p.pixel_pitch_mm();
        for (i, label) in ["Pixel width", "Pixel depth"].into_iter().enumerate() {
            let mut um = pitch[i] * 1000.0;
            if number(ui, label, &mut um, 0.05, "µm")
                .on_hover_text("Changes the build width or depth; the screen resolution stays")
                .changed()
            {
                p.volume_mm[i] = um / 1000.0 * p.px[i] as f32;
            }
        }
        ui.label("Mirror image");
        ui.horizontal(|ui| {
            ui.checkbox(&mut p.mirror[0], "Left to right");
            ui.checkbox(&mut p.mirror[1], "Front to back");
        });
        ui.end_row();
        ui.label("Release film");
        ui.horizontal(|ui| {
            ui.selectable_value(&mut p.film, Film::Fep, "FEP");
            ui.selectable_value(&mut p.film, Film::Acf, "ACF");
        });
        ui.end_row();
    });
    ui.label("File formats");
    ui.indent("formats", |ui| {
        for (f, name) in [
            (Format::Goo, ".goo"),
            (Format::Ctb, ".ctb (version 4)"),
            (Format::CtbEncrypted, ".ctb (version 5, encrypted)"),
            (Format::Sl1, ".sl1"),
            (Format::Sl1s, ".sl1s"),
        ] {
            let mut on = p.formats.contains(&f);
            if ui.checkbox(&mut on, name).changed() {
                // The first one is preferred, so new ones go last.
                p.formats.retain(|o| *o != f);
                if on {
                    p.formats.push(f);
                }
            }
        }
    });
}

/// Exposure and motion settings; returns true when one changed.
pub fn resin_form(ui: &mut Ui, r: &mut Resin) -> bool {
    let mut changed = false;
    Grid::new("resin-fields").num_columns(2).show(ui, |ui| {
        changed |= number(ui, "Layer height", &mut r.layer_height, 0.001, "mm").changed();
        changed |= number(ui, "Exposure", &mut r.exposure, 0.05, "s").changed();
        changed |= number(ui, "Bottom exposure", &mut r.bottom_exposure, 0.2, "s").changed();
        changed |= count(ui, "Bottom layers", &mut r.bottom_layers, "");
        changed |= count(ui, "Transition layers", &mut r.transition_layers, "");
    });
    for (title, m) in [
        ("Normal layers", &mut r.normal),
        ("Bottom layers motion", &mut r.bottom),
    ] {
        ui.strong(title);
        // Labels repeat, so each group has its own ids.
        ui.push_id(title, |ui| changed |= motion_form(ui, m));
    }
    changed
}

fn motion_form(ui: &mut Ui, m: &mut Motion) -> bool {
    let mut changed = false;
    let mut lifted = false;
    let lift = |m: &Motion| m.lift.map(|s| s.distance_mm);
    // Which lift stage each retract stage undoes.
    let same_order = m.retract.map(|s| s.distance_mm) == lift(m) && lift(m)[0] != lift(m)[1];
    Grid::new("motion").num_columns(2).show(ui, |ui| {
        for (n, s) in (1..).zip(&mut m.lift) {
            let label = format!("Lift distance {n}");
            lifted |= number(ui, &label, &mut s.distance_mm, 0.05, "mm").changed();
            let label = format!("Lift speed {n}");
            changed |= number(ui, &label, &mut s.speed_mm_s, 0.05, "mm/s").changed();
        }
        for (n, s) in (1..).zip(&mut m.retract) {
            let label = format!("Retract speed {n}");
            let hint = format!("For {:.2} mm", s.distance_mm);
            changed |= number(ui, &label, &mut s.speed_mm_s, 0.05, "mm/s")
                .on_hover_text(hint)
                .changed();
        }
        changed |= number(ui, "Rest before lift", &mut m.rest_before_lift, 0.05, "s").changed();
        changed |= number(ui, "Rest after lift", &mut m.rest_after_lift, 0.05, "s").changed();
        changed |= number(
            ui,
            "Rest after retract",
            &mut m.rest_after_retract,
            0.05,
            "s",
        )
        .on_hover_text("Light-off delay: the wait before the next exposure")
        .changed();
    });
    if lifted {
        // Retract the same way back, or the plate would drift.
        let [a, b] = lift(m);
        let back = if same_order { [a, b] } else { [b, a] };
        for (s, d) in m.retract.iter_mut().zip(back) {
            s.distance_mm = d;
        }
    }
    changed | lifted
}
