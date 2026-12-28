//! Application state, background jobs and shortcuts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use eframe::egui::{self, Color32, Context, Key, KeyboardShortcut, Modifiers, TextureHandle};
use glam::{Quat, Vec3};
use sslicer_core::mesh::Aabb;
use sslicer_core::prep::history::History;
use sslicer_core::prep::hollow::HollowOptions;
use sslicer_core::prep::orient::{OrientWeights, Orientation};
use sslicer_core::prep::repair::RepairOptions;
use sslicer_core::prep::split::{SplitPlan, SplitSettings};
use sslicer_core::project::{EXTENSION, Item, Project, Settings, Setup, Sliced, Supported};
use sslicer_core::support::{Preset, SupportParams, SupportSet};
use sslicer_core::{JobCtx, Mesh, Printer, Resin, SliceOptions, profile};

use crate::camera::Camera;
use crate::holes::HoleDraft;
use crate::inspect::Inspector;
use crate::layer;
use crate::profiles::{default_printer, default_resin};
use crate::recovery::Recovery;

pub const ACCENT: Color32 = Color32::from_rgb(46, 160, 150);
pub const WARN: Color32 = Color32::from_rgb(236, 170, 70);
pub const BAD: Color32 = Color32::from_rgb(240, 104, 92);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd)]
pub enum Step {
    Import,
    Prepare,
    Support,
    Slice,
    Export,
}

pub const STEPS: [(Step, &str); 5] = [
    (Step::Import, "Import"),
    (Step::Prepare, "Prepare"),
    (Step::Support, "Support"),
    (Step::Slice, "Slice"),
    (Step::Export, "Export"),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Tool {
    Move,
    Rotate,
    Scale,
    /// Click the surface to place a drain hole, or a hole to change it.
    Drain,
    /// Click a face; the part turns so that face points down.
    LayFlat,
}

/// Kinds of problem that have several positions to step through.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ProblemKind {
    Islands,
    LowPoints,
    NoRoom,
    Unrouted,
    Collisions,
}

/// Support anchors being edited; applied as one step.
pub struct Draft {
    pub part: u32,
    pub set: SupportSet,
    pub history: History<SupportSet>,
}

/// Runs on the UI thread with the job's result.
type Done = Box<dyn FnOnce(&mut App) + Send>;

pub struct Job {
    pub label: String,
    ctx: JobCtx,
    /// Fraction as f32 bits; NaN while unknown.
    progress: Arc<AtomicU32>,
    result: mpsc::Receiver<Result<Done, String>>,
}

impl Job {
    pub fn progress(&self) -> Option<f32> {
        let f = f32::from_bits(self.progress.load(Ordering::Relaxed));
        (!f.is_nan()).then_some(f)
    }
}

pub enum Notice {
    Info(String),
    Error(String),
}

/// Per-part numbers that are too slow to compute every frame.
pub struct Info {
    pub id: u32,
    pub bounds: Aabb,
    pub volume_ml: f32,
    /// Area of faces hanging lower than 45 degrees, away from the plate, mm².
    pub overhang: f32,
}

pub struct App {
    pub step: Step,
    pub project: Project,
    history: History<Project>,
    pub info: Vec<Info>,
    pub selected: Option<u32>,
    pub plate: usize,
    /// Bed-management UI state: the rename buffer and its two dialogs.
    pub bed_name: String,
    pub renaming_bed: bool,
    pub confirm_remove_bed: bool,

    pub printers: Vec<Printer>,
    pub resins: Vec<Resin>,
    pub printer: Printer,
    pub resin: Resin,
    /// Profile window, when open.
    pub dialog: Option<crate::profiles::Dialog>,

    pub tool: Tool,
    pub rotate_by: [f32; 3],
    pub scale_percent: [f32; 3],
    pub scale_linked: bool,
    pub hollow: HollowOptions,
    pub repair: RepairOptions,
    pub split: SplitSettings,
    pub orient: OrientWeights,
    pub arrange_gap: f32,
    /// Settings as last saved or opened, to notice unsaved changes.
    saved_settings: Settings,
    pub orientations: Option<(u32, Vec<Orientation>)>,
    pub plan: Option<(u32, SplitPlan, Vec<Arc<Mesh>>)>,

    pub preset: Preset,
    pub params: SupportParams,
    pub draft: Option<Draft>,
    pub anchors: BTreeSet<u32>,
    pub hole: Option<HoleDraft>,

    pub options: SliceOptions,
    pub sliced: Option<Arc<Sliced>>,
    pub layer: usize,
    pub layer_view: layer::View,
    pub layer_texture: Option<(TextureHandle, usize, layer::View, [usize; 2])>,

    pub inspect: Inspector,

    pub import_path: String,
    pub export_path: String,
    pub overwrite: bool,

    /// Where the project was last saved or opened.
    pub project_path: Option<PathBuf>,
    /// Changed since then.
    unsaved: bool,
    /// Counts edits, to notice what the recovery copy lacks.
    edits: u64,
    pub recovery: Option<Recovery>,
    /// The window was asked to close with unsaved work or a running job.
    ask_quit: bool,
    /// Save once no job runs, then close.
    pub quit_after_save: bool,

    pub job: Option<Job>,
    /// Files waiting for the current import to finish.
    queue: Vec<PathBuf>,
    pub notice: Option<Notice>,
    pub show_help: bool,
    /// The footer's "Show" was pressed: scroll the side panel to the problems.
    pub goto_warnings: bool,
    /// Where "Check these" was drawn, to scroll back to it.
    pub warnings_rect: Option<egui::Rect>,
    /// Current step-through position of each warning kind.
    /// Per part; absent until first used.
    pub problem_pos: BTreeMap<(u32, ProblemKind), usize>,
    pub camera: Camera,
    pub drag: Option<crate::viewport::Drag>,
    pub markers: crate::viewport::MarkerCache,
    /// Biggest mesh the graphics device can show.
    pub max_triangles: usize,
}

impl App {
    pub fn new(ctx: &Context) -> Self {
        style(ctx);
        let printers = profile::printers();
        let resins = profile::resins();
        let printer = default_printer(&printers);
        let resin = default_resin(&resins, &printer);
        let mut app = App {
            step: Step::Import,
            project: Project::default(),
            history: History::new(),
            info: Vec::new(),
            selected: None,
            plate: 0,
            bed_name: String::new(),
            renaming_bed: false,
            confirm_remove_bed: false,
            camera: Camera::for_volume(printer.volume_mm),
            params: SupportParams::default().with_film(printer.film),
            layer_view: layer::View::FIT,
            printers,
            resins,
            printer,
            resin,
            dialog: None,
            tool: Tool::Move,
            rotate_by: [0.0; 3],
            scale_percent: [100.0; 3],
            scale_linked: true,
            hollow: HollowOptions::default(),
            repair: RepairOptions::default(),
            split: SplitSettings::default(),
            orient: OrientWeights::default(),
            arrange_gap: Settings::default().arrange_gap_mm,
            saved_settings: Settings::default(),
            orientations: None,
            plan: None,
            preset: Preset::Medium,
            draft: None,
            anchors: BTreeSet::new(),
            hole: None,
            options: SliceOptions::default(),
            sliced: None,
            layer: 0,
            layer_texture: None,
            inspect: Inspector::default(),
            import_path: String::new(),
            export_path: String::new(),
            overwrite: false,
            project_path: None,
            unsaved: false,
            edits: 0,
            recovery: None,
            ask_quit: false,
            quit_after_save: false,
            job: None,
            queue: Vec::new(),
            notice: None,
            show_help: false,
            goto_warnings: false,
            warnings_rect: None,
            problem_pos: BTreeMap::new(),
            drag: None,
            markers: Default::default(),
            max_triangles: usize::MAX,
        };
        app.saved_settings = app.settings();
        app
    }

    /// The modifier options as they are saved with a project.
    pub fn settings(&self) -> Settings {
        Settings {
            preset: self.preset,
            support: self.params.clone(),
            hollow: self.hollow,
            repair: self.repair,
            split: self.split.clone(),
            orient: self.orient,
            arrange_gap_mm: self.arrange_gap,
            slice: self.options.clone(),
        }
    }

    fn apply_settings(&mut self, s: Settings) {
        self.preset = s.preset;
        self.params = s.support;
        self.hollow = s.hollow;
        self.repair = s.repair;
        self.split = s.split;
        self.orient = s.orient;
        self.arrange_gap = s.arrange_gap_mm;
        self.options = s.slice;
        self.saved_settings = self.settings();
    }

    // --- document ---------------------------------------------------------

    pub fn item(&self) -> Option<&Item> {
        self.selected.and_then(|id| self.project.get(id).ok())
    }

    /// Supports to show; while anchors are edited, the old structure would mislead.
    pub fn shown_supports<'a>(&self, item: &'a Item) -> Option<&'a Supported> {
        let editing = self.draft.as_ref().is_some_and(|d| d.part == item.id);
        item.supports.as_deref().filter(|_| !editing)
    }

    pub fn info_of(&self, id: u32) -> Option<&Info> {
        self.info.iter().find(|i| i.id == id)
    }

    pub fn is_outside(&self, bounds: &Aabb) -> bool {
        let [x, y, z] = self.printer.volume_mm;
        let e = 2e-3;
        bounds.min.x < -x / 2.0 - e
            || bounds.max.x > x / 2.0 + e
            || bounds.min.y < -y / 2.0 - e
            || bounds.max.y > y / 2.0 + e
            || bounds.max.z > z + e
    }

    /// Makes `project` current, as one undo step.
    pub fn commit(&mut self, project: Project) {
        self.history.record(&self.project);
        self.project = project;
        self.changed();
    }

    /// A quick edit on the UI thread.
    pub fn edit<T>(
        &mut self,
        f: impl FnOnce(&mut Project) -> sslicer_core::Result<T>,
    ) -> Option<T> {
        let mut project = self.project.clone();
        match f(&mut project) {
            Ok(v) => {
                self.commit(project);
                Some(v)
            }
            Err(e) => {
                self.notice = Some(Notice::Error(sentence(&e.to_string())));
                None
            }
        }
    }

    /// Drops everything derived from the old project.
    fn changed(&mut self) {
        self.unsaved = true;
        self.edits += 1;
        self.info = self
            .project
            .items
            .iter()
            .map(|i| Info {
                id: i.id,
                bounds: i.bounds(),
                volume_ml: (sslicer_core::prep::volume(&i.mesh) / 1000.0) as f32,
                overhang: overhang(&i.mesh),
            })
            .collect();
        self.plate = self.plate.min(self.project.plates() - 1);
        if self.item().is_none_or(|i| i.plate != self.plate) {
            let first = self.project.on_plate(self.plate).next();
            self.selected = first.map(|i| i.id);
        }
        self.draft = None;
        self.hole = None;
        self.anchors.clear();
        self.plan = None;
        self.orientations = None;
        self.drag = None;
        self.problem_pos.clear();
        self.clear_slices();
    }

    pub fn clear_slices(&mut self) {
        self.sliced = None;
        self.layer_texture = None;
        if self.step == Step::Export {
            self.step = Step::Slice;
        }
    }

    pub fn undo(&mut self) {
        if self.job.is_some() {
            return;
        }
        if let Some(d) = &mut self.draft {
            self.edits += 1;
            if !d.history.undo(&mut d.set) {
                self.draft = None;
            }
            self.anchors.clear();
        } else if self.history.undo(&mut self.project) {
            self.changed();
        }
    }

    pub fn redo(&mut self) {
        if self.job.is_some() {
            return;
        }
        if let Some(d) = &mut self.draft {
            self.edits += 1;
            d.history.redo(&mut d.set);
            self.anchors.clear();
        } else if self.history.redo(&mut self.project) {
            self.changed();
        }
    }

    /// True when Undo would do something now. A draft undoes its own edits, and
    /// with none left Undo closes it.
    pub fn can_undo(&self) -> bool {
        self.job.is_none()
            && match &self.draft {
                Some(_) => true,
                None => self.history.can_undo(),
            }
    }

    /// True when Redo would do something now.
    pub fn can_redo(&self) -> bool {
        self.job.is_none()
            && match &self.draft {
                Some(d) => d.history.can_redo(),
                None => self.history.can_redo(),
            }
    }

    /// Steps through the positions of a warning kind, wrapping around.
    /// The first step goes to the first position, or backwards to the last.
    pub fn cycle_problem(&mut self, kind: (u32, ProblemKind), dir: isize, count: usize) -> usize {
        let first = if dir > 0 { count.max(1) - 1 } else { 0 };
        let i = self.problem_pos.entry(kind).or_insert(first);
        *i = step_index(*i, dir, count);
        *i
    }

    /// Edits the support anchors of the selected part without rebuilding yet.
    pub fn edit_anchors(&mut self, f: impl FnOnce(&mut SupportSet)) {
        let Some(item) = self.item() else { return };
        let Some(supports) = &item.supports else {
            return;
        };
        let part = item.id;
        let set = supports.set.clone();
        let d = self.draft.get_or_insert_with(|| Draft {
            part,
            set,
            history: History::new(),
        });
        d.history.record(&d.set);
        f(&mut d.set);
        self.edits += 1;
    }

    pub fn delete_anchors(&mut self) {
        let ids = std::mem::take(&mut self.anchors);
        self.edit_anchors(|set| {
            for id in ids {
                set.delete(id);
            }
        });
    }

    // --- jobs -------------------------------------------------------------

    /// Runs `work` in a thread; its closure is applied on the UI thread.
    pub fn spawn(
        &mut self,
        ui: &Context,
        label: impl Into<String>,
        work: impl FnOnce(&JobCtx) -> sslicer_core::Result<Done> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        self.update_recovery(ui, true);
        let progress = Arc::new(AtomicU32::new(f32::NAN.to_bits()));
        let shared = progress.clone();
        let ctx =
            JobCtx::new().with_progress(move |f| shared.store(f.to_bits(), Ordering::Relaxed));
        let (tx, result) = mpsc::channel();
        let (job, ui) = (ctx.clone(), ui.clone());
        std::thread::spawn(move || {
            // If `work` panics, `tx` is dropped and the UI reports it.
            let _ = tx.send(work(&job).map_err(|e| e.to_string()));
            ui.request_repaint();
        });
        self.notice = None;
        self.job = Some(Job {
            label: label.into(),
            ctx,
            progress,
            result,
        });
    }

    /// Runs a slow edit on a copy of the project; it becomes one undo step.
    pub fn spawn_edit<T: Send + 'static>(
        &mut self,
        ui: &Context,
        label: impl Into<String>,
        work: impl FnOnce(&mut Project, &JobCtx) -> sslicer_core::Result<T> + Send + 'static,
        then: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let mut project = self.project.clone();
        self.spawn(ui, label, move |job| {
            let v = work(&mut project, job)?;
            Ok(Box::new(move |app: &mut App| {
                app.commit(project);
                then(app, v);
            }))
        });
    }

    /// Slicing and hollowing stop soon. Other work cannot be interrupted: it runs
    /// out in the background and its result is dropped.
    pub fn cancel(&mut self) {
        if let Some(job) = self.job.take() {
            job.ctx.cancel();
            self.queue.clear();
            self.quit_after_save = false;
            self.notice = Some(Notice::Info(format!("Cancelled: {}.", job.label)));
        }
    }

    fn poll(&mut self, ui: &Context) {
        let Some(job) = &self.job else { return };
        let result = match job.result.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => {
                ui.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("this step crashed. Nothing was changed; see the terminal for details".into())
            }
        };
        self.job = None;
        match result {
            Ok(done) => done(self),
            Err(e) => {
                self.queue.clear();
                self.quit_after_save = false;
                self.notice = Some(Notice::Error(sentence(&e)));
            }
        }
    }

    pub fn import(&mut self, ui: &Context, files: Vec<PathBuf>) {
        self.queue.extend(files);
        self.next_import(ui);
    }

    fn next_import(&mut self, ui: &Context) {
        if self.job.is_some() || self.queue.is_empty() {
            return;
        }
        let path = self.queue.remove(0);
        if (path.extension()).is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION)) {
            self.open_project(ui, path);
            return;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let (label, plate) = (format!("Opening {name}"), self.plate);
        self.spawn_edit(
            ui,
            label,
            move |p, _| p.import(&path, plate),
            |app, ids| {
                app.selected = ids.first().copied();
                app.step = app.step.max_import();
                let broken = app.project.items.iter().any(|i| i.defects != (0, 0));
                if broken {
                    app.notice = Some(Notice::Info(
                        "The surface has gaps or loose edges. Use Repair in the Prepare step."
                            .into(),
                    ));
                }
            },
        );
    }

    /// Replaces the current project; undo brings the old one back.
    fn open_project(&mut self, ui: &Context, path: PathBuf) {
        self.spawn(ui, "Opening project", move |_| {
            let (project, setup) = Project::open(&path)?;
            Ok(Box::new(move |app: &mut App| {
                app.show_project(project, setup);
                app.project_path = Some(path);
            }))
        });
    }

    fn show_project(&mut self, project: Project, setup: Setup) {
        self.commit(project);
        self.show_plate(self.project.active_bed.min(self.project.plates() - 1));
        self.unsaved = false;
        self.step = self.step.max_import();
        if let Some(id) = setup.printer {
            match self.printers.iter().find(|p| p.id == id).cloned() {
                Some(p) => {
                    self.set_printer(p);
                    // The saved resin comes next; a swap on the way is noise.
                    if setup.resin.is_some() {
                        self.notice = None;
                    }
                }
                None => {
                    self.notice = Some(Notice::Info(format!(
                        "The printer profile \"{id}\" is not installed. Pick a printer."
                    )));
                }
            }
        }
        if let Some(resin) = setup.resin {
            self.resin = resin;
        }
        // After the printer, whose film would overwrite the saved peel stress.
        let defaults = Settings {
            support: SupportParams::default().with_film(self.printer.film),
            ..Settings::default()
        };
        self.apply_settings(setup.settings.unwrap_or(defaults));
    }

    /// The choices that are saved with the parts.
    fn setup(&self) -> Setup {
        Setup {
            printer: Some(self.printer.id.clone()),
            resin: Some(self.resin.clone()),
            settings: Some(self.settings()),
            original: None,
        }
    }

    /// True when closing now would lose work.
    fn has_changes(&self) -> bool {
        let changed =
            self.unsaved || self.draft.is_some() || self.settings() != self.saved_settings;
        changed && !self.project.items.is_empty()
    }

    // --- recovery ---------------------------------------------------------

    /// Keeps the recovery copy up to date.
    fn update_recovery(&mut self, ctx: &Context, before_job: bool) {
        let Some(mut recovery) = self.recovery.take() else {
            return;
        };
        let changes = self.has_changes().then(|| (self.edits, self.settings()));
        let next = recovery.update(changes, before_job, || {
            let mut project = self.project.clone();
            project.active_bed = self.plate;
            // Support edits count as applied: opening rebuilds supports anyway.
            if let Some(d) = &self.draft {
                let item = project.items.iter_mut().find(|i| i.id == d.part);
                if let Some(supports) = item.and_then(|i| i.supports.as_mut()) {
                    Arc::make_mut(supports).set = d.set.clone();
                }
            }
            let path = self.project_path.as_deref().and_then(|p| p.to_str());
            let mut setup = self.setup();
            setup.original = path.map(Into::into);
            (project, setup)
        });
        match next {
            Ok(Some(wait)) => ctx.request_repaint_after(wait),
            Ok(None) => {}
            Err(e) => {
                self.notice = Some(Notice::Error(sentence(&format!(
                    "no recovery copy of unsaved work: {e}"
                ))));
            }
        }
        self.recovery = Some(recovery);
    }

    /// Offers work that a crash left behind.
    fn recovery_dialog(&mut self, ctx: &Context) {
        // Files given at the start come first, or they would replace the work.
        if self.job.is_some() || !self.queue.is_empty() {
            return;
        }
        let Some((file, age, more)) = self.recovery.as_ref().and_then(Recovery::offer) else {
            return;
        };
        let file = file.to_path_buf();
        let modal = egui::Modal::new(egui::Id::unique("recovery")).show(ctx, |ui| {
            ui.heading("Restore unsaved work?");
            ui.label(format!(
                "sslicer did not close normally. A copy from {} was kept.",
                ago(age)
            ));
            if more > 0 {
                ui.label(format!("Older copies: {more}."));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Restore").clicked() {
                    self.restore(ctx, file);
                }
                if ui.button("Delete the copy").clicked()
                    && let Some(r) = &mut self.recovery
                {
                    r.delete_offer();
                }
                ui.button("Ask again next time").clicked()
            })
            .inner
        });
        if (modal.inner || modal.should_close())
            && let Some(r) = &mut self.recovery
        {
            r.postpone();
        }
    }

    /// Opens a recovery copy as unsaved work on its original file.
    fn restore(&mut self, ui: &Context, file: PathBuf) {
        self.spawn(ui, "Restoring", move |_| {
            let (project, mut setup) = Project::open(&file)?;
            Ok(Box::new(move |app: &mut App| {
                app.project_path = setup.original.take().map(PathBuf::from);
                app.show_project(project, setup);
                app.unsaved = true;
                let state = (app.edits, app.settings());
                if let Some(r) = &mut app.recovery {
                    r.adopt(state);
                }
            }))
        });
    }

    /// Saves to the known file, or asks for one.
    pub fn save_project(&mut self, ui: &Context, choose: bool) {
        if self.job.is_some() || self.project.items.is_empty() {
            return;
        }
        if self.draft.is_some() {
            self.notice = Some(Notice::Info(
                "Apply or discard the support edits first.".into(),
            ));
            return;
        }
        let known = self.project_path.clone();
        let mut project = self.project.clone();
        project.active_bed = self.plate;
        let setup = self.setup();
        let ctx = ui.clone();
        self.spawn(ui, "Saving project", move |_| {
            let mut overwrite = true;
            let path = match known {
                Some(p) if !choose => p,
                _ => {
                    let mut dialog = rfd::AsyncFileDialog::new()
                        .add_filter("sslicer project", &[EXTENSION])
                        .set_file_name(format!("project.{EXTENSION}"));
                    if let Some(dir) = known.as_deref().and_then(|p| p.parent()) {
                        dialog = dialog.set_directory(dir);
                    }
                    let Some(picked) = pollster::block_on(dialog.save_file()) else {
                        return Ok(Box::new(|app: &mut App| app.quit_after_save = false));
                    };
                    // The dialog asked about replacing the name it showed, no other.
                    let path = picked.path().with_extension(EXTENSION);
                    overwrite = path == picked.path();
                    path
                }
            };
            project.save(&setup, &path, overwrite)?;
            Ok(Box::new(move |app: &mut App| {
                app.unsaved = false;
                app.saved_settings = setup.settings.unwrap_or_default();
                app.notice = Some(Notice::Info(format!("Saved {}", path.display())));
                app.project_path = Some(path);
                if std::mem::take(&mut app.quit_after_save) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }))
        });
    }

    /// Asks before the window closes over unsaved work or a running job.
    fn closing(&mut self, ctx: &Context) {
        // A running job goes first: its result belongs in the file.
        if self.quit_after_save && self.job.is_none() {
            if self.project.items.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close); // Nothing to save.
            }
            self.save_project(ctx, false);
            self.quit_after_save = self.job.is_some(); // The save may be refused.
        }
        let work = self.job.is_some() || self.has_changes();
        if work && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_quit = true;
        }
        if !self.ask_quit {
            return;
        }
        let modal = egui::Modal::new(egui::Id::unique("quit")).show(ctx, |ui| {
            ui.heading("Save the project before closing?");
            if let Some(job) = &self.job {
                ui.label(format!("Not finished yet: {}.", job.label));
                ui.label("Saving waits for it. Closing without saving stops it.");
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Save and close").clicked() {
                    self.ask_quit = false;
                    self.quit_after_save = true;
                    ctx.request_repaint();
                }
                if ui.button("Close without saving").clicked() {
                    self.cancel();
                    (self.ask_quit, self.unsaved, self.draft) = (false, false, None);
                    self.saved_settings = self.settings();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.button("Keep working").clicked()
            })
            .inner
        });
        if modal.inner || modal.should_close() {
            (self.ask_quit, self.quit_after_save) = (false, false);
        }
    }

    pub fn open_dialog(&mut self, ui: &Context) {
        // The dialog blocks its own thread, not the window. macOS only allows the
        // async kind off the main thread.
        self.spawn(ui, "Choosing files", |_| {
            let dialog = rfd::AsyncFileDialog::new()
                .add_filter(
                    "Models and projects",
                    &["stl", "obj", "3mf", "STL", "OBJ", "3MF", EXTENSION],
                )
                .pick_files();
            let files = pollster::block_on(dialog).unwrap_or_default();
            Ok(Box::new(move |app: &mut App| {
                app.queue
                    .extend(files.iter().map(|f| f.path().to_path_buf()));
            }))
        });
    }

    pub fn set_printer(&mut self, printer: Printer) {
        // A hand-set peel stress survives editing or swapping like printers.
        if printer.film != self.printer.film {
            self.params = self.params.clone().with_film(printer.film);
        }
        self.camera = Camera::for_volume(printer.volume_mm);
        self.layer_view.scale = 0.0;
        if let Some(f) = printer.formats.first() {
            let p = std::path::Path::new(&self.export_path);
            if !self.export_path.is_empty() {
                self.export_path = p.with_extension(f.extension()).display().to_string();
            }
        }
        // Another machine's exposure would ruin the print.
        if self.resin.fit(&printer).is_none() {
            let r = default_resin(&self.resins, &printer);
            self.notice = Some(Notice::Info(format!(
                "Resin changed to {} for this printer",
                r.label()
            )));
            self.resin = r;
        }
        self.printer = printer;
        self.plan = None;
        self.clear_slices();
    }

    pub fn generate_supports(&mut self, ui: &Context, all: bool) {
        let mut params = self.params.clone();
        params.layer_height_mm = self.resin.layer_height;
        let ids: Vec<u32> = if all {
            self.project.on_plate(self.plate).map(|i| i.id).collect()
        } else {
            self.selected.into_iter().collect()
        };
        self.spawn_edit(
            ui,
            "Generating supports",
            move |p, _| {
                ids.iter()
                    .try_for_each(|&id| p.generate_supports(id, params.clone()))
            },
            |_, ()| {},
        );
    }

    /// Rebuilds supports after manual edits.
    pub fn apply_draft(&mut self, ui: &Context) {
        if self.job.is_some() {
            return;
        }
        let Some(d) = &self.draft else { return };
        let (part, set) = (d.part, d.set.clone());
        self.spawn_edit(
            ui,
            "Applying support edits",
            move |p, _| p.set_supports(part, set),
            |_, ()| {},
        );
    }

    pub fn slice(&mut self, ui: &Context) {
        let (project, plate) = (self.project.clone(), self.plate);
        let (printer, resin) = (self.printer.clone(), self.resin.clone());
        let opts = self.options.clone();
        self.spawn(ui, "Slicing", move |job| {
            let sliced = project.slice(plate, &printer, &resin, &opts, job)?;
            Ok(Box::new(move |app: &mut App| {
                app.layer = sliced
                    .islands
                    .first()
                    .map_or(sliced.len() / 2, |(_, i)| i.layer as usize)
                    .min(sliced.len() - 1);
                app.sliced = Some(Arc::new(sliced));
                app.layer_texture = None;
                app.layer_view.scale = 0.0;
                app.suggest_export_path();
            }))
        });
    }

    fn suggest_export_path(&mut self) {
        let Some(format) = self.printer.formats.first() else {
            return;
        };
        let Some(item) = self.project.on_plate(self.plate).next() else {
            return;
        };
        let stem = std::path::Path::new(&item.name)
            .file_stem()
            .map_or("print".into(), |s| {
                s.to_string_lossy().replace(['/', '\\'], "-")
            });
        let plate = if self.project.plates() > 1 {
            format!("-plate{}", self.plate + 1)
        } else {
            String::new()
        };
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .unwrap_or_default();
        let old = std::path::Path::new(&self.export_path);
        let dir = old
            .parent()
            .filter(|p| p.is_dir())
            .map_or(PathBuf::from(home), Into::into);
        self.export_path = dir
            .join(format!("{stem}{plate}.{}", format.extension()))
            .display()
            .to_string();
    }

    /// Opens a save dialog for the export path.
    pub fn save_dialog(&mut self, ui: &Context) {
        let path = PathBuf::from(&self.export_path);
        self.spawn(ui, "Choosing a file name", move |_| {
            let mut dialog = rfd::AsyncFileDialog::new();
            if let Some(name) = path.file_name() {
                dialog = dialog.set_file_name(name.to_string_lossy());
            }
            if let Some(dir) = path.parent().filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            let picked = pollster::block_on(dialog.save_file()).map(|f| f.path().to_path_buf());
            Ok(Box::new(move |app: &mut App| {
                if let Some(p) = picked {
                    app.export_path = p.display().to_string();
                    // The dialog has already asked about replacing the file.
                    app.overwrite = p.exists();
                }
            }))
        });
    }

    pub fn export(&mut self, ui: &Context, stl: bool) {
        let mut path = PathBuf::from(self.export_path.trim());
        let overwrite = std::mem::take(&mut self.overwrite);
        let done = |path: PathBuf| -> Done {
            Box::new(move |app: &mut App| {
                app.notice = Some(Notice::Info(format!("Saved {}", path.display())));
            })
        };
        if stl {
            path.set_extension("stl");
            let (project, plate) = (self.project.clone(), self.plate);
            self.spawn(ui, "Writing STL", move |_| {
                project.export_stl(plate, &path, overwrite)?;
                Ok(done(path))
            });
        } else if let Some(sliced) = self.sliced.clone() {
            self.spawn(ui, "Writing print file", move |job| {
                sliced.export(&path, overwrite, job)?;
                Ok(done(path))
            });
        }
    }

    /// Exports every bed that has parts as its own STL, named after the bed and
    /// written beside the current export path. Empty beds are skipped.
    pub fn export_all_beds(&mut self, ui: &Context) {
        let base = PathBuf::from(self.export_path.trim());
        let dir = base
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let stem = base
            .file_stem()
            .map_or_else(|| "print".to_string(), |s| s.to_string_lossy().into_owned());
        let project = self.project.clone();
        let overwrite = std::mem::take(&mut self.overwrite);
        let mut used = BTreeSet::new();
        let beds: Vec<(usize, String)> = (0..project.plates())
            .filter(|&b| project.on_plate(b).next().is_some())
            .map(|b| {
                let safe: String = project.beds[b]
                    .name
                    .trim()
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                // Beds may share a name; their files must not.
                let mut name = safe.clone();
                while !used.insert(name.to_lowercase()) {
                    name = format!("{name}-{}", b + 1);
                }
                (b, name)
            })
            .collect();
        self.spawn(ui, "Writing STL for every bed", move |_| {
            let files: Vec<(usize, PathBuf)> = (beds.into_iter())
                .map(|(bed, name)| (bed, dir.join(format!("{stem}-{name}.stl"))))
                .collect();
            // All or nothing: refuse before the first file is written.
            if !overwrite && let Some((_, p)) = files.iter().find(|(_, p)| p.exists()) {
                return Err(sslicer_core::Error::Prep(format!(
                    "{} exists; tick overwrite to replace it",
                    p.display()
                )));
            }
            for (bed, path) in &files {
                project.export_stl(*bed, path, true)?;
            }
            let written = files.len();
            Ok(Box::new(move |app: &mut App| {
                app.notice = Some(Notice::Info(format!(
                    "Exported {written} {} as STL.",
                    if written == 1 { "bed" } else { "beds" }
                )));
            }))
        })
    }

    pub fn go_to(&mut self, ui: &Context, step: Step) {
        if self.draft.is_some() && step != Step::Support {
            self.apply_draft(ui);
        }
        self.step = step;
        self.plan = None;
        if matches!(self.tool, Tool::Drain | Tool::LayFlat) {
            self.tool = Tool::Move;
        }
    }

    pub fn can_open(&self, step: Step) -> bool {
        match step {
            Step::Import => true,
            Step::Export => self.sliced.is_some(),
            _ => !self.project.items.is_empty(),
        }
    }

    pub fn show_plate(&mut self, plate: usize) {
        if plate != self.plate {
            self.plate = plate;
            self.selected = self.project.on_plate(plate).next().map(|i| i.id);
            self.draft = None;
            self.anchors.clear();
            self.hole = None;
            self.orientations = None;
            self.drag = None;
            self.plan = None;
            self.clear_slices();
        }
    }

    pub fn focus_selected(&mut self) {
        if let Some(i) = self.selected.and_then(|id| self.info_of(id)) {
            let (c, s) = (i.bounds.center(), i.bounds.size().length());
            self.camera.focus(c, s);
        } else {
            self.camera = Camera::for_volume(self.printer.volume_mm);
        }
    }

    /// Sets a preset view; 0 is the default, as Home.
    pub fn set_view(&mut self, n: usize) {
        match n {
            0 => self.camera = Camera::for_volume(self.printer.volume_mm),
            n if n <= crate::camera::VIEWS.len() => {
                let (_, yaw, pitch) = crate::camera::VIEWS[n - 1];
                self.camera.look(yaw, pitch);
            }
            _ => {}
        }
    }

    /// Turns the part so that `normal` points down; one undo step.
    pub fn lay_flat(&mut self, id: u32, normal: Vec3) {
        if self
            .edit(|p| p.rotate(id, Quat::from_rotation_arc(normal, -Vec3::Z)))
            .is_some()
        {
            self.tool = Tool::Move;
        }
    }

    fn shortcuts(&mut self, ui: &Context) {
        let offer = self.recovery.as_ref().and_then(Recovery::offer);
        if self.dialog.is_some() || self.ask_quit || offer.is_some() && self.job.is_none() {
            return; // Keys belong to the open dialog.
        }
        let pressed = |m: Modifiers, k: Key| {
            ui.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(m, k)))
        };
        if pressed(Modifiers::NONE, Key::F1) {
            self.show_help = !self.show_help;
        }
        if ui.egui_wants_keyboard_input() {
            return; // Typing in a field.
        }
        let ctrl = Modifiers::COMMAND;
        if (pressed(ctrl | Modifiers::SHIFT, Key::Z) || pressed(ctrl, Key::Y)) && self.can_redo() {
            self.redo();
        }
        if pressed(ctrl, Key::Z) && self.can_undo() {
            self.undo();
        }
        for (key, (step, _)) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]
            .into_iter()
            .zip(STEPS)
        {
            if pressed(ctrl, key) && self.can_open(step) {
                self.go_to(ui, step);
            }
        }
        if pressed(Modifiers::NONE, Key::F) {
            self.focus_selected();
        }
        if pressed(Modifiers::NONE, Key::Home) {
            self.camera = Camera::for_volume(self.printer.volume_mm);
        }
        // Plain digits pick a preset view; the steps use Ctrl+digit.
        for (n, key) in [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ]
        .into_iter()
        .enumerate()
        {
            if pressed(Modifiers::NONE, key) {
                self.set_view(n);
            }
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            if self.job.is_some() {
                self.cancel();
            } else if matches!(self.tool, Tool::Drain | Tool::LayFlat) {
                self.tool = Tool::Move;
            } else if self.inspected_z().is_some() {
                self.toggle_inspect();
            } else if self.step == Step::Support && !self.anchors.is_empty() {
                self.anchors.clear();
            } else {
                self.notice = None;
            }
        }
        if pressed(Modifiers::NONE, Key::I) {
            self.toggle_inspect();
        }
        if self.layer_preview() || self.inspected_z().is_some() {
            // Shift moves five times as far.
            let mult: isize = if ui.input(|i| i.modifiers.shift) {
                5
            } else {
                1
            };
            for (key, by) in [
                (Key::ArrowUp, 1),
                (Key::ArrowDown, -1),
                (Key::PageUp, 10),
                (Key::PageDown, -10),
            ] {
                let by = by * mult;
                while pressed(Modifiers::NONE, key) {
                    match &self.sliced {
                        Some(s) if self.layer_preview() => {
                            self.layer = self.layer.saturating_add_signed(by).min(s.len() - 1);
                        }
                        _ => self.step_inspect(by),
                    }
                }
            }
        }
        if self.job.is_some() {
            return;
        }
        if pressed(ctrl | Modifiers::SHIFT, Key::S) {
            self.save_project(ui, true);
        }
        if pressed(ctrl, Key::S) {
            self.save_project(ui, false);
        }
        if pressed(ctrl, Key::O) {
            self.open_dialog(ui);
        }
        if self.step == Step::Prepare {
            for (key, tool) in [
                (Key::M, Tool::Move),
                (Key::R, Tool::Rotate),
                (Key::S, Tool::Scale),
                (Key::L, Tool::LayFlat),
            ] {
                if pressed(Modifiers::NONE, key) {
                    self.tool = tool;
                }
            }
        }
        if self.step == Step::Support {
            // Ctrl+A selects every contact; Enter applies the support edits.
            if pressed(ctrl, Key::A)
                && let Some(ids) = self
                    .anchor_set()
                    .map(|s| s.anchors.iter().map(|a| a.id).collect::<BTreeSet<u32>>())
            {
                self.anchors = ids;
            }
            if pressed(Modifiers::NONE, Key::Enter) && self.draft.is_some() {
                self.apply_draft(ui);
            }
        }
        if pressed(Modifiers::NONE, Key::Delete) {
            if self.tool == Tool::Drain {
                self.delete_hole(); // Never the whole part while working on holes.
            } else if self.step == Step::Support {
                if !self.anchors.is_empty() {
                    self.delete_anchors();
                }
            } else if let Some(id) = self.selected {
                self.edit(|p| p.remove(id));
            }
        }
        if pressed(ctrl, Key::D)
            && let Some(id) = self.selected
        {
            self.selected = self.edit(|p| p.duplicate(id)).or(self.selected);
        }
    }

    /// The whole window. Separate from `eframe::App` so tests can run it.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        self.queue.extend(dropped);
        self.next_import(&ctx);
        self.shortcuts(&ctx);
        // A hole draft ends with the tool or the part it belongs to.
        self.hole = self
            .hole
            .filter(|h| self.tool == Tool::Drain && self.selected == Some(h.part));
        self.top_bar(ui);
        self.status_bar(ui);
        self.side_panel(ui);
        egui::CentralPanel::no_frame().show(ui, |ui| self.main_area(ui));
        self.profile_dialog(&ctx);
        self.help(&ctx);
        self.recovery_dialog(&ctx);
        self.closing(&ctx);
        self.update_recovery(&ctx, false);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self) {
        // Normally all is saved or given up by now.
        let keep = self.has_changes();
        if let Some(r) = self.recovery.take() {
            r.close(keep);
        }
    }
}

impl Step {
    /// After an import, move on from the first step but do not jump back.
    fn max_import(self) -> Step {
        if self == Step::Import {
            Step::Prepare
        } else {
            self
        }
    }
}

fn overhang(mesh: &Mesh) -> f32 {
    mesh.triangles
        .iter()
        .map(|t| t.map(|i| mesh.vertices[i as usize]))
        .filter(|t| t.iter().all(|v| v.z > 0.05))
        .map(|[a, b, c]| (b - a).cross(c - a))
        .filter(|n| n.normalize_or_zero().z < -0.7072)
        .map(|n| n.length() * 0.5)
        .sum()
}

/// Core errors start in lower case; make them read as a sentence.
pub fn sentence(e: &str) -> String {
    let mut chars = e.chars();
    let first: String = chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    let dot = if e.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!("{first}{}{dot}", chars.as_str())
}

/// "5 minutes ago", in the largest unit that fits.
fn ago(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (n, unit) = match minutes {
        0 => return "less than a minute ago".into(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// The index after stepping `dir` through `count` positions, wrapping around.
fn step_index(i: usize, dir: isize, count: usize) -> usize {
    (i as isize + dir).rem_euclid(count.max(1) as isize) as usize
}

fn style(ctx: &Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 7.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        s.spacing.slider_width = 150.0;
        for font in s.text_styles.values_mut() {
            font.size *= 1.08;
        }
        let v = &mut s.visuals;
        v.selection.bg_fill = Color32::from_rgb(24, 104, 98);
        v.selection.stroke.color = Color32::WHITE;
        v.hyperlink_color = ACCENT;
        v.override_text_color = Some(Color32::from_gray(224));
        v.weak_text_color = Some(Color32::from_gray(165));
        v.slider_trailing_fill = true;
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use sslicer_core::profile::Profile;
    use std::time::Instant;

    /// An app that keeps its profiles away from the user's own.
    pub(crate) fn app() -> App {
        static DIR: std::sync::Once = std::sync::Once::new();
        DIR.call_once(|| {
            let dir = std::env::temp_dir().join(format!("sslicer-gui-{}-cfg", std::process::id()));
            // SAFETY: every test starts here, and the variable is only read
            // through std, which locks the environment.
            unsafe { std::env::set_var("SSLICER_CONFIG_DIR", dir) };
        });
        App::new(&Context::default())
    }

    /// Lets background work finish, drawing frames as the real window would.
    fn wait(h: &mut Harness<'_, App>) {
        let start = Instant::now();
        h.step();
        while h.state().job.is_some() || !h.state().queue.is_empty() {
            assert!(start.elapsed().as_secs() < 120, "job did not finish");
            std::thread::sleep(Duration::from_millis(20));
            h.step();
        }
        h.run_steps(2);
    }

    fn click(h: &mut Harness<'_, App>, label: &str) {
        h.get_by_label(label).click();
        wait(h);
    }

    #[test]
    fn settings_survive_reopening_and_reset() {
        let dir = std::env::temp_dir().join(format!("sslicer-gui-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.sslicer");
        let mut h = Harness::builder()
            .with_size([1280.0, 1600.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let app = h.state_mut();
        app.edit(|p| Ok(p.add("cube", sslicer_core::cube(20.0), 0)));
        app.step = Step::Prepare;
        app.hollow.min_cavity_mm3 = 7.0;
        app.params.sigma_film_kpa = 33.0;
        app.project_path = Some(path.clone());
        app.save_project(&Context::default(), false);
        wait(&mut h);
        assert!(h.state().settings() == h.state().saved_settings);

        click(&mut h, "Hollow and drain holes");
        click(&mut h, "Advanced hollowing");
        click(&mut h, "Reset to defaults");
        assert_eq!(h.state().hollow, HollowOptions::default());

        h.state_mut().params = SupportParams::default();
        h.state_mut().open_project(&Context::default(), path);
        wait(&mut h);
        assert_eq!(h.state().hollow.min_cavity_mm3, 7.0);
        assert_eq!(h.state().params.sigma_film_kpa, 33.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn guided_flow_by_clicking() {
        let dir = std::env::temp_dir().join(format!("sslicer-gui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("ball.stl");
        sslicer_core::export_stl(&sslicer_core::uv_sphere(8.0, 48, 24), &model).unwrap();

        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), {
                let mut app = app();
                app.printer.px = [1704, 864]; // Coarser, so the test is fast.
                app.resin.layer_height = 0.1;
                app
            });
        wait(&mut h);
        // Later steps are closed until there is something to work on.
        h.get_by_label("4  Slice").click();
        h.run_steps(2);
        assert!(h.state().step == Step::Import);

        h.state_mut().import_path = "/no/such/file.stl".into();
        h.run_steps(2);
        click(&mut h, "Open");
        assert!(matches!(h.state().notice, Some(Notice::Error(_))));

        h.state_mut().import_path = model.display().to_string();
        h.run_steps(2);
        click(&mut h, "Open");
        assert!(h.state().step == Step::Prepare);
        assert_eq!(h.state().project.items.len(), 1);

        click(&mut h, "Hollow and drain holes");
        h.run_steps(20); // The section opens with an animation.
        let solid = h.state().info[0].volume_ml;
        click(&mut h, "Hollow part");
        assert!(h.state().info[0].volume_ml < solid * 0.8);
        click(&mut h, "Undo");
        assert_eq!(h.state().info[0].volume_ml, solid);
        click(&mut h, "Redo");
        assert!(h.state().info[0].volume_ml < solid * 0.8);
        // Hollowing leaves the surface alone; the holes are a step of their own.
        assert!(h.state().item().unwrap().holes.is_empty());
        click(&mut h, "Auto generate drain holes");
        assert_eq!(h.state().item().unwrap().holes.len(), 2);

        click(&mut h, "Next: Support");
        click(&mut h, "Generate supports");
        let contacts = h.state().anchor_set().unwrap().anchors.len();
        assert!(contacts > 5);

        // Delete one contact, then leave the step: the edit is applied.
        let id = h.state().anchor_set().unwrap().anchors[0].id;
        h.state_mut().anchors = [id].into();
        h.run_steps(2);
        click(&mut h, "Delete");
        assert!(h.state().draft.is_some());
        click(&mut h, "Next: Slice");
        assert!(h.state().draft.is_none());
        let built = h.state().item().unwrap().supports.clone().unwrap();
        assert_eq!(built.set.anchors.len(), contacts - 1);

        click(&mut h, "Slice this plate");
        assert!(h.state().sliced.is_some());
        click(&mut h, "Next: Export");
        let out = dir.join("ball.goo");
        h.state_mut().export_path = out.display().to_string();
        h.run_steps(2);
        click(&mut h, "Save print file");
        assert!(out.is_file());
        click(&mut h, "Save print file");
        assert!(matches!(h.state().notice, Some(Notice::Error(_))));
        click(&mut h, "Replace the existing file");
        click(&mut h, "Save print file");
        assert!(matches!(h.state().notice, Some(Notice::Info(_))));

        // Save, change, open again.
        let saved = dir.join("ball.sslicer");
        h.state_mut().project_path = Some(saved.clone());
        click(&mut h, "Save project");
        assert!(!h.state().unsaved && saved.is_file());
        h.state_mut().edit(|p| {
            let id = p.items[0].id;
            p.remove(id)
        });
        assert!(h.state().unsaved && h.state().project.items.is_empty());
        let ctx = h.ctx.clone();
        h.state_mut().import(&ctx, vec![saved]);
        wait(&mut h);
        if let Some(Notice::Error(e)) = &h.state().notice {
            panic!("{e}");
        }
        let opened = h.state().item().unwrap().supports.clone().unwrap();
        assert_eq!(opened.set.anchors.len(), contacts - 1);
        assert!(!h.state().unsaved);
        assert_eq!(h.state().resin.layer_height, 0.1);
        h.state_mut().step = Step::Slice;
        h.run_steps(2);
        click(&mut h, "Slice this plate");

        // Closing asks only when there is something to lose.
        let ask_close = |h: &mut Harness<'_, App>| {
            let root = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
            root.or_default().events.push(egui::ViewportEvent::Close);
            h.run_steps(1);
            h.state().ask_quit
        };
        assert!(!ask_close(&mut h));
        h.state_mut().unsaved = true;
        assert!(ask_close(&mut h));
        h.run_steps(3); // The dialog measures itself first.
        click(&mut h, "Keep working");
        assert!(!h.state().ask_quit && h.state().unsaved);

        // Discarding also covers changed settings, which `unsaved` does not track.
        h.state_mut().hollow.min_cavity_mm3 += 1.0;
        assert!(ask_close(&mut h));
        h.run_steps(3);
        h.get_by_label("Close without saving").click();
        h.run_steps(1);
        assert!(!ask_close(&mut h));

        // Changing the model makes the slice invalid.
        click(&mut h, "Undo");
        assert!(h.state().sliced.is_none());
        assert!(h.state().step == Step::Slice);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn inspecting_by_keyboard_changes_only_the_view() {
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), {
                let mut app = app();
                app.resin.layer_height = 0.1;
                app.edit(|p| {
                    p.add("box", sslicer_core::hollow_box(20.0, 14.0), 0);
                    Ok(())
                });
                app.selected = Some(app.project.items[0].id);
                app.step = Step::Prepare;
                app.unsaved = false;
                app
            });
        let mesh = h.state().project.items[0].mesh.clone();
        let key = |h: &mut Harness<'_, App>, k| {
            h.key_press(k);
            h.run_steps(3);
            h.state().inspected_z()
        };
        h.run_steps(2);
        assert_eq!(h.state().clip_z(), f32::MAX);

        let start = key(&mut h, Key::I).unwrap();
        assert!((start - 10.1).abs() < 1e-3, "{start}");
        assert!((key(&mut h, Key::ArrowUp).unwrap() - 10.2).abs() < 1e-3);
        assert!((key(&mut h, Key::PageDown).unwrap() - 9.2).abs() < 1e-3);
        for _ in 0..12 {
            key(&mut h, Key::PageUp);
        }
        assert_eq!(h.state().inspected_z(), Some(20.0));

        // The section's slider steps one layer per arrow key once it has focus.
        h.get_by_role(egui::accesskit::Role::Slider).focus();
        h.run_steps(2);
        assert!((key(&mut h, Key::ArrowDown).unwrap() - 19.9).abs() < 1e-3);
        h.get_by_label("Down").click();
        h.run_steps(2);
        assert!((h.state().inspected_z().unwrap() - 19.8).abs() < 1e-3);

        // Typed heights are kept as typed, and limited to the part.
        for (typed, z) in [("5.03", 5.03), ("999", 20.0), ("-4", 0.0)] {
            let field = h.get_all_by_role(egui::accesskit::Role::SpinButton);
            field.into_iter().next_back().unwrap().focus();
            h.run_steps(2);
            h.key_press_modifiers(Modifiers::COMMAND, Key::A);
            h.event(egui::Event::Text(typed.into()));
            h.run_steps(2);
            assert_eq!(key(&mut h, Key::Enter), Some(z));
        }

        let before = h.state().camera;
        while h.ctx.memory(|m| m.focused().is_some()) {
            key(&mut h, Key::Escape);
        }
        if h.state().inspected_z().is_some() {
            key(&mut h, Key::Escape);
        }
        assert_eq!(h.state().inspected_z(), None);
        assert_eq!(h.state().clip_z(), f32::MAX);
        assert_eq!(h.state().camera.eye(), before.eye());
        assert!(Arc::ptr_eq(&mesh, &h.state().project.items[0].mesh));
        assert!(!h.state().unsaved);
    }

    #[test]
    fn cancelling_drops_the_result() {
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let ctx = h.ctx.clone();
        h.state_mut().spawn_edit(
            &ctx,
            "Testing",
            |p, _| {
                std::thread::sleep(Duration::from_millis(200));
                p.add("cube", sslicer_core::cube(5.0), 0);
                Ok(())
            },
            |_, ()| {},
        );
        h.step();
        h.get_by_label("Cancel").click();
        h.run_steps(2);
        assert!(h.state().job.is_none());
        std::thread::sleep(Duration::from_millis(300));
        h.run_steps(2);
        assert!(h.state().project.items.is_empty());
    }

    #[test]
    fn unsaved_work_survives_a_crash() {
        let dir = std::env::temp_dir().join(format!("sslicer-gui-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let copies = dir.join("recovery");
        let start = || {
            let mut app = app();
            app.recovery = Some(Recovery::start(&copies).unwrap());
            let mut h = Harness::builder()
                .with_size([1280.0, 800.0])
                .build_ui_state(|ui, app: &mut App| app.show(ui), app);
            h.run_steps(4); // A dialog measures itself first.
            h
        };
        let files = || {
            let files = std::fs::read_dir(&copies).unwrap();
            let names = files.map(|f| f.unwrap().file_name().into_string().unwrap());
            names.filter(|n| n.ends_with(EXTENSION)).count()
        };
        // Draws frames until the copies are as many as expected.
        let settle = |h: &mut Harness<'_, App>, want: usize| {
            let begin = Instant::now();
            h.state_mut().recovery.as_mut().unwrap().make_due();
            h.step();
            while files() != want || h.state().recovery.as_ref().unwrap().is_writing() {
                assert!(begin.elapsed().as_secs() < 20, "{} copies", files());
                std::thread::sleep(Duration::from_millis(20));
                h.step();
            }
        };
        let offered = |h: &Harness<'_, App>| h.query_by_label("Restore unsaved work?").is_some();

        // A saved project with later changes: a second part, moved contacts.
        let mut h = start();
        assert!(!offered(&h));
        let path = dir.join("mine.sslicer");
        h.state_mut().project_path = Some(path.clone());
        h.state_mut().edit(|p| {
            let id = p.add("ball", sslicer_core::uv_sphere(5.0, 24, 16), 0);
            p.generate_supports(id, SupportParams::default())
        });
        let ctx = h.ctx.clone();
        h.state_mut().save_project(&ctx, false);
        wait(&mut h);
        settle(&mut h, 0);
        let saved = std::fs::read(&path).unwrap();
        h.state_mut()
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(5.0), 0)));
        let ball = h.state().project.items[0].id;
        h.state_mut().selected = Some(ball);
        let mut anchors = 0;
        h.state_mut().edit_anchors(|set| {
            set.delete(set.anchors[0].id);
            anchors = set.anchors.len();
        });
        settle(&mut h, 1);
        assert_eq!(std::fs::read(&path).unwrap(), saved);

        // Nothing new, so nothing is written again; another window sees no copy.
        let copy = |h: &Harness<'_, App>| h.state().recovery.as_ref().unwrap().file();
        let written =
            |h: &Harness<'_, App>| std::fs::metadata(copy(h)).unwrap().modified().unwrap();
        let before = written(&h);
        settle(&mut h, 1);
        assert_eq!(written(&h), before);
        assert!(!offered(&start()));

        // After a crash the work is offered, now or at a later start.
        drop(h);
        let mut h = start();
        assert!(offered(&h));
        click(&mut h, "Ask again next time");
        assert!(!offered(&h) && h.state().project.items.is_empty());
        drop(h);
        for _ in 0..2 {
            // The second time it crashes right after restoring.
            let mut h = start();
            click(&mut h, "Restore");
            assert!(!offered(&h) && h.state().has_changes());
            let app = h.state();
            assert_eq!(app.project_path.as_ref(), Some(&path));
            assert_eq!(app.project.items.len(), 2);
            let supports = app.project.items[0].supports.as_ref().unwrap();
            assert_eq!(supports.set.anchors.len(), anchors);
            assert_eq!(std::fs::read(&path).unwrap(), saved);
        }

        // Saving makes the copy needless.
        let mut h = start();
        click(&mut h, "Restore");
        let ctx = h.ctx.clone();
        h.state_mut().save_project(&ctx, false);
        wait(&mut h);
        assert_ne!(std::fs::read(&path).unwrap(), saved);
        settle(&mut h, 0);

        // So does closing normally; an unexpected end of the window keeps it.
        for lost in [false, true] {
            h.state_mut()
                .edit(|p| Ok(p.add("cube", sslicer_core::cube(5.0), 0)));
            settle(&mut h, 1);
            h.state_mut().unsaved = lost;
            eframe::App::on_exit(h.state_mut());
            assert_eq!(files(), usize::from(lost));
            h = start();
            assert_eq!(offered(&h), lost);
        }
        click(&mut h, "Delete the copy");
        assert!(!offered(&h) && files() == 0);

        // A failure is shown.
        std::fs::remove_dir_all(&copies).unwrap();
        h.state_mut()
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(5.0), 0)));
        h.state_mut().recovery.as_mut().unwrap().make_due();
        let begin = Instant::now();
        while !matches!(&h.state().notice, Some(Notice::Error(e)) if e.contains("recovery copy")) {
            assert!(begin.elapsed().as_secs() < 20, "no message");
            std::thread::sleep(Duration::from_millis(20));
            h.step();
        }
        drop(h);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn save_and_close_waits_for_the_running_job() {
        let dir = std::env::temp_dir().join(format!("sslicer-gui-quit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.sslicer");
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        h.state_mut().project_path = Some(path.clone());
        h.state_mut()
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(5.0), 0)));

        // Asks to close and answers the question.
        let quit = |h: &mut Harness<'_, App>, answer: &str| {
            let root = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
            root.or_default().events.push(egui::ViewportEvent::Close);
            h.run_steps(4); // The dialog measures itself first.
            h.get_by_label(answer).click();
            h.run_steps(2);
            assert!(!h.state().ask_quit);
        };
        // The same while a job runs, which ends only after the answers.
        let quit_during_job = |h: &mut Harness<'_, App>, answers: &[&str]| {
            let ctx = h.ctx.clone();
            let (release, held) = mpsc::channel::<()>();
            h.state_mut().spawn_edit(
                &ctx,
                "Testing",
                move |p, _| {
                    let _ = held.recv();
                    p.add("late", sslicer_core::cube(5.0), 0);
                    Ok(())
                },
                |_, ()| {},
            );
            answers.iter().for_each(|a| quit(h, a));
            assert!(h.state().job.as_ref().is_some_and(|j| j.label == "Testing"));
            drop(release);
        };
        // Finishes all work; true when that closes the window.
        let closes = |h: &mut Harness<'_, App>| {
            let start = Instant::now();
            loop {
                h.step();
                let root = &h.output().viewport_output[&egui::ViewportId::ROOT];
                if root.commands.contains(&egui::ViewportCommand::Close) {
                    return true;
                }
                if h.state().job.is_none() && !h.state().quit_after_save {
                    return false;
                }
                assert!(start.elapsed().as_secs() < 20, "neither saved nor closed");
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        // Changing one's mind calls it off, also for the next normal save.
        quit_during_job(&mut h, &["Save and close", "Keep working"]);
        assert!(!closes(&mut h) && !path.exists());
        let ctx = h.ctx.clone();
        h.state_mut().save_project(&ctx, false);
        assert!(!closes(&mut h) && path.exists());

        // The result of the job is in the file.
        h.state_mut().unsaved = true;
        quit_during_job(&mut h, &["Save and close"]);
        assert!(closes(&mut h) && !h.state().unsaved);
        assert_eq!(Project::open(&path).unwrap().0.items.len(), 3);

        // Cancelling the job calls it off too.
        h.state_mut().unsaved = true;
        quit_during_job(&mut h, &["Save and close"]);
        h.state_mut().cancel();
        assert!(!closes(&mut h) && h.state().unsaved);

        // Open support edits stop the save, and nothing stays pending.
        h.state_mut().draft = Some(Draft {
            part: 0,
            set: SupportSet::new(SupportParams::default()),
            history: History::new(),
        });
        quit(&mut h, "Save and close");
        assert!(!closes(&mut h) && h.state().draft.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn closing_asks_while_a_job_runs() {
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let start = |h: &mut Harness<'_, App>| {
            let ctx = h.ctx.clone();
            let (release, held) = mpsc::channel::<()>();
            h.state_mut().spawn(&ctx, "Testing", move |_| {
                let _ = held.recv();
                Ok(Box::new(|_: &mut App| {}))
            });
            release
        };
        let ask_close = |h: &mut Harness<'_, App>| {
            let root = h.input_mut().viewports.entry(egui::ViewportId::ROOT);
            root.or_default().events.push(egui::ViewportEvent::Close);
            h.run_steps(4); // The dialog measures itself first.
            h.state().ask_quit
        };
        let told_to_close = |h: &Harness<'_, App>| {
            let root = &h.output().viewport_output[&egui::ViewportId::ROOT];
            root.commands.contains(&egui::ViewportCommand::Close)
        };

        // Nothing is unsaved, but the result of the job would be lost.
        h.state_mut()
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(5.0), 0)));
        h.state_mut().unsaved = false;
        assert!(!ask_close(&mut h));
        let _held = start(&mut h);
        assert!(ask_close(&mut h));

        // Keys belong to the dialog: Escape leaves the job alone.
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(!h.state().ask_quit && h.state().job.is_some());

        // Closing without saving stops the job, and the window may go.
        assert!(ask_close(&mut h));
        h.get_by_label("Close without saving").click();
        h.step();
        assert!(told_to_close(&h) && h.state().job.is_none());
        assert!(!ask_close(&mut h));

        // Without a part there is nothing to save, so waiting is enough.
        h.state_mut().project = Project::default();
        let held = start(&mut h);
        assert!(ask_close(&mut h));
        h.get_by_label("Save and close").click();
        h.run_steps(2);
        assert!(h.state().job.is_some());
        drop(held);
        let since = Instant::now();
        while !told_to_close(&h) {
            assert!(since.elapsed().as_secs() < 20, "did not close");
            std::thread::sleep(Duration::from_millis(20));
            h.step();
        }
        assert!(!ask_close(&mut h));
    }

    #[test]
    fn overlapping_parts_warn_once() {
        let mut app = app();
        app.step = Step::Prepare;
        let (_, b) = app
            .edit(|p| {
                let a = p.add("table", sslicer_core::cube(15.0), 0);
                let b = p.add("block", sslicer_core::cube(15.0), 0);
                p.move_by(b, 20.0, 0.0)?; // 5 mm apart
                Ok((a, b))
            })
            .unwrap();
        let overlaps = |app: &App| {
            app.problems()
                .iter()
                .filter(|p| p.text.contains("may overlap"))
                .count()
        };
        assert_eq!(overlaps(&app), 0, "5 mm apart must not warn");
        app.edit(|p| p.move_by(b, -10.0, 0.0)).unwrap(); // 5 mm into each other
        let hits: Vec<_> = app
            .problems()
            .into_iter()
            .filter(|p| p.text.contains("may overlap"))
            .collect();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.contains("table") && hits[0].text.contains("block"));
        app.edit(|p| {
            p.add_bed(None); // A second bed for the block.
            p.move_to_bed(b, 1)
        })
        .unwrap();
        assert_eq!(overlaps(&app), 0, "different beds must not warn");
    }

    #[test]
    fn problem_stepping_wraps() {
        let mut app = app();
        // Three unreachable contacts: Next visits three positions, then wraps.
        let (a, b) = ((1, ProblemKind::Unrouted), (2, ProblemKind::Unrouted));
        let seen: Vec<usize> = (0..4).map(|_| app.cycle_problem(a, 1, 3)).collect();
        assert_eq!(seen, [0, 1, 2, 0]);
        // Another part has its own position; backwards starts at the last.
        assert_eq!(app.cycle_problem(b, -1, 5), 4);
        assert_eq!(app.cycle_problem(a, 1, 3), 1);
    }

    /// A slab on a post with two pegs that start in mid-air.
    fn table() -> Mesh {
        let mut m = Mesh::default();
        for (size, at) in [
            ([6.0, 6.0, 20.0], [0.0, 0.0, 0.0]),
            ([30.0, 30.0, 3.0], [0.0, 0.0, 19.0]),
            ([3.0, 3.0, 9.0], [12.0, 12.0, 11.0]),
            ([3.0, 3.0, 5.0], [-12.0, 12.0, 15.0]),
        ] {
            let t = glam::Affine3A::from_scale_rotation_translation(
                size.into(),
                Quat::IDENTITY,
                at.into(),
            );
            let part = sslicer_core::cube(1.0).transformed(&sslicer_core::Transform(t));
            sslicer_core::support::geom::append(&mut m, &part);
        }
        m
    }

    fn table_app(size: [f32; 2], step: Step) -> Harness<'static, App> {
        let mut h = Harness::builder()
            .with_size(size)
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let app = h.state_mut();
        app.printer.px = [1704, 864];
        app.resin.layer_height = 0.1;
        app.selected = app.edit(|p| Ok(p.add("table", table(), 0)));
        app.step = step;
        h.run_steps(3);
        h
    }

    #[test]
    fn main_buttons_stay_on_screen() {
        for size in [[1280.0, 800.0], [900.0, 560.0]] {
            let mut h = table_app(size, Step::Import);
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size.into());
            let seen = |h: &Harness<'_, App>, label: &str| {
                let r = h.get_by_label(label).rect(); // Panics on a double.
                assert!(window.contains_rect(r), "{size:?} {label}: {r}");
                // Not squeezed beside another button either.
                assert!(r.width() > r.height(), "{size:?} {label}: {r}");
            };
            seen(&h, "Choose files");
            seen(&h, "Next: Prepare");
            click(&mut h, "Next: Prepare");
            seen(&h, "Next: Support");
            click(&mut h, "Next: Support");
            h.get_by_label("Advanced").click();
            h.run_steps(20);
            seen(&h, "Generate supports");
            seen(&h, "Next: Slice");
            click(&mut h, "Generate supports");
            seen(&h, "Generate again");
            h.state_mut().toggle_inspect();
            h.run_steps(3);
            seen(&h, "View");
            seen(&h, "Up");
            h.state_mut().toggle_inspect();
            // One contact in the air.
            h.state_mut().edit_anchors(|s| {
                s.add(Vec3::new(60.0, 0.0, 20.0));
            });
            h.run_steps(2);
            seen(&h, "Apply edits");
            seen(&h, "Discard edits");
            seen(&h, "Next: Slice");
            click(&mut h, "Apply edits");
            seen(&h, "1 problem");
            seen(&h, "Next: Slice");
            click(&mut h, "Next: Slice");
            seen(&h, "1 problem");
            seen(&h, "Slice this plate");
            click(&mut h, "Slice this plate");
            seen(&h, "Slice again");
            seen(&h, "Next: Export");
            let view = h.get_by_label("3D view of the plate").rect();
            assert!(view.width() >= 240.0, "{size:?}: {view}");
            click(&mut h, "Next: Export");
            seen(&h, "1 problem");
            seen(&h, "Save print file");
            let view = h.get_by_label("3D view of the plate").rect();
            assert!(view.width() >= 240.0, "{size:?}: {view}");
        }
    }

    #[test]
    fn problems_are_stepped_through_without_holding_the_view() {
        let mut h = table_app([1280.0, 1200.0], Step::Support);
        click(&mut h, "Generate supports");
        let mut bad = Vec::new();
        h.state_mut().edit_anchors(|s| {
            bad = [50.0, 55.0, 60.0]
                .map(|x| s.add(Vec3::new(x, 0.0, 20.0)))
                .into();
        });
        h.run_steps(2);
        click(&mut h, "Apply edits");
        // Nothing moves or gets selected before a click.
        assert!(h.state().anchors.is_empty());
        let mut seen = Vec::new();
        for _ in 0..4 {
            h.get_by_label("Next").click();
            h.run_steps(2);
            seen.extend(h.state().anchors.iter().copied());
        }
        assert_eq!(seen, [bad[0], bad[1], bad[2], bad[0]]);
        h.get_by_label("1 of 3");
        // The view can be turned away again.
        h.state_mut().set_view(1);
        let eye = h.state().camera.eye();
        h.run_steps(3);
        assert_eq!(h.state().camera.eye(), eye);
    }

    #[test]
    fn layer_slider_ticks_and_steps() {
        let mut h = table_app([1280.0, 800.0], Step::Slice);
        click(&mut h, "Slice this plate");
        let layers: Vec<usize> = (h.state().sliced.as_ref().unwrap().islands.iter())
            .map(|(_, i)| i.layer as usize)
            .collect();
        assert_eq!(layers, [110, 150]);
        let slider = h.get_by_role(egui::accesskit::Role::Slider).rect();
        assert!(slider.height() >= 500.0, "{slider}");
        for layer in [150, 110] {
            click(&mut h, &format!("Problem at layer {}", layer + 1));
            assert_eq!(h.state().layer, layer);
        }
        click(&mut h, "+");
        assert_eq!(h.state().layer, 111);
        click(&mut h, "-");
        click(&mut h, "-");
        assert_eq!(h.state().layer, 109);
        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowUp);
        h.run_steps(2);
        assert_eq!(h.state().layer, 114);
        let last = h.state().sliced.as_ref().unwrap().len() - 1;
        h.state_mut().layer = last - 2;
        h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowUp);
        h.run_steps(2);
        assert_eq!(h.state().layer, last);
        // Pressing near the top of the slider goes near the last layer.
        h.state_mut().layer = 0;
        h.run_steps(2);
        let at = slider.center_top() + egui::vec2(0.0, slider.height() * 0.1);
        press(&mut h, at, egui::PointerButton::Primary);
        let share = h.state().layer as f32 / last as f32;
        assert!((share - 0.9).abs() < 0.03, "{share}");
    }

    fn press(h: &mut Harness<'_, App>, pos: egui::Pos2, button: egui::PointerButton) {
        h.event(egui::Event::PointerMoved(pos));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.run_steps(1);
        }
        h.run_steps(2);
    }

    #[test]
    fn laying_flat_and_view_keys() {
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let app = h.state_mut();
        let id = app
            .edit(|p| Ok(p.add("cube", sslicer_core::cube(20.0), 0)))
            .unwrap();
        app.step = Step::Prepare;
        app.edit(|p| p.rotate(id, Quat::from_rotation_x(30f32.to_radians())));
        let tilted = h.state().info[0].bounds;
        assert!(tilted.size().z > 25.0);
        h.run_steps(2);
        h.key_press(Key::Num3); // Front: the tilted front side faces the viewer.
        h.key_press(Key::L);
        h.run_steps(2);
        assert!(h.state().tool == Tool::LayFlat);
        let view = h.get_by_label("3D view of the plate").rect();
        let c = tilted.center();
        let at = h.state().camera.project(view, c + Vec3::new(3.0, 0.0, 2.0));
        press(&mut h, at.unwrap(), egui::PointerButton::Primary);
        let b = h.state().info[0].bounds;
        assert!(
            (b.size().z - 20.0).abs() < 0.01 && b.min.z.abs() < 0.01,
            "{b:?}"
        );
        assert!(h.state().tool == Tool::Move);
        click(&mut h, "Undo");
        assert_eq!(h.state().info[0].bounds.size(), tilted.size());

        // Digits typed in a field are not views.
        let eye = h.state().camera.eye();
        let field = h.get_all_by_role(egui::accesskit::Role::SpinButton);
        field.last().unwrap().focus();
        h.run_steps(2);
        h.key_press(Key::Num1);
        h.run_steps(2);
        assert_eq!(h.state().camera.eye(), eye);

        // The tool ends with the step.
        h.state_mut().tool = Tool::LayFlat;
        let ctx = h.ctx.clone();
        h.state_mut().go_to(&ctx, Step::Support);
        assert!(h.state().tool == Tool::Move);
    }

    #[test]
    fn contacts_by_right_click_and_keys() {
        let mut h = table_app([1280.0, 800.0], Step::Support);
        click(&mut h, "Generate supports");
        h.key_press(Key::Num2); // From below, where the contacts are.
        h.run_steps(2);
        let count = |h: &Harness<'_, App>| h.state().anchor_set().unwrap().anchors.len();
        let all = count(&h);
        let view = h.get_by_label("3D view of the plate").rect();
        let app = h.state();
        let at = (app.anchor_set().unwrap().anchors.iter())
            .filter_map(|a| app.camera.project(view, a.pos))
            .find(|p| view.shrink(30.0).contains(*p))
            .unwrap();
        // A right drag turns the view only.
        let (eye, right) = (app.camera.eye(), egui::PointerButton::Secondary);
        let button = |h: &mut Harness<'_, App>, pos, pressed| {
            h.event(egui::Event::PointerButton {
                pos,
                button: right,
                pressed,
                modifiers: Modifiers::NONE,
            });
            h.run_steps(1);
        };
        h.event(egui::Event::PointerMoved(at));
        button(&mut h, at, true);
        h.event(egui::Event::PointerMoved(at + egui::vec2(40.0, 10.0)));
        h.run_steps(1);
        button(&mut h, at + egui::vec2(40.0, 10.0), false);
        assert!(h.state().camera.eye() != eye);
        assert!(h.state().draft.is_none());

        h.key_press(Key::Num0);
        h.key_press(Key::Num2);
        h.run_steps(2);
        press(&mut h, view.left_top() + egui::vec2(9.0, 9.0), right);
        assert!(h.state().draft.is_none(), "nothing there");
        press(&mut h, at, right);
        assert_eq!(count(&h), all - 1);
        assert!(h.state().draft.is_some());
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert_eq!(count(&h), all);
        // Undo with nothing left closes the draft.
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert!(h.state().draft.is_none());

        // Esc clears the selection first, then the notice.
        h.state_mut().notice = Some(Notice::Info("x".into()));
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.run_steps(2);
        assert_eq!(h.state().anchors.len(), all);
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().anchors.is_empty() && h.state().notice.is_some());
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().notice.is_none());

        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.key_press(Key::Delete);
        h.run_steps(2);
        assert_eq!(count(&h), 0);
        h.key_press(Key::Enter);
        wait(&mut h);
        assert!(h.state().draft.is_none());
        assert_eq!(count(&h), 0);
    }

    #[test]
    fn support_settings_are_grouped_and_marked() {
        let mut h = table_app([1280.0, 2400.0], Step::Support);
        h.get_by_label("Advanced").click();
        h.run_steps(20);
        for group in [
            "Contact tip",
            "Bars",
            "Lattice",
            "Foot and raft",
            "Strength and detection",
        ] {
            // "Bars" and "Lattice" are also modes, higher up.
            h.get_all_by_label(group).last().unwrap().click();
            h.run_steps(20);
        }
        let spins =
            |h: &Harness<'_, App>| h.get_all_by_role(egui::accesskit::Role::SpinButton).count();
        assert_eq!(spins(&h), 33); // And the bracing list and one checkbox.
        h.get_by_label("Lattice cell");
        h.state_mut().params.tip_diameter_mm += 0.1;
        h.run_steps(3);
        h.get_by_label("Contact tip (1 changed)");
        assert_eq!(h.get_all_by_label_contains("changed)").count(), 1);
        click(&mut h, "Reset");
        let default = SupportParams::preset(h.state().preset).with_film(h.state().printer.film);
        assert!(h.state().params == default);
        h.state_mut().params.tip_diameter_mm += 0.1;
        h.run_steps(2);
        click(&mut h, "Heavy");
        assert!(h.query_by_label_contains("changed)").is_none());
        click(&mut h, "Tree");
        h.run_steps(20);
        assert_eq!(spins(&h), 25);
        assert!(h.query_by_label("Lattice cell").is_none());
    }

    /// Types into a number field of the profile window.
    fn type_number(h: &mut Harness<'_, App>, label: &str, text: &str) {
        h.get_all_by_role_and_label(egui::Role::SpinButton, label)
            .last()
            .unwrap()
            .click();
        h.run_steps(3);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
        h.key_press(Key::Enter);
        h.run_steps(3);
    }

    fn menu(h: &mut Harness<'_, App>, kind: &str, item: &str) {
        click(h, kind);
        h.run_steps(3);
        click(h, item);
        h.run_steps(12); // The window measures itself first.
    }

    #[test]
    fn profiles_can_be_edited_and_deleted() {
        let mut h = Harness::builder()
            .with_size([1280.0, 900.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        wait(&mut h);

        // Editing a built-in resin makes a copy; bad values cannot be saved.
        let built_in = h.state().resin.clone();
        menu(&mut h, "Resin profile", "Edit resin");
        type_number(&mut h, "Exposure", "0");
        h.get_by_label("Exposure must be between 0.01 and 600 s.");
        click(&mut h, "Save profile");
        assert!(h.state().dialog.is_some());
        assert_eq!(h.state().resin, built_in);
        type_number(&mut h, "Exposure", "3.5");
        click(&mut h, "Save profile");
        assert!(h.state().dialog.is_none());
        let mine = h.state().resin.clone();
        assert_eq!(
            (mine.name.as_str(), mine.exposure),
            ("Standard 50µm (copy)", 3.5)
        );
        assert!(h.state().resins.contains(&built_in));

        // The same for a printer: the bed changes with it.
        menu(&mut h, "Printer profile", "Edit printer");
        type_number(&mut h, "Build height", "120");
        click(&mut h, "Save profile");
        let printer = h.state().printer.clone();
        assert_eq!(printer.volume_mm[2], 120.0);
        assert_eq!(printer.base.as_deref(), Some("elegoo-mars-5-ultra"));

        // Editing the copy changes it in place, and reset brings back the original.
        menu(&mut h, "Printer profile", "Edit printer");
        click(&mut h, "Reset to built-in");
        click(&mut h, "Save profile");
        assert_eq!(h.state().printer.id, printer.id);
        assert_eq!(h.state().printer.volume_mm[2], 165.0);

        // Esc leaves everything alone.
        menu(&mut h, "Printer profile", "New printer");
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert!(h.state().dialog.is_none());
        assert_eq!(h.state().printer.id, printer.id);

        // After a restart both are there.
        let again = app();
        assert!(again.resins.contains(&mine));
        assert!(again.printers.iter().any(|p| p.id == printer.id));

        // Deleting the ones in use falls back to what they were copied from.
        for (kind, item) in [
            ("Printer profile", "Delete printer"),
            ("Resin profile", "Delete resin"),
        ] {
            menu(&mut h, kind, item);
            click(&mut h, "Delete profile");
            let Some(Notice::Info(text)) = &h.state().notice else {
                panic!("no notice");
            };
            assert!(text.starts_with("Deleted") && text.contains("Now using"));
        }
        assert_eq!(h.state().printer.id, "elegoo-mars-5-ultra");
        assert_eq!(h.state().resin, built_in);
        assert!(!app().resins.contains(&mine));
        // Built-in ones cannot be deleted.
        menu(&mut h, "Resin profile", "Delete resin");
        assert!(h.state().dialog.is_none());
    }

    /// Every feature together: beds, profiles, settings, inspector, holes,
    /// save, reload and export.
    #[test]
    fn whole_job_survives_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("sslicer-gui-all-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("job.sslicer");
        let harness = || {
            Harness::builder()
                .with_size([1280.0, 1600.0])
                .build_ui_state(|ui, app: &mut App| app.show(ui), app())
        };
        let mut h = harness();
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let first = app
            .edit(|p| Ok(p.add("a", sslicer_core::cube(20.0), 0)))
            .unwrap();
        click(&mut h, "+ Bed");
        let app = h.state_mut();
        assert_eq!(app.plate, 1);
        let second = app
            .edit(|p| Ok(p.add("b", sslicer_core::cube(10.0), 1)))
            .unwrap();

        // Profiles of its own: tests share one config folder.
        let app = h.state_mut();
        let other = app
            .printers
            .iter()
            .find(|p| p.id != app.printer.id && p.is_builtin());
        app.set_printer(other.unwrap().clone());
        let fit = sslicer_core::profile::resins_for(&app.resins, &app.printer);
        let resin = fit.into_iter().find(|r| !r.name.starts_with("Standard"));
        app.resin = resin.unwrap().clone();
        h.run_steps(2);

        menu(&mut h, "Resin profile", "Duplicate resin");
        type_number(&mut h, "Layer height", "0.1");
        click(&mut h, "Save profile");
        menu(&mut h, "Printer profile", "Edit printer");
        type_number(&mut h, "Build height", "120");
        click(&mut h, "Save profile");

        // Settings, holes (two automatic, one removed, one by hand), supports.
        let app = h.state_mut();
        app.show_plate(0);
        app.selected = Some(first);
        app.params.sigma_film_kpa = 33.0;
        app.hollow.wall = 1.5;
        let opts = app.hollow;
        app.edit(|p| p.hollow(first, &opts, &JobCtx::new()));
        let mut holes = app.project.get(first).unwrap().holes.clone();
        assert!(!holes.is_empty(), "{:?}", app.project.get(first));
        holes.pop();
        holes.push(sslicer_core::prep::hollow::DrainHole {
            position: glam::Vec3::new(0.0, 0.0, 21.0),
            direction: -glam::Vec3::Z,
            diameter: 3.0,
            depth: 4.0,
        });
        app.edit(|p| p.set_holes(first, holes.clone()));
        app.generate_supports(&ctx, false);
        wait(&mut h);
        let app = h.state_mut();
        app.toggle_inspect();
        app.inspect_at(8.0);
        assert!(app.inspected_z().is_some());

        // Moving between beds keeps holes and supports, without stacking.
        app.edit(|p| p.move_to_bed(first, 1));
        assert_eq!(app.selected, None, "the part left this bed");
        let (a, b) = (
            app.project.get(first).unwrap(),
            app.project.get(second).unwrap(),
        );
        assert_eq!(a.holes.len(), holes.len());
        assert!(a.supports.is_some());
        assert!(a.bounds().min.x >= b.bounds().max.x || a.bounds().max.x <= b.bounds().min.x);
        app.edit(|p| p.move_to_bed(first, 0));

        app.project_path = Some(file.clone());
        app.save_project(&ctx, false);
        wait(&mut h);
        let before = h.state();
        let (resin, printer, settings) = (
            before.resin.clone(),
            before.printer.clone(),
            before.settings(),
        );
        let saved = before.project.clone();
        assert_eq!(settings.support.sigma_film_kpa, 33.0);

        let mut h = harness();
        h.state_mut().import(&ctx, vec![file]);
        wait(&mut h);
        let app = h.state_mut();
        assert_eq!(app.resin, resin);
        assert_eq!(app.printer, printer);
        assert!(app.settings() == settings);
        assert_eq!(app.project.beds, saved.beds);
        for old in &saved.items {
            let new = app.project.get(old.id).unwrap();
            assert_eq!((new.plate, new.holes.len()), (old.plate, old.holes.len()));
            assert_eq!(new.supports.is_some(), old.supports.is_some());
            assert!(new.bounds().min.distance(old.bounds().min) < 0.01);
            assert!(new.bounds().max.distance(old.bounds().max) < 0.01);
        }

        // Both beds slice with the edited layer height and export.
        for bed in 0..2 {
            h.state_mut().show_plate(bed);
            h.state_mut().slice(&ctx);
            wait(&mut h);
            let sliced = h.state().sliced.clone().expect("sliced");
            assert_eq!(sliced.resin.layer_height, 0.1);
            assert_eq!(sliced.printer.volume_mm[2], 120.0);
            sliced
                .export(&dir.join(format!("bed{bed}.goo")), false, &JobCtx::new())
                .unwrap();
        }
        let app = h.state_mut();
        app.export_path = dir.join("out.goo").display().to_string();
        app.project.rename_bed(1, "bed 1").unwrap(); // Same file name as bed 0.
        app.export_all_beds(&ctx);
        wait(&mut h);
        assert!(dir.join("out-Bed-1.stl").exists());
        assert!(dir.join("out-bed-1-2.stl").exists());
        h.state_mut().export_all_beds(&ctx);
        wait(&mut h);
        assert!(matches!(&h.state().notice, Some(Notice::Error(e)) if e.contains("overwrite")));

        // A lower printer puts the part out of bounds.
        let app = h.state_mut();
        let mut low = app.printer.clone();
        low.volume_mm[2] = 5.0;
        app.set_printer(low);
        app.show_plate(0);
        app.slice(&ctx);
        wait(&mut h);
        assert!(h.state().sliced.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn removing_a_bed_names_where_its_parts_go() {
        for (active, text) in [
            (0, "Remove \"Bed 1\"? Its 1 part moves to \"Bed 2\"."),
            (1, "Remove \"Bed 2\"? Its 1 part moves to \"Bed 1\"."),
        ] {
            let mut h = Harness::builder()
                .with_size([1280.0, 1600.0])
                .build_ui_state(|ui, app: &mut App| app.show(ui), app());
            let app = h.state_mut();
            app.edit(|p| Ok(p.add("a", sslicer_core::cube(20.0), 0)));
            app.edit(|p| Ok(p.add("b", sslicer_core::cube(20.0), 1)));
            app.show_plate(active);
            h.run_steps(2);
            click(&mut h, "Remove");
            h.get_by_label(text);
            click(&mut h, "Remove bed");
            let left = &h.state().project;
            assert_eq!(left.beds[0].name, format!("Bed {}", 2 - active));
            assert_eq!(left.on_plate(0).count(), 2);
        }
    }

    /// Saved by the build before beds, settings and holes.
    #[test]
    fn project_from_before_the_merge_opens() {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../core/tests/fixtures/before-beds.sslicer");
        let mut h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_ui_state(|ui, app: &mut App| app.show(ui), app());
        let ctx = h.ctx.clone();
        h.state_mut().import(&ctx, vec![file]);
        wait(&mut h);
        let app = h.state();
        assert_eq!(app.project.plates(), 2);
        assert_eq!(app.project.items.len(), 2);
        assert_eq!(app.project.items[1].plate, 1);
        assert!(app.project.items[0].supports.is_some());
        assert_eq!(app.printer.id, "elegoo-mars-5-ultra");
        assert!(!app.unsaved);
    }
}
