//! Model preparation and splitting.

use std::sync::{Arc, OnceLock};

use glam::{Quat, Vec3};
use sslicer_core::prep::arrange::arrange;
use sslicer_core::prep::history::History;
use sslicer_core::prep::hollow::{DrainHole, HollowOptions, drill, hollow};
use sslicer_core::prep::orient::auto_orient;
use sslicer_core::prep::repair::{RepairOptions, repair};
use sslicer_core::prep::split::{
    PegOptions, Plane, SplitOptions, apply_split, plan_split, plane_cut,
};
use sslicer_core::prep::{bodies, edge_defects, volume};
use sslicer_core::{Error, JobCtx, Mesh, Scene, Transform, cube, uv_sphere};

/// Documented tolerance: relative volume error of a split without connectors.
const VOLUME_TOL: f64 = 1e-4;

fn boxed(x: f32, y: f32, z: f32) -> Mesh {
    cube(1.0).transformed(&Transform::scale_nonuniform(Vec3::new(x, y, z)))
}

/// A lumpy, stretched, tilted sphere.
fn potato() -> Mesh {
    let mut m = uv_sphere(20.0, 48, 32);
    for v in &mut m.vertices {
        let d = v.normalize();
        *v *= 1.0 + 0.2 * (3.0 * d.x).sin() * (2.0 * d.y + d.z).cos();
        *v *= Vec3::new(3.0, 1.2, 1.0);
        *v = Quat::from_rotation_z(0.5) * *v;
    }
    m
}

fn assert_watertight(m: &Mesh) {
    assert_eq!(edge_defects(m), (0, 0));
    assert!(volume(m) > 0.0);
}

fn assert_fits(m: &Mesh, opts: &SplitOptions) {
    let s = m.bounds().unwrap().size();
    let l = Vec3::from_array(opts.volume) - Vec3::splat(2.0 * opts.margin - 1e-3);
    let xy = (s.x <= l.x && s.y <= l.y) || (s.y <= l.x && s.x <= l.y);
    assert!(xy && s.z <= l.z, "part {s} exceeds {l}");
}

fn check_split(mesh: &Mesh, opts: &SplitOptions) -> Vec<Mesh> {
    let before = mesh.clone();
    let plan = plan_split(mesh, opts).unwrap();
    assert!(!plan.cuts.is_empty());
    let parts = apply_split(mesh, &plan).unwrap();
    assert_eq!(&before, mesh);
    assert_eq!(parts.len(), plan.parts.len());
    for p in &parts {
        assert_watertight(p);
        assert_fits(p, opts);
    }
    if opts.pegs.is_none() {
        let sum: f64 = parts.iter().map(volume).sum();
        assert!(((sum - volume(mesh)) / volume(mesh)).abs() < VOLUME_TOL);
    }
    parts
}

#[test]
fn split_box() {
    let parts = check_split(
        &boxed(180.0, 40.0, 30.0),
        &SplitOptions::new([100.0, 60.0, 100.0]),
    );
    assert_eq!(parts.len(), 2);
}

#[test]
fn split_irregular() {
    let parts = check_split(&potato(), &SplitOptions::new([70.0, 60.0, 80.0]));
    assert!(parts.len() >= 2);
}

#[test]
fn split_with_pegs() {
    let mesh = boxed(150.0, 30.0, 30.0);
    let mut opts = SplitOptions::new([100.0, 60.0, 100.0]);
    opts.pegs = Some(PegOptions::default());
    let plan = plan_split(&mesh, &opts).unwrap();
    assert!(!plan.connectors.is_empty());
    let parts = check_split(&mesh, &opts);
    let c = &plan.connectors[0];
    // The peg side gains material, the socket side loses slightly more.
    assert!(volume(&parts[c.peg]) > volume(&plan.parts[c.peg]) + 1.0);
    assert!(volume(&parts[c.socket]) < volume(&plan.parts[c.socket]) - 1.0);
}

#[test]
fn split_hollow_model_keeps_cavities_attached() {
    let shell = hollow(
        &boxed(150.0, 40.0, 40.0),
        &HollowOptions::default(),
        &JobCtx::new(),
    )
    .unwrap();
    check_split(&shell.mesh, &SplitOptions::new([100.0, 60.0, 100.0]));
}

#[test]
fn manual_cut_is_capped() {
    let parts = plane_cut(
        &cube(10.0),
        Plane {
            normal: [0.0, 0.0, 2.0],
            offset: 8.0,
        },
    )
    .unwrap();
    assert_eq!(parts.len(), 2);
    parts.iter().for_each(assert_watertight);
    assert!((volume(&parts[0]) - 400.0).abs() < 0.01);
    let miss = Plane {
        normal: [1.0, 0.0, 0.0],
        offset: 50.0,
    };
    assert!(plane_cut(&cube(10.0), miss).is_err());
}

#[test]
fn bad_input_errors_and_is_unchanged() {
    let mut open = cube(200.0);
    open.triangles_mut().pop();
    let before = open.clone();
    let opts = SplitOptions::new([100.0, 100.0, 100.0]);
    assert!(matches!(
        plan_split(&open, &opts),
        Err(Error::NotManifold { .. })
    ));
    assert!(matches!(
        hollow(&open, &HollowOptions::default(), &JobCtx::new()),
        Err(Error::NotManifold { .. })
    ));
    assert_eq!(open, before);
    assert!(matches!(
        plan_split(&cube(200.0), &SplitOptions::new([3.0, 3.0, 3.0])),
        Err(Error::Unsplittable(_))
    ));
    let mut few = opts.clone();
    few.max_parts = 3;
    assert!(matches!(
        plan_split(&cube(300.0), &few),
        Err(Error::Unsplittable(_))
    ));
    assert!(hollow(&cube(3.0), &HollowOptions::default(), &JobCtx::new()).is_err());
}

#[test]
fn hollowing_can_be_cancelled() {
    let ball = uv_sphere(30.0, 64, 48);
    let opts = HollowOptions::default();
    // At the start, after the grid, after the cavity surface and near the end.
    for stop_at in [0.0, 0.1, 0.3, 0.8] {
        let this = Arc::new(OnceLock::<JobCtx>::new());
        let job = this.clone();
        let ctx = JobCtx::new().with_progress(move |done| {
            if done >= stop_at {
                job.get().unwrap().cancel();
            }
        });
        this.set(ctx.clone()).unwrap();
        let result = hollow(&ball, &opts, &ctx);
        assert!(matches!(result, Err(Error::Cancelled)), "{stop_at}");
    }
}

/// Where two bodies overlap the cavity must still come out empty.
#[test]
fn hollow_overlapping_bodies() {
    let mut part = cube(30.0);
    let mut other = cube(30.0);
    let by = Vec3::new(8.0, 6.0, 4.0);
    other.vertices.iter_mut().for_each(|v| *v += by);
    let base = part.vertices.len() as u32;
    part.vertices.extend(&other.vertices);
    let moved = other.triangles.iter().map(|t| t.map(|i| i + base));
    part.triangles_mut().extend(moved);
    let opts = HollowOptions {
        drain_holes: 0,
        ..HollowOptions::default()
    };
    let h = hollow(&part, &opts, &JobCtx::new()).unwrap();
    // The middle of the overlap: one cavity, so as many faces up as down above it.
    let p = Vec3::new(4.1, 3.2, 17.0);
    let turns: i32 = (h.mesh.triangles.iter())
        .map(|t| t.map(|i| h.mesh.vertices[i as usize]))
        .filter_map(|[a, b, c]| {
            let n = (b - a).cross(c - a);
            let side = |a: Vec3, b: Vec3| (a - p).truncate().perp_dot((b - p).truncate()) * n.z;
            let hit = side(a, b) > 0.0 && side(b, c) > 0.0 && side(c, a) > 0.0;
            let above = hit && (a - p).dot(n) * n.z > 0.0;
            above.then_some(n.z.signum() as i32)
        })
        .sum();
    assert_eq!(turns, 0);
}

#[test]
fn hollow_box_wall_and_drains() {
    let solid = cube(30.0);
    let opts = HollowOptions::default();
    let h = hollow(&solid, &opts, &JobCtx::new()).unwrap();
    assert_watertight(&h.mesh);
    assert_eq!(h.cavities.len(), 1);
    assert_eq!(h.holes.len(), 2);
    // Distance from the cavity surface to the box faces.
    let thinnest = h.cavities[0]
        .vertices
        .iter()
        .map(|v| {
            (15.0 - v.x.abs())
                .min(15.0 - v.y.abs())
                .min(v.z)
                .min(30.0 - v.z)
        })
        .fold(f32::MAX, f32::min);
    assert!((thinnest - opts.wall).abs() < 0.25, "wall {thinnest}");
    // One connected surface: the holes join cavity and outside.
    assert_eq!(connected_surfaces(&h.mesh), 1);
    let sealed = hollow(
        &solid,
        &HollowOptions {
            drain_holes: 0,
            ..opts
        },
        &JobCtx::new(),
    )
    .unwrap();
    assert_eq!(connected_surfaces(&sealed.mesh), 2);
}

#[test]
fn hollow_sphere_wall() {
    let h = hollow(
        &uv_sphere(15.0, 64, 48),
        &HollowOptions::default(),
        &JobCtx::new(),
    )
    .unwrap();
    assert_watertight(&h.mesh);
    for v in &h.cavities[0].vertices {
        assert!(
            (15.0 - v.length() - 2.0).abs() < 0.25,
            "radius {}",
            v.length()
        );
    }
}

/// Surface components by shared vertices.
fn connected_surfaces(m: &Mesh) -> usize {
    let mut label: Vec<usize> = (0..m.vertices.len()).collect();
    loop {
        let mut changed = false;
        for t in m.triangles.iter() {
            let low = t.iter().map(|&i| label[i as usize]).min().unwrap();
            for &i in t {
                changed |= label[i as usize] != low;
                label[i as usize] = low;
            }
        }
        if !changed {
            break;
        }
    }
    label.sort_unstable();
    label.dedup();
    label.len()
}

#[test]
fn repair_fixes_soup_holes_and_winding() {
    let good = cube(10.0);
    // Unindexed, one face flipped, one duplicated, one missing.
    let mut soup = Mesh::default();
    for (i, t) in good.triangles.iter().enumerate().skip(1) {
        for copy in 0..if i == 3 { 2 } else { 1 } {
            let n = soup.vertices.len() as u32;
            soup.vertices.extend(t.map(|v| good.vertices[v as usize]));
            soup.triangles_mut().push(if i == 5 && copy == 0 {
                [n, n + 2, n + 1]
            } else {
                [n, n + 1, n + 2]
            });
        }
    }
    let (fixed, report) = repair(&soup, &RepairOptions::default()).unwrap();
    assert_watertight(&fixed);
    assert_eq!(report.holes_filled, 1);
    assert!((volume(&fixed) - 1000.0).abs() < 0.01);
    assert_eq!(bodies(&fixed).len(), 1);
}

#[test]
fn orient_avoids_suction_cups() {
    let cup = drill(
        &cube(20.0),
        &[DrainHole {
            position: Vec3::new(0.0, 0.0, 21.0),
            direction: Vec3::NEG_Z,
            diameter: 14.0,
            depth: 16.0,
        }],
    )
    .unwrap();
    let top = auto_orient(&cup, &Default::default()).unwrap();
    assert!(top[0].suction_area < 1.0, "{:?}", top[0]);
    assert!(!top.is_empty() && top.len() <= 5);
    assert!(top.windows(2).all(|w| w[0].score <= w[1].score));
}

#[test]
fn arrange_and_undo() {
    let mut scene = Scene::new();
    for _ in 0..4 {
        scene.add("c", cube(20.0));
    }
    let mut history = History::new();
    history.record(&scene);
    arrange(&mut scene, [50.0, 50.0], 2.0).unwrap();
    let boxes: Vec<_> = scene
        .objects
        .iter()
        .map(|o| o.world_mesh().bounds().unwrap())
        .collect();
    for (i, a) in boxes.iter().enumerate() {
        assert!(a.min.x >= -25.0 && a.max.x <= 25.0 && a.min.y >= -25.0 && a.max.y <= 25.0);
        for b in &boxes[i + 1..] {
            assert!(
                a.max.x < b.min.x || b.max.x < a.min.x || a.max.y < b.min.y || b.max.y < a.min.y
            );
        }
    }
    assert!(arrange(&mut scene, [30.0, 30.0], 2.0).is_err());
    assert!(history.undo(&mut scene));
    assert_eq!(scene.objects[0].transform, Transform::identity());
}

#[test]
fn mirror_keeps_outward_winding() {
    assert_watertight(&cube(5.0).transformed(&Transform::mirror(Vec3::X)));
}
