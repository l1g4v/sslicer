//! Print-file export (spec section 6): `.goo`, `.ctb` v4 / v5, `.sl1`, `.sl1s`.
//!
//! Layers are encoded as they arrive, the finished file is written to a
//! temporary file in the target directory, synced, then renamed. Nothing here
//! has been tried on a physical printer. See `docs/EXPORT.md`.

mod ctb;
mod goo;
mod preview;
mod sl1;

use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::mesh::Aabb;
use crate::profile::{Format, Motion, Printer, Resin};
use crate::scene::Scene;
use crate::slice::{JobCtx, Layer, SliceOptions, SliceStats};

use preview::Preview;

fn bad(message: impl Into<String>) -> Error {
    Error::Export(message.into())
}

impl Format {
    /// File extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Goo => "goo",
            Format::Ctb | Format::CtbEncrypted => "ctb",
            Format::Sl1 => "sl1",
            Format::Sl1s => "sl1s",
            Format::Anycubic => "pwmx",
        }
    }
}

/// Picks the format for `path`: the first one in the printer's preference list
/// whose extension matches.
pub fn format_for_path(printer: &Printer, path: &Path) -> Result<Format> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    printer
        .formats
        .iter()
        .copied()
        .find(|f| f.extension().eq_ignore_ascii_case(ext))
        .ok_or_else(|| {
            let accepted: Vec<_> = printer.formats.iter().map(|f| f.extension()).collect();
            bad(format!(
                "printer '{}' does not accept '.{ext}' files (accepts: {})",
                printer.id,
                accepted.join(", ")
            ))
        })
}

/// Settings of one layer, derived from the resin profile.
struct LayerSettings<'a> {
    exposure: f32,
    z_mm: f32,
    motion: &'a Motion,
}

/// Bottom exposure for the bottom layers, then a linear ramp to normal.
fn exposure_of(resin: &Resin, index: u32) -> f32 {
    if index < resin.bottom_layers {
        resin.bottom_exposure
    } else if index - resin.bottom_layers < resin.transition_layers {
        let t = (index - resin.bottom_layers + 1) as f32 / (resin.transition_layers + 1) as f32;
        resin.bottom_exposure + (resin.exposure - resin.bottom_exposure) * t
    } else {
        resin.exposure
    }
}

/// Seconds spent on one layer, ignoring firmware acceleration.
fn layer_seconds(motion: &Motion, exposure: f32) -> f32 {
    let travel: f32 = motion
        .lift
        .iter()
        .chain(&motion.retract)
        .filter(|s| s.distance_mm > 0.0)
        .map(|s| s.distance_mm / s.speed_mm_s)
        .sum();
    exposure + travel + motion.rest_before_lift + motion.rest_after_lift + motion.rest_after_retract
}

/// True when `b` lies inside the printer's build volume.
pub(crate) fn fits(b: &Aabb, printer: &Printer) -> bool {
    let [x, y, z] = printer.volume_mm;
    let e = 1e-3;
    b.min.x >= -x / 2.0 - e
        && b.max.x <= x / 2.0 + e
        && b.min.y >= -y / 2.0 - e
        && b.max.y <= y / 2.0 + e
        && b.min.z >= -e
        && b.max.z <= z + e
}

/// Estimated print time, ignoring firmware acceleration.
pub fn print_seconds(resin: &Resin, layers: u32) -> f32 {
    (0..layers)
        .map(|i| {
            let motion = if i < resin.bottom_layers {
                &resin.bottom
            } else {
                &resin.normal
            };
            layer_seconds(motion, exposure_of(resin, i))
        })
        .sum()
}

fn validate(printer: &Printer, resin: &Resin, format: Format) -> Result<()> {
    let id = &printer.id;
    if !printer.formats.contains(&format) {
        return Err(bad(format!(
            "printer '{id}' does not accept {format:?} files"
        )));
    }
    if printer.px.contains(&0) || printer.px.iter().any(|&p| p > u16::MAX as u32) {
        return Err(bad(format!(
            "printer '{id}': invalid resolution {:?}",
            printer.px
        )));
    }
    if printer
        .volume_mm
        .iter()
        .any(|v| !(v.is_finite() && *v > 0.0))
    {
        return Err(bad(format!(
            "printer '{id}': invalid build volume {:?}",
            printer.volume_mm
        )));
    }
    if printer.rotate90 {
        return Err(bad(format!(
            "printer '{id}': rotate90 is not supported yet"
        )));
    }
    for (name, v) in [
        ("layer_height", resin.layer_height),
        ("exposure", resin.exposure),
        ("bottom_exposure", resin.bottom_exposure),
    ] {
        if !(v.is_finite() && v > 0.0) {
            return Err(bad(format!(
                "resin '{}': {name} must be above 0",
                resin.name
            )));
        }
    }
    if resin.pwm.is_some() {
        return Err(bad(format!(
            "resin '{}': PWM settings cannot be exported yet; remove them",
            resin.name
        )));
    }
    for motion in [&resin.normal, &resin.bottom] {
        let err = |what: &str| Err(bad(format!("resin '{}': {what}", resin.name)));
        for s in motion.lift.iter().chain(&motion.retract) {
            let finite = [s.distance_mm, s.speed_mm_s, s.delay_s]
                .iter()
                .all(|v| v.is_finite() && *v >= 0.0);
            if !finite || (s.distance_mm > 0.0 && s.speed_mm_s <= 0.0) {
                return err("motion values must be finite, not negative, with speed above 0");
            }
            if s.delay_s != 0.0 {
                return err("per-stage delay_s cannot be exported; use the rest_* times");
            }
        }
        let rests = [
            motion.rest_before_lift,
            motion.rest_after_lift,
            motion.rest_after_retract,
        ];
        if rests.iter().any(|v| !(v.is_finite() && *v >= 0.0)) {
            return err("rest times must be finite and not negative");
        }
        let total = |s: &[crate::profile::Stage; 2]| s[0].distance_mm + s[1].distance_mm;
        if (total(&motion.lift) - total(&motion.retract)).abs() > 1e-3 {
            return err("total retract distance must equal total lift distance");
        }
    }
    Ok(())
}

enum Encoder {
    Goo(goo::Goo),
    Ctb(ctb::Ctb),
    Sl1(sl1::Sl1),
}

/// Incremental print-file writer: [`Writer::push`] every layer bottom-up, then
/// [`Writer::finish`].
pub struct Writer<'a> {
    printer: &'a Printer,
    resin: &'a Resin,
    format: Format,
    encoder: Encoder,
    preview: Preview,
    count: u32,
    seconds: f32,
    volume_mm3: f64,
}

impl<'a> Writer<'a> {
    /// Validates the profiles for `format`.
    pub fn new(printer: &'a Printer, resin: &'a Resin, format: Format) -> Result<Self> {
        validate(printer, resin, format)?;
        let encoder = match format {
            Format::Goo => Encoder::Goo(Default::default()),
            Format::Ctb => Encoder::Ctb(ctb::Ctb::plain()),
            Format::CtbEncrypted => Encoder::Ctb(ctb::Ctb::encrypted()?),
            Format::Sl1 | Format::Sl1s => Encoder::Sl1(Default::default()),
            Format::Anycubic => return Err(bad("Anycubic formats are not implemented")),
        };
        Ok(Writer {
            printer,
            resin,
            format,
            encoder,
            preview: Preview::new(printer.px),
            count: 0,
            seconds: 0.0,
            volume_mm3: 0.0,
        })
    }

    /// Encodes the next layer. Its runs must cover the printer's screen exactly.
    pub fn push(&mut self, layer: &Layer) -> Result<()> {
        let [width, height] = self.printer.px.map(u64::from);
        let mut column = 0u64;
        for run in &layer.runs {
            column = column % width + run.len as u64;
            if column > width {
                return Err(bad(format!("layer {}: a run crosses a row", self.count)));
            }
        }
        if layer.pixel_count() != width * height {
            return Err(bad(format!(
                "layer {} has {} pixels, printer '{}' needs {width}x{height}",
                self.count,
                layer.pixel_count(),
                self.printer.id
            )));
        }
        let z_mm = (self.count + 1) as f32 * self.resin.layer_height;
        if (layer.z_top_mm - z_mm).abs() > self.resin.layer_height * 0.5 {
            return Err(bad(format!(
                "layer {} is at Z={} mm, expected {z_mm} mm: the model must sit on the plate",
                self.count, layer.z_top_mm
            )));
        }
        if z_mm > self.printer.volume_mm[2] + 1e-3 {
            return Err(bad(format!(
                "print is taller than the {} mm build volume",
                self.printer.volume_mm[2]
            )));
        }
        let settings = LayerSettings {
            exposure: exposure_of(self.resin, self.count),
            z_mm,
            motion: if self.count < self.resin.bottom_layers {
                &self.resin.bottom
            } else {
                &self.resin.normal
            },
        };
        match &mut self.encoder {
            Encoder::Goo(e) => e.push(layer, &settings, self.printer),
            Encoder::Ctb(e) => e.push(layer, &settings),
            Encoder::Sl1(e) => e.push(layer, self.printer.px)?,
        }
        self.preview.add(layer);
        self.seconds += layer_seconds(settings.motion, settings.exposure);
        self.volume_mm3 +=
            (layer.area_mm2(self.printer.pixel_area_mm2()) * self.resin.layer_height) as f64;
        self.count += 1;
        Ok(())
    }

    /// Writes the file. Refuses to replace an existing one unless `overwrite`.
    pub fn finish(self, path: &Path, overwrite: bool) -> Result<()> {
        if self.count == 0 {
            return Err(bad("nothing to export: no layers"));
        }
        check_target(path, overwrite)?;
        let job = Job {
            printer: self.printer,
            resin: self.resin,
            layers: self.count,
            seconds: self.seconds,
            volume_ml: (self.volume_mm3 / 1000.0) as f32,
            preview: self.preview.image(),
            name: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "print".into()),
        };
        let bytes = match self.encoder {
            Encoder::Goo(e) => e.finish(&job),
            Encoder::Ctb(e) => e.finish(&job),
            Encoder::Sl1(e) => e.finish(&job, self.format)?,
        };
        // Offsets in all these formats are 32-bit.
        if bytes.len() > u32::MAX as usize {
            return Err(bad("file would exceed 4 GiB"));
        }
        write_atomic(path, &bytes)
    }
}

/// What the format writers need once all layers are in.
struct Job<'a> {
    printer: &'a Printer,
    resin: &'a Resin,
    layers: u32,
    seconds: f32,
    volume_ml: f32,
    preview: image::RgbaImage,
    name: String,
}

/// Errors when `path` exists and `overwrite` is not set.
pub(crate) fn check_target(path: &Path, overwrite: bool) -> Result<()> {
    // ponytail: check-then-rename; a file created in between is replaced.
    // Use renameat2(NOREPLACE) if concurrent writers ever matter.
    if !overwrite && path.exists() {
        return Err(bad(format!(
            "{} already exists (overwrite not requested)",
            path.display()
        )));
    }
    Ok(())
}

/// Writes through a temporary file and a rename, so `path` is never half written
/// and a symlink at `path` is replaced, not followed.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let io = |e| Error::io(path.display().to_string(), e);
    let name = path
        .file_name()
        .ok_or_else(|| bad(format!("{} is not a file path", path.display())))?;
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let mut file = std::fs::File::create_new(&tmp).map_err(io)?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(io)
}

/// Slices `scene` and writes it to `path` in `format`.
#[allow(clippy::too_many_arguments)]
pub fn export(
    scene: &Scene,
    printer: &Printer,
    resin: &Resin,
    opts: &SliceOptions,
    ctx: &JobCtx,
    format: Format,
    path: &Path,
    overwrite: bool,
) -> Result<SliceStats> {
    let mut writer = Writer::new(printer, resin, format)?;
    check_target(path, overwrite)?; // fail before slicing
    if scene.bounds().is_some_and(|b| !fits(&b, printer)) {
        let [x, y, z] = printer.volume_mm;
        return Err(bad(format!(
            "scene is outside the {x} x {y} x {z} mm build volume of '{}'",
            printer.id
        )));
    }
    let stats = crate::slice::slice(scene, printer, resin, opts, ctx, &mut |layer| {
        writer.push(&layer)
    })?;
    if ctx.is_cancelled() {
        return Err(bad("cancelled"));
    }
    writer.finish(path, overwrite)?;
    Ok(stats)
}

/// Adjacent equal values merged across rows, for the run-length encoders.
fn merged_runs(layer: &Layer) -> impl Iterator<Item = (u64, u8)> + '_ {
    let mut runs = layer.runs.iter().peekable();
    std::iter::from_fn(move || {
        let first = runs.next()?;
        let mut len = first.len as u64;
        while let Some(next) = runs.next_if(|r| r.value == first.value) {
            len += next.len as u64;
        }
        Some((len, first.value))
    })
}
