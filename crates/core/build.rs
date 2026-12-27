//! Registers every `profiles/{printers,resins}/*.toml` as built in, so the
//! lists cannot drift from the directories.

use std::path::PathBuf;

fn main() {
    register("printers");
    register("resins");
}

fn register(kind: &str) {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../profiles")
        .join(kind);
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("profile directory is readable")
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
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join(format!("{kind}.rs"));
    std::fs::write(out, format!("[\n{list}]\n")).expect("write profile list");
}
