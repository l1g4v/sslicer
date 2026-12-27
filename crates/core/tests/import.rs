//! 3MF import: production-extension parts, placement and broken references.

use std::io::Write;

use glam::Vec3;
use sslicer_core::{Error, Result, Scene, import_3mf};
use zip::write::{SimpleFileOptions, ZipWriter};

const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>"#;

/// A tetrahedron spanning 0..10 x 0..20 x 0..30.
const MESH: &str = r#"<mesh><vertices>
 <vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="20" z="0"/><vertex x="0" y="0" z="30"/>
</vertices><triangles>
 <triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/>
</triangles></mesh>"#;

fn model(unit: &str, resources: &str, build: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="{unit}" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06" requiredextensions="p">
 <metadata name="Title"></metadata>
 <resources>{resources}</resources>
 <build p:UUID="0">{build}</build>
</model>"#
    )
}

fn import(name: &str, parts: &[(&str, &str)]) -> Result<Scene> {
    let path = std::env::temp_dir().join(format!("sslicer-{}-{name}.3mf", std::process::id()));
    let mut zip = ZipWriter::new(std::fs::File::create(&path).unwrap());
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (part, xml) in [("_rels/.rels", RELS)].iter().chain(parts) {
        zip.start_file(*part, stored).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let scene = import_3mf(&path);
    std::fs::remove_file(&path).unwrap();
    scene
}

fn assert_bounds(scene: &Scene, min: Vec3, max: Vec3) {
    let b = scene.bounds().unwrap();
    assert!(
        b.min.abs_diff_eq(min, 1e-3) && b.max.abs_diff_eq(max, 1e-3),
        "got {b:?}, expected {min}..{max}"
    );
}

/// The layout Bambu Studio and OrcaSlicer write: the root part only holds a
/// component whose `p:path` names the part with the mesh.
#[test]
fn component_in_another_part_is_placed_once() {
    let root = model(
        "millimeter",
        r#"<object id="2" type="model"><components>
            <component p:path="/3D/Objects/a.model" objectid="1" transform="0 1 0 -1 0 0 0 0 1 0 0 5"/>
            <component p:path="/3D/Objects/b.model" objectid="1"/>
           </components></object>"#,
        r#"<item objectid="2" transform="1 0 0 0 1 0 0 0 1 100 50 24"/>"#,
    );
    // Both parts use object id 1; b is in centimetres.
    let mesh = format!(r#"<object id="1" type="model">{MESH}</object>"#);
    let a = model("millimeter", &mesh, "");
    let b = model("centimeter", &mesh, "");
    let parts = [
        ("3D/3dmodel.model", root.as_str()),
        ("3D/Objects/a.model", &a),
        ("3D/Objects/b.model", &b),
    ];
    let scene = import("parts", &parts).unwrap();
    assert_eq!(scene.len(), 1);
    let mesh = scene.world_meshes().next().unwrap().1;
    assert_eq!(mesh.triangles.len(), 8);
    // a: turned 90 degrees about Z, so x is -20..0 and y is 0..10, z 5..35.
    // b: 0..100 x 0..200 x 0..300. Both then move by (100, 50, 24).
    assert_bounds(
        &scene,
        Vec3::new(80.0, 50.0, 24.0),
        Vec3::new(200.0, 250.0, 324.0),
    );
}

/// Units and the item offset of a plain single-part file.
#[test]
fn item_transform_and_unit_apply() {
    let root = model(
        "centimeter",
        &format!(r#"<object id="1">{MESH}</object>"#),
        r#"<item objectid="1" transform="2 0 0 0 1 0 0 0 1 1 2 3"/>"#,
    );
    let scene = import("single", &[("3D/3dmodel.model", &root)]).unwrap();
    assert_bounds(
        &scene,
        Vec3::new(10.0, 20.0, 30.0),
        Vec3::new(210.0, 220.0, 330.0),
    );
}

#[test]
fn broken_references_are_clear_errors() {
    let with_component = |attrs: &str| {
        model(
            "millimeter",
            &format!(r#"<object id="2"><components><component {attrs}/></components></object>"#),
            r#"<item objectid="2"/>"#,
        )
    };
    let empty = model("millimeter", "", "");

    // The part exists, the object does not.
    let root = with_component(r#"p:path="/3D/Objects/a.model" objectid="7""#);
    let parts = [
        ("3D/3dmodel.model", root.as_str()),
        ("3D/Objects/a.model", &empty),
    ];
    let err = import("no-object", &parts).unwrap_err();
    assert!(matches!(err, Error::Missing3DfObject { id: 7, .. }));
    let text = err.to_string();
    assert!(text.contains("missing object id 7") && text.contains("3D/Objects/a.model"));

    // The part does not exist; paths never leave the archive.
    let root = with_component(r#"p:path="/../../etc/passwd" objectid="1""#);
    let err = import("no-part", &[("3D/3dmodel.model", &root)]).unwrap_err();
    assert!(err.to_string().contains("../../etc/passwd"), "{err}");

    // An object that contains itself.
    let root = with_component(r#"objectid="2""#);
    let err = import("cycle", &[("3D/3dmodel.model", &root)]).unwrap_err();
    assert!(err.to_string().contains("contains itself"), "{err}");
}
