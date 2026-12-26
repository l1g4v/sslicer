//! Round trips for every export format: pixels and key metadata.
//! The GOO/CTB decoders share code with the writers; `scripts/uvtools-check`
//! is the independent check.

use std::io::{Cursor, Read};
use std::path::PathBuf;

use common::serde::SliceDeserializer;
use sslicer_core::export::{Writer, export, format_for_path};
use sslicer_core::profile::{Format, builtin_printers, builtin_resins};
use sslicer_core::slice::{Device, JobCtx, Layer, SliceOptions};
use sslicer_core::{Error, Printer, Resin, Scene, cube};

/// Small screen so the test is fast.
fn printer(format: Format) -> Printer {
    let mut p = builtin_printers()[0].clone();
    p.px = [300, 200];
    p.volume_mm = [30.0, 20.0, 50.0];
    p.formats = vec![format];
    p
}

fn resin() -> Resin {
    let mut r = builtin_resins()[0].clone(); // 100 µm
    r.bottom_layers = 2;
    r.transition_layers = 2;
    r
}

/// Six layers with flat areas, long runs, every grey level and small steps.
fn layers() -> Vec<Layer> {
    (0..6u32)
        .map(|i| {
            let grey: Vec<u8> = (0..300 * 200u32)
                .map(|n| match n / 300 {
                    0..50 => 0,
                    50..100 => 255,
                    100..120 => (n % 300).min(255) as u8,
                    120..140 => 100 + ((n / 3 + i) % 7) as u8,
                    _ => {
                        if n % 300 < 40 + 20 * i {
                            255
                        } else {
                            (i * 40) as u8
                        }
                    }
                })
                .collect();
            Layer::from_grey(i, (i + 1) as f32 * 0.1, 300, &grey)
        })
        .collect()
}

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sslicer-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn write(format: Format, name: &str) -> Vec<u8> {
    let (p, r) = (printer(format), resin());
    let mut w = Writer::new(&p, &r, format).unwrap();
    layers().iter().for_each(|l| w.push(l).unwrap());
    let path = tmp(name);
    w.finish(&path, true).unwrap();
    std::fs::read(path).unwrap()
}

fn assert_pixels(decoded: impl IntoIterator<Item = (u64, u8)>, layer: &Layer, tolerance: u8) {
    let mut got = Vec::new();
    for (len, value) in decoded {
        got.extend(std::iter::repeat_n(value, len as usize));
    }
    let want = layer.expand(300);
    assert_eq!(got.len(), want.len(), "layer {}", layer.index);
    let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(
        worst.unwrap() <= tolerance,
        "layer {}: {worst:?}",
        layer.index
    );
}

fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-3, "{a} != {b}");
}

/// Bottom 8 s, then thirds of the way to 2.2 s, then 2.2 s.
const EXPOSURES: [f32; 6] = [8.0, 8.0, 8.0 - 5.8 / 3.0, 8.0 - 5.8 * 2.0 / 3.0, 2.2, 2.2];

#[test]
fn goo_round_trip() {
    let bytes = write(Format::Goo, "a.goo");
    let f = goo_format::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    let h = &f.header;
    assert_eq!((h.resolution.x, h.resolution.y), (300, 200));
    assert_eq!((h.layer_count, h.bottom_layers), (6, 2));
    close(h.layer_thickness.raw(), 0.1);
    close(h.lift_speed.raw(), 60.0);
    close(h.second_lift_speed.raw(), 120.0);
    close(h.second_lift_distance.raw(), 3.0);
    for (i, (l, want)) in f.layers.iter().zip(layers()).enumerate() {
        close(l.layer_exposure_time.raw(), EXPOSURES[i]);
        close(l.layer_position_z.raw(), want.z_top_mm);
        let decoder = goo_format::LayerDecoder::new(&l.data);
        assert_eq!(l.checksum, decoder.checksum());
        assert_pixels(decoder.map(|r| (r.length, r.value)), &want, 0);
    }
}

#[test]
fn ctb_v4_round_trip() {
    let bytes = write(Format::Ctb, "a.ctb");
    let f = ctb_format::v4::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    assert_eq!((f.resolution.x, f.resolution.y), (300, 200));
    assert_eq!((f.layers.len(), f.bottom_layer_count), (6, 2));
    close(f.layer_height.raw(), 0.1);
    close(f.print_parameters.lift_height.raw(), 4.0);
    close(f.slicer_parameters.lift_height_2.raw(), 3.0);
    for (i, (l, want)) in f.layers.iter().zip(layers()).enumerate() {
        close(l.exposure_time.raw(), EXPOSURES[i]);
        close(l.position_z.raw(), want.z_top_mm);
        let runs = ctb_format::shared::LayerDecoder::new(&l.data);
        assert_pixels(runs.map(|r| (r.length, r.value)), &want, 1);
    }
}

#[cfg(feature = "ctb-encrypted")]
#[test]
fn ctb_v5_round_trip() {
    let bytes = write(Format::CtbEncrypted, "a5.ctb");
    let f = ctb_format::v5::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    assert_eq!((f.resolution.x, f.resolution.y), (300, 200));
    assert_eq!((f.layers.len(), f.bottom_layer_count), (6, 2));
    close(f.layer_height.raw(), 0.1);
    close(f.lift_height.raw(), 4.0);
    for (i, (l, want)) in f.layers.iter().zip(layers()).enumerate() {
        close(l.exposure_time.raw(), EXPOSURES[i]);
        let runs = ctb_format::shared::LayerDecoder::new(&l.data);
        assert_pixels(runs.map(|r| (r.length, r.value)), &want, 1);
    }
}

#[test]
fn sl1_round_trip() {
    for (format, model) in [(Format::Sl1, "SL1"), (Format::Sl1s, "SL1S")] {
        let bytes = write(format, "job.sl1");
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut config = String::new();
        zip.by_name("config.ini")
            .unwrap()
            .read_to_string(&mut config)
            .unwrap();
        for line in [
            "expTime = 2.2",
            "expTimeFirst = 8",
            "layerHeight = 0.1",
            "numFade = 4",
            "numSlow = 6",
            "jobDir = job",
            &format!("printerModel = {model}"),
        ] {
            assert!(config.lines().any(|l| l == line), "missing {line}");
        }
        for (i, want) in layers().iter().enumerate() {
            let mut png = Vec::new();
            zip.by_name(&format!("job{i:05}.png"))
                .unwrap()
                .read_to_end(&mut png)
                .unwrap();
            let image = image::load_from_memory(&png).unwrap().into_luma8();
            assert_eq!(image.dimensions(), (300, 200));
            assert_eq!(image.into_raw(), want.expand(300));
        }
    }
}

fn message(r: Result<impl Sized, Error>) -> String {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn bad_input_is_refused() {
    let (p, r) = (printer(Format::Goo), resin());
    assert!(message(Writer::new(&p, &r, Format::Sl1)).contains("does not accept"));
    assert!(message(format_for_path(&p, "x.ctb".as_ref())).contains("accepts: goo"));

    let mut zero = p.clone();
    zero.px = [0, 200];
    assert!(message(Writer::new(&zero, &r, Format::Goo)).contains("resolution"));
    let mut slow = r.clone();
    slow.normal.lift[0].speed_mm_s = 0.0;
    assert!(message(Writer::new(&p, &slow, Format::Goo)).contains("speed"));
    let mut uneven = r.clone();
    uneven.normal.retract[0].distance_mm = 9.0;
    assert!(message(Writer::new(&p, &uneven, Format::Goo)).contains("retract"));

    // Layers sliced for another resolution.
    let mut wrong = p.clone();
    wrong.px = [600, 200];
    let mut w = Writer::new(&wrong, &r, Format::Goo).unwrap();
    assert!(message(w.push(&layers()[0])).contains("needs 600x200"));
    assert!(message(w.finish(&tmp("none.goo"), true)).contains("no layers"));
}

#[test]
fn failed_export_leaves_nothing_and_keeps_old_file() {
    let (p, r) = (printer(Format::Goo), resin());
    let opts = SliceOptions {
        device: Device::Cpu,
        antialias: 1,
    };
    let path = tmp("keep.goo");
    std::fs::write(&path, "old").unwrap();
    let mut scene = Scene::new();
    scene.add("cube", cube(5.0));
    let run = |scene: &Scene, ctx: &JobCtx, overwrite| {
        export(scene, &p, &r, &opts, ctx, Format::Goo, &path, overwrite)
    };

    assert!(message(run(&scene, &JobCtx::new(), false)).contains("already exists"));
    let cancelled = JobCtx::new();
    cancelled.cancel();
    assert!(run(&scene, &cancelled, true).is_err());
    let mut big = Scene::new();
    big.add("cube", cube(25.0));
    assert!(message(run(&big, &JobCtx::new(), true)).contains("build volume"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");

    run(&scene, &JobCtx::new(), true).unwrap();
    assert!(std::fs::read(&path).unwrap().starts_with(b"V3.0"));
    let leftovers = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        // Other tests write their own temporary files here at the same time.
        .filter(|n| n.contains("keep.goo") && n.ends_with(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn every_builtin_profile_accepts_its_formats() {
    for p in builtin_printers() {
        for &format in &p.formats {
            #[cfg(not(feature = "ctb-encrypted"))]
            if format == Format::CtbEncrypted {
                continue;
            }
            Writer::new(&p, &resin(), format).unwrap();
        }
    }
}
