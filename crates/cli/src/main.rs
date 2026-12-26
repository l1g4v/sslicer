//! Thin CLI for the **sslicer** SLA (resin) printer slicer.
//!
//! `sslicer slice <model>` imports an STL / OBJ / 3MF file, slices it at the
//! selected printer and resin profiles and writes one grayscale PNG per layer.
//! `sslicer profiles` lists the built-in profiles.
//!
//! The selected backend (GPU adapter or CPU thread pool) is logged, and
//! `--benchmark` additionally times dedicated CPU and GPU passes.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use image::GrayImage;

use sslicer_core::prep::hollow::{HollowOptions, hollow};
use sslicer_core::prep::repair::{RepairOptions, repair};
use sslicer_core::prep::split::{PegOptions, SplitOptions, apply_split, plan_split};
use sslicer_core::prep::volume;
use sslicer_core::profile;
use sslicer_core::slice::{Device, JobCtx, SliceOptions};
use sslicer_core::{Mesh, Printer, Resin, Scene, SliceGrid, export_stl, import_scene};

/// Command-line interface.
#[derive(Parser)]
#[command(name = "sslicer", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Slice a model and dump one grayscale PNG per layer.
    Slice {
        /// Model file: `.stl` (binary or ASCII), `.obj` or `.3mf`.
        model: PathBuf,

        /// Slicing device. `auto` prefers the GPU and falls back to CPU.
        #[arg(long, value_enum, default_value = "auto")]
        device: DeviceArg,

        /// Built-in printer profile id (see `sslicer profiles`).
        #[arg(long, default_value = "generic-4k")]
        printer: String,

        /// Built-in resin profile name (see `sslicer profiles`).
        #[arg(long, default_value = "Standard 50µm")]
        resin: String,

        /// Output directory for the PNG layers (created if missing).
        #[arg(long, short, default_value = "layers")]
        out: PathBuf,

        /// Anti-aliasing sub-scanlines per pixel row: 1, 2, 4 or 8.
        #[arg(long, default_value = "4")]
        antialias: u32,

        /// Also run dedicated CPU and GPU passes and report timings.
        #[arg(long)]
        benchmark: bool,
    },

    /// Hollow a model and cut drain holes; writes an STL.
    Hollow {
        /// Model file: `.stl`, `.obj` or `.3mf` with one object.
        model: PathBuf,
        /// Output STL.
        #[arg(long, short)]
        out: PathBuf,
        /// Wall thickness in mm.
        #[arg(long, default_value = "2.0")]
        wall: f32,
        /// Distance-grid voxel in mm (default: min(wall/4, 0.5)).
        #[arg(long)]
        voxel: Option<f32>,
        /// Drain hole diameter in mm.
        #[arg(long, default_value = "3.0")]
        drain_diameter: f32,
        /// Drain holes per cavity (0 disables).
        #[arg(long, default_value = "2")]
        drain_holes: usize,
        /// Run basic mesh repair first.
        #[arg(long)]
        repair: bool,
    },

    /// Split an oversized model into parts that fit the printer.
    Split {
        /// Model file: `.stl`, `.obj` or `.3mf` with one object.
        model: PathBuf,
        /// Output directory for `part_NN.stl`.
        #[arg(long, short, default_value = "parts")]
        out: PathBuf,
        /// Built-in printer profile id.
        #[arg(long, default_value = "generic-4k")]
        printer: String,
        /// Clearance to the build volume on every side, mm.
        #[arg(long, default_value = "2.0")]
        margin: f32,
        /// Add alignment pegs and sockets.
        #[arg(long)]
        pegs: bool,
        /// Peg diameter, mm.
        #[arg(long, default_value = "4.0")]
        peg_diameter: f64,
        /// Socket clearance per side, mm.
        #[arg(long, default_value = "0.15")]
        clearance: f64,
        /// Only print the cut plan; write nothing.
        #[arg(long)]
        plan_only: bool,
        /// Run basic mesh repair first.
        #[arg(long)]
        repair: bool,
    },

    /// List the built-in printer and resin profiles.
    Profiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum DeviceArg {
    /// Prefer the GPU (high-performance adapter); fall back to CPU.
    Auto,
    /// Multithreaded CPU only.
    Cpu,
    /// Require the GPU.
    Gpu,
}

impl DeviceArg {
    fn to_device(self) -> Device {
        match self {
            DeviceArg::Auto => Device::Auto,
            DeviceArg::Cpu => Device::Cpu,
            DeviceArg::Gpu => Device::Gpu,
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Slice {
            model,
            device,
            printer,
            resin,
            out,
            antialias,
            benchmark,
        } => cmd_slice(&model, device, &printer, &resin, &out, antialias, benchmark),
        Command::Hollow {
            model,
            out,
            wall,
            voxel,
            drain_diameter,
            drain_holes,
            repair,
        } => {
            let mesh = load_mesh(&model, repair)?;
            let result = hollow(
                &mesh,
                &HollowOptions {
                    wall,
                    voxel,
                    drain_diameter,
                    drain_holes,
                },
            )?;
            export_stl(&result.mesh, &out)?;
            println!(
                "wrote {}: {} cavity(ies), {} drain hole(s), resin {:.2} ml -> {:.2} ml",
                out.display(),
                result.cavities.len(),
                result.holes.len(),
                volume(&mesh) / 1000.0,
                volume(&result.mesh) / 1000.0,
            );
            Ok(())
        }
        Command::Split {
            model,
            out,
            printer,
            margin,
            pegs,
            peg_diameter,
            clearance,
            plan_only,
            repair,
        } => {
            let mesh = load_mesh(&model, repair)?;
            let mut opts = SplitOptions::new(find_printer(&printer)?.volume_mm);
            opts.margin = margin;
            opts.pegs = pegs.then(|| PegOptions {
                diameter: peg_diameter,
                clearance,
                ..PegOptions::default()
            });
            let plan = plan_split(&mesh, &opts)?;
            println!(
                "plan: {} cut(s), {} part(s), {} connector(s), score {:.2}",
                plan.cuts.len(),
                plan.parts.len(),
                plan.connectors.len(),
                plan.score
            );
            for (i, c) in plan.cuts.iter().enumerate() {
                println!(
                    "  cut {}: part {} normal [{:.3}, {:.3}, {:.3}] offset {:.2} mm, \
                     area {:.0} mm², thin {:.0}%, seam {:.0} mm",
                    i + 1,
                    c.part,
                    c.plane.normal[0],
                    c.plane.normal[1],
                    c.plane.normal[2],
                    c.plane.offset,
                    c.area,
                    c.thin * 100.0,
                    c.seam
                );
            }
            for (i, p) in plan.parts.iter().enumerate() {
                if let Some(b) = p.bounds() {
                    let s = b.size();
                    println!("  part {i}: {:.1} x {:.1} x {:.1} mm", s.x, s.y, s.z);
                }
            }
            if !plan_only {
                let parts = apply_split(&mesh, &plan)?;
                std::fs::create_dir_all(&out)?;
                for (i, p) in parts.iter().enumerate() {
                    export_stl(p, out.join(format!("part_{i:02}.stl")))?;
                }
                println!("wrote {} STL file(s) to {}", parts.len(), out.display());
            }
            Ok(())
        }
        Command::Profiles => cmd_profiles(),
    }
}

/// Import a single-object model, optionally repairing it.
fn load_mesh(path: &Path, fix: bool) -> Result<Mesh, Box<dyn std::error::Error>> {
    let scene = import_scene(path)?;
    let [object] = scene.objects.as_slice() else {
        return Err(format!("{} must contain exactly one object", path.display()).into());
    };
    let mesh = object.world_mesh();
    if !fix {
        return Ok(mesh);
    }
    let (mesh, report) = repair(&mesh, &RepairOptions::default())?;
    log::info!("repair: {report:?}");
    Ok(mesh)
}

/// Import the model, slice it and write one PNG per layer.
#[allow(clippy::too_many_arguments)]
fn cmd_slice(
    model: &Path,
    device: DeviceArg,
    printer_id: &str,
    resin_id: &str,
    out: &Path,
    antialias: u32,
    benchmark: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let scene: Scene = import_scene(model)?;
    if scene.is_empty() {
        return Err(format!("model {} contains no meshes", model.display()).into());
    }
    let printer = find_printer(printer_id)?;
    let resin = find_resin(resin_id)?;

    log::info!(
        "slicing {} ({} triangles, {} object(s)) on '{}' @ {}µm, device={device:?}",
        model.display(),
        scene.total_triangles(),
        scene.len(),
        printer.name,
        (resin.layer_height * 1000.0).round() as u32,
    );

    std::fs::create_dir_all(out)?;
    let grid = SliceGrid::from_printer(&printer);
    let opts = SliceOptions {
        device: device.to_device(),
        antialias,
    };

    let mut written = 0u32;
    let stats = sslicer_core::slice(
        &scene,
        &printer,
        &resin,
        &opts,
        &JobCtx::new(),
        &mut |layer| -> Result<(), Box<dyn std::error::Error>> {
            let grey = layer.expand(grid.width);
            let img = GrayImage::from_vec(grid.width, grid.height, grey)
                .ok_or("layer grey buffer does not match printer resolution")?;
            img.save(out.join(format!("layer_{:05}.png", layer.index)))?;
            written += 1;
            if written.is_multiple_of(250) {
                log::info!("  wrote {written} layers");
            }
            Ok(())
        },
    )?;

    println!(
        "wrote {} layers to {} — backend: {}",
        stats.layer_count,
        out.display(),
        stats.backend.description()
    );
    log::info!(
        "sliced {} layers ({} triangles) on {} in {:.3}s",
        stats.layer_count,
        stats.triangles,
        stats.backend.description(),
        stats.duration.as_secs_f64()
    );

    if benchmark {
        benchmark_passes(&scene, &printer, &resin, antialias)?;
    }
    Ok(())
}

/// Time dedicated CPU and GPU slicing passes and print a comparison.
fn benchmark_passes(
    scene: &Scene,
    printer: &Printer,
    resin: &Resin,
    antialias: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    println!(
        "\nbenchmark (antialias {antialias}, {} triangles):",
        scene.total_triangles()
    );
    for (label, dev) in [("cpu", Device::Cpu), ("gpu", Device::Gpu)] {
        let opts = SliceOptions {
            device: dev,
            antialias,
        };
        match sslicer_core::slice(
            scene,
            printer,
            resin,
            &opts,
            &JobCtx::new(),
            &mut |_layer| -> Result<(), Box<dyn std::error::Error>> { Ok(()) },
        ) {
            Ok(stats) => println!(
                "  {label:>3}: {:>8.3}s  {}",
                stats.duration.as_secs_f64(),
                stats.backend.description()
            ),
            Err(e) => println!("  {label:>3}: failed ({e})"),
        }
    }
    Ok(())
}

/// Print the built-in printer and resin profiles.
fn cmd_profiles() -> Result<(), Box<dyn std::error::Error>> {
    println!("Printers:");
    for p in profile::builtin_printers() {
        println!(
            "  {:<28} {:>5} x {:<5} px   {:.0} x {:.0} x {:.0} mm",
            p.id, p.px[0], p.px[1], p.volume_mm[0], p.volume_mm[1], p.volume_mm[2]
        );
    }
    println!("\nResins:");
    for r in profile::builtin_resins() {
        println!(
            "  {:<28} {:>3} µm layer   {:.1}s exposure   {} bottom layers",
            r.name,
            (r.layer_height * 1000.0).round() as u32,
            r.exposure,
            r.bottom_layers
        );
    }
    Ok(())
}

/// Find a built-in printer by id or display name.
fn find_printer(id: &str) -> Result<Printer, Box<dyn std::error::Error>> {
    profile::builtin_printers()
        .into_iter()
        .find(|p| p.id == id || p.name == id)
        .ok_or_else(|| format!("unknown printer '{id}' (see `sslicer profiles`)").into())
}

/// Find a built-in resin by name.
fn find_resin(name: &str) -> Result<Resin, Box<dyn std::error::Error>> {
    profile::builtin_resins()
        .into_iter()
        .find(|r| r.name == name)
        .ok_or_else(|| format!("unknown resin '{name}' (see `sslicer profiles`)").into())
}
