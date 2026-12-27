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
use sslicer_core::slice::{Device, JobCtx, SliceOptions};
use sslicer_core::support::{self, Mode, Preset, Region, SupportParams, SupportSet, Surface, geom};
use sslicer_core::{Mesh, Printer, Resin, Scene, SliceGrid, export_stl, import_scene};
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
        /// Height of the part's lowest point above the plate, mm. Raised for
        /// `--mode lattice` when one lattice cell would not fit.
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
    Profiles {
        /// Only resins that suit this printer id.
        #[arg(long)]
        printer: Option<String>,

        /// Show one resin profile with its source.
        #[arg(long, value_name = "RESIN")]
        info: Option<String>,
    },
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
            warn_resin(&printer, &resin);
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
                (None, None) => {
                    SupportParams::preset(preset).with_film(find_printer(&printer)?.film)
                }
            };
            p.mode = mode.unwrap_or(p.mode);
            p.allow_part_landing |= allow_landing;
            p.z_lift_mm = lift.unwrap_or(p.z_lift_mm);
            if loaded.is_none() {
                p.fit_lift();
            }
            let part = support::lift(&part, p.z_lift_mm);
            part.validate()?;
            let on = Surface::new(&part);
            let set = match loaded {
                Some(mut set) => {
                    set.shift_z(p.z_lift_mm - set.params.z_lift_mm);
                    set.params = p;
                    set
                }
                None => {
                    let mut set = SupportSet::new(p);
                    set.regenerate_on(&on, Region::ALL)?;
                    set
                }
            };
            let supports = set.build_on(&on);
            let report = support::validate_on(&on, &set, &supports);
            let mut mesh = supports.mesh.clone();
            if !supports_only {
                geom::append(&mut mesh, &part);
            }
            export_stl(&mesh, &out)?;
            if let Some(f) = save {
                std::fs::write(f, toml::to_string(&set)?)?;
            }
            print_report(&report, supports.lattice);
            println!("wrote {}", out.display());
            Ok(())
        }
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
                    ..HollowOptions::default()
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
        Command::Profiles { printer, info } => match info {
            Some(name) => cmd_resin_info(&name),
            None => cmd_profiles(printer.as_deref()),
        },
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
        println!(
            "  island: layer {} at {:.2} ({:.2} mm²)",
            i.layer, i.pos, i.area_mm2
        );
    }
    for u in &r.unrouted {
        println!("  unrouted anchor {} at {:.2}", u.id, u.pos);
    }
    for (layer, demand, capacity) in &r.weak_layers {
        println!("  weak layer {layer}: needs {demand:.2} N, holds {capacity:.2} N");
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
    warn_resin(&printer, &resin);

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
fn cmd_profiles(printer: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let printer = printer.map(find_printer).transpose()?;
    println!("Printers:");
    for p in profile::builtin_printers() {
        if printer.as_ref().is_some_and(|q| q.id != p.id) {
            continue;
        }
        println!(
            "  {:<28} {:>5} x {:<5} px   {:.0} x {:.0} x {:.0} mm",
            p.id, p.px[0], p.px[1], p.volume_mm[0], p.volume_mm[1], p.volume_mm[2]
        );
    }
    let all = profile::builtin_resins();
    let resins = match &printer {
        Some(p) => profile::resins_for(&all, p),
        None => all.iter().collect(),
    };
    println!("\nResins (--info NAME shows the source; none is tested on hardware):");
    for r in resins {
        println!(
            "  {:<72} {:>3} µm layer   {:.1}s exposure   {} bottom layers",
            r.label(),
            (r.layer_height * 1000.0).round() as u32,
            r.exposure,
            r.bottom_layers
        );
    }
    Ok(())
}

fn cmd_resin_info(name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let r = find_resin(name)?;
    println!(
        "{}\n{} mm layer, {} s exposure, {} s bottom x {} layers, {} transition\n{}",
        r.label(),
        r.layer_height,
        r.exposure,
        r.bottom_exposure,
        r.bottom_layers,
        r.transition_layers,
        r.info()
    );
    Ok(())
}

fn warn_resin(printer: &Printer, resin: &Resin) {
    if resin.fit(printer).is_none() {
        eprintln!(
            "warning: resin '{}' was published for another printer",
            resin.name
        );
    }
    if let Some(w) = resin.exposure_warning() {
        eprintln!("warning: {w}");
    }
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
