//! Registers every `profiles/printers/*.toml` as a built-in printer, so the
//! list cannot drift from the directory.

use std::path::PathBuf;

fn main() {
    let dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../../profiles/printers");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("profiles/printers is readable")
        .map(|e| e.expect("directory entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    // Generic profiles first: `builtin_printers()[0]` is the default (generic-4k).
    files.sort_by_key(|p| {
        let name = p.file_name().unwrap().to_owned();
        (!name.to_string_lossy().starts_with("generic-"), name)
    });
    let list: String = files
        .iter()
        .map(|p| format!("include_str!({:?}),\n", p.display().to_string()))
        .collect();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("printers.rs");
    std::fs::write(out, format!("[\n{list}]\n")).expect("write printers.rs");
}
