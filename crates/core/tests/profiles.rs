//! Checks over every built-in printer profile.

use std::collections::HashSet;

use sslicer_core::export::Writer;
use sslicer_core::profile::{Format, builtin_printers, builtin_resins};

/// Panels whose pixels really are not square (X and Y pitch differ by over 5 %).
const NON_SQUARE: &[&str] = &[
    "elegoo-saturn-3",
    "elegoo-saturn-3-ultra",
    "elegoo-saturn-4",
    "elegoo-saturn-4-ultra-12k",
    "elegoo-saturn-4-ultra-16k",
    "phrozen-sonic-mighty-revo",
];

#[test]
fn builtin_printers_are_valid_and_unique() {
    let printers = builtin_printers();
    let files = std::fs::read_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../profiles/printers"
    ))
    .unwrap()
    .map(|e| e.unwrap().path())
    .filter(|p| p.extension().is_some_and(|e| e == "toml"))
    .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
    .collect::<HashSet<_>>();
    let ids: HashSet<_> = printers.iter().map(|p| p.id.clone()).collect();
    assert_eq!(ids.len(), printers.len(), "duplicate id");
    assert_eq!(ids, files, "id must match the file name");
    assert_eq!(printers[0].id, "generic-4k");

    let resin = &builtin_resins()[0];
    for p in &printers {
        p.validate().unwrap();
        assert!(!p.formats.is_empty(), "{}: no format", p.id);
        for &format in &p.formats {
            if format == Format::CtbEncrypted && !cfg!(feature = "ctb-encrypted") {
                continue;
            }
            Writer::new(p, resin, format).unwrap();
        }
        let [x, y] = p.pixel_pitch_mm();
        let skew = (x - y).abs() / x.min(y);
        assert_eq!(
            skew > 0.05,
            NON_SQUARE.contains(&p.id.as_str()),
            "{}: pixel pitch {x} x {y} mm",
            p.id
        );
    }
}
