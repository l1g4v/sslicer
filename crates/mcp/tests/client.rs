//! Drives the real `sslicer-mcp` binary through the MCP SDK's client.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use common::serde::SliceDeserializer;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::TokioChildProcess;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use sslicer_core::support::geom;
use sslicer_core::{Mesh, cube, export_stl};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

type Client = RunningService<RoleClient, ()>;

/// Fresh folder with `work` (allowed in most tests) and `secret` next to it.
fn folders(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("sslicer-mcp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("work")).unwrap();
    std::fs::create_dir_all(base.join("secret")).unwrap();
    let base = base.canonicalize().unwrap();
    export_stl(&table(), base.join("work/table.stl")).unwrap();
    export_stl(&cube(5.0), base.join("secret/cube.stl")).unwrap();
    base
}

fn table() -> Mesh {
    use glam::Vec3;
    let mut mesh = Mesh::default();
    geom::frustum(&mut mesh, Vec3::ZERO, Vec3::Z * 6.0, 2.0, 2.0, 32);
    geom::frustum(&mut mesh, Vec3::Z * 5.5, Vec3::Z * 8.0, 6.0, 6.0, 32);
    mesh
}

/// Starts the server; returns the client and the first line it logs.
async fn start(base: &Path, args: &[&str]) -> (Client, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sslicer-mcp"));
    cmd.args(args)
        .env("HOME", base.join("home"))
        .env("XDG_DATA_HOME", base.join("home/data"))
        .env("LOCALAPPDATA", base.join("home/data"))
        .env("SSLICER_CONFIG_DIR", base.join("home/config"));
    let (process, stderr) = TokioChildProcess::builder(cmd)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = ().serve(process).await.unwrap();
    let mut line = String::new();
    BufReader::new(stderr.unwrap())
        .read_line(&mut line)
        .await
        .unwrap();
    (client, line)
}

/// `Ok(result)` or `Err(tool error text)`.
async fn call(client: &Client, tool: &'static str, args: Value) -> Result<Value, String> {
    let args = args.as_object().unwrap().clone();
    let r = client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(args))
        .await
        .unwrap();
    if r.is_error == Some(true) {
        Err(serde_json::to_string(&r.content).unwrap())
    } else {
        Ok(r.structured_content.unwrap())
    }
}

#[tokio::test]
async fn full_workflow() {
    let base = folders("flow");
    let work = base.join("work");
    let (client, _) = start(&base, &["--allow-dir", work.to_str().unwrap()]).await;

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    for wanted in [
        "import_model",
        "manage_beds",
        "inspect_scene",
        "transform",
        "orient",
        "arrange",
        "hollow",
        "add_drain_hole",
        "split_plan",
        "split_apply",
        "generate_supports",
        "edit_supports",
        "slice",
        "check_islands",
        "list_profiles",
        "export",
    ] {
        assert!(names.contains(&wanted), "{wanted} is missing");
    }

    let printer = "elegoo-mars-2-pro";
    let profiles = call(&client, "list_profiles", json!({})).await.unwrap();
    assert!(profiles["printers"].to_string().contains(printer));

    call(&client, "import_model", json!({ "path": "table.stl" }))
        .await
        .unwrap();
    call(
        &client,
        "transform",
        json!({ "part": 1, "rotate_deg": [0, 0, 30], "move_mm": [3, -4] }),
    )
    .await
    .unwrap();
    let r = call(
        &client,
        "generate_supports",
        json!({ "part": 1, "printer": printer, "resin": "Draft 100µm" }),
    )
    .await
    .unwrap();
    let supports = &r["scene"]["parts"][0]["supports"];
    let anchors = supports["anchors"].as_u64().unwrap();
    assert!(anchors > 0);
    assert_eq!(supports["unsupported_islands"], 0);

    // Delete one support, add it back by hand.
    let scene = call(&client, "inspect_scene", json!({ "anchors_of": 1 }))
        .await
        .unwrap();
    let first = &scene["anchors"][0];
    let r = call(
        &client,
        "edit_supports",
        json!({ "part": 1, "delete": [first["anchor"]], "add": [first["position_mm"]] }),
    )
    .await
    .unwrap();
    assert_eq!(r["scene"]["parts"][0]["supports"]["anchors"], anchors);

    let islands = call(&client, "check_islands", json!({ "layer_height_mm": 0.1 }))
        .await
        .unwrap();
    assert_eq!(islands["count"], 0);

    let early = call(&client, "export", json!({ "path": "early.ctb" })).await;
    assert!(early.unwrap_err().contains("call slice first"));

    let r = call(
        &client,
        "slice",
        json!({ "printer": printer, "resin": "Draft 100µm", "device": "cpu" }),
    )
    .await
    .unwrap();
    assert_eq!(r["layers"], 130);
    assert_eq!(r["islands"]["count"], 0);
    assert_eq!(r["suction_cups"]["count"], 0);

    call(&client, "export", json!({ "path": "table.ctb" }))
        .await
        .unwrap();
    let bytes = std::fs::read(work.join("table.ctb")).unwrap();
    let file = ctb_format::v4::File::deserialize(&mut SliceDeserializer::new(&bytes)).unwrap();
    assert_eq!((file.resolution.x, file.resolution.y), (1620, 2560));
    assert_eq!(file.layers.len(), 130);
    let lit: u64 = ctb_format::shared::LayerDecoder::new(&file.layers[129].data)
        .filter(|r| r.value > 100)
        .map(|r| r.length)
        .sum();
    // Top layer: a 6 mm disc at 0.051 mm per pixel.
    let mm2 = lit as f32 * 0.051 * 0.051;
    assert!((mm2 - 112.0).abs() < 4.0, "{mm2}");

    // Existing files stay unless asked.
    let again = call(&client, "export", json!({ "path": "table.ctb" })).await;
    assert!(again.unwrap_err().contains("already exists"));
    let again = json!({ "path": "table.ctb", "overwrite": true });
    call(&client, "export", again).await.unwrap();
    call(&client, "export", json!({ "path": "plate.stl" }))
        .await
        .unwrap();

    let save = json!({ "path": "job.sslicer", "printer": printer });
    call(&client, "save_project", save.clone()).await.unwrap();
    assert!(call(&client, "save_project", save).await.is_err());
    let wrong = call(&client, "save_project", json!({ "path": "job.txt" })).await;
    assert!(wrong.is_err());
    call(&client, "remove_part", json!({ "part": 1 }))
        .await
        .unwrap();
    let r = call(&client, "open_project", json!({ "path": "job.sslicer" }))
        .await
        .unwrap();
    assert_eq!(r["result"]["printer"], printer);
    assert_eq!(r["scene"]["parts"][0]["supports"]["anchors"], anchors);
    let not_a_project = call(&client, "open_project", json!({ "path": "table.stl" })).await;
    assert!(not_a_project.is_err());

    call(&client, "undo", json!({})).await.unwrap();
    client.cancel().await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn beds_can_be_managed() {
    let base = folders("beds");
    let work = base.join("work");
    let (client, _) = start(&base, &["--allow-dir", work.to_str().unwrap()]).await;
    call(
        &client,
        "import_model",
        json!({ "path": "table.stl", "plate": 0 }),
    )
    .await
    .unwrap();
    // A named second bed, with the part moved onto it.
    let add = call(
        &client,
        "manage_beds",
        json!({ "action": "add", "name": "Upper" }),
    )
    .await
    .unwrap();
    assert_eq!(add["result"]["name"], "Upper");
    let moved = call(
        &client,
        "manage_beds",
        json!({ "action": "move", "part": 1, "bed": 1 }),
    )
    .await
    .unwrap();
    assert_eq!(moved["result"]["bed"], 1);
    let scene = call(&client, "inspect_scene", json!({})).await.unwrap();
    assert_eq!(scene["plates"], 2);
    assert_eq!(scene["parts"][0]["plate"], 1);
    assert_eq!(scene["beds"].as_array().unwrap().len(), 2);
    // Removing a bed folds its part onto the first; the last bed stays.
    call(
        &client,
        "manage_beds",
        json!({ "action": "remove", "bed": 0 }),
    )
    .await
    .unwrap();
    let scene = call(&client, "inspect_scene", json!({})).await.unwrap();
    assert_eq!(scene["plates"], 1);
    assert_eq!(scene["parts"][0]["plate"], 0);
    let last = call(
        &client,
        "manage_beds",
        json!({ "action": "remove", "bed": 0 }),
    )
    .await;
    assert!(last.is_err(), "must keep at least one bed");
    client.cancel().await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn model_tools_and_bad_input() {
    let base = folders("tools");
    let work = base.join("work");
    let bar = cube(1.0).transformed(&sslicer_core::Transform::scale_nonuniform(glam::Vec3::new(
        200.0, 40.0, 40.0,
    )));
    export_stl(&bar, work.join("bar.stl")).unwrap();
    let (client, _) = start(&base, &["--allow-dir", work.to_str().unwrap()]).await;
    let printer = "elegoo-mars-5-ultra";

    call(&client, "import_model", json!({ "path": "bar.stl" }))
        .await
        .unwrap();
    let too_big = call(&client, "slice", json!({ "printer": printer })).await;
    assert!(too_big.unwrap_err().contains("outside the build volume"));

    let plan = call(
        &client,
        "split_plan",
        json!({ "part": 1, "printer": printer, "pegs": true }),
    )
    .await
    .unwrap();
    assert!(plan["pegs"].as_u64().unwrap() > 0);
    let r = call(&client, "split_apply", json!({})).await.unwrap();
    let pieces = r["result"]["pieces"].as_array().unwrap().clone();
    assert!(pieces.len() >= 2);

    let part = &pieces[0];
    call(&client, "orient", json!({ "part": part }))
        .await
        .unwrap();
    let r = call(&client, "hollow", json!({ "part": part }))
        .await
        .unwrap();
    assert_eq!(r["result"]["cavities"], 1);

    for (tool, args) in [
        ("transform", json!({ "part": part })),
        ("transform", json!({ "part": 999, "move_mm": [1, 1] })),
        ("transform", json!({ "part": part, "scale": [0, 1, 1] })),
        ("transform", json!({ "part": part, "move_mm": [1e30, 0] })),
        ("hollow", json!({ "part": part, "wall_mm": -1 })),
        (
            "generate_supports",
            json!({ "part": part, "advanced": { "cell_mm": 1e-9 } }),
        ),
        (
            "generate_supports",
            json!({ "part": part, "advanced": { "nope": 1 } }),
        ),
        ("edit_supports", json!({ "part": part, "add": [[0, 0, 0]] })),
        ("slice", json!({ "printer": "nope" })),
        (
            "slice",
            json!({ "printer": printer, "layer_height_mm": 1e-7 }),
        ),
        ("arrange", json!({ "printer": printer, "gap_mm": -5 })),
        ("split_apply", json!({})),
    ] {
        let r = call(&client, tool, args.clone()).await;
        assert!(r.is_err(), "{tool} {args} was accepted");
    }
    client.cancel().await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

/// Every way out of `work` that must fail, for reading and writing.
async fn assert_confined(client: &Client, base: &Path, work: &Path) {
    let secret = base.join("secret");
    let outside = secret.join("cube.stl");
    let mut reads = vec![
        outside.display().to_string(),
        format!("{}/../secret/cube.stl", work.display()),
        "../secret/cube.stl".to_string(),
        "missing.stl".to_string(),
    ];
    let mut writes = vec![
        secret.join("new.stl").display().to_string(),
        format!("{}/../secret/new.stl", work.display()),
        "../new.stl".to_string(),
        "no-such-folder/new.stl".to_string(),
        "..".to_string(),
    ];
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside, work.join("link.stl")).unwrap();
        symlink(&secret, work.join("linkdir")).unwrap();
        symlink(secret.join("new.stl"), work.join("dangling.stl")).unwrap();
        reads.extend(["link.stl".into(), "linkdir/cube.stl".into()]);
        writes.extend([
            "link.stl".into(),
            "linkdir/new.stl".into(),
            "dangling.stl".into(),
        ]);
    }
    // A sibling whose name starts like the allowed folder.
    let sibling = PathBuf::from(format!("{}-evil", work.display()));
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::copy(&outside, sibling.join("cube.stl")).unwrap();
    reads.push(sibling.join("cube.stl").display().to_string());
    writes.push(sibling.join("new.stl").display().to_string());

    let before = std::fs::read(&outside).unwrap();
    for path in reads {
        for tool in ["import_model", "open_project"] {
            let r = call(client, tool, json!({ "path": path })).await;
            assert!(r.is_err(), "{tool} read {path}");
        }
    }
    for path in writes {
        let r = call(client, "export", json!({ "path": path, "overwrite": true })).await;
        assert!(r.is_err(), "wrote {path}");
    }
    assert_eq!(std::fs::read(&outside).unwrap(), before);
    assert_eq!(std::fs::read_dir(&secret).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&sibling).unwrap().count(), 1);
}

#[tokio::test]
async fn allow_dir_confines_files_and_replaces_the_default() {
    let base = folders("allow");
    let work = base.join("work");
    let (client, log) = start(&base, &["--allow-dir", work.to_str().unwrap()]).await;
    assert!(log.contains(work.to_str().unwrap()), "{log}");
    assert!(!base.join("home").exists(), "default folder was created");
    call(&client, "import_model", json!({ "path": "table.stl" }))
        .await
        .unwrap();
    assert_confined(&client, &base, &work).await;
    client.cancel().await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn default_folder_is_private_and_confines_files() {
    let base = folders("default");
    let (client, log) = start(&base, &[]).await;
    let profiles = call(&client, "list_profiles", json!({})).await.unwrap();
    let allowed = profiles["allowed_folders"].as_array().unwrap();
    assert_eq!(allowed.len(), 1);
    let projects = PathBuf::from(allowed[0].as_str().unwrap());
    assert!(projects.starts_with(base.join("home")), "{projects:?}");
    assert!(projects.ends_with("sslicer/projects"));
    assert!(log.contains(projects.to_str().unwrap()), "{log}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&projects).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    export_stl(&cube(5.0), projects.join("cube.stl")).unwrap();
    call(&client, "import_model", json!({ "path": "cube.stl" }))
        .await
        .unwrap();
    call(&client, "export", json!({ "path": "out.stl" }))
        .await
        .unwrap();
    assert!(projects.join("out.stl").is_file());
    assert_confined(&client, &base, &projects).await;
    client.cancel().await.unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[tokio::test]
async fn missing_allow_dir_is_an_error() {
    let status = Command::new(env!("CARGO_BIN_EXE_sslicer-mcp"))
        .args(["--allow-dir", "/no/such/folder"])
        .stderr(Stdio::null())
        .status()
        .await
        .unwrap();
    assert!(!status.success());
}
