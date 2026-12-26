//! Printer and resin profiles.
//!
//! Types mirror spec section 8. Profiles are plain data (serde) so they can be
//! stored as TOML; [`builtin_printers`] and [`builtin_resins`] ship sensible
//! defaults so the CLI and tests have something to use without config files.
//!
//! Units: millimetres and seconds. `Speed` values are mm/s.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
}

impl Printer {
    /// Checks the numbers every part of the slicer relies on.
    pub fn validate(&self) -> Result<(), String> {
        let px_ok = self.px.iter().all(|p| (1..=65535).contains(p));
        let volume_ok = self.volume_mm.iter().all(|v| (1.0..=5000.0).contains(v));
        if px_ok && volume_ok {
            Ok(())
        } else {
            Err(format!("printer '{}': bad px or volume_mm", self.id))
        }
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
        for (name, v, lo, hi) in [
            ("layer_height", self.layer_height, 0.01, 0.3),
            ("exposure", self.exposure, 0.01, 600.0),
            ("bottom_exposure", self.bottom_exposure, 0.01, 600.0),
        ] {
            if !(lo..=hi).contains(&v) {
                return Err(format!(
                    "resin '{}': {name} must be between {lo} and {hi}",
                    self.name
                ));
            }
        }
        if self.bottom_layers > 1000 || self.transition_layers > 1000 {
            return Err(format!("resin '{}': too many bottom layers", self.name));
        }
        Ok(())
    }

    /// 0 exact printer, 1 printer class, 2 machine-independent; `None` when the
    /// profile is for another machine.
    pub fn fit(&self, printer: &Printer) -> Option<u8> {
        match (&self.origin.printer, &self.origin.printer_class) {
            (Some(id), _) => (*id == printer.id).then_some(0),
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
        let mut lines = vec![match (&o.source, &o.source_date) {
            (Some(s), Some(d)) => format!("Source: {s} (read {d})"),
            (Some(s), None) => format!("Source: {s}"),
            _ => "No published source".into(),
        }];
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
}

/// Rough LCD class of a printer, from the long side of its screen.
///
/// ponytail: the printer profile does not say mono or colour, so only ids
/// containing "color" are excluded; add a field if more colour 4K+ machines appear.
pub fn printer_class(printer: &Printer) -> Option<&'static str> {
    if printer.id.contains("color") || printer.id.starts_with("prusa-") {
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

/// Built-in printers plus `printers/*.toml` from [`config_dir`]. A user profile
/// replaces the built-in one with the same id; unusable files are logged and skipped.
pub fn printers() -> Vec<Printer> {
    let mut all = builtin_printers();
    merge(&mut all, user_files("printers", Printer::validate), |p| {
        &p.id
    });
    all
}

/// Built-in resins plus `resins/*.toml` from [`config_dir`], matched by name.
pub fn resins() -> Vec<Resin> {
    let mut all = builtin_resins();
    merge(&mut all, user_files("resins", Resin::validate), |r| &r.name);
    all
}

fn merge<T>(all: &mut Vec<T>, user: Vec<T>, key: fn(&T) -> &String) {
    for u in user {
        match all.iter_mut().find(|a| key(a) == key(&u)) {
            Some(slot) => *slot = u,
            None => all.push(u),
        }
    }
}

fn user_files<T: serde::de::DeserializeOwned>(
    kind: &str,
    check: fn(&T) -> Result<(), String>,
) -> Vec<T> {
    let Some(entries) = config_dir().and_then(|d| std::fs::read_dir(d.join(kind)).ok()) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    let load = |p: &PathBuf| -> Result<T, String> {
        let text = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        let value = toml::from_str(&text).map_err(|e| e.to_string())?;
        check(&value).map(|()| value)
    };
    paths
        .iter()
        .filter_map(|p| match load(p) {
            Ok(v) => Some(v),
            Err(e) => {
                log::warn!("ignoring profile {}: {e}", p.display());
                None
            }
        })
        .collect()
}

/// Saves a resin as a user profile, replacing one with the same name.
pub fn save_resin(resin: &Resin) -> crate::Result<PathBuf> {
    use crate::Error;
    resin.validate().map_err(Error::Prep)?;
    let slug: String = resin
        .name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .take(80)
        .collect();
    if slug.trim_matches('-').is_empty() {
        return Err(Error::Prep("the resin profile needs a name".into()));
    }
    let dir = config_dir()
        .ok_or_else(|| Error::Prep("no home directory to save the profile in".into()))?
        .join("resins");
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(dir.display().to_string(), e))?;
    let path = dir.join(format!("{slug}.toml"));
    let text = toml::to_string(resin).map_err(|e| Error::Prep(e.to_string()))?;
    crate::export::write_atomic(&path, text.as_bytes())?;
    Ok(path)
}
