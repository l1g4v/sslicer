//! Modifier settings: defaults, validation, effect on geometry, save/reload.

use sslicer_core::prep::hollow::{HollowOptions, hollow};
use sslicer_core::prep::orient::{OrientWeights, auto_orient};
use sslicer_core::prep::repair::{RepairOptions, repair};
use sslicer_core::prep::split::{SplitSettings, plan_split};
use sslicer_core::prep::volume;
use sslicer_core::project::{Project, Settings, Setup};
use sslicer_core::support::{SupportParams, SupportSet, lift};
use sslicer_core::{JobCtx, cube, uv_sphere};

fn supports(params: SupportParams) -> sslicer_core::Mesh {
    let part = lift(&cube(20.0), params.z_lift_mm);
    SupportSet::generate(&part, params)
        .unwrap()
        .build(&part)
        .mesh
}

#[test]
fn defaults_keep_the_old_values() {
    let s = Settings::default();
    s.validate().unwrap();
    assert_eq!(s.support, SupportParams::default());
    assert_eq!(s.support.merge_distance_mm, 10.0);
    assert_eq!(s.support.branch_max_mm, 10.0);
    assert_eq!(s.support.head_max_tilt_deg, 60.0);
    assert_eq!(s.hollow.min_cavity_mm3, 1.0);
    assert_eq!(s.hollow.drain_depth_mm, None);
    assert!(!s.hollow.infill.enabled);
    assert_eq!(s.arrange_gap_mm, 5.0);
    assert_eq!(s.slice.antialias, 4);
}

/// Projects saved before graphics card slicing was removed name a device.
#[test]
fn a_saved_slicing_device_is_ignored() {
    let old = "[slice]\ndevice = \"gpu\"\nantialias = 8";
    let s: Settings = toml::from_str(old).unwrap();
    assert_eq!(s.slice.antialias, 8);
}

#[test]
fn invalid_and_conflicting_values_are_rejected() {
    let bad = |f: &dyn Fn(&mut Settings), needle: &str| {
        let mut s = Settings::default();
        f(&mut s);
        let e = s.validate().unwrap_err();
        assert!(e.contains(needle), "{e}");
    };
    bad(&|s| s.support.tip_diameter_mm = 2.0, "tip_diameter");
    bad(
        &|s| s.support.head_max_tilt_deg = 120.0,
        "head_max_tilt_deg",
    );
    bad(&|s| s.hollow.wall = f32::NAN, "wall");
    bad(&|s| s.hollow.voxel = Some(3.0), "voxel");
    bad(
        &|s| {
            s.hollow.infill.enabled = true;
            s.hollow.infill.strut_diameter_mm = 8.0;
        },
        "thinner",
    );
    bad(&|s| s.repair.max_hole_edges = 2, "hole edges");
    bad(&|s| s.split.min_section_mm = 0.0, "section");
    bad(&|s| s.arrange_gap_mm = -1.0, "gap");
    bad(&|s| s.slice.antialias = 3, "antialias");
    bad(
        &|s| {
            s.orient = OrientWeights {
                support_area: 0.0,
                peak_area: 0.0,
                height: 0.0,
                suction_area: 0.0,
            }
        },
        "weight",
    );
}

#[test]
fn support_parameters_change_the_geometry() {
    let base = supports(SupportParams::default());
    let thick = supports(SupportParams {
        strut_diameter_mm: 2.0,
        ..SupportParams::default()
    });
    assert!(volume(&thick) > volume(&base) * 1.5);
    let no_raft = supports(SupportParams {
        base_height_mm: 0.0,
        ..SupportParams::default()
    });
    assert!(volume(&no_raft) < volume(&base));
    let merged = supports(SupportParams {
        merge_distance_mm: 2.0,
        ..SupportParams::default()
    });
    assert_ne!(merged.vertices, base.vertices);
}

#[test]
fn head_tilt_changes_the_geometry_on_a_curved_part() {
    let ball = |tilt| {
        let params = SupportParams {
            head_max_tilt_deg: tilt,
            ..SupportParams::default()
        };
        let part = lift(&uv_sphere(10.0, 48, 32), params.z_lift_mm);
        SupportSet::generate(&part, params)
            .unwrap()
            .build(&part)
            .mesh
    };
    assert_ne!(ball(60.0).vertices, ball(10.0).vertices);
}

#[test]
fn hollowing_parameters_change_the_geometry() {
    let part = cube(20.0);
    let run = |o: HollowOptions| hollow(&part, &o, &JobCtx::new()).unwrap();
    let base = run(HollowOptions::default());
    let thick = run(HollowOptions {
        wall: 4.0,
        ..HollowOptions::default()
    });
    assert!(volume(&thick.mesh) > volume(&base.mesh));
    let mut opts = HollowOptions::default();
    opts.infill.enabled = true;
    assert!(volume(&run(opts).mesh) > volume(&base.mesh) + 50.0);
    let fixed = run(HollowOptions {
        drain_depth_mm: Some(12.0),
        ..HollowOptions::default()
    });
    assert!(fixed.holes.iter().all(|h| h.depth == 12.0));
    assert!(volume(&fixed.mesh) < volume(&base.mesh));
    let solid_only = HollowOptions {
        min_cavity_mm3: 10_000.0,
        ..HollowOptions::default()
    };
    assert!(hollow(&part, &solid_only, &JobCtx::new()).is_err());
    opts.infill.spacing_mm = 1.0;
    opts.infill.strut_diameter_mm = 0.3;
    let e = hollow(&cube(60.0), &opts, &JobCtx::new())
        .unwrap_err()
        .to_string();
    assert!(e.contains("infill spacing"), "{e}");
}

#[test]
fn orientation_weights_change_the_ranking() {
    let mut part = cube(10.0);
    for v in &mut part.vertices {
        v.y *= 2.0;
        v.z *= 6.0;
    }
    let only = |height, peak_area| OrientWeights {
        support_area: 0.0,
        peak_area,
        height,
        suction_area: 0.0,
    };
    let low = auto_orient(&part, &only(1.0, 0.0)).unwrap()[0].height;
    let thin = auto_orient(&part, &only(0.0, 1.0)).unwrap()[0].height;
    assert!(low < thin, "{low} {thin}");
}

#[test]
fn other_modifier_parameters_change_the_output() {
    let voxel = |v| {
        let opts = HollowOptions {
            voxel: Some(v),
            ..HollowOptions::default()
        };
        hollow(&uv_sphere(12.0, 48, 32), &opts, &JobCtx::new())
            .unwrap()
            .mesh
    };
    assert_ne!(voxel(0.4).vertices.len(), voxel(1.0).vertices.len());

    let mut open = cube(10.0);
    open.triangles_mut().pop();
    let opts = |max_hole_edges| RepairOptions {
        max_hole_edges,
        ..RepairOptions::default()
    };
    assert_eq!(repair(&open, &opts(3)).unwrap().1.holes_filled, 1);
    let mut wide = cube(10.0);
    wide.triangles_mut().truncate(10); // one square face missing: 4 edges
    assert!(repair(&wide, &opts(3)).is_err());
    assert!(repair(&wide, &opts(4)).is_ok());

    let split = SplitSettings::default();
    let tight = SplitSettings {
        margin_mm: 25.0,
        ..split.clone()
    };
    let pieces = |s: &SplitSettings| {
        let opts = s.to_options([100.0, 60.0, 100.0]);
        plan_split(&cube(55.0), &opts).unwrap().parts.len()
    };
    assert!(pieces(&tight) > pieces(&split));

    let spread = |gap| {
        let mut p = Project::default();
        p.add("a", cube(10.0), 0);
        p.add("b", cube(10.0), 0);
        p.arrange(&sslicer_core::profile::printers()[0], gap)
            .unwrap();
        (p.items[0].bounds().center() - p.items[1].bounds().center()).length()
    };
    assert!((spread(20.0) - spread(5.0) - 15.0).abs() < 1e-3);
}

#[test]
fn settings_survive_reload_and_old_projects_get_defaults() {
    let dir = std::env::temp_dir().join(format!("sslicer-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.sslicer");
    let mut project = Project::default();
    project.add("cube", cube(10.0), 0);

    let mut settings = Settings::default();
    settings.support.strut_diameter_mm = 1.7;
    settings.hollow.voxel = Some(0.3);
    settings.hollow.infill.enabled = true;
    settings.split.pegs = Some(Default::default());
    settings.slice.antialias = 8;
    let mut setup = Setup {
        settings: Some(settings),
        ..Setup::default()
    };
    project.save(&setup, &path, true).unwrap();
    assert_eq!(Project::open(&path).unwrap().1, setup);

    // What an older version wrote: no settings table at all.
    setup.settings = None;
    project.save(&setup, &path, true).unwrap();
    assert_eq!(Project::open(&path).unwrap().1.settings, None);
    // And a partial one fills in the rest.
    let partial: Setup = toml::from_str("[settings.hollow]\nwall = 3.0\n").unwrap();
    let s = partial.settings.unwrap();
    assert_eq!(s.hollow.wall, 3.0);
    assert_eq!(s.hollow.drain_holes, 2);
    assert_eq!(s.support, SupportParams::default());

    setup.settings = Some(Settings {
        arrange_gap_mm: -1.0,
        ..Settings::default()
    });
    assert!(project.save(&setup, &path, true).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}
