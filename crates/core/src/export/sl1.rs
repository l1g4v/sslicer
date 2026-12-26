//! Prusa `.sl1` / `.sl1s`: a ZIP of INI files and one 8-bit PNG per layer,
//! after PrusaSlicer's writer (spec 6.4). The printer tilts the vat, so lift
//! and retract settings are not part of the format.

use std::io::{Cursor, Write};

use image::{ImageFormat, RgbaImage, imageops};
use zip::write::{SimpleFileOptions, ZipWriter};

use crate::error::Result;
use crate::profile::Format;
use crate::slice::Layer;

use super::{Job, bad};

#[derive(Default)]
pub(super) struct Sl1 {
    pngs: Vec<Vec<u8>>,
}

impl Sl1 {
    pub(super) fn push(&mut self, layer: &Layer, [width, height]: [u32; 2]) -> Result<()> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut w| w.write_image_data(&layer.expand(width)))
            .map_err(|e| bad(format!("PNG encoding: {e}")))?;
        self.pngs.push(png);
        Ok(())
    }

    pub(super) fn finish(self, job: &Job, format: Format) -> Result<Vec<u8>> {
        let (p, r) = (job.printer, job.resin);
        let model = if format == Format::Sl1s {
            "SL1S"
        } else {
            "SL1"
        };
        // INI values are one line each; job names come from the output path.
        let name: String = job
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        // SL1 has no bottom-layer count: the firmware fades from expTimeFirst
        // to expTime over numFade layers.
        let fade = r.bottom_layers + r.transition_layers;
        let config = format!(
            "action = print\n\
             expTime = {exp}\n\
             expTimeFirst = {first}\n\
             expUserProfile = 0\n\
             fileCreationTimestamp = {time}\n\
             hollow = 0\n\
             jobDir = {name}\n\
             layerHeight = {lh}\n\
             materialName = sslicer\n\
             numFade = {fade}\n\
             numFast = 0\n\
             numSlow = {layers}\n\
             printTime = {seconds}\n\
             printerModel = {model}\n\
             printerVariant = default\n\
             prusaSlicerVersion = sslicer-{version}\n\
             usedMaterial = {ml}\n",
            exp = r.exposure,
            first = r.bottom_exposure,
            time = chrono::Utc::now().format("%Y-%m-%d at %H:%M:%S UTC"),
            lh = r.layer_height,
            layers = job.layers,
            seconds = job.seconds.ceil(),
            version = env!("CARGO_PKG_VERSION"),
            ml = job.volume_ml,
        );
        let [w, h, z] = p.volume_mm;
        let slicer = format!(
            "printer_technology = SLA\n\
             printer_model = {model}\n\
             printer_variant = default\n\
             display_width = {dw}\n\
             display_height = {dh}\n\
             display_pixels_x = {px}\n\
             display_pixels_y = {py}\n\
             display_orientation = portrait\n\
             display_mirror_x = {mx}\n\
             display_mirror_y = {my}\n\
             max_print_height = {z}\n\
             layer_height = {lh}\n\
             initial_layer_height = {lh}\n\
             exposure_time = {exp}\n\
             initial_exposure_time = {first}\n\
             faded_layers = {fade}\n",
            // PrusaSlicer states the panel in landscape for portrait machines.
            dw = w.max(h),
            dh = w.min(h),
            px = p.px[0].max(p.px[1]),
            py = p.px[0].min(p.px[1]),
            mx = p.mirror[0] as u8,
            my = p.mirror[1] as u8,
            lh = r.layer_height,
            exp = r.exposure,
            first = r.bottom_exposure,
        );

        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut add = |file: &str, data: &[u8]| -> Result<()> {
            zip.start_file(file, stored)
                .map_err(|e| bad(format!("ZIP: {e}")))?;
            zip.write_all(data).map_err(|e| bad(format!("ZIP: {e}")))
        };
        add("config.ini", config.as_bytes())?;
        add("prusaslicer.ini", slicer.as_bytes())?;
        for (i, png) in self.pngs.iter().enumerate() {
            add(&format!("{name}{i:05}.png"), png)?;
        }
        for (tw, th) in [(400, 400), (800, 480)] {
            add(
                &format!("thumbnail/thumbnail{tw}x{th}.png"),
                &thumbnail(&job.preview, tw, th)?,
            )?;
        }
        Ok(zip
            .finish()
            .map_err(|e| bad(format!("ZIP: {e}")))?
            .into_inner())
    }
}

fn thumbnail(preview: &RgbaImage, width: u32, height: u32) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    imageops::resize(preview, width, height, imageops::FilterType::Triangle)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| bad(format!("thumbnail: {e}")))?;
    Ok(out.into_inner())
}
