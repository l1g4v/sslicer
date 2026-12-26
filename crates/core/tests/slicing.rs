//! Integration tests for the sslicer-core slicing engine.
//!
//! These verify the acceptance criteria:
//! - sliced area of a cube, a sphere and a hollow object matches the analytic
//!   value (within a rasterisation tolerance), and
//! - CPU and GPU output agree within a documented tolerance.
//!
//! GPU tests skip cleanly (and pass) when no wgpu adapter is available, so the
//! suite is green on machines without a GPU.

use sslicer_core::Error;
use sslicer_core::profile::{self, Printer, Resin};
use sslicer_core::scene::Scene;
use sslicer_core::slice::{Device, JobCtx, SliceOptions, slice};

/// Per-layer summary: (covered area in mm², mean grey 0-255).
type Summary = (f32, f32);

/// Slice `scene` on the given device and collect a per-layer summary.
fn slice_summaries(
    scene: &Scene,
    printer: &Printer,
    resin: &Resin,
    device: Device,
) -> Vec<Summary> {
    let opts = SliceOptions {
        device,
        antialias: 4,
    };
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

    let summaries = slice_summaries(&scene, &printer, &resin, Device::Cpu);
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

    let summaries = slice_summaries(&scene, &printer, &resin, Device::Cpu);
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

    let summaries = slice_summaries(&scene, &printer, &resin, Device::Cpu);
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

/// CPU and GPU must agree within a documented tolerance. Skips cleanly (passes)
/// when no wgpu adapter is available.
///
/// Tolerance (documented): per-layer mean grey within 1.0 and covered area
/// within 1% (or 0.5 mm², whichever is larger). The two backends implement the
/// same non-zero-winding coverage model, so they agree to floating-point
/// rounding; the spec target is mean absolute grey difference ≤ 1.0.
#[test]
fn cpu_and_gpu_agree() {
    // Skip cleanly when there is no GPU adapter.
    if sslicer_core::slice::gpu::probe_adapter().is_err() {
        eprintln!("SKIP cpu_and_gpu_agree: no wgpu adapter available");
        return;
    }

    let mut scene = Scene::new();
    scene.add(
        "hollow",
        sslicer_core::mesh::primitives::hollow_box(20.0, 16.0),
    );
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone();

    let cpu = slice_summaries(&scene, &printer, &resin, Device::Cpu);
    let gpu = slice_summaries(&scene, &printer, &resin, Device::Gpu);
    assert_eq!(cpu.len(), gpu.len(), "CPU and GPU layer counts differ");
    assert!(!cpu.is_empty(), "should produce layers");

    for (i, ((ca, cg), (ga, gg))) in cpu.iter().zip(gpu.iter()).enumerate() {
        let area_tol = (0.01 * *ga).max(0.5);
        assert!(
            (ca - ga).abs() <= area_tol,
            "layer {i}: CPU area {ca:.2} vs GPU area {ga:.2} mm² (tol {area_tol:.2})"
        );
        assert!(
            (cg - gg).abs() <= 1.0,
            "layer {i}: CPU mean grey {cg:.2} vs GPU mean grey {gg:.2} (tol 1.0)"
        );
    }
}

/// `Device::Auto` must always succeed (it falls back to CPU when no adapter is
/// present), and report which backend ran.
#[test]
fn auto_device_always_slices() {
    let mut scene = Scene::new();
    scene.add("cube", sslicer_core::mesh::primitives::cube(10.0));
    let printer = profile::builtin_printers()[0].clone();
    let resin = profile::builtin_resins()[0].clone();

    let summaries = slice_summaries(&scene, &printer, &resin, Device::Auto);
    assert!(!summaries.is_empty(), "Auto device should produce layers");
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

/// A row of posts makes more crossings per scanline than the shader holds, and
/// a 16K screen needs buffers above wgpu's default size limit.
#[test]
fn gpu_handles_crowded_rows_and_16k() {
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
    let cpu = slice_summaries(&scene, &printer, &resin, Device::Cpu);
    // 300 posts of 0.2 x 0.2 mm.
    assert!((cpu[0].0 - 12.0).abs() < 0.1, "area {}", cpu[0].0);
    if sslicer_core::slice::gpu::probe_adapter().is_err() {
        return;
    }
    let gpu = slice_summaries(&scene, &printer, &resin, Device::Auto);
    assert!((gpu[0].0 - cpu[0].0).abs() < 0.05);
}

/// Pixel comparison on a screen whose width does not divide evenly between the
/// 256 shader threads, with many separate outlines per layer.
#[test]
fn gpu_matches_cpu_pixels_on_supported_model() {
    use sslicer_core::support::{SupportParams, SupportSet, lift};
    if sslicer_core::slice::gpu::probe_adapter().is_err() {
        return;
    }
    let part = lift(&sslicer_core::uv_sphere(8.0, 48, 24), 5.0);
    let supports = SupportSet::generate(&part, SupportParams::default())
        .unwrap()
        .build(&part);
    let mut scene = Scene::new();
    scene.add("part", part);
    scene.add("supports", supports.mesh);
    let mut resin = profile::builtin_resins()[0].clone();
    resin.layer_height = 0.5;
    let mut printer = profile::builtin_printers()[0].clone();
    printer.px = [1001, 777];
    printer.volume_mm = [50.05, 38.85, 100.0];
    let run = |device| {
        let mut out = Vec::new();
        let opts = SliceOptions {
            device,
            antialias: 4,
        };
        slice(
            &scene,
            &printer,
            &resin,
            &opts,
            &JobCtx::new(),
            &mut |l| {
                out.push(l.expand(1001));
                Ok::<(), Error>(())
            },
        )
        .unwrap();
        out
    };
    for (i, (a, b)) in run(Device::Cpu).iter().zip(run(Device::Gpu)).enumerate() {
        let wrong = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 2).count();
        assert_eq!(wrong, 0, "layer {i}");
    }
}
