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

use sslicer_core::slice::{Device, JobCtx, SliceOptions};
use sslicer_core::{Printer, Resin, Scene, SliceGrid, import_scene};
use sslicer_core::{export, profile};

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

    /// Slice a model and write a printer file (.goo, .ctb, .sl1, .sl1s).
    Export {
        /// Model file: `.stl`, `.obj` or `.3mf`.
        model: PathBuf,

        /// Output file; the extension selects the format.
        #[arg(long, short)]
        out: PathBuf,

        /// Printer profile id (see `sslicer profiles`).
        #[arg(long)]
        printer: String,

        /// Resin profile name.
        #[arg(long, default_value = "Standard 50µm")]
        resin: String,

        /// Slicing device.
        #[arg(long, value_enum, default_value = "auto")]
        device: DeviceArg,

        /// Anti-aliasing: 1, 2, 4 or 8.
        #[arg(long, default_value = "4")]
        antialias: u32,

        /// Replace an existing output file.
        #[arg(long)]
        overwrite: bool,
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
        Command::Export {
            model,
            out,
            printer,
            resin,
            device,
            antialias,
            overwrite,
        } => {
            let scene = import_scene(&model)?;
            let printer = find_printer(&printer)?;
            let resin = find_resin(&resin)?;
            let opts = SliceOptions {
                device: device.to_device(),
                antialias,
            };
            let format = export::format_for_path(&printer, &out)?;
            let stats = export::export(
                &scene,
                &printer,
                &resin,
                &opts,
                &JobCtx::new(),
                format,
                &out,
                overwrite,
            )?;
            println!(
                "wrote {} layers to {} ({format:?}, untested on hardware)",
                stats.layer_count,
                out.display()
            );
            Ok(())
        }
        Command::Profiles => cmd_profiles(),
    }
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
