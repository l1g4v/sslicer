//! Integration tests for the sslicer-core slicing engine.
//!
//! The sliced area of a cube, a sphere and a hollow object must match the
//! analytic value within a rasterisation tolerance.

use sslicer_core::Error;
use sslicer_core::profile::{self, Printer, Resin};
use sslicer_core::scene::Scene;
use sslicer_core::slice::{JobCtx, SliceOptions, slice};

/// Per-layer summary: (covered area in mm², mean grey 0-255).
type Summary = (f32, f32);

/// Slice `scene` and collect a per-layer summary.
fn slice_summaries(scene: &Scene, printer: &Printer, resin: &Resin) -> Vec<Summary> {
    let opts = SliceOptions::default();
    let pixel_area = printer.pixel_area_mm2();
    let ctx = JobCtx::new();
    let mut summaries = Vec::new();
    slice(scene, printer, resin, &opts, &ctx, &mut |layer| {
        summaries.push((layer.area_mm2(pixel_area), layer.mean_grey()));
        Ok::<(), Error>(())
    })
    .expect("slicing should succeed");
    summaries
}

/// A 20 mm cube resting on the plate: every layer's cross-section is the same
/// 20×20 mm square, so the mean covered area must be 400 mm².
#[test]
fn cube_area_matches_analytic() {
    let mut scene = Scene::new();
    scene.add("cube", sslicer_core::mesh::primitives::cube(20.0));
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone(); // Draft 100µm

    let summaries = slice_summaries(&scene, &printer, &resin);
    assert!(!summaries.is_empty(), "cube should produce layers");

    let expected = 20.0f32 * 20.0; // 400 mm²
    let mean_area: f32 = summaries.iter().map(|(a, _)| *a).sum::<f32>() / summaries.len() as f32;
    // Rasterisation tolerance: 5% (coverage anti-aliasing is sub-1% accurate;
    // this guards against gross projection/fill mistakes).
    let rel = (mean_area - expected).abs() / expected;
    assert!(
        rel < 0.05,
        "cube mean layer area {mean_area:.1} mm² not within 5% of {expected} (rel {rel:.3})"
    );
}

/// A sphere of radius 10 centred on the plate origin: the widest cross-section
/// is the equator, area π r² ≈ 314.16 mm².
#[test]
fn sphere_area_matches_analytic() {
    let mut scene = Scene::new();
    scene.add(
        "sphere",
        sslicer_core::mesh::primitives::uv_sphere(10.0, 48, 24),
    );
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone();

    let summaries = slice_summaries(&scene, &printer, &resin);
    assert!(!summaries.is_empty(), "sphere should produce layers");

    let expected = std::f32::consts::PI * 10.0f32 * 10.0; // π r²
    // The maximum layer area is the equatorial cross-section.
    let max_area = summaries.iter().map(|(a, _)| *a).fold(0.0f32, f32::max);
    let rel = (max_area - expected).abs() / expected;
    assert!(
        rel < 0.05,
        "sphere max layer area {max_area:.1} mm² not within 5% of π r² {expected:.1} (rel {rel:.3})"
    );
}

/// A hollow box (outer 20, inner 16): the mid-height cross-section is a ring,
/// outer square minus inner square = 400 - 256 = 144 mm². The cavity must read
/// as a hole (non-zero winding), not a filled block.
#[test]
fn hollow_box_area_matches_analytic() {
    let mut scene = Scene::new();
    scene.add(
        "hollow",
        sslicer_core::mesh::primitives::hollow_box(20.0, 16.0),
    );
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone();

    let summaries = slice_summaries(&scene, &printer, &resin);
    assert!(!summaries.is_empty(), "hollow box should produce layers");

    let expected = 20.0f32 * 20.0 - 16.0f32 * 16.0; // 144 mm² ring
    // The cavity layers are the minimum-area layers (the ring); the solid top
    // and bottom caps are larger.
    let min_area = summaries.iter().map(|(a, _)| *a).fold(f32::MAX, f32::min);
    let rel = (min_area - expected).abs() / expected;
    assert!(
        rel < 0.05,
        "hollow min layer area {min_area:.1} mm² not within 5% of ring {expected} (rel {rel:.3})"
    );
}

/// Import round-trip sanity: a procedurally built scene slices to the expected
/// layer count for its Z extent (grid anchored at the plate).
#[test]
fn layer_count_matches_z_extent() {
    let mut scene = Scene::new();
    scene.add("cube", sslicer_core::mesh::primitives::cube(20.0));
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone(); // 100µm

    let stats = {
        let ctx = JobCtx::new();
        slice(
            &scene,
            &printer,
            &resin,
            &SliceOptions::default(),
            &ctx,
            &mut |_layer| Ok::<(), Error>(()),
        )
        .expect("slicing should succeed")
    };
    // 20 mm / 0.1 mm = 200 layers.
    assert_eq!(stats.layer_count, 200, "unexpected layer count");
    assert!(stats.triangles > 0, "scene should have triangles");
}

/// Many separate outlines per row on a 16K screen.
#[test]
fn crowded_rows_on_a_16k_screen() {
    let mut scene = Scene::new();
    for i in 0..300 {
        let mut post = sslicer_core::cube(0.2);
        for v in &mut post.vertices {
            v.x += i as f32 * 0.4 - 60.0;
        }
        scene.add("post", post);
    }
    let resin = profile::builtin_resins()[0].clone();
    let printer = profile::builtin_printers()
        .into_iter()
        .find(|p| p.id == "elegoo-saturn-4-ultra-16k")
        .unwrap();
    let layers = slice_summaries(&scene, &printer, &resin);
    // 300 posts of 0.2 x 0.2 mm.
    assert!((layers[0].0 - 12.0).abs() < 0.1, "area {}", layers[0].0);
}
