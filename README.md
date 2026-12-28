<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/logo-wordmark-dark.png">
  <img src="assets/logo-wordmark.png" alt="sslicer" width="420">
</picture>

**A slicer for resin (SLA/MSLA) 3D printers, written in Rust.**<br>
Desktop app, command line and MCP server on one shared core.

[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-4338ca)](LICENSE)
[![Rust 1.98](https://img.shields.io/badge/rust-1.98-6366f1)](rust-toolchain.toml)
![Tested on Linux](https://img.shields.io/badge/tested_on-Linux-2dd4bf)
![Test prints: none yet](https://img.shields.io/badge/test_prints-none_yet-f59e0b)

[Install](#install) ·
[Quick start](#quick-start) ·
[MCP server](#mcp-server) ·
[Printers](#formats-and-printers) ·
[Limitations](#known-limitations) ·
[References](#references)

</div>

> [!WARNING]
> **No file from this program has been printed yet.** Printer profiles, exposure values and orientation are unverified on hardware. Watch the first layers of your first print.

![A knot on lattice supports in the desktop app](docs/images/support.png)

## Features

- **Prepare:** move, rotate, scale, repair, find a good orientation, arrange several beds.
- **Hollow:** even walls, with drain holes you place yourself or have generated, and can still edit later.
- **Split:** cut parts that are too big for the printer, with optional alignment pegs and a preview.
- **Support:** lattice, tree or bars, generated from overhangs, mid-air areas and an estimate of the peel force. Supports find their way around the part, and every contact can be moved by hand.
- **Check:** areas that start in mid-air, suction cups, supports that touch the part and overhangs without room for a support are listed, with a button that takes you there.
- **Export:** `.goo`, `.ctb` (also v5 encrypted), `.sl1` and `.sl1s`, with 62 printer and 147 resin profiles.
- **Automate:** the same functions from a terminal, or from an AI assistant over MCP.

| Look through every layer | Find areas in mid-air | Split parts that are too big |
|---|---|---|
| ![Layer view](docs/images/slice.png) | ![A mid-air area circled in red](docs/images/islands.png) | ![A bar cut into three pieces](docs/images/split.png) |

## Install

There are no prebuilt packages. You need [rustup](https://rustup.rs) (it fetches the pinned Rust 1.98.0), a C++ compiler and CMake:

```
git clone https://github.com/l1g4v/sslicer.git
cd sslicer
cargo build --release
```

This makes three programs in `target/release`: `sslicer-gui`, `sslicer` and `sslicer-mcp`. Built and tested on Linux only; the code is meant to work on Windows and macOS too.

The desktop app needs a graphics driver to open its window. The command line and the MCP server do not.

## Quick start

1. Run `sslicer-gui`, or `sslicer-gui model.stl`. Pick your printer and resin at the top left.
2. **Import**: choose models or a saved project, or drop them on the window.
3. **Prepare**: move, rotate, scale, repair, hollow. If a part is too big, "Split into pieces" previews the cuts first.
4. **Support**: pick Auto, Lattice, Tree or Bars and generate. Click the part to add a contact, drag a dot to move it, right-click to remove it, then "Apply edits".
5. **Slice**: check the layers. Areas that start in mid-air are circled in red. They and hollows that would act as suction cups are listed under "Check these".
6. **Export**: save the print file.

The same from a terminal:

```
sslicer support model.stl -o supported.stl
sslicer export supported.stl --printer elegoo-mars-5-ultra -o model.goo
```

`sslicer --help` lists the other commands: `slice`, `hollow`, `split` and `profiles`.

## Using the app

Press F1 for keys and mouse controls.

**Undo and saving.** Ctrl+Z undoes up to 100 steps, or fewer when they take more than 1 GB. Ctrl+S saves the project (`.sslicer`): parts, beds, editable supports and holes, printer, resin and modifier settings. Unsaved work is copied every two minutes and offered again after a crash; your project file is not touched.

**Supports on the part.** Contacts with no way to the plate, as inside a hollow, get supports that stand on the part. All others stand on the plate. To keep supports off the part entirely, turn off "Supports on the part" under Advanced, Bars in the Support step.

**Beds.** The Beds panel adds, renames, removes and switches build plates, and moves the selected part to another one. Each bed is sliced and exported on its own; "Export all beds" writes one STL per bed. "Arrange all" lays out the parts of all beds again, so arrange before sorting parts by hand. Modifier settings apply to the whole project.

**Inspect inside.** Before slicing, "Inspect inside" above the 3D view (or I) cuts the plate open at a height and shows that layer's cross-section. Drag the slider, type a height in mm, or use Up, Down, Page Up and Page Down. It changes only the view. Once the plate is sliced, the Slice step shows the finished layers instead.

**Holes.** "Hollow part" in the Prepare step, under "Hollow and drain holes", cuts no holes, so that none end up where they show. Press "Place a hole" and click the surface, or let "Auto generate drain holes" open every cavity that is still closed. A white outline previews the hole; set diameter, depth or position, then "Apply hole". Click a listed hole, or its mouth in the view, to move, resize or delete it. Automatic drain holes can be edited the same way. Applying a change removes the part's supports. Holes that were already in an imported model cannot be removed, and splitting a part makes its holes permanent.

**Older projects** open with their plates as beds. Projects saved now need this version or newer.

## MCP server

`sslicer-mcp` lets an AI assistant use the slicer. It speaks the [Model Context Protocol](https://modelcontextprotocol.io) over stdin/stdout. Client configuration:

```json
{
  "mcpServers": {
    "sslicer": {
      "command": "/path/to/sslicer/target/release/sslicer-mcp",
      "args": ["--allow-dir", "/home/me/models"]
    }
  }
}
```

<details>
<summary><b>Tools</b></summary>

`list_profiles`, `import_model`, `inspect_scene`, `transform`, `orient`, `arrange`, `repair`, `hollow`, `add_drain_hole`, `split_plan`, `split_apply`, `generate_supports`, `edit_supports`, `check_islands`, `manage_beds`, `slice`, `export`, `save_project`, `open_project`, `remove_part`, `undo`.

The scene lives in memory and is lost when the server stops, unless `save_project` was called. The desktop app opens the same files.

</details>

<details>
<summary><b>File access</b></summary>

Without `--allow-dir`, the server creates one private projects folder and can use only that:

| System | Default folder |
|---|---|
| Linux | `$XDG_DATA_HOME/sslicer/projects`, normally `~/.local/share/sslicer/projects` |
| macOS | `~/Library/Application Support/sslicer/projects` |
| Windows | `%LOCALAPPDATA%\sslicer\projects` |

On Linux and macOS its mode is set to 0700. `--allow-dir DIR` **replaces** the default folder; repeat it to allow several, and name the default folder too if you want to keep it. The folder must exist.

- The folders in use are logged to stderr at startup and returned by `list_profiles`.
- Relative paths start in the first allowed folder.
- Paths are resolved first, so `..` and symlinks that lead outside are refused.
- Existing files are kept unless the call sets `overwrite: true`.
- The check happens before the file is opened. Do not allow a folder that untrusted local users can write to.

</details>

## Formats and printers

Import: STL, OBJ, 3MF. Export: the formats below, or STL.

62 built-in printer profiles (`sslicer profiles` lists them), none tested on hardware:

| Brand | Print file |
|---|---|
| Elegoo Mars, Saturn, Jupiter | `.goo`, `.ctb` or `.ctb` v5 encrypted, by model |
| Phrozen (Sonic, Mini, Mega, Mighty, Shuffle 16), EPAX | `.ctb`, `.ctb` v5 encrypted or `.goo` |
| Creality LD, Peopoly Phenom, QIDI | `.ctb` v4 |
| Nova3D Whale3 Pro | `.ctb` v5 encrypted |
| Prusa SL1 / SL1S SPEED | `.sl1` / `.sl1s` |
| Generic 4K / 8K (placeholders, edit before use) | `.goo`, `.ctb` v4 |

Printer profiles hold the screen, volume, mirroring and format only; exposure comes from the resin profile. Anycubic and Creality Halot printers are not supported: their file formats are not written yet.

Resin profiles: 3 generic presets (untested guesses) plus 144 published Elegoo, Phrozen, Anycubic, Siraya Tech, eSun, Monocure and Liqcreate settings in [`profiles/resins`](profiles/resins). **None is tested on hardware: print a calibration piece first.** The picker shows those for the selected printer, and `sslicer profiles --printer ID` / `--info NAME` shows each source. "(approx.)" profiles were published for a different machine.

UVtools 7.0.0 read sample files of each format correctly. Details: [docs/EXPORT.md](docs/EXPORT.md).

**Your own profiles:** in the app, "Printer profile" and "Resin profile" edit, duplicate, create and delete them. Built-in profiles never change: editing one saves a copy, and "Reset to built-in" brings the original values back. They are TOML files in `printers/` and `resins/` inside `~/.config/sslicer` (`%APPDATA%\sslicer` on Windows, or `$SSLICER_CONFIG_DIR`). The command line and the MCP server read them too. A file that reuses a built-in id or name is listed as a copy and does not replace it.

## Speed

Measured on a 6-core i7-10750H. Slicing runs on all processor cores.

| Task | Time |
|---|---|
| Slice 2365 layers for an 8K screen | 3.4 s |
| Supports for a part of 1.5 million triangles, 6400 contacts | 6 s |
| Split a 220 mm ball of 200,000 triangles into 24 pieces | 89 s |

## Known limitations

- Nothing has been printed, and no printer has loaded these files.
- The app was checked on Linux, mostly in a virtual display. The system file dialogs, dropping files, and real Windows and macOS desktops were not.
- Cancel stops slicing and saving right away, and hollowing except for one step that can take a minute. Other steps finish in the background and their result is dropped.
- Suction cups are reported, not fixed, and do not add to the support load. Vents under 0.2 mm count as closed.
- Automatic supports were tuned with a load model, not with prints. See [docs/SUPPORTS.md](docs/SUPPORTS.md).
- Self-intersecting meshes are not detected, and hollowing needs a closed model. See [docs/MODEL_PREP.md](docs/MODEL_PREP.md).
- Print size is not corrected for shrinkage or light bleed yet.

Did you print something with it? Please [open an issue](https://github.com/l1g4v/sslicer/issues) with your printer, resin and result, good or bad.

## Documentation

| File | Content |
|---|---|
| [docs/SPEC.md](docs/SPEC.md) | Design, decisions and all sources |
| [docs/SUPPORTS.md](docs/SUPPORTS.md) | How supports are generated and checked |
| [docs/MODEL_PREP.md](docs/MODEL_PREP.md) | Repair, orientation, hollowing and splitting |
| [docs/EXPORT.md](docs/EXPORT.md) | Print file formats and how they were checked |
| [docs/RESEARCH.md](docs/RESEARCH.md) | Papers with ideas for later versions |

## Development

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

`crates/core` holds all slicing logic; `gui`, `mcp` and `cli` are thin. The end-to-end tests are `crates/core/tests/e2e.rs`, `crates/mcp/tests/client.rs` and the tests in `crates/gui/src/app.rs`.

## References

**What the program builds on**

- **Tree supports** merge step by step, in the family of J. Vanek, J. A. G. Galicia and B. Benes, "Clever Support: Efficient Support Structure Generation for Digital Fabrication", *Computer Graphics Forum*, 2014. [doi:10.1111/cgf.12437](https://doi.org/10.1111/cgf.12437)
- **Lattice supports** follow the published descriptions of "smart support" in [VoxelDance Tango](https://voxeldance.com/mobile/tangognlb.html). The exact geometry is our own guess.
- **Peel force** is taken as proportional to the layer area, after film tests by [AmeraLabs](https://ameralabs.com/?p=45569) and constants from [Breadslicer](https://github.com/breadslicer-app/breadslicer). Background: Y. Pan, H. He, J. Xu and A. Feinerman, "Study of separation force in constrained surface projection stereolithography", *Rapid Prototyping Journal*, 2017. [doi:10.1108/RPJ-12-2015-0188](https://doi.org/10.1108/RPJ-12-2015-0188)
- **Splitting** searches over cuts in the spirit of L. Luo, I. Baran, S. Rusinkiewicz and W. Matusik, "Chopper: Partitioning Models into 3D-Printable Parts", *ACM Transactions on Graphics*, 2012. [doi:10.1145/2366145.2366148](https://doi.org/10.1145/2366145.2366148)
- **File formats:** the [Elegoo GOO specification](https://github.com/elegooofficial/GOO), and the source code of [UVtools](https://github.com/sn4k3/UVtools), [mslicer](https://github.com/connorslade/mslicer) and [PrusaSlicer](https://github.com/prusa3d/PrusaSlicer).

**Studied for later versions, not built yet**

- P. Turek et al., calibration of size errors in masked stereolithography, *Applied Sciences*, 2025. [doi:10.3390/app15137412](https://doi.org/10.3390/app15137412)
- A. S. Limaye and D. W. Rosen, compensation of light that cures too deep, 2005. [PDF](http://utw10945.utweb.utexas.edu/Manuscripts/2005/2005-30-Limaye.pdf)
- Xue, Tsai and Wu, layer height and lift chosen for each layer, *IECON*, 2023. [doi:10.1109/iecon51785.2023.10311701](https://doi.org/10.1109/iecon51785.2023.10311701)
- D. Zint et al., offset surfaces on adaptive octrees, for faster hollowing, *Computer Graphics Forum*, 2023. [doi:10.1111/cgf.14906](https://doi.org/10.1111/cgf.14906)

The full lists, with notes on what each source says and what was only read as an abstract, are in [docs/SPEC.md](docs/SPEC.md#sources) and [docs/RESEARCH.md](docs/RESEARCH.md).

## Acknowledgements

- [mslicer](https://github.com/connorslade/mslicer) by Connor Slade: the `.goo` and `.ctb` code in `vendor/msla`.
- [UVtools](https://github.com/sn4k3/UVtools): printer data, and an independent check of our files.
- [Manifold](https://github.com/elalish/manifold), through [manifold-csg](https://github.com/zmerlynn/manifold-csg): cutting and combining solids.
- [egui](https://github.com/emilk/egui) for the desktop app and the [MCP Rust SDK](https://github.com/modelcontextprotocol/rust-sdk) for the server.

Sources and licences of all profiles are in [NOTICE](NOTICE). Printer, resin and brand names belong to their owners and are used only to identify the products.

## License

AGPL-3.0-or-later for our own code. `vendor/msla` is GPL-3.0-only, so built programs are under version 3 only. Read the encrypted CTB section of [docs/EXPORT.md](docs/EXPORT.md) before publishing binaries.
