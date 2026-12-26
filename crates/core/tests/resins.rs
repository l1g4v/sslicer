//! Checks over every built-in resin profile.

use std::collections::HashSet;

use sslicer_core::export::Writer;
use sslicer_core::profile::{Resin, builtin_printers, builtin_resins, printer_class, resins_for};

#[test]
fn builtin_resins_are_valid_sourced_and_unique() {
    let printers = builtin_printers();
    let resins = builtin_resins();
    let files = std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../profiles/resins"
    ))
    .unwrap()
    .count();
    assert_eq!(resins.len(), files + 3);
    let names: HashSet<_> = resins.iter().map(|r| &r.name).collect();
    assert_eq!(names.len(), resins.len(), "duplicate name");

    for r in &resins {
        r.validate().unwrap();
        assert_eq!(r.exposure_warning(), None, "{}", r.name);
    }
    for r in &resins[3..] {
        let o = &r.origin;
        assert!(
            o.source.as_ref().is_some_and(|s| s.starts_with("https://")),
            "{}",
            r.name
        );
        assert!(o.source_date.is_some(), "{}", r.name);
        assert!(
            o.printer.is_some() != o.printer_class.is_some(),
            "{}",
            r.name
        );
        let fits: Vec<_> = printers.iter().filter(|p| r.fit(p).is_some()).collect();
        assert!(!fits.is_empty(), "{}: no printer can pick it", r.name);
        if let Some(p) = fits.iter().find(|p| o.printer.as_ref() == Some(&p.id)) {
            Writer::new(p, r, p.formats[0]).unwrap_or_else(|e| panic!("{}: {e}", r.name));
        }
    }
}

#[test]
fn picker_lists_exact_then_class_then_generic() {
    let mut printers = builtin_printers();
    let p = printers
        .iter_mut()
        .find(|p| p.id == "elegoo-mars-3")
        .unwrap();
    assert_eq!(printer_class(p), Some("mono-lcd-4k"));
    let all = builtin_resins();
    let ranks: Vec<u8> = resins_for(&all, p)
        .iter()
        .map(|r| r.fit(p).unwrap())
        .collect();
    assert!(ranks.is_sorted(), "{ranks:?}");
    assert!([0, 1, 2].iter().all(|n| ranks.contains(n)), "{ranks:?}");
    assert!(
        resins_for(&all, p)
            .iter()
            .all(|r| (r.origin.printer.as_deref()).is_none_or(|id| id == "elegoo-mars-3"))
    );
}

#[test]
fn old_files_load_and_typos_warn() {
    let preset = builtin_resins()[1].clone();
    let mut old = preset.clone();
    old.origin = Default::default();
    let text = toml::to_string(&old).unwrap();
    assert!(!text.contains("source"));
    assert_eq!(toml::from_str::<Resin>(&text).unwrap(), old);

    let mut typo = preset;
    typo.exposure = 25.0;
    typo.validate().unwrap();
    assert!(typo.exposure_warning().is_some());
}
