//! The whole workflow through [`Project`]: import, support, slice, export, decode.

use std::path::PathBuf;

use common::serde::SliceDeserializer;
use sslicer_core::prep::history::History;
use sslicer_core::prep::split::SplitOptions;
use sslicer_core::project::{Project, Setup};
use sslicer_core::slice::{Device, JobCtx, SliceOptions};
use sslicer_core::support::{SupportParams, geom};
use sslicer_core::{Error, Mesh, Printer, Resin, Transform, cube, export_stl, profile};

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sslicer-e2e-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A table on one leg: its top overhangs on every side.
fn table() -> Mesh {
    let mut mesh = Mesh::default();
    geom::frustum(
        &mut mesh,
        glam::Vec3::ZERO,
        glam::Vec3::Z * 6.0,
        2.0,
        2.0,
        32,
    );
    geom::frustum(
        &mut mesh,
        glam::Vec3::Z * 5.5,
        glam::Vec3::Z * 8.0,
        7.0,
        7.0,
        32,
    );
    mesh
}

fn printer() -> Printer {
    let mut p = profile::builtin_printers()
        .into_iter()
        .find(|p| p.id == "elegoo-mars-5-ultra")
        .unwrap();
    // Same machine, coarser screen, so the test is fast.
    p.px = [1534, 778];
    p
}

fn resin() -> Resin {
    profile::builtin_resins()[0].clone()
}

const CPU: SliceOptions = SliceOptions {
    device: Device::Cpu,
    antialias: 4,
};

#[test]
fn import_support_slice_export_decode() {
    let dir = dir("flow");
    let model = dir.join("table.stl");
    export_stl(&table(), &model).unwrap();

    let mut project = Project::default();
    let id = project.import(&model, 0).unwrap()[0];
    let params = SupportParams {
        layer_height_mm: resin().layer_height,
        ..Default::default()
    };
    project.generate_supports(id, params).unwrap();
    let item = project.get(id).unwrap();
    let supports = item.supports.as_ref().unwrap();
    assert!(!supports.set.anchors.is_empty());
    assert_eq!(item.mesh.bounds().unwrap().min.z, 5.0);
    assert_eq!(item.bounds().min.z, 0.0);

    let ctx = JobCtx::new();
    let sliced = project.slice(0, &printer(), &resin(), &CPU, &ctx).unwrap();
    assert_eq!(sliced.len(), 130); // 5 mm lift + 8 mm part at 0.1 mm
    assert!(sliced.islands.is_empty(), "{:?}", sliced.islands);

    let file = dir.join("table.goo");
    sliced.export(&file, false, &ctx).unwrap();
    assert!(matches!(
        sliced.export(&file, false, &ctx),
        Err(Error::Export(_))
    ));

    let bytes = std::fs::read(&file).unwrap();
    let goo = goo_format::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    assert_eq!(goo.layers.len(), sliced.len());
    for (i, encoded) in goo.layers.iter().enumerate() {
        let decoder = goo_format::LayerDecoder::new(&encoded.data);
        let mut pixels = Vec::new();
        for run in decoder {
            pixels.extend(std::iter::repeat_n(run.value, run.length as usize));
        }
        assert!(pixels == sliced.layer(i).expand(1534), "layer {i}");
    }
    // The part itself is in there: its top is a 7 mm disc (32-gon).
    let top = sliced.layer(129).area_mm2(printer().pixel_area_mm2());
    let disc = 16.0 * 49.0 * (std::f32::consts::TAU / 32.0).sin();
    assert!((top - disc).abs() < 1.0, "{top} vs {disc}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn floating_part_is_reported_and_bounds_are_enforced() {
    let mut floating = cube(4.0);
    geom::append(
        &mut floating,
        &cube(4.0).transformed(&Transform::translation(glam::Vec3::new(10.0, 0.0, 6.0))),
    );
    let mut project = Project::default();
    let id = project.add("two", floating, 0);
    let ctx = JobCtx::new();
    let sliced = project.slice(0, &printer(), &resin(), &CPU, &ctx).unwrap();
    assert_eq!(sliced.islands.len(), 1);
    let island = sliced.islands[0].1;
    assert_eq!(island.layer, 60);
    // Centre of the floating cube: import does not move meshes given to `add`.
    let at = island.pos.truncate();
    assert!(at.distance(glam::Vec2::new(10.0, 0.0)) < 0.1, "{at}");

    project.move_by(id, 500.0, 0.0).unwrap();
    assert!(project.get(id).unwrap().out_of_bounds(&printer()));
    let err = project.slice(0, &printer(), &resin(), &CPU, &ctx).err();
    assert!(
        err.unwrap()
            .to_string()
            .contains("outside the build volume")
    );

    project.move_by(id, -500.0, 0.0).unwrap();
    ctx.cancel();
    assert!(matches!(
        project.slice(0, &printer(), &resin(), &CPU, &ctx),
        Err(Error::Cancelled)
    ));
}

#[test]
fn moving_carries_supports_and_rotating_removes_them() {
    let mut project = Project::default();
    let a = project.add("a", table(), 0);
    project
        .generate_supports(a, SupportParams::default())
        .unwrap();
    let b = project.duplicate(a).unwrap();
    let before = project.get(a).unwrap().clone();
    let mut history = History::new();
    history.record(&project);

    project.arrange(&printer(), 5.0).unwrap();
    let moved = project.get(b).unwrap();
    let s = moved.supports.as_ref().unwrap();
    // Every anchor still touches the part.
    let bvh = geom::Bvh::new(&moved.mesh);
    for anchor in &s.set.anchors {
        assert!(bvh.closest(anchor.pos, 0.01).is_some(), "{anchor:?}");
    }
    assert!(!moved.out_of_bounds(&printer()));

    project
        .transform(a, Transform::rotate(glam::Vec3::X, 1.0))
        .unwrap();
    let turned = project.get(a).unwrap();
    assert!(turned.supports.is_none());
    assert_eq!(turned.bounds().min.z, 0.0);

    assert!(history.undo(&mut project));
    assert_eq!(project.get(a).unwrap().mesh, before.mesh);
    assert!(project.get(a).unwrap().supports.is_some());
}

#[test]
fn oversized_part_splits_onto_several_plates() {
    let bar = cube(1.0).transformed(&Transform::scale_nonuniform(glam::Vec3::new(
        300.0, 60.0, 30.0,
    )));
    let mut project = Project::default();
    let id = project.add("bar", bar, 0);
    let printer = printer();
    assert!(project.get(id).unwrap().out_of_bounds(&printer));
    let plan = project
        .plan_split(id, &SplitOptions::new(printer.volume_mm))
        .unwrap();
    let parts = project.apply_split(id, &plan).unwrap();
    assert!(parts.len() >= 2);
    let plates = project.arrange(&printer, 5.0).unwrap();
    assert!(plates >= 2);
    assert!(project.items.iter().all(|i| !i.out_of_bounds(&printer)));
    assert!((0..plates).all(|p| project.on_plate(p).count() > 0));
}

#[test]
fn saved_project_opens_the_same() {
    let dir = dir("save");
    let file = dir.join("job.sslicer");
    let mut project = Project::default();
    let a = project.add("table \"A\"", table(), 0);
    let b = project.add("cube", cube(5.0), 1);
    project.move_by(b, 12.0, -3.0).unwrap();
    project
        .generate_supports(a, SupportParams::default())
        .unwrap();
    let mut set = project
        .get(a)
        .unwrap()
        .supports
        .as_ref()
        .unwrap()
        .set
        .clone();
    let gone = set.anchors[0].id;
    set.delete(gone);
    project.set_supports(a, set).unwrap();
    let setup = Setup {
        settings: None,
        printer: Some(printer().id),
        resin: Some(resin()),
    };

    project.save(&setup, &file, false).unwrap();
    assert!(project.save(&setup, &file, false).is_err(), "replaced");
    let (opened, back) = Project::open(&file).unwrap();
    assert_eq!(back, setup);
    assert_eq!(opened.items.len(), 2);
    for (old, new) in project.items.iter().zip(&opened.items) {
        assert_eq!(
            (old.id, &old.name, old.plate),
            (new.id, &new.name, new.plate)
        );
        assert_eq!(old.mesh.triangles, new.mesh.triangles);
        let near = |(p, q): (&glam::Vec3, &glam::Vec3)| p.distance(*q) < 1e-4;
        assert!(old.mesh.vertices.iter().zip(&new.mesh.vertices).all(near));
    }
    let sets = [&project, &opened].map(|p| &p.get(a).unwrap().supports.as_ref().unwrap().set);
    assert_eq!(sets[0], sets[1]);
    // New parts do not reuse an id.
    let mut opened = opened;
    assert!(opened.add("new", cube(1.0), 0) > b);

    // Damaged files are errors, not crashes.
    let good = std::fs::read(&file).unwrap();
    let bad = dir.join("bad.sslicer");
    for cut in [0, 10, good.len() / 2, good.len() - 1] {
        std::fs::write(&bad, &good[..cut]).unwrap();
        assert!(Project::open(&bad).is_err(), "cut at {cut}");
    }
    for at in (0..good.len()).step_by(good.len() / 60) {
        let mut bytes = good.clone();
        bytes[at] ^= 0xff;
        std::fs::write(&bad, &bytes).unwrap();
        let _ = Project::open(&bad);
    }
    std::fs::remove_dir_all(dir).unwrap();
}
