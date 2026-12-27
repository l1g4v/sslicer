//! Runs the real `sslicer` binary.

use std::path::Path;
use std::process::{Command, Output};

use sslicer_core::profile::{builtin_printers, builtin_resins};
use sslicer_core::{cube, export_stl};

/// Runs `sslicer` with the user's profiles in `dir`.
fn sslicer(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sslicer"));
    command.args(args).env("SSLICER_CONFIG_DIR", dir);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn own_profiles_can_be_used() {
    let dir = std::env::temp_dir().join(format!("sslicer-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for kind in ["printers", "resins"] {
        std::fs::create_dir_all(dir.join(kind)).unwrap();
    }
    let all = builtin_printers();
    let mut printer = all
        .iter()
        .find(|p| p.id == "elegoo-mars-5-ultra")
        .unwrap()
        .clone();
    (printer.id, printer.name) = ("my-printer".into(), "My printer".into());
    let mut resin = builtin_resins()[0].clone();
    resin.name = "My resin".into();
    let save = |file: &str, text: String| std::fs::write(dir.join(file), text).unwrap();
    save("printers/mine.toml", toml::to_string(&printer).unwrap());
    save("resins/mine.toml", toml::to_string(&resin).unwrap());
    export_stl(&cube(5.0), dir.join("cube.stl")).unwrap();

    let run = |args: &[&str]| -> Output { sslicer(&dir, args).output().unwrap() };
    let list = text(&run(&["profiles"]).stdout);
    assert!(
        list.contains("my-printer") && list.contains("My resin"),
        "{list}"
    );

    let (model, file) = (dir.join("cube.stl"), dir.join("cube.goo"));
    let export = |printer: &str| {
        let (model, file) = (model.to_str().unwrap(), file.to_str().unwrap());
        run(&[
            "export",
            model,
            "-o",
            file,
            "--printer",
            printer,
            "--resin",
            "My resin",
        ])
    };
    let unknown = export("no-such-printer");
    assert_eq!(unknown.status.code(), Some(1));
    assert!(text(&unknown.stderr).contains("unknown printer 'no-such-printer'"));
    assert!(!file.exists());
    let done = export("my-printer");
    assert!(done.status.success(), "{}", text(&done.stderr));
    assert!(std::fs::metadata(&file).unwrap().len() > 1000);
    std::fs::remove_dir_all(dir).unwrap();
}

/// As in `sslicer profiles | head -1`.
#[test]
fn a_closed_output_is_no_error() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut command = sslicer(&std::env::temp_dir().join("no-profiles"), &["profiles"]);
    let done = command.stdout(writer).output().unwrap();
    assert!(done.status.success() && done.stderr.is_empty(), "{done:?}");
}
