//! Elegoo `.goo` V3.0, using the vendored mslicer layout code.

use common::progress::Progress;
use common::serde::{DynamicSerializer, SizedString};
use common::slice::{ExposureConfig, SliceConfig};
use common::units::{Milimeters, MilimetersPerMinute, Seconds};
use goo_format::{ExportOptions, File, Layer as GooLayer, LayerEncoder};

use crate::profile::{Motion, Printer};
use crate::slice::Layer;

use super::{Job, LayerSettings, merged_runs};

#[derive(Default)]
pub(super) struct Goo {
    layers: Vec<GooLayer>,
}

fn mm(v: f32) -> Milimeters {
    Milimeters::new(v)
}
fn speed(mm_s: f32) -> MilimetersPerMinute {
    MilimetersPerMinute::new(mm_s * 60.0)
}
fn secs(v: f32) -> Seconds {
    Seconds::new(v)
}

impl Goo {
    pub(super) fn push(&mut self, layer: &Layer, s: &LayerSettings, printer: &Printer) {
        let mut encoder = LayerEncoder::new();
        for (len, value) in merged_runs(layer) {
            encoder.add_run(len, value);
        }
        let mut out = encoder.finish(
            &SliceConfig::default(),
            &ExposureConfig::default(),
            mm(s.z_mm),
        );
        let m: &Motion = s.motion;
        out.pause_position_z = mm(printer.volume_mm[2]);
        out.layer_exposure_time = secs(s.exposure);
        out.before_lift_time = secs(m.rest_before_lift);
        out.after_lift_time = secs(m.rest_after_lift);
        out.after_retract_time = secs(m.rest_after_retract);
        out.lift_distance = mm(m.lift[0].distance_mm);
        out.lift_speed = speed(m.lift[0].speed_mm_s);
        out.second_lift_distance = mm(m.lift[1].distance_mm);
        out.second_lift_speed = speed(m.lift[1].speed_mm_s);
        out.retract_distance = mm(m.retract[0].distance_mm);
        out.retract_speed = speed(m.retract[0].speed_mm_s);
        out.second_retract_distance = mm(m.retract[1].distance_mm);
        out.second_retract_speed = speed(m.retract[1].speed_mm_s);
        out.light_pwm = 255;
        self.layers.push(out);
    }

    pub(super) fn finish(self, job: &Job) -> Vec<u8> {
        // An empty encode gives a header with every field initialised.
        let mut file = File::encode(
            &Progress::new(),
            &SliceConfig::default(),
            Vec::<common::slice::Layer>::new(),
            ExportOptions {
                per_layer_settings: true,
            },
        );
        file.set_preview(&job.preview);
        let (p, r) = (job.printer, job.resin);
        let h = &mut file.header;
        h.software_name = SizedString::new(b"sslicer");
        h.software_version = SizedString::new(env!("CARGO_PKG_VERSION").as_bytes());
        h.printer_name = sized(&p.name);
        h.profile_name = sized(&r.name);
        h.resolution.x = p.px[0] as u16;
        h.resolution.y = p.px[1] as u16;
        h.mirror.x = p.mirror[0];
        h.mirror.y = p.mirror[1];
        h.build_volume.x = mm(p.volume_mm[0]);
        h.build_volume.y = mm(p.volume_mm[1]);
        h.build_volume.z = mm(p.volume_mm[2]);
        h.layer_count = job.layers;
        h.printing_time = job.seconds.ceil() as u32;
        h.total_volume = job.volume_ml * 1000.0; // mm³
        h.layer_thickness = mm(r.layer_height);
        h.exposure_time = secs(r.exposure);
        h.bottom_exposure_time = secs(r.bottom_exposure);
        h.bottom_layers = r.bottom_layers;
        h.transition_layers = r.transition_layers.min(u16::MAX as u32) as u16;
        let (n, b) = (&r.normal, &r.bottom);
        h.before_lift_time = secs(n.rest_before_lift);
        h.after_lift_time = secs(n.rest_after_lift);
        h.after_retract_time = secs(n.rest_after_retract);
        h.bottom_before_lift_time = secs(b.rest_before_lift);
        h.bottom_after_lift_time = secs(b.rest_after_lift);
        h.bottom_after_retract_time = secs(b.rest_after_retract);
        h.lift_distance = mm(n.lift[0].distance_mm);
        h.lift_speed = speed(n.lift[0].speed_mm_s);
        h.second_lift_distance = mm(n.lift[1].distance_mm);
        h.second_lift_speed = speed(n.lift[1].speed_mm_s);
        h.retract_distance = mm(n.retract[0].distance_mm);
        h.retract_speed = speed(n.retract[0].speed_mm_s);
        h.second_retract_distance = mm(n.retract[1].distance_mm);
        h.second_retract_speed = speed(n.retract[1].speed_mm_s);
        h.bottom_lift_distance = mm(b.lift[0].distance_mm);
        h.bottom_lift_speed = speed(b.lift[0].speed_mm_s);
        h.bottom_second_lift_distance = mm(b.lift[1].distance_mm);
        h.bottom_second_lift_speed = speed(b.lift[1].speed_mm_s);
        h.bottom_retract_distance = mm(b.retract[0].distance_mm);
        h.bottom_retract_speed = speed(b.retract[0].speed_mm_s);
        h.bottom_second_retract_distance = mm(b.retract[1].distance_mm);
        h.bottom_second_retract_speed = speed(b.retract[1].speed_mm_s);
        h.light_pwm = 255;
        h.bottom_light_pwm = 255;

        file.layers = self.layers;
        let mut ser = DynamicSerializer::new();
        file.serialize(&mut ser);
        ser.into_inner()
    }
}

/// Truncates on a character boundary to fit a 32-byte header field.
fn sized(text: &str) -> SizedString<32> {
    let mut end = text.len().min(31);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    SizedString::new(&text.as_bytes()[..end])
}
