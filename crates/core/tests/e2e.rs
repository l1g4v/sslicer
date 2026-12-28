//! The whole workflow through [`Project`]: import, support, slice, export, decode.

use std::io::Write;
use std::path::PathBuf;

use common::serde::SliceDeserializer;
use sslicer_core::prep::history::History;
use sslicer_core::prep::split::SplitOptions;
use sslicer_core::project::{Project, Setup};
use sslicer_core::slice::{JobCtx, SliceOptions};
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

const CPU: SliceOptions = SliceOptions { antialias: 4 };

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
        original: Some("/parts/part.sslicer".into()),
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

/// The internal mesh encoding (project/file.rs): vertex count, then vertices
/// and triangles, all little endian. Used to hand-build a version-1 file.
fn encode_v1_mesh(mesh: &Mesh) -> Vec<u8> {
    let mut out = (mesh.vertices.len() as u32).to_le_bytes().to_vec();
    for v in &mesh.vertices {
        for x in v.to_array() {
            out.extend(x.to_le_bytes());
        }
    }
    for t in mesh.triangles.iter() {
        for i in t {
            out.extend(i.to_le_bytes());
        }
    }
    out
}

#[test]
fn project_with_several_beds_round_trips() {
    let dir = dir("beds");
    let file = dir.join("beds.sslicer");
    let mut project = Project::default();
    assert_eq!(project.plates(), 1, "a new project starts with one bed");
    // Three beds, each holding its own parts.
    let top = project.add_bed(Some("Top".into()));
    let bottom = project.add_bed(Some("Bottom".into()));
    assert_eq!((top, bottom, project.plates()), (1, 2, 3));
    let a = project.add("table A", table(), 0);
    let b = project.add("cube", cube(5.0), top);
    let c = project.add("bar", cube(4.0), bottom);
    project.move_by(b, 20.0, -8.0).unwrap();
    project.set_active_bed(bottom).unwrap();
    let setup = Setup {
        printer: Some(printer().id),
        resin: Some(resin()),
        settings: None,
        original: None,
    };
    project.save(&setup, &file, false).unwrap();

    let (opened, back) = Project::open(&file).unwrap();
    assert_eq!(back, setup);
    // Beds, their names and the active one survive the round trip.
    let names: Vec<_> = opened.beds.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["Bed 1", "Top", "Bottom"]);
    assert_eq!(opened.active_bed, bottom);
    assert_eq!(opened.plates(), 3);
    // Every part is on the bed it was added to, mesh and transform intact.
    assert_eq!(opened.get(a).unwrap().plate, 0);
    assert_eq!(opened.get(b).unwrap().plate, top);
    assert_eq!(opened.get(c).unwrap().plate, bottom);
    let (b_old, b_open) = (project.get(b).unwrap(), opened.get(b).unwrap());
    assert_eq!(b_old.name, "cube");
    assert_eq!(b_open.mesh.triangles, b_old.mesh.triangles);
    let near = |(p, q): (&glam::Vec3, &glam::Vec3)| p.distance(*q) < 1e-4;
    assert!(
        b_open
            .mesh
            .vertices
            .iter()
            .zip(&b_old.mesh.vertices)
            .all(near)
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn old_single_bed_project_migrates_to_beds() {
    let dir = dir("migrate");
    let file = dir.join("old.sslicer");
    // A version-1 file: no `beds`, no `active_bed`; parts carry only plate
    // indices, exactly what sslicer wrote before beds existed.
    let toml = "version = 1\n\n\
        [[parts]]\nid = 1\nname = \"table\"\nplate = 0\n\n\
        [[parts]]\nid = 2\nname = \"cube\"\nplate = 1\n";
    let meshes = [table(), cube(5.0)];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("project.toml", stored).unwrap();
    zip.write_all(toml.as_bytes()).unwrap();
    for (n, mesh) in meshes.iter().enumerate() {
        zip.start_file(format!("mesh/{n}.bin"), stored).unwrap();
        zip.write_all(&encode_v1_mesh(mesh)).unwrap();
    }
    std::fs::write(&file, zip.finish().unwrap().into_inner()).unwrap();

    let (project, _setup) = Project::open(&file).unwrap();
    // One bed per plate index in use, so the spread-out parts keep their place.
    let names: Vec<_> = project.beds.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["Bed 1", "Bed 2"]);
    assert_eq!(project.active_bed, 0);
    assert_eq!(project.get(1).unwrap().plate, 0);
    assert_eq!(project.get(2).unwrap().plate, 1);
    assert_eq!(project.get(1).unwrap().mesh.triangles, meshes[0].triangles);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bed_rules_keep_one_bed_and_isolate_edits() {
    let mut project = Project::default();
    assert_eq!(project.plates(), 1, "a new project has one bed");
    // The only bed cannot be removed.
    assert!(project.remove_bed(0).is_err(), "must keep at least one bed");
    // Add a bed, put a part on each, then move one across.
    let second = project.add_bed(None);
    assert_eq!(project.plates(), 2);
    let a = project.add("a", cube(4.0), 0);
    let b = project.add("b", cube(6.0), second);
    // Parts sit on the beds they were added to; moving one leaves the other.
    assert_eq!(project.get(a).unwrap().plate, 0);
    assert_eq!(project.get(b).unwrap().plate, second);
    project.move_to_bed(a, second).unwrap();
    assert_eq!(project.get(a).unwrap().plate, second);
    assert_eq!(project.get(b).unwrap().plate, second);
    // Bad indices and empty names are rejected.
    assert!(project.move_to_bed(a, 99).is_err());
    assert!(project.rename_bed(0, "   ").is_err());
    project.rename_bed(0, "Front").unwrap();
    assert_eq!(project.beds[0].name, "Front");
    // Removing a bed folds its parts onto the first bed and keeps one bed.
    project.remove_bed(second).unwrap();
    assert_eq!(project.plates(), 1);
    assert_eq!(project.get(a).unwrap().plate, 0);
    assert_eq!(project.get(b).unwrap().plate, 0);
    assert!(project.remove_bed(0).is_err(), "still must keep one bed");
}

#[test]
fn removing_a_bed_keeps_parts_apart_and_the_active_bed() {
    // The first bed's parts go to the second, a later bed's to the first.
    for removed in [0, 1] {
        let mut project = Project::default();
        let stay = project.add("stay", cube(20.0), 1 - removed);
        let a = project.add("a", cube(20.0), removed);
        let b = project.add("b", cube(20.0), removed);
        project.move_by(b, 30.0, 0.0).unwrap();
        project
            .generate_supports(a, SupportParams::default())
            .unwrap();
        let before = project.clone();
        project.remove_bed(removed).unwrap();

        let min = |p: &Project, id| p.get(id).unwrap().bounds().min;
        assert!(project.items.iter().all(|i| i.plate == 0));
        assert_eq!(min(&project, stay), min(&before, stay));
        let shift = min(&project, a) - min(&before, a);
        assert!((min(&project, b) - min(&before, b) - shift).length() < 1e-3);
        assert!(project.get(a).unwrap().supports.is_some());
        for (i, p) in project.items.iter().enumerate() {
            for q in &project.items[i + 1..] {
                let (p, q) = (p.bounds(), q.bounds());
                let apart = p.max.x <= q.min.x
                    || q.max.x <= p.min.x
                    || p.max.y <= q.min.y
                    || q.max.y <= p.min.y;
                assert!(apart, "{p:?} overlaps {q:?}");
            }
        }
    }

    for (active, removed, left) in [(1, 0, "Bed 2"), (2, 0, "Bed 3"), (0, 2, "Bed 1")] {
        let mut project = Project::default();
        project.add_bed(None);
        project.add_bed(None);
        project.set_active_bed(active).unwrap();
        project.remove_bed(removed).unwrap();
        assert_eq!(project.beds[project.active_bed].name, left);
    }
}
