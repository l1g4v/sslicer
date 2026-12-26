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
use sslicer_core::support::{self, Mode, Preset, SupportParams, SupportSet, geom};
use sslicer_core::{Mesh, Printer, Resin, Scene, SliceGrid, import_scene};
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

    /// Generate supports and write the lifted part plus supports as STL.
    Support {
        /// Model file: `.stl`, `.obj` or `.3mf`.
        model: PathBuf,
        /// Output STL.
        #[arg(long, short, default_value = "supported.stl")]
        out: PathBuf,
        /// light, medium or heavy.
        #[arg(long, default_value = "medium", value_parser = parse_preset)]
        preset: Preset,
        /// Support script (TOML) overriding the preset.
        #[arg(long, conflicts_with = "preset")]
        params: Option<PathBuf>,
        /// auto, lattice, tree, bar or grid.
        #[arg(long, value_parser = parse_mode)]
        mode: Option<Mode>,
        /// Height of the part's lowest point above the plate, mm.
        #[arg(long)]
        lift: Option<f32>,
        /// Allow supports to land on the part when the plate is unreachable.
        #[arg(long)]
        allow_landing: bool,
        /// Resume an edited support document instead of generating.
        #[arg(long)]
        load: Option<PathBuf>,
        /// Save the support document (anchors + params) as TOML.
        #[arg(long)]
        save: Option<PathBuf>,
        /// Write only the supports, without the part.
        #[arg(long)]
        supports_only: bool,
        /// Printer profile (selects the film's peel stress).
        #[arg(long, default_value = "generic-4k")]
        printer: String,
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
        Command::Support {
            model,
            out,
            preset,
            params,
            mode,
            lift,
            allow_landing,
            load,
            save,
            supports_only,
            printer,
        } => {
            let mut part = Mesh::default();
            for (_, m) in import_scene(&model)?.world_meshes() {
                geom::append(&mut part, &m);
            }
            let loaded = load
                .map(|f| -> Result<SupportSet, Box<dyn std::error::Error>> {
                    Ok(toml::from_str(&std::fs::read_to_string(f)?)?)
                })
                .transpose()?;
            let mut p = match (&loaded, params) {
                (Some(set), _) => set.params.clone(),
                (None, Some(f)) => toml::from_str(&std::fs::read_to_string(f)?)?,
                (None, None) => SupportParams::preset(preset).with_film(find_printer(&printer)?.film),
            };
            p.mode = mode.unwrap_or(p.mode);
            p.allow_part_landing |= allow_landing;
            p.z_lift_mm = lift.unwrap_or(p.z_lift_mm);
            let part = support::lift(&part, p.z_lift_mm);
            let set = match loaded {
                Some(mut set) => {
                    set.params = p;
                    set
                }
                None => SupportSet::generate(&part, p)?,
            };
            let supports = set.build(&part);
            let report = support::validate(&part, &set, &supports);
            let mut mesh = supports.mesh.clone();
            if !supports_only {
                geom::append(&mut mesh, &part);
            }
            write_stl(&out, &mesh)?;
            if let Some(f) = save {
                std::fs::write(f, toml::to_string(&set)?)?;
            }
            print_report(&report, supports.lattice);
            println!("wrote {}", out.display());
            Ok(())
        }
        Command::Profiles => cmd_profiles(),
    }
}

fn parse_preset(s: &str) -> Result<Preset, String> {
    match s {
        "light" => Ok(Preset::Light),
        "medium" => Ok(Preset::Medium),
        "heavy" => Ok(Preset::Heavy),
        _ => Err("expected light, medium or heavy".into()),
    }
}

fn parse_mode(s: &str) -> Result<Mode, String> {
    match s {
        "auto" => Ok(Mode::Auto),
        "lattice" => Ok(Mode::Lattice),
        "tree" => Ok(Mode::Tree),
        "bar" => Ok(Mode::Bar),
        "grid" => Ok(Mode::Grid),
        _ => Err("expected auto, lattice, tree, bar or grid".into()),
    }
}

fn write_stl(path: &Path, mesh: &Mesh) -> std::io::Result<()> {
    let faces: Vec<stl_io::Triangle> = mesh
        .triangles
        .iter()
        .map(|t| {
            let v = t.map(|i| mesh.vertices[i as usize]);
            let n = (v[1] - v[0]).cross(v[2] - v[0]).normalize_or_zero();
            stl_io::Triangle {
                normal: stl_io::Normal::new(n.to_array()),
                vertices: v.map(|p| stl_io::Vertex::new(p.to_array())),
            }
        })
        .collect();
    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    stl_io::write_stl(&mut file, faces.iter())?;
    std::io::Write::flush(&mut file)
}

fn print_report(r: &support::Report, lattice: bool) {
    println!(
        "{} anchors ({}), support volume {:.1} mm³",
        r.anchor_count,
        if lattice { "lattice" } else { "bar/tree" },
        r.support_volume_mm3
    );
    println!(
        "unsupported islands {}, unsupported minima {}, weak layers {}, unrouted {}, collisions {}, tiny islands ignored {}",
        r.islands.len(),
        r.unsupported_minima.len(),
        r.weak_layers.len(),
        r.unrouted.len(),
        r.collisions.len(),
        r.tiny_islands
    );
    for i in &r.islands {
        println!("  island: layer {} at {:.2} ({:.2} mm²)", i.layer, i.pos, i.area_mm2);
    }
    for u in &r.unrouted {
        println!("  unrouted anchor {} at {:.2}", u.id, u.pos);
    }
    for (layer, demand, capacity) in &r.weak_layers {
        println!("  weak layer {layer}: needs {demand:.2} N, holds {capacity:.2} N");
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
