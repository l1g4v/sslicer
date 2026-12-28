use glam::Vec3;
use sslicer_core::support::geom::{append, frustum};
use sslicer_core::support::*;
use sslicer_core::{JobCtx, Mesh, cube, uv_sphere};

fn boxed(min: Vec3, max: Vec3) -> Mesh {
    let s = max - min;
    let unit = cube(1.0);
    let v = unit
        .vertices
        .iter()
        .map(|v| min + (*v + Vec3::new(0.5, 0.5, 0.0)) * s)
        .collect();
    unit.with_vertices(v)
}

fn join(parts: &[Mesh]) -> Mesh {
    let mut m = Mesh::default();
    for p in parts {
        append(&mut m, p);
    }
    m
}

fn flat() -> Mesh {
    boxed(Vec3::new(-20.0, -20.0, 0.0), Vec3::new(20.0, 20.0, 2.0))
}

fn arch() -> Mesh {
    join(&[
        boxed(Vec3::new(-19.0, -4.0, 0.0), Vec3::new(-15.0, 4.0, 15.0)),
        boxed(Vec3::new(15.0, -4.0, 0.0), Vec3::new(19.0, 4.0, 15.0)),
        boxed(Vec3::new(-19.0, -4.0, 14.9), Vec3::new(19.0, 4.0, 18.0)),
    ])
}

fn sphere() -> Mesh {
    uv_sphere(10.0, 64, 32)
}

fn floating() -> Mesh {
    join(&[
        boxed(Vec3::new(-10.0, -3.0, 0.0), Vec3::new(-4.0, 3.0, 6.0)),
        boxed(Vec3::new(0.0, -3.0, 4.0), Vec3::new(6.0, 3.0, 9.0)),
        boxed(Vec3::new(10.0, -1.0, 9.0), Vec3::new(11.0, 0.0, 10.0)),
        boxed(Vec3::new(-2.0, 8.0, 12.0), Vec3::new(1.0, 11.0, 13.0)),
    ])
}

/// Sphere cluster with 1 mm limbs.
fn organic() -> Mesh {
    let at = |m: Mesh, c: Vec3| m.with_vertices(m.vertices.iter().map(|v| *v + c).collect());
    let hubs = [
        Vec3::new(0.0, 0.0, 8.0),
        Vec3::new(7.0, 2.0, 12.0),
        Vec3::new(-6.0, -3.0, 13.0),
        Vec3::new(1.0, 6.0, 17.0),
    ];
    let mut m = join(&hubs.map(|c| at(uv_sphere(3.5, 32, 16), c)));
    for (a, b) in [(0, 1), (0, 2), (0, 3)] {
        frustum(&mut m, hubs[a], hubs[b], 0.5, 0.5, 12);
    }
    frustum(
        &mut m,
        hubs[2],
        hubs[2] + Vec3::new(-6.0, 0.0, -5.0),
        0.5,
        0.5,
        12,
    );
    m
}

fn models() -> [(&'static str, Mesh); 5] {
    [
        ("flat", flat()),
        ("arch", arch()),
        ("sphere", sphere()),
        ("islands", floating()),
        ("organic", organic()),
    ]
}

fn run(model: &Mesh, mode: Mode) -> (SupportSet, Supports, Report, Mesh) {
    let params = SupportParams {
        mode,
        ..Default::default()
    };
    let part = lift(model, params.z_lift_mm);
    let set = SupportSet::generate(&part, params).unwrap();
    let sup = set.build(&part);
    let report = validate(&part, &set, &sup);
    (set, sup, report, part)
}

/// Acceptance: no unsupported island (or it is reported), no collisions; plus
/// the comparison table against the uniform-grid baseline.
#[test]
fn acceptance_and_baseline_table() {
    println!(
        "model    mode     anchors volume_mm3 islands minima weak unrouted collisions lattice"
    );
    for (name, model) in models() {
        let mut grid_count = None;
        for mode in [Mode::Grid, Mode::Tree, Mode::Auto] {
            let (_, sup, r, _) = run(&model, mode);
            grid_count = grid_count.or(Some(r.anchor_count));
            println!(
                "{name:<8} {:<8} {:>7} {:>10.1} {:>7} {:>6} {:>4} {:>8} {:>10} {}",
                format!("{mode:?}"),
                r.anchor_count,
                r.support_volume_mm3,
                r.islands.len(),
                r.unsupported_minima.len(),
                r.weak_layers.len(),
                r.unrouted.len(),
                r.collisions.len(),
                sup.lattice
            );
            for u in r.unrouted.iter().take(6) {
                println!("  unrouted {:?}", u.pos);
            }
            for w in &r.weak_layers {
                println!("  weak {w:?}");
            }
            if mode != Mode::Grid {
                assert!(r.islands.is_empty(), "{name} {mode:?}: {:?}", r.islands);
                assert!(
                    r.collisions.is_empty(),
                    "{name} {mode:?}: {:?}",
                    r.collisions
                );
                assert!(r.anchor_count > 0);
                assert!(r.weak_layers.is_empty(), "{name} {mode:?}");
                // Contact budget: well below twice what a plain grid uses.
                let grid = grid_count.expect("grid runs first");
                assert!(r.anchor_count <= grid * 8 / 5, "{name} {mode:?}");
                assert!(
                    r.unsupported_minima.is_empty(),
                    "{name} {mode:?}: {:?}",
                    r.unsupported_minima
                );
            }
        }
    }
}

/// A box with an inner box cut out by reversed winding.
fn hollowed(inner_min: Vec3, inner_max: Vec3) -> Mesh {
    let mut inner = boxed(inner_min, inner_max);
    inner.triangles_mut().iter_mut().for_each(|t| t.swap(1, 2));
    join(&[
        boxed(Vec3::new(-10.0, -10.0, 0.0), Vec3::new(10.0, 10.0, 12.0)),
        inner,
    ])
}

#[test]
fn suction_cups_need_a_vent() {
    let (a, b) = (Vec3::new(-6.0, -6.0, 2.0), Vec3::new(6.0, 6.0, 10.0));
    let find = |m: &Mesh| find_cups(std::slice::from_ref(m), 0.05);

    // Closed all round: resin stays inside.
    let cups = find(&hollowed(a, b));
    assert_eq!(cups.len(), 1);
    assert!(cups[0].sealed);
    assert_eq!(cups[0].layer, 40);
    assert!((cups[0].area_mm2 - 144.0).abs() < 8.0, "{cups:?}");
    assert!(cups[0].pos.truncate().length() < 0.5, "{cups:?}");

    // Open towards the film only, like a mug on its base.
    let mug = hollowed(a, Vec3::new(b.x, b.y, 12.0));
    let cups = find(&mug);
    assert_eq!(cups.len(), 1);
    assert!(!cups[0].sealed);
    // A taller neighbour does not change that.
    let tower = boxed(Vec3::new(15.0, 0.0, 0.0), Vec3::new(20.0, 5.0, 20.0));
    assert!(!find(&join(&[mug.clone(), tower]))[0].sealed);

    // Open towards the plate: fine when lifted, closed when standing on it.
    let bell = hollowed(Vec3::new(-6.0, -6.0, 0.0), b);
    assert_eq!(find(&bell).len(), 1);
    assert!(find(&lift(&bell, 5.0)).is_empty());

    // Hollowing drills vents, so its result is clean.
    let solid = boxed(Vec3::new(-10.0, -10.0, 0.0), Vec3::new(10.0, 10.0, 12.0));
    let hollow = |holes| {
        let opts = sslicer_core::prep::hollow::HollowOptions {
            drain_holes: holes,
            ..Default::default()
        };
        lift(
            &sslicer_core::prep::hollow::hollow(&solid, &opts, &JobCtx::new())
                .unwrap()
                .mesh,
            5.0,
        )
    };
    assert_eq!(find(&hollow(0)).len(), 1);
    assert!(find(&hollow(2)).is_empty());

    assert!(find(&lift(&sphere(), 0.0)).is_empty());
}

#[test]
fn deterministic_across_thread_counts() {
    let once = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                // The second one needs long ways round the part.
                [organic(), shelter(40.0)].map(|model| {
                    let (set, sup, ..) = run(&model, Mode::Auto);
                    (set, sup.mesh)
                })
            })
    };
    assert!(once(1) == once(4));
}

#[test]
fn unsupportable_island_is_reported() {
    let part = lift(&floating(), 5.0);
    let mut set = SupportSet::new(SupportParams::default());
    set.zones.push(Region::ALL);
    set.regenerate(&part, Region::ALL).unwrap();
    let sup = set.build(&part);
    assert_eq!(validate(&part, &set, &sup).islands.len(), 4);
}

#[test]
fn regenerate_keeps_manual_edits() {
    let part = lift(&flat(), 5.0);
    let mut set = SupportSet::generate(&part, SupportParams::default()).unwrap();
    let left = Region {
        min: Vec3::new(-30.0, -30.0, 0.0),
        max: Vec3::new(0.0, 30.0, 30.0),
    };
    let manual = set.add(Vec3::new(-5.3, 0.3, 5.0));
    let moved = set.select(left)[0];
    set.move_anchor(moved, Vec3::new(-7.1, 1.1, 5.0));
    let gone = set.select(left)[5];
    let gone_pos = set.get_mut(gone).unwrap().pos;
    set.delete(gone);
    let right: Vec<Anchor> = set
        .anchors
        .iter()
        .filter(|a| a.pos.x > 0.0)
        .cloned()
        .collect();
    set.set_tip(right[0].id, Some(0.5));

    set.regenerate(&part, left).unwrap();

    assert!(set.anchors.iter().any(|a| a.id == manual));
    assert!(set.anchors.iter().any(|a| a.id == moved && a.pos.x == -7.1));
    assert!(!set.anchors.iter().any(|a| a.pos.distance(gone_pos) < 0.5));
    for a in &right[1..] {
        assert!(set.anchors.contains(a));
    }
    assert!(
        set.anchors
            .iter()
            .any(|a| a.id == right[0].id && a.tip_diameter == Some(0.5))
    );
    // Round-trips through TOML.
    let text = toml::to_string(&set).unwrap();
    assert_eq!(toml::from_str::<SupportSet>(&text).unwrap(), set);
}

#[test]
fn presets_and_modes_validate() {
    for preset in [Preset::Light, Preset::Medium, Preset::Heavy] {
        SupportParams::preset(preset).validate().unwrap();
    }
    // Asking for a lattice gives one with every preset: the lift makes room.
    for preset in [Preset::Light, Preset::Medium, Preset::Heavy] {
        let mut params = SupportParams::preset(preset);
        params.mode = Mode::Lattice;
        params.fit_lift();
        let part = lift(&flat(), params.z_lift_mm);
        let set = SupportSet::generate(&part, params).unwrap();
        let sup = set.build(&part);
        let r = validate(&part, &set, &sup);
        println!(
            "lattice flat {preset:?} z{}: {} anchors, {:.1} mm3",
            set.params.z_lift_mm, r.anchor_count, r.support_volume_mm3
        );
        assert!(sup.lattice);
        // Most contacts stand on lattice nodes, not on fallback bars.
        let bars = sup
            .struts
            .iter()
            .filter(|s| {
                s.a.truncate() == s.b.truncate()
                    && s.b.z == set.params.base_height_mm
                    && s.a.z - s.b.z > set.params.cell_height_mm() + 0.01
            })
            .count();
        assert!(bars * 5 < r.anchor_count, "{preset:?}: {bars} bars");
        assert!(
            r.islands.is_empty() && r.collisions.is_empty() && r.unrouted.is_empty(),
            "{preset:?} {} {} {}",
            r.islands.len(),
            r.collisions.len(),
            r.unrouted.len()
        );
    }

    // Automatic picks the lattice by itself when the overhang is high enough.
    let high = SupportParams {
        z_lift_mm: 15.0,
        ..Default::default()
    };
    let part = lift(&flat(), high.z_lift_mm);
    let set = SupportSet::generate(&part, high).unwrap();
    assert!(set.build(&part).lattice);

    let (_, _, r, _) = run(&flat(), Mode::Bar);
    assert!(r.islands.is_empty() && r.collisions.is_empty());
    let bad = SupportParams {
        tip_diameter_mm: 2.0,
        ..Default::default()
    };
    assert!(SupportSet::generate(&cube(5.0), bad).is_err());
}

/// Struts whose lower end hangs in mid-air. Every lower end must be on the
/// raft, in the part, or on a member that goes lower still, which by induction
/// is a path down.
fn dangling(part: &Mesh, set: &SupportSet, sup: &Supports) -> Vec<Strut> {
    let bvh = geom::Bvh::new(part);
    let low = |s: &Strut| if s.a.z < s.b.z { s.a } else { s.b };
    let on = |p: Vec3, s: &Strut| {
        let d = s.b - s.a;
        let t = (p - s.a).dot(d) / d.length_squared().max(1e-9);
        (s.a + d * t.clamp(0.0, 1.0)).distance(p) < 0.05
    };
    let held = |s: &Strut| {
        let end = low(s);
        end.z <= set.params.base_height_mm + 1e-3
            || s.lands && bvh.closest(end, 0.5).is_some()
            || (sup.struts.iter()).any(|o| low(o).z < end.z - 1e-4 && on(end, o))
    };
    sup.struts.iter().filter(|s| !held(s)).copied().collect()
}

/// A slab high above a foot, which cuts holes in a lattice under the slab.
fn shelves() -> Mesh {
    join(&[
        boxed(Vec3::new(-20.0, -3.0, 0.0), Vec3::new(20.0, 3.0, 3.0)),
        boxed(Vec3::new(-20.0, -3.0, 0.0), Vec3::new(-17.0, 3.0, 20.5)),
        boxed(Vec3::new(-20.0, -15.0, 20.0), Vec3::new(20.0, 15.0, 22.0)),
    ])
}

/// A ceiling over a low landing pad: the lattice columns under the ceiling can
/// stand on the pad instead of running down to the raft. A thin back wall ties
/// the pad to the ceiling so the lattice carries the pair as one structure and
/// neither plate floats on its own. The pad is kept smaller than the ceiling so
/// it does not block the lattice from reaching the ceiling anchors; after the
/// lift its top face sits in the `(base, foot]` window the landing pass uses.
fn ceiling_and_shelf() -> Mesh {
    join(&[
        // Ceiling slab: the broad overhang the lattice scaffold hangs from.
        boxed(Vec3::new(-20.0, -14.0, 24.0), Vec3::new(20.0, 14.0, 26.0)),
        // Landing pad: a slab below the ceiling whose top face is the landing
        // target for the raised columns.
        boxed(Vec3::new(-15.0, -10.0, 16.0), Vec3::new(15.0, 10.0, 18.0)),
        // Thin back wall tying the pad top to the ceiling underside.
        boxed(Vec3::new(-15.0, -10.0, 18.0), Vec3::new(15.0, -8.0, 24.0)),
    ])
}

#[test]
fn no_strut_ends_in_mid_air() {
    use glam::{Affine3A, Quat};
    let turned = Affine3A::from_rotation_x(0.52);
    let scaled = Affine3A::from_scale_rotation_translation(
        Vec3::splat(1.3),
        Quat::from_rotation_x(0.2),
        Vec3::ZERO,
    );
    for preset in [Preset::Medium, Preset::Heavy] {
        for (name, t) in [
            ("as is", Affine3A::IDENTITY),
            ("turned", turned),
            ("scaled", scaled),
        ] {
            let mut project = sslicer_core::project::Project::default();
            let id = project.add("shelves", shelves(), 0);
            let params = SupportParams {
                cell_mm: 0.2,
                layer_height_mm: 0.1,
                ..SupportParams::preset(preset)
            };
            // Supports made before and after the change must both be sound.
            project.generate_supports(id, params.clone()).unwrap();
            project.transform(id, sslicer_core::Transform(t)).unwrap();
            project.generate_supports(id, params).unwrap();
            project.move_by(id, 3.3, -1.7).unwrap();

            let item = project.get(id).unwrap();
            let s = item.supports.as_ref().unwrap();
            assert!(s.lattice, "{preset:?} {name}: the case needs a lattice");
            let built = s.set.build(&item.mesh);
            let bad = dangling(&item.mesh, &s.set, &built);
            assert!(bad.is_empty(), "{preset:?} {name}: {bad:?}");
        }
    }
}

/// The lattice knobs must change the structure, not just the parameters.
#[test]
fn lattice_knobs_change_the_structure() {
    let build = |edit: &dyn Fn(&mut SupportParams)| {
        let mut params = SupportParams {
            mode: Mode::Lattice,
            z_lift_mm: 15.0,
            ..Default::default()
        };
        edit(&mut params);
        params.validate().unwrap();
        let part = lift(&flat(), params.z_lift_mm);
        let set = SupportSet::generate(&part, params).unwrap();
        let sup = set.build(&part);
        let r = validate(&part, &set, &sup);
        assert!(sup.lattice);
        assert!(
            r.islands.is_empty() && r.collisions.is_empty() && r.unrouted.is_empty(),
            "{r:?}"
        );
        sup
    };
    // Order-independent strut fingerprints: a knob that moves geometry has to
    // change them.
    type Key = (f32, f32, f32, f32, f32, f32, f32, bool);
    let keys = |sup: &Supports| {
        let mut v: Vec<Key> = sup
            .struts
            .iter()
            .map(|s| (s.a.x, s.a.y, s.a.z, s.b.x, s.b.y, s.b.z, s.radius, s.lands))
            .collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v
    };
    let plain = build(&mut |_| {});
    // Taper: the foot carries thicker members than the top. Use a strong taper
    // so the lattice members out-thickness the tree merge trunks (capped 2*r0).
    let tapered = build(&mut |p| p.lattice_taper = 2.0);
    let widest = tapered.struts.iter().map(|s| s.radius).fold(0.0, f32::max);
    let plain_max = plain.struts.iter().map(|s| s.radius).fold(0.0, f32::max);
    if std::env::var_os("SSLICER_DEBUG").is_some() {
        eprintln!("[knobs] widest={widest} plain_max={plain_max}");
    }
    assert!(widest > plain_max + 0.1);
    // The thick members sit low, not high.
    let mid = |s: &Strut| (s.a.z + s.b.z) * 0.5;
    let mean = tapered.struts.iter().map(mid).sum::<f32>() / tapered.struts.len() as f32;
    let thick: Vec<f32> = tapered
        .struts
        .iter()
        .filter(|s| s.radius >= 0.9 * widest)
        .map(mid)
        .collect();
    assert!(!thick.is_empty());
    assert!(thick.iter().cloned().fold(f32::NEG_INFINITY, f32::max) < mean);
    // Turning the grid and avoiding stubby branches must also move geometry.
    assert_ne!(
        keys(&plain),
        keys(&build(&mut |p| p.lattice_rotate_deg = 37.0))
    );
    assert_ne!(keys(&plain), keys(&build(&mut |p| p.branch_min_mm = 6.0)));
}

#[test]
fn lattice_can_stand_on_the_part() {
    let build = |land: bool| {
        let mut params = SupportParams {
            mode: Mode::Lattice,
            allow_part_landing: land,
            ..Default::default()
        };
        // Raise the lift so a full lattice cell fits under the ceiling; the
        // shelf then hangs below the scaffold as a landing surface.
        params.fit_lift();
        let part = lift(&ceiling_and_shelf(), params.z_lift_mm);
        let set = SupportSet::generate(&part, params).unwrap();
        let sup = set.build(&part);
        let r = validate(&part, &set, &sup);
        assert!(sup.lattice);
        // The space above the pad is out of reach of the raft, so only a
        // lattice that may land serves every contact under the ceiling.
        assert!(r.islands.is_empty() && r.collisions.is_empty(), "{r:?}");
        assert_eq!(r.unrouted.is_empty(), land, "{} lost", r.unrouted.len());
        (part, set, sup)
    };
    let (_part, _set, sup) = build(false);
    // Without landing, nothing touches the part outside the raft.
    assert!(sup.struts.iter().all(|s| !s.lands));
    let (part, set, sup) = build(true);
    // Columns under the ceiling stand on the shelf instead of the raft.
    assert!(sup.struts.iter().any(|s| s.lands));
    assert!(dangling(&part, &set, &sup).is_empty());
}

#[test]
fn contacts_off_the_part_are_dropped_and_reported() {
    let part = lift(&flat(), 5.0);
    let mut set = SupportSet::new(SupportParams::default());
    let good = set.add(Vec3::new(1.0, 1.0, 5.0));
    let near = set.add(Vec3::new(8.0, 8.0, 4.0));
    let far = set.add(Vec3::new(60.0, 0.0, 20.0));
    // A stored normal does not prove that the surface is still there.
    let stale = set.add(Vec3::new(-60.0, 0.0, 20.0));
    set.get_mut(stale).unwrap().normal = Vec3::NEG_Z;

    let sup = set.build(&part);
    let dropped: Vec<u32> = sup.unrouted.iter().map(|u| u.id).collect();
    assert_eq!(dropped, [far, stale]);
    assert!(!dropped.contains(&good) && !dropped.contains(&near));
    assert!(sup.mesh.bounds().unwrap().max.x < 20.0);
    assert_eq!(validate(&part, &set, &sup).unrouted.len(), 2);

    // Lifting the part takes the contacts along.
    set.shift_z(3.0);
    assert_eq!(set.build(&lift(&part, 8.0)).unrouted.len(), 2);
}

/// A ceiling on a post at the edge of a floor as wide as the ceiling, `gap` above it.
fn shelter(gap: f32) -> Mesh {
    join(&[
        boxed(Vec3::new(-20.0, -20.0, 0.0), Vec3::new(20.0, 20.0, 2.0)),
        boxed(
            Vec3::new(-20.0, -20.0, 1.0),
            Vec3::new(-17.0, 20.0, gap + 3.0),
        ),
        boxed(
            Vec3::new(-20.0, -20.0, gap + 2.0),
            Vec3::new(20.0, 20.0, gap + 4.0),
        ),
    ])
}

#[test]
fn supports_go_a_long_way_round_the_part() {
    // From the middle it is 20 mm to the edge of the floor.
    for mode in [Mode::Auto, Mode::Tree, Mode::Bar] {
        let (set, sup, r, part) = run(&shelter(40.0), mode);
        assert!(r.unrouted.is_empty(), "{mode:?}: {} lost", r.unrouted.len());
        assert!(r.islands.is_empty() && r.collisions.is_empty(), "{mode:?}");
        assert!(dangling(&part, &set, &sup).is_empty(), "{mode:?}");
        assert!(sup.struts.iter().all(|s| !s.lands), "{mode:?}");
        // No long piece leans more than 45 degrees, give or take one step.
        for s in sup.struts.iter().filter(|s| s.a.distance(s.b) > 2.0) {
            let lean = (s.a - s.b).truncate().length() / (s.a.z - s.b.z).abs();
            assert!(lean < 1.15, "{mode:?}: {s:?}");
        }
    }
}

#[test]
fn supports_stand_on_the_part_only_when_allowed_and_without_touching_it() {
    // The middle is too far from the edge for 45 degrees; a ball makes the floor uneven.
    let ball = uv_sphere(6.0, 48, 24);
    let model = join(&[shelter(12.0), ball]);
    let part = lift(&model, 5.0);
    let off = SupportParams {
        mode: Mode::Tree,
        allow_part_landing: false,
        ..Default::default()
    };
    let set = SupportSet::generate(&part, off).unwrap();
    let sup = set.build(&part);
    let r = validate(&part, &set, &sup);
    assert!(!r.unrouted.is_empty());
    assert!(sup.struts.iter().all(|s| !s.lands));

    for preset in [Preset::Light, Preset::Medium, Preset::Heavy] {
        let params = SupportParams {
            allow_part_landing: true,
            ..SupportParams::preset(preset)
        };
        // Low enough that a full-length head ends just above the floor.
        let low = params.tip_length_mm + params.strut_diameter_mm / 2.0 + 0.15;
        for (gap, model) in [(12.0, &model), (low, &shelter(low))] {
            let part = lift(model, params.z_lift_mm);
            let set = SupportSet::generate(&part, params.clone()).unwrap();
            let sup = set.build(&part);
            let r = validate(&part, &set, &sup);
            let case = format!("{preset:?}, gap {gap}");
            assert!(sup.struts.iter().any(|s| s.lands), "{case}");
            assert!(r.unrouted.is_empty(), "{case}: {:?}", r.unrouted);
            assert!(r.collisions.is_empty(), "{case}: {:?}", r.collisions);
            assert!(r.islands.is_empty(), "{case}: {:?}", r.islands);
            assert!(dangling(&part, &set, &sup).is_empty(), "{case}");
        }
    }
}

#[test]
fn supports_grow_inside_a_hollow() {
    // A closed cavity whose ceiling carries a peg that starts in mid-air.
    let model = join(&[
        hollowed(Vec3::new(-8.0, -8.0, 1.0), Vec3::new(8.0, 8.0, 11.0)),
        boxed(Vec3::new(-1.0, -1.0, 6.0), Vec3::new(1.0, 1.0, 11.5)),
    ]);
    for mode in [Mode::Auto, Mode::Lattice, Mode::Tree, Mode::Bar] {
        let (set, sup, r, part) = run(&model, mode);
        assert!(sup.struts.iter().any(|s| s.lands), "{mode:?}");
        assert!(r.unrouted.is_empty(), "{mode:?}: {:?}", r.unrouted);
        assert!(r.islands.is_empty(), "{mode:?}: {:?}", r.islands);
        assert!(r.unsupported_minima.is_empty(), "{mode:?}");
        assert!(r.collisions.is_empty(), "{mode:?}: {:?}", r.collisions);
        assert!(dangling(&part, &set, &sup).is_empty(), "{mode:?}");
    }
}

#[test]
fn low_ceilings_get_short_contacts_or_a_warning() {
    for preset in [Preset::Light, Preset::Medium, Preset::Heavy] {
        let (mut short, mut warned) = (0, 0);
        for gap in [0.2, 1.1, 1.7, 2.2] {
            let params = SupportParams {
                allow_part_landing: true,
                cell_mm: 0.2,
                layer_height_mm: 0.1,
                ..SupportParams::preset(preset)
            };
            let part = lift(&shelter(gap), params.z_lift_mm);
            let set = SupportSet::generate(&part, params.clone()).unwrap();
            let sup = set.build(&part);
            let r = validate(&part, &set, &sup);
            let case = format!("{preset:?}, gap {gap}");

            let z = params.z_lift_mm + gap + 2.0;
            let on_ceiling: Vec<Vec3> = (set.anchors.iter().map(|a| a.pos))
                .filter(|p| (p.z - z).abs() < 0.01)
                .collect();
            let bare = (-15..=19)
                .flat_map(|x| (-19..=19).map(move |y| Vec3::new(x as f32, y as f32, z)))
                .filter(|q| !on_ceiling.iter().any(|a| a.distance(*q) < 3.0))
                .count();
            // The ceiling is one area, however many spots of it are bare.
            assert_eq!(
                r.no_room.len(),
                usize::from(bare > 0),
                "{case}: {bare} bare"
            );
            assert!(r.no_room.iter().all(|p| (p.z - z).abs() < 0.01), "{case}");
            assert!(r.collisions.is_empty(), "{case}");
            warned += r.no_room.len();
            short += usize::from(bare == 0 && gap < params.tip_length_mm);
        }
        assert!(short > 0 && warned > 0, "{preset:?}: {short} {warned}");
    }
}

#[test]
fn a_gap_along_a_wall_is_no_warning() {
    // A ledge 0.8 mm wide over a floor 0.5 mm below; the wall holds it.
    let part = join(&[
        boxed(Vec3::new(-20.0, -20.0, 0.0), Vec3::new(20.0, 20.0, 2.0)),
        boxed(Vec3::new(-20.0, -20.0, 1.0), Vec3::new(-10.0, 20.0, 8.0)),
        boxed(Vec3::new(-11.0, -20.0, 2.5), Vec3::new(-9.2, 20.0, 8.0)),
    ]);
    let (_, _, r, _) = run(&part, Mode::Auto);
    assert!(r.no_room.is_empty(), "{:?}", r.no_room);
}
