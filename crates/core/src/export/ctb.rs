//! Chitubox `.ctb`: plain v4 and encrypted v5, using the vendored mslicer code.
//!
//! Grey is stored in 7 bits. Lift heights are stored as the total of both
//! stages, with the second stage repeated in the `*_2` field (UVtools reading).

use common::progress::Progress;
use common::serde::DynamicSerializer;
use common::slice::{ExposureConfig, SliceConfig};
use common::units::{Milimeters, MilimetersPerMinute, Milliliters, Seconds};
use ctb_format::shared::LayerEncoder;
use ctb_format::v4;
#[cfg(feature = "ctb-encrypted")]
use ctb_format::v5;

use crate::error::Result;
use crate::profile::Motion;
use crate::slice::Layer;

use super::{Job, LayerSettings, merged_runs};

pub(super) enum Ctb {
    V4(Vec<v4::Layer>),
    #[cfg(feature = "ctb-encrypted")]
    V5(Vec<v5::Layer>),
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
fn lift_total(m: &Motion) -> Milimeters {
    mm(m.lift[0].distance_mm + m.lift[1].distance_mm)
}

/// The v4 and v5 layer structs have the same fields but no common trait.
macro_rules! apply {
    ($layer:ident, $s:ident) => {{
        let m = $s.motion;
        $layer.exposure_time = secs($s.exposure);
        $layer.lift_height = lift_total(m);
        $layer.lift_speed = speed(m.lift[0].speed_mm_s);
        $layer.lift_height_2 = mm(m.lift[1].distance_mm);
        $layer.lift_speed_2 = speed(m.lift[1].speed_mm_s);
        $layer.retract_speed = speed(m.retract[0].speed_mm_s);
        $layer.retract_height_2 = mm(m.retract[1].distance_mm);
        $layer.retract_speed_2 = speed(m.retract[1].speed_mm_s);
        $layer.rest_time_before_lift = secs(m.rest_before_lift);
        $layer.rest_time_after_lift = secs(m.rest_after_lift);
        $layer.rest_time_after_retract = secs(m.rest_after_retract);
        $layer.light_pwm = 255.0;
    }};
}

impl Ctb {
    pub(super) fn plain() -> Self {
        Ctb::V4(Vec::new())
    }

    pub(super) fn encrypted() -> Result<Self> {
        #[cfg(feature = "ctb-encrypted")]
        return Ok(Ctb::V5(Vec::new()));
        #[cfg(not(feature = "ctb-encrypted"))]
        return Err(super::bad(
            "this build has no encrypted CTB support (Cargo feature `ctb-encrypted`)",
        ));
    }

    pub(super) fn push(&mut self, layer: &Layer, s: &LayerSettings) {
        let mut encoder = LayerEncoder::default();
        for (len, value) in merged_runs(layer) {
            encoder.add_run(len, value);
        }
        let base = ExposureConfig::default();
        match self {
            Ctb::V4(layers) => {
                let mut out = encoder.finish_v4(&base, mm(s.z_mm));
                apply!(out, s);
                layers.push(out);
            }
            #[cfg(feature = "ctb-encrypted")]
            Ctb::V5(layers) => {
                let mut out = encoder.finish_v5(&base, mm(s.z_mm));
                apply!(out, s);
                layers.push(out);
            }
        }
    }

    pub(super) fn finish(self, job: &Job) -> Vec<u8> {
        let (p, r) = (job.printer, job.resin);
        let (n, b) = (&r.normal, &r.bottom);
        let empty = Vec::<common::slice::Layer>::new();
        let mut ser = DynamicSerializer::new();

        macro_rules! common_header {
            ($f:ident) => {{
                $f.set_preview(&job.preview);
                $f.size.x = mm(p.volume_mm[0]);
                $f.size.y = mm(p.volume_mm[1]);
                $f.size.z = mm(p.volume_mm[2]);
                $f.resolution.x = p.px[0];
                $f.resolution.y = p.px[1];
                $f.total_height = mm(job.layers as f32 * r.layer_height);
                $f.layer_height = mm(r.layer_height);
                $f.exposure_time = secs(r.exposure);
                $f.bottom_exposure_time = secs(r.bottom_exposure);
                $f.bottom_layer_count = r.bottom_layers;
                $f.light_pwm = 255;
                $f.bottom_light_pwm = 255;
            }};
        }

        match self {
            Ctb::V4(layers) => {
                let mut f =
                    v4::File::encode(&Progress::new(), &SliceConfig::default(), empty, true);
                common_header!(f);
                f.print_time = secs(job.seconds);
                let pp = &mut f.print_parameters;
                pp.lift_height = lift_total(n);
                pp.lift_speed = speed(n.lift[0].speed_mm_s);
                pp.retract_speed = speed(n.retract[0].speed_mm_s);
                pp.bottom_lift_height = lift_total(b);
                pp.bottom_lift_speed = speed(b.lift[0].speed_mm_s);
                pp.volume = Milliliters::new(job.volume_ml);
                pp.bottom_layer_count = r.bottom_layers;
                let sp = &mut f.slicer_parameters;
                sp.machine_name = p.name.clone();
                sp.transition_layers = r.transition_layers;
                sp.lift_height_2 = mm(n.lift[1].distance_mm);
                sp.lift_speed_2 = speed(n.lift[1].speed_mm_s);
                sp.bottom_lift_height_2 = mm(b.lift[1].distance_mm);
                sp.bottom_lift_speed_2 = speed(b.lift[1].speed_mm_s);
                sp.retract_height_2 = mm(n.retract[1].distance_mm);
                sp.retract_speed_2 = speed(n.retract[1].speed_mm_s);
                sp.rest_time_after_lift = secs(n.rest_after_lift);
                sp.rest_time_after_retract = secs(n.rest_after_retract);
                let ext = &mut sp.ext;
                ext.bottom_retract_speed = speed(b.retract[0].speed_mm_s);
                ext.bottom_retract_speed_2 = speed(b.retract[1].speed_mm_s);
                ext.bottom_retract_height_2 = mm(b.retract[1].distance_mm);
                ext.rest_time_after_lift = secs(n.rest_after_lift);
                ext.rest_time_before_lift = secs(n.rest_before_lift);
                ext.rest_time_after_retract = secs(n.rest_after_retract);
                ext.last_layer_idx = job.layers - 1;
                f.layers = layers;
                f.serialize(&mut ser);
            }
            #[cfg(feature = "ctb-encrypted")]
            Ctb::V5(layers) => {
                let mut f =
                    v5::File::encode(&Progress::new(), &SliceConfig::default(), empty, true);
                common_header!(f);
                f.print_time = job.seconds.ceil() as u32;
                f.material_milliliters = job.volume_ml;
                f.machine_name = p.name.clone();
                f.resin_parameters.machine_name = p.name.clone();
                f.resin_parameters.resin_name = r.name.clone();
                f.transition_layer_count = r.transition_layers;
                f.last_layer_index = job.layers - 1;
                f.lift_height = lift_total(n);
                f.lift_speed = speed(n.lift[0].speed_mm_s);
                f.retract_speed = speed(n.retract[0].speed_mm_s);
                f.lift_height_2 = mm(n.lift[1].distance_mm);
                f.lift_speed_2 = speed(n.lift[1].speed_mm_s);
                f.retract_height_2 = mm(n.retract[1].distance_mm);
                f.retract_speed_2 = speed(n.retract[1].speed_mm_s);
                f.bottom_lift_height = lift_total(b);
                f.bottom_lift_speed = speed(b.lift[0].speed_mm_s);
                f.bottom_retract_speed = speed(b.retract[0].speed_mm_s);
                f.bottom_lift_height_2 = mm(b.lift[1].distance_mm);
                f.bottom_lift_speed_2 = speed(b.lift[1].speed_mm_s);
                f.bottom_retract_height_2 = mm(b.retract[1].distance_mm);
                f.bottom_retract_speed_2 = speed(b.retract[1].speed_mm_s);
                f.rest_time_before_lift = secs(n.rest_before_lift);
                f.rest_time_after_lift = secs(n.rest_after_lift);
                f.rest_time_after_retract = secs(n.rest_after_retract);
                f.rest_time_after_lift_2 = secs(n.rest_after_lift);
                f.rest_time_after_lift_3 = secs(n.rest_after_lift);
                f.rest_time_after_retract_2 = secs(n.rest_after_retract);
                f.layers = layers;
                f.serialize(&mut ser);
            }
        }
        ser.into_inner()
    }
}
