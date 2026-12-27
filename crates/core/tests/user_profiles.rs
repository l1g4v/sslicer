//! The user's own profiles: checks, storage, and use in the print file.

use common::serde::SliceDeserializer;
use sslicer_core::export::export;
use sslicer_core::profile::{Format, Printer, Profile, Resin, printers, resins, resins_for};
use sslicer_core::slice::{Device, JobCtx, SliceOptions};
use sslicer_core::{Scene, cube};

/// One test, because the folder is set for the whole process.
#[test]
fn user_profiles() {
    let dir = std::env::temp_dir().join(format!("sslicer-profiles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // SAFETY: the only test in this binary; no other thread reads the environment.
    unsafe { std::env::set_var("SSLICER_CONFIG_DIR", &dir) };

    validation();
    builtins_are_protected();
    persistence();
    edited_values_reach_the_file(&dir);
    old_overrides_become_copies(&dir);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Expected message, and how to spoil a good profile.
type Case<P> = (&'static str, fn(&mut P));

fn validation() {
    let all = resins();
    let good = all[1].copy(&all);
    assert!(good.check().is_empty());
    let cases: [Case<Resin>; 9] = [
        ("Enter a name", |r| r.name = "  ".into()),
        ("Layer height must be between 0.01 and 0.3 mm", |r| {
            r.layer_height = 0.0
        }),
        ("Exposure must", |r| r.exposure = -1.0),
        ("Exposure must", |r| r.exposure = f32::NAN),
        ("Bottom exposure must", |r| r.bottom_exposure = 1e4),
        ("Bottom layers must", |r| r.bottom_layers = 2000),
        ("Lift speed 1 must", |r| r.normal.lift[0].speed_mm_s = 0.0),
        ("Bottom: Retract distance must equal", |r| {
            r.bottom.lift[0].distance_mm += 1.0
        }),
        ("Rest after retract must", |r| {
            r.normal.rest_after_retract = f32::INFINITY
        }),
    ];
    for (want, spoil) in cases {
        let mut r = good.clone();
        spoil(&mut r);
        let e = r.save(None).unwrap_err().to_string();
        assert!(e.contains(want), "{want}: {e}");
    }

    let all = printers();
    let cases: [Case<Printer>; 5] = [
        ("Screen width must", |p| p.px[0] = 0),
        ("Build height must", |p| p.volume_mm[2] = -5.0),
        ("Pixel width must", |p| p.volume_mm[0] = 3000.0),
        ("file format", |p| p.formats.clear()),
        ("Enter a name", |p| p.name.clear()),
    ];
    for (want, spoil) in cases {
        let mut p = all[0].copy(&all);
        spoil(&mut p);
        let e = p.save(None).unwrap_err().to_string();
        assert!(e.contains(want), "{want}: {e}");
    }
    assert_eq!(resins(), Resin::builtin(), "nothing was saved");
    assert_eq!(printers(), Printer::builtin(), "nothing was saved");
}

fn builtins_are_protected() {
    let (r, p) = (&Resin::builtin()[1], &Printer::builtin()[0]);
    assert!(r.save(None).is_err() && r.save(Some(&r.name)).is_err() && r.delete().is_err());
    assert!(p.save(None).is_err() && p.save(Some(&p.id)).is_err() && p.delete().is_err());
    // Nor by renaming a user profile to a built-in name.
    let mine = r.copy(&resins()).save(None).unwrap();
    let mut renamed = mine.clone();
    renamed.name = r.name.clone();
    assert!(renamed.save(Some(&mine.name)).is_err());
    assert!(resins().contains(&mine));
    mine.delete().unwrap();
    assert_eq!(resins(), Resin::builtin());
}

fn persistence() {
    let mars = printers()
        .into_iter()
        .find(|p| p.id == "elegoo-mars-3")
        .unwrap();
    let copy = mars.copy(&printers());
    assert_eq!(copy.name, "Elegoo Mars 3 (copy)");
    let saved = copy.save(None).unwrap();
    assert!(printers().contains(&saved));
    // Copies of a copy get their own name, and lead back to the same built-in.
    let second = saved.copy(&printers());
    assert_eq!(second.name, "Elegoo Mars 3 (copy 2)");
    assert_eq!(second.base.as_deref(), Some("elegoo-mars-3"));
    // The copy keeps the resins published for the original.
    let all = resins();
    assert_eq!(resins_for(&all, &saved), resins_for(&all, &mars));

    // Rename and change it: same id, same file.
    let mut edit = saved.clone();
    edit.name = "Workshop".into();
    edit.volume_mm[2] = 120.0;
    let edit = edit.save(Some(&saved.id)).unwrap();
    assert_eq!(edit.id, saved.id);
    assert_eq!(printers().len(), Printer::builtin().len() + 1);
    assert_eq!(printers().last(), Some(&edit));
    let reset = edit.original().unwrap();
    assert_eq!(
        (reset.name.as_str(), reset.volume_mm),
        ("Workshop", mars.volume_mm)
    );

    // Names that give the same file name do not replace each other.
    let mut a = Resin::blank(&resins());
    a.name = "My resin".into();
    let mut b = a.clone();
    b.name = "My-resin".into();
    let (a, b) = (a.save(None).unwrap(), b.save(None).unwrap());
    assert!(resins().contains(&a) && resins().contains(&b));
    assert!(a.save(None).is_err(), "the name is taken");
    for r in [a, b] {
        r.delete().unwrap();
        assert!(r.delete().is_err());
    }
    edit.delete().unwrap();
    assert_eq!(printers(), Printer::builtin());
}

fn edited_values_reach_the_file(dir: &std::path::Path) {
    let mut p = Printer::blank(&printers());
    p.name = "Test printer".into();
    p.px = [300, 200];
    p.volume_mm = [30.0, 20.0, 50.0];
    p.mirror = [false, true];
    p.formats = vec![Format::Goo];
    let id = p.save(None).unwrap().id;
    let mut r = Resin::builtin()[0].copy(&resins());
    r.name = "Test resin".into();
    r.exposure = 3.25;
    r.layer_height = 0.08;
    r.normal.retract[0].speed_mm_s = 2.5;
    r.normal.rest_after_retract = 1.5;
    r.save(None).unwrap();

    // As after a restart: only what is on disk.
    let p = printers().into_iter().find(|p| p.id == id).unwrap();
    let r = resins()
        .into_iter()
        .find(|r| r.name == "Test resin")
        .unwrap();
    let mut scene = Scene::new();
    scene.add("cube", cube(4.0));
    let path = dir.join("out.goo");
    let opts = SliceOptions {
        device: Device::Cpu,
        antialias: 1,
    };
    export(
        &scene,
        &p,
        &r,
        &opts,
        &JobCtx::new(),
        Format::Goo,
        &path,
        false,
    )
    .unwrap();
    let bytes = std::fs::read(path).unwrap();
    let f = goo_format::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    let h = &f.header;
    assert_eq!((h.resolution.x, h.resolution.y), (300, 200));
    assert_eq!((h.mirror.x, h.mirror.y), (false, true));
    assert_eq!(h.build_volume.z.raw(), 50.0);
    assert_eq!(h.layer_count, 50); // 4 mm in 0.08 mm layers
    assert_eq!(h.exposure_time.raw(), 3.25);
    assert_eq!(h.retract_speed.raw(), 150.0); // mm/min
    assert_eq!(f.layers.last().unwrap().after_retract_time.raw(), 1.5);
    p.delete().unwrap();
    r.delete().unwrap();
}

fn old_overrides_become_copies(dir: &std::path::Path) {
    let mut r = Resin::builtin()[1].clone();
    r.exposure = 9.0;
    std::fs::write(dir.join("resins/old.toml"), toml::to_string(&r).unwrap()).unwrap();
    std::fs::write(dir.join("resins/broken.toml"), "name = 3").unwrap();
    let all = resins();
    assert_eq!(all[1], Resin::builtin()[1]);
    let mine = all.last().unwrap();
    assert_eq!(
        (mine.name.as_str(), mine.exposure),
        ("Standard 50µm (copy)", 9.0)
    );
    mine.delete().unwrap();
    assert!(!dir.join("resins/old.toml").exists());
}
