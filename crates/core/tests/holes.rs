//! Editable holes: add, edit, remove, save and reload.

use glam::Vec3;
use sslicer_core::prep::hollow::{DrainHole, HollowOptions};
use sslicer_core::prep::volume;
use sslicer_core::project::{Project, Setup};
use sslicer_core::{JobCtx, Transform, cube};

fn hole(x: f32, diameter: f32) -> DrainHole {
    // Into the top of a 20 mm cube resting on the plate.
    DrainHole {
        position: Vec3::new(x, 0.0, 21.0),
        direction: -Vec3::Z,
        diameter,
        depth: 6.0,
    }
}

#[test]
fn add_edit_remove_save_reload() {
    let mut p = Project::default();
    let id = p.add("cube", cube(20.0), 0);
    let original = p.get(id).unwrap().mesh.clone();
    let vol = |p: &Project| volume(&p.get(id).unwrap().mesh);
    let full = vol(&p);

    p.set_holes(id, vec![hole(0.0, 3.0)]).unwrap();
    let small = vol(&p);
    assert!(small < full - 30.0);
    p.set_holes(id, vec![hole(2.0, 5.0)]).unwrap();
    assert!(vol(&p) < small - 30.0);

    // Bad input leaves the part alone.
    let before = p.get(id).unwrap().mesh.clone();
    for bad in [hole(0.0, 0.0), hole(0.0, f32::NAN), hole(500.0, 3.0)] {
        assert!(p.set_holes(id, vec![hole(2.0, 5.0), bad]).is_err());
    }
    assert!(std::sync::Arc::ptr_eq(&before, &p.get(id).unwrap().mesh));

    // Holes follow moves, turns and supports, and survive a save.
    p.move_by(id, 7.0, 0.0).unwrap();
    p.transform(id, Transform::rotate(Vec3::X, 0.5)).unwrap();
    p.generate_supports(id, Default::default()).unwrap();
    let drilled = vol(&p);
    let dir = std::env::temp_dir().join(format!("sslicer-holes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.sslicer");
    p.save(&Setup::default(), &path, true).unwrap();
    let (mut q, _) = Project::open(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let (a, b) = (p.get(id).unwrap(), q.get(id).unwrap());
    assert_eq!(b.holes.len(), 1);
    assert!(a.holes[0].position.distance(b.holes[0].position) < 1e-3);
    assert!((drilled - vol(&q)).abs() < 0.05);
    // The exported scene is the drilled mesh.
    assert_eq!(q.scene(0).objects[0].mesh.triangles, b.mesh.triangles);

    q.set_holes(id, Vec::new()).unwrap();
    assert!((vol(&q) - full).abs() < 0.05);

    // Without transforms, removal gives back the very same surface.
    let mut p = Project::default();
    let id = p.add("cube", cube(20.0), 0);
    p.drill(id, hole(0.0, 3.0)).unwrap();
    p.set_holes(id, Vec::new()).unwrap();
    assert_eq!(p.get(id).unwrap().mesh.vertices, original.vertices);
    assert_eq!(p.get(id).unwrap().mesh.triangles, original.triangles);
}

#[test]
fn automatic_drain_holes_are_editable() {
    let mut p = Project::default();
    let id = p.add("cube", cube(20.0), 0);
    let (_, n) = p
        .hollow(id, &HollowOptions::default(), &JobCtx::new())
        .unwrap();
    assert_eq!(p.get(id).unwrap().holes.len(), n);
    let drilled = volume(&p.get(id).unwrap().mesh);
    p.set_holes(id, Vec::new()).unwrap();
    assert!(volume(&p.get(id).unwrap().mesh) > drilled + 10.0);
}

#[test]
fn drain_holes_can_be_added_after_hollowing() {
    let opts = HollowOptions::default();
    let sealed = HollowOptions {
        drain_holes: 0,
        ..opts
    };
    let mut p = Project::default();
    let ctx = JobCtx::new();
    let id = p.add("cube", cube(20.0), 0);
    assert!(p.add_drain_holes(id, &opts).is_err(), "solid");
    assert_eq!(p.hollow(id, &sealed, &ctx).unwrap(), (1, 0));
    let shell = volume(&p.get(id).unwrap().mesh);

    // Too short to get through the wall: nothing changes.
    let short = HollowOptions {
        drain_depth_mm: Some(1.5),
        ..opts
    };
    assert!(p.add_drain_holes(id, &short).is_err());
    assert!(p.get(id).unwrap().holes.is_empty());
    assert_eq!(volume(&p.get(id).unwrap().mesh), shell);

    // As good as in one go; equally low corners may trade places.
    assert_eq!(p.add_drain_holes(id, &opts).unwrap(), 2);
    let both = p.add("cube", cube(20.0), 0);
    p.hollow(both, &opts, &ctx).unwrap();
    let (a, b) = (p.get(id).unwrap(), p.get(both).unwrap());
    for (x, y) in a.holes.iter().zip(&b.holes) {
        assert!((x.position.z - y.position.z).abs() < 0.01, "{x:?} {y:?}");
        assert!((x.depth - y.depth).abs() < 0.01);
    }
    assert!((volume(&a.mesh) - volume(&b.mesh)).abs() < 0.1);
    // Nothing is closed any more, so a second press adds nothing.
    assert!(p.add_drain_holes(id, &opts).is_err());

    // A cavity opened by hand is left alone.
    p.set_holes(id, vec![p.get(id).unwrap().holes[0]]).unwrap();
    assert!(p.add_drain_holes(id, &opts).is_err());

    // Struts in the cavity do not get in the way.
    let mut struts = sealed;
    struts.infill.enabled = true;
    let id = p.add("ball", sslicer_core::uv_sphere(15.0, 48, 32), 0);
    p.hollow(id, &struts, &ctx).unwrap();
    assert!(p.add_drain_holes(id, &opts).unwrap() >= 2);
}
