//! Printer and resin profiles.
//!
//! Types mirror spec section 8. Profiles are plain data (serde) so they can be
//! stored as TOML; [`builtin_printers`] and [`builtin_resins`] ship sensible
//! defaults so the CLI and tests have something to use without config files.
//!
//! Units: millimetres and seconds. `Speed` values are mm/s.

use std::path::PathBuf;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::Error;

/// A resin printer (LCD/MSLA machine) profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Printer {
    /// Stable machine identifier (used for profile files and exports).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Screen resolution in pixels: `[width, height]`.
    pub px: [u32; 2],
    /// Build volume in mm: `[x, y, z]`.
    pub volume_mm: [f32; 3],
    /// Image mirroring: `[mirror_x, mirror_y]`.
    pub mirror: [bool; 2],
    /// Reserved: machine-specific 90° orientation flag (export concern).
    pub rotate90: bool,
    /// Export formats this machine accepts, in preference order.
    pub formats: Vec<Format>,
    /// Film type, used by the peel-load model.
    pub film: Film,
    /// Built-in printer this one was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

impl Printer {
    /// Checks the numbers every part of the slicer relies on.
    pub fn validate(&self) -> Result<(), String> {
        joined("printer", &self.name, self.problems())
    }

    /// Every bad value, one sentence each.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (what, n) in ["Screen width", "Screen height"].iter().zip(self.px) {
            limit(&mut out, what, n as f32, 1.0, 65535.0, "px");
        }
        for (what, v) in ["Build width", "Build depth", "Build height"]
            .iter()
            .zip(self.volume_mm)
        {
            limit(&mut out, what, v, 1.0, 5000.0, "mm");
        }
        if out.is_empty() {
            for (what, mm) in ["Pixel width", "Pixel depth"]
                .iter()
                .zip(self.pixel_pitch_mm())
            {
                limit(&mut out, what, mm * 1000.0, 5.0, 500.0, "µm");
            }
        }
        if self.formats.is_empty() {
            out.push("Pick at least one file format.".into());
        }
        out
    }

    /// Pixel pitch in mm: `[pitch_x, pitch_y]`, derived from resolution and
    /// build volume.
    pub fn pixel_pitch_mm(&self) -> [f32; 2] {
        [
            self.volume_mm[0] / self.px[0] as f32,
            self.volume_mm[1] / self.px[1] as f32,
        ]
    }

    /// Pixel area in mm² (used to turn coverage into area).
    pub fn pixel_area_mm2(&self) -> f32 {
        let [px, py] = self.pixel_pitch_mm();
        px * py
    }
}

/// Export file formats (spec section 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Elegoo `.goo` V3.0.
    Goo,
    /// Chitubox `.ctb` v4, plain.
    Ctb,
    /// Chitubox `.ctb` v5, encrypted (Cargo feature `ctb-encrypted`).
    CtbEncrypted,
    /// Prusa `.sl1`.
    Sl1,
    /// Prusa `.sl1s` (SL1S SPEED).
    Sl1s,
    /// Anycubic family (later per spec).
    Anycubic,
}

/// Vat film type (affects the peel-load constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Film {
    /// Standard FEP.
    #[default]
    Fep,
    /// Advanced composite film (ACF / nFEP).
    Acf,
}

/// A resin / exposure profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resin {
    /// Display name.
    pub name: String,
    /// Layer height in mm.
    pub layer_height: f32,
    /// Normal-layer exposure time in seconds.
    pub exposure: f32,
    /// Bottom-layer exposure time in seconds.
    pub bottom_exposure: f32,
    /// Number of solid bottom layers.
    pub bottom_layers: u32,
    /// Layers over which exposure transitions from bottom to normal.
    pub transition_layers: u32,
    /// Where the numbers come from and which machine they are for.
    #[serde(flatten)]
    pub origin: Origin,
    /// Motion settings for normal layers.
    pub normal: Motion,
    /// Motion settings for bottom layers.
    pub bottom: Motion,
    /// Optional PWM control (printer-specific; see [`Pwm`]).
    #[serde(default)]
    pub pwm: Option<Pwm>,
}

impl Resin {
    /// Checks the numbers every part of the slicer relies on.
    pub fn validate(&self) -> Result<(), String> {
        joined("resin", &self.name, self.problems())
    }

    /// Every bad value, one sentence each.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        limit(&mut out, "Layer height", self.layer_height, 0.01, 0.3, "mm");
        limit(&mut out, "Exposure", self.exposure, 0.01, 600.0, "s");
        limit(
            &mut out,
            "Bottom exposure",
            self.bottom_exposure,
            0.01,
            600.0,
            "s",
        );
        for (what, n) in [
            ("Bottom layers", self.bottom_layers),
            ("Transition layers", self.transition_layers),
        ] {
            limit(&mut out, what, n as f32, 0.0, 1000.0, "layers");
        }
        for (group, m) in [("", &self.normal), ("Bottom: ", &self.bottom)] {
            for (way, stages) in [("Lift", &m.lift), ("Retract", &m.retract)] {
                for (n, s) in (1..).zip(stages) {
                    let what = format!("{group}{way} distance {n}");
                    limit(&mut out, &what, s.distance_mm, 0.0, 100.0, "mm");
                    // The speed of a stage that does not move is never used.
                    let slowest = if s.distance_mm > 0.0 { 0.05 } else { 0.0 };
                    let what = format!("{group}{way} speed {n}");
                    limit(&mut out, &what, s.speed_mm_s, slowest, 100.0, "mm/s");
                }
            }
            for (what, v) in [
                ("Rest before lift", m.rest_before_lift),
                ("Rest after lift", m.rest_after_lift),
                ("Rest after retract", m.rest_after_retract),
            ] {
                limit(&mut out, &format!("{group}{what}"), v, 0.0, 120.0, "s");
            }
            let total = |s: &[Stage; 2]| s[0].distance_mm + s[1].distance_mm;
            if (total(&m.lift) - total(&m.retract)).abs() > 1e-3 {
                out.push(format!(
                    "{group}Retract distance must equal the lift distance."
                ));
            }
        }
        out
    }

    /// 0 exact printer, 1 printer class, 2 machine-independent; `None` when the
    /// profile is for another machine.
    pub fn fit(&self, printer: &Printer) -> Option<u8> {
        match (&self.origin.printer, &self.origin.printer_class) {
            (Some(id), _) => (*id == printer.id || Some(id) == printer.base.as_ref()).then_some(0),
            (None, Some(c)) => (printer_class(printer) == Some(c.as_str())).then_some(1),
            (None, None) => Some(2),
        }
    }

    /// Name for pickers and lists.
    pub fn label(&self) -> String {
        match self.origin.note.as_deref() {
            Some(GENERIC) => format!("{} ({GENERIC})", self.name),
            _ => self.name.clone(),
        }
    }

    /// Source, date and caveat, one per line.
    pub fn info(&self) -> String {
        let o = &self.origin;
        let mut lines = Vec::new();
        if let Some(base) = &o.base {
            lines.push(format!("Your copy of {base}. Its values may differ from:"));
        }
        lines.push(match (&o.source, &o.source_date) {
            (Some(s), Some(d)) => format!("Source: {s} (read {d})"),
            (Some(s), None) => format!("Source: {s}"),
            _ => "No published source".into(),
        });
        lines.extend(o.note.clone());
        lines.extend(self.exposure_warning());
        lines.push("Not tested on hardware.".into());
        lines.join("\n")
    }

    /// A warning, not an error, for exposure far from what resins at this layer
    /// height usually need: it catches typos such as 25 for 2.5.
    pub fn exposure_warning(&self) -> Option<String> {
        let scale = (self.layer_height / 0.05).clamp(0.6, 2.0);
        // Bottom layers are overexposed anyway, so layer height barely matters.
        for (what, v, lo, hi) in [
            ("exposure", self.exposure, scale, 20.0 * scale),
            ("bottom exposure", self.bottom_exposure, 5.0, 120.0),
        ] {
            if !(lo..=hi).contains(&v) {
                return Some(format!(
                    "Check the {what}: {v} s is unusual for {} mm layers.",
                    self.layer_height
                ));
            }
        }
        None
    }
}

const GENERIC: &str = "generic, untested";

fn generic() -> Origin {
    Origin {
        note: Some(GENERIC.into()),
        ..Origin::default()
    }
}

/// Provenance of a resin profile (all optional; old files load without it).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    /// URL the values were published at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Date the source was read, `YYYY-MM-DD`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_date: Option<String>,
    /// Printer id the values were published for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printer: Option<String>,
    /// Approximate printer class (see [`printer_class`]) when no machine of
    /// ours is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub printer_class: Option<String>,
    /// Caveat to show the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Built-in resin this one was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
}

/// Rough LCD class of a printer, from the long side of its screen.
///
/// ponytail: the printer profile does not say mono or colour, so only ids
/// containing "color" are excluded; add a field if more colour 4K+ machines appear.
pub fn printer_class(printer: &Printer) -> Option<&'static str> {
    let id = printer.base.as_ref().unwrap_or(&printer.id);
    if id.contains("color") || id.starts_with("prusa-") {
        return None;
    }
    match printer.px[0].max(printer.px[1]) {
        3000..=4500 => Some("mono-lcd-4k"),
        4501..=6500 => Some("mono-lcd-6k"),
        10500..=12500 => Some("mono-lcd-12k"),
        _ => None,
    }
}

/// The resins to offer for `printer`: exact matches, then class matches, then
/// profiles tied to no machine (generic and hand-made ones).
pub fn resins_for<'a>(all: &'a [Resin], printer: &Printer) -> Vec<&'a Resin> {
    let mut fit: Vec<(u8, &Resin)> = all
        .iter()
        .filter_map(|r| Some((r.fit(printer)?, r)))
        .collect();
    fit.sort_by_key(|&(rank, _)| rank);
    fit.into_iter().map(|(_, r)| r).collect()
}

/// Lift / retract motion for one group of layers (spec section 8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Motion {
    /// Two-stage lift: `[stage1, stage2]`.
    pub lift: [Stage; 2],
    /// Two-stage retract: `[stage1, stage2]`.
    pub retract: [Stage; 2],
    /// Rest before lift, seconds.
    pub rest_before_lift: f32,
    /// Rest after lift, seconds.
    pub rest_after_lift: f32,
    /// Rest after retract, seconds.
    pub rest_after_retract: f32,
}

impl Motion {
    /// A sensible default two-stage motion (50 µm-class machine).
    pub fn default_two_stage() -> Self {
        Motion {
            // 60 and 120 mm/min. Retract: fast travel first, slow approach last.
            lift: [
                Stage {
                    distance_mm: 1.0,
                    speed_mm_s: 1.0,
                    delay_s: 0.0,
                },
                Stage {
                    distance_mm: 3.0,
                    speed_mm_s: 2.0,
                    delay_s: 0.0,
                },
            ],
            retract: [
                Stage {
                    distance_mm: 3.0,
                    speed_mm_s: 2.0,
                    delay_s: 0.0,
                },
                Stage {
                    distance_mm: 1.0,
                    speed_mm_s: 1.0,
                    delay_s: 0.0,
                },
            ],
            rest_before_lift: 0.0,
            rest_after_lift: 0.5,
            rest_after_retract: 0.0,
        }
    }
}

/// One stage of a lift or retract move.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// Travel distance in mm.
    pub distance_mm: f32,
    /// Speed in mm/s.
    pub speed_mm_s: f32,
    /// Pause after the stage, seconds.
    pub delay_s: f32,
}

/// Optional PWM (pulse-width modulation) motion control.
///
/// Some machines drive lift/retract speed with PWM duty cycles instead of raw
/// speed. Fields are printer-specific; all optional.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Pwm {
    /// PWM frequency in Hz.
    pub frequency_hz: Option<f32>,
    /// Lift duty cycle 0..1.
    pub lift_duty: Option<f32>,
    /// Retract duty cycle 0..1.
    pub retract_duty: Option<f32>,
}

/// Built-in printer profiles, loaded from `profiles/printers/*.toml` (each file
/// cites its source). All untested on hardware.
pub fn builtin_printers() -> Vec<Printer> {
    Printer::builtin().to_vec()
}

fn load_builtin_printers() -> Vec<Printer> {
    // Generated by build.rs from the directory.
    include!(concat!(env!("OUT_DIR"), "/printers.rs"))
        .iter()
        .map(|text| toml::from_str(text).expect("built-in printer profile is valid"))
        .collect()
}

/// Built-in resin profiles: three generic presets (draft 100 µm, standard
/// 50 µm, fine 25 µm), then `profiles/resins/*.toml`, each with its source.
///
/// None is tested on hardware (spec section 9).
pub fn builtin_resins() -> Vec<Resin> {
    Resin::builtin().to_vec()
}

fn load_builtin_resins() -> Vec<Resin> {
    let mut all = vec![
        Resin {
            name: "Draft 100µm".into(),
            layer_height: 0.1,
            exposure: 2.2,
            bottom_exposure: 8.0,
            bottom_layers: 5,
            transition_layers: 3,
            normal: Motion::default_two_stage(),
            bottom: Motion::default_two_stage(),
            pwm: None,
            origin: generic(),
        },
        Resin {
            name: "Standard 50µm".into(),
            layer_height: 0.05,
            exposure: 2.0,
            bottom_exposure: 8.0,
            bottom_layers: 6,
            transition_layers: 4,
            normal: Motion::default_two_stage(),
            bottom: Motion::default_two_stage(),
            pwm: None,
            origin: generic(),
        },
        Resin {
            name: "Fine 25µm".into(),
            layer_height: 0.025,
            exposure: 1.8,
            bottom_exposure: 8.0,
            bottom_layers: 6,
            transition_layers: 4,
            normal: Motion::default_two_stage(),
            bottom: Motion::default_two_stage(),
            pwm: None,
            origin: generic(),
        },
    ];
    // Generated by build.rs from the directory.
    all.extend(
        include!(concat!(env!("OUT_DIR"), "/resins.rs"))
            .iter()
            .map(|text| toml::from_str(text).expect("built-in resin profile is valid")),
    );
    all
}

/// Directory for the user's own profiles: `$SSLICER_CONFIG_DIR`, else `sslicer`
/// in `%APPDATA%`, `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_dir() -> Option<PathBuf> {
    let var = |k| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    var("SSLICER_CONFIG_DIR").or_else(|| {
        var("APPDATA")
            .or_else(|| var("XDG_CONFIG_HOME"))
            .or_else(|| var("HOME").map(|h| h.join(".config")))
            .map(|p| p.join("sslicer"))
    })
}

/// Built-in printers plus `printers/*.toml` from [`config_dir`].
pub fn printers() -> Vec<Printer> {
    Printer::all()
}

/// Built-in resins plus `resins/*.toml` from [`config_dir`].
pub fn resins() -> Vec<Resin> {
    Resin::all()
}

/// Adds a sentence to `out` when `v` is outside `lo..=hi` or not a number.
fn limit(out: &mut Vec<String>, what: &str, v: f32, lo: f32, hi: f32, unit: &str) {
    if !(lo..=hi).contains(&v) {
        out.push(format!("{what} must be between {lo} and {hi} {unit}."));
    }
}

fn joined(kind: &str, name: &str, problems: Vec<String>) -> Result<(), String> {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("{kind} '{name}': {}", problems.join(" ")))
    }
}

/// Lower-case file name or id for a display name.
fn slug(name: &str) -> String {
    let s: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .take(60)
        .collect();
    match s.trim_matches('-') {
        "" => "profile".into(),
        s => s.into(),
    }
}

/// `text`, or the first of `text` + `next(2)`, `next(3)`... that is free.
fn free(text: String, next: impl Fn(u32) -> String, taken: impl Fn(&str) -> bool) -> String {
    if !taken(&text) {
        return text;
    }
    (2..)
        .map(next)
        .find(|t| !taken(t))
        .expect("some number is free")
}

/// Printer and resin profiles as the user manages them. Built-in ones never
/// change; the user's are TOML files in [`config_dir`].
pub trait Profile: Clone + PartialEq + Serialize + serde::de::DeserializeOwned + 'static {
    /// "printer" or "resin"; the files are in the folder of its plural.
    const KIND: &'static str;

    /// What identifies the profile: printer id, resin name.
    fn key(&self) -> &str;
    /// Display name.
    fn name(&self) -> &str;
    /// Built-in profile it was copied from.
    fn base(&self) -> Option<&str>;
    /// Makes it a profile of its own. `key` is ignored where the name is the key.
    fn identify(&mut self, key: String, name: String, base: Option<String>);
    /// Bad values, one sentence each.
    fn bad_values(&self) -> Vec<String>;
    /// The profiles that ship with the program.
    fn builtin() -> &'static [Self];

    /// Everything that stops it from being saved, one sentence each.
    fn check(&self) -> Vec<String> {
        let mut out = self.bad_values();
        let name = self.name();
        if name.trim().is_empty() {
            out.insert(0, "Enter a name.".into());
        } else if name.chars().count() > 80 || name.chars().any(char::is_control) {
            out.insert(
                0,
                "The name must be one line of at most 80 characters.".into(),
            );
        }
        out
    }

    /// True for the key of a built-in profile.
    fn is_builtin(&self) -> bool {
        Self::builtin().iter().any(|b| b.key() == self.key())
    }

    /// Built-in profiles, then the user's.
    fn all() -> Vec<Self> {
        let mut all = Self::builtin().to_vec();
        all.extend(user_files().into_iter().map(|(_, p)| p));
        all
    }

    /// An unsaved copy under a name not used in `all`.
    fn copy(&self, all: &[Self]) -> Self {
        let base = if self.is_builtin() {
            Some(self.key().to_string())
        } else {
            self.base().map(Into::into)
        };
        let stem = self.name().split(" (copy").next().unwrap_or_default();
        let stem: String = stem.chars().take(65).collect();
        let mut copy = self.clone();
        copy.name_freely(format!("{stem} (copy"), ")", base, all);
        copy
    }

    /// An unsaved profile with generic values.
    fn blank(all: &[Self]) -> Self {
        // The generic 4K printer; the standard 50 µm resin.
        let generic = if Self::KIND == "resin" { 1 } else { 0 };
        let mut new = Self::builtin()[generic].clone();
        new.name_freely(format!("New {}", Self::KIND), "", None, all);
        new
    }

    /// Names it `start` + `end`, with a number between them if that is taken.
    #[doc(hidden)]
    fn name_freely(&mut self, start: String, end: &str, base: Option<String>, all: &[Self]) {
        let name = free(
            format!("{start}{end}"),
            |n| format!("{start} {n}{end}"),
            |t| all.iter().any(|p| p.name() == t || p.key() == t),
        );
        let key = free_key(&name, all);
        self.identify(key, name, base);
    }

    /// The built-in values it started from, under its own name.
    fn original(&self) -> Option<Self> {
        let base = self.base()?;
        let mut o = Self::builtin().iter().find(|b| b.key() == base)?.clone();
        o.identify(self.key().into(), self.name().into(), Some(base.into()));
        Some(o)
    }

    /// Saves it as a user profile and returns it as stored. `replacing` is the
    /// key of the user profile being changed, `None` for a new one.
    fn save(&self, replacing: Option<&str>) -> crate::Result<Self> {
        let fail = |e: String| Err(Error::Prep(e));
        let kind = Self::KIND;
        let mut p = self.clone();
        let all = Self::all();
        let key = match replacing {
            Some(k) if Self::builtin().iter().any(|b| b.key() == k) => {
                return fail(format!("built-in {kind} profiles cannot be changed"));
            }
            Some(k) => k.to_string(),
            None => free_key(self.name(), &all),
        };
        let base = self.base().map(Into::into);
        p.identify(key, self.name().trim().into(), base);
        let problems = p.check();
        if !problems.is_empty() {
            return fail(problems.join(" "));
        }
        let clash =
            |o: &&Self| Some(o.key()) != replacing && (o.key() == p.key() || o.name() == p.name());
        if let Some(o) = all.iter().find(clash) {
            let what = if o.is_builtin() { "built-in " } else { "" };
            return fail(format!(
                "there is already a {what}{kind} named \"{}\". Choose another name",
                o.name()
            ));
        }
        let dir = user_dir::<Self>()
            .ok_or_else(|| Error::Prep("no home directory to save the profile in".into()))?;
        std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display().to_string(), e))?;
        let old = user_files::<Self>()
            .into_iter()
            .find(|(_, o)| Some(o.key()) == replacing);
        let path = old.map(|(path, _)| path).unwrap_or_else(|| {
            let s = slug(p.name());
            let taken = |t: &str| dir.join(format!("{t}.toml")).exists();
            dir.join(format!(
                "{}.toml",
                free(s.clone(), |n| format!("{s}-{n}"), taken)
            ))
        });
        let text = toml::to_string(&p).map_err(|e| Error::Prep(e.to_string()))?;
        crate::export::write_atomic(&path, text.as_bytes())?;
        Ok(p)
    }

    /// Deletes a user profile's file.
    fn delete(&self) -> crate::Result<()> {
        let kind = Self::KIND;
        if self.is_builtin() {
            let e = format!("built-in {kind} profiles cannot be deleted");
            return Err(Error::Prep(e));
        }
        let (path, _) = user_files::<Self>()
            .into_iter()
            .find(|(_, o)| o.key() == self.key())
            .ok_or_else(|| Error::Prep(format!("the {kind} \"{}\" is not saved", self.name())))?;
        std::fs::remove_file(&path).map_err(|e| Error::io(path.display().to_string(), e))
    }
}

fn free_key<P: Profile>(name: &str, all: &[P]) -> String {
    let s = slug(name);
    free(
        s.clone(),
        |n| format!("{s}-{n}"),
        |t| all.iter().any(|p| p.key() == t),
    )
}

fn user_dir<P: Profile>() -> Option<PathBuf> {
    Some(config_dir()?.join(format!("{}s", P::KIND)))
}

/// The user's profiles with their files. Unusable files are logged and skipped;
/// one that reuses a key (older versions let it replace a built-in profile) is
/// listed as a copy.
fn user_files<P: Profile>() -> Vec<(PathBuf, P)> {
    let Some(entries) = user_dir::<P>().and_then(|d| std::fs::read_dir(d).ok()) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    let load = |p: &PathBuf| -> Result<P, String> {
        let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let value: P = toml::from_str(&text).map_err(|e| e.to_string())?;
        let problems = value.check();
        if problems.is_empty() {
            Ok(value)
        } else {
            Err(problems.join(" "))
        }
    };
    let mut seen = P::builtin().to_vec();
    let mut out = Vec::new();
    for path in paths {
        match load(&path) {
            Ok(mut p) => {
                if seen.iter().any(|o| o.key() == p.key()) {
                    p = p.copy(&seen);
                }
                seen.push(p.clone());
                out.push((path, p));
            }
            Err(e) => log::warn!("ignoring profile {}: {e}", path.display()),
        }
    }
    out
}

impl Profile for Printer {
    const KIND: &'static str = "printer";

    fn key(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }
    fn identify(&mut self, key: String, name: String, base: Option<String>) {
        (self.id, self.name, self.base) = (key, name, base);
    }
    fn bad_values(&self) -> Vec<String> {
        self.problems()
    }
    fn builtin() -> &'static [Self] {
        static ALL: LazyLock<Vec<Printer>> = LazyLock::new(load_builtin_printers);
        &ALL
    }
}

impl Profile for Resin {
    const KIND: &'static str = "resin";

    fn key(&self) -> &str {
        &self.name
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn base(&self) -> Option<&str> {
        self.origin.base.as_deref()
    }
    fn identify(&mut self, _: String, name: String, base: Option<String>) {
        self.name = name;
        self.origin.base = base;
        // The user's own values are not the generic ones any more.
        self.origin.note.take_if(|n| n == GENERIC);
    }
    fn bad_values(&self) -> Vec<String> {
        self.problems()
    }
    fn builtin() -> &'static [Self] {
        static ALL: LazyLock<Vec<Resin>> = LazyLock::new(load_builtin_resins);
        &ALL
    }
}
