# sslicer

Slicer for resin (SLA/MSLA) printers: a desktop app, an MCP server and a command line, all on the same Rust core.

**No file from this program has been printed yet.** Printer profiles, exposure values and orientation are unverified on hardware. Watch the first layers of your first print.

![Supports in the desktop app](docs/images/support.png)

## Install

There are no prebuilt packages. Build from source with [rustup](https://rustup.rs) (it fetches the pinned Rust 1.98.0), a C++ compiler and CMake:

```
cargo build --release
```

This makes three programs in `target/release`: `sslicer-gui`, `sslicer-mcp` and `sslicer`. Built and tested on Linux only; the code is meant to work on Windows and macOS too.

## Quick start

1. Run `sslicer-gui`, or `sslicer-gui model.stl`. Pick your printer and resin at the top left.
2. **Import**: choose models or a saved project, or drop them on the window.
3. **Prepare**: move, rotate, scale, repair, hollow. If a part is too big, "Split into pieces" previews the cuts first.
4. **Support**: pick Auto, Lattice, Tree or Bars and generate. Click the part to add one, drag a dot to move it, press Delete to remove it, then "Apply edits".
5. **Slice**: check the layers. Areas that start in mid-air are circled in red. They and hollows that would act as suction cups are listed under "Check these".
6. **Export**: save the print file.

Beds: the Beds panel adds, renames, removes and switches build plates, and moves the selected part to another one (beside the parts there if it would overlap). Each bed is sliced and exported on its own; "Export all beds" writes one STL per bed. "Arrange" lays out the parts of all beds again, so arrange before sorting parts by hand. Modifier settings apply to the whole project and are saved with it; holes and supports stay with their part. Older projects open with their plates as beds; projects saved now need this version or newer.

Before slicing, "Inspect inside" above the 3D view (or I) cuts the plate open at a height and shows that layer's cross-section. Drag the slider, type a height in mm, or use Up, Down, Page Up and Page Down. It changes only the view, never the model or the print file. Once the plate is sliced, the Slice step shows the finished layers instead.

Holes: in the Prepare step, open "Hollow and drain holes", press "Place a hole" and click the surface. A white outline previews the hole; set diameter, depth or position, then "Apply hole". Click a listed hole (or its mouth in the view) to move, resize or delete it, also while inspecting inside. Holes, including the automatic drain holes, are saved with the project and can be removed to get the surface back. Applying a change removes the part's supports. Holes already present in an imported model are part of its surface and cannot be removed, and splitting a part makes its holes permanent. Projects with holes need this version or newer to open.

Press F1 for keys and mouse controls. Undo is Ctrl+Z. Ctrl+S saves the project (`.sslicer`): parts, beds, editable supports and holes, printer, resin and modifier settings.

The same from a terminal:

```
sslicer support model.stl -o supported.stl
sslicer export supported.stl --printer elegoo-mars-5-ultra -o model.goo
```

## MCP server

`sslicer-mcp` speaks MCP over stdin/stdout. Client configuration:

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

### File access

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

### Tools

`list_profiles`, `import_model`, `inspect_scene`, `transform`, `orient`, `arrange`, `repair`, `hollow`, `add_drain_hole`, `split_plan`, `split_apply`, `generate_supports`, `edit_supports`, `check_islands`, `manage_beds`, `slice`, `export`, `save_project`, `open_project`, `remove_part`, `undo`.

The scene lives in memory and is lost when the server stops, unless `save_project` was called. The desktop app opens the same files.

## Formats and printers

Import: STL, OBJ, 3MF. Export: the formats below, or STL.

62 built-in profiles (`sslicer profiles` lists them), none tested on hardware:

| Brand | Print file |
|---|---|
| Elegoo Mars, Saturn, Jupiter | `.goo`, `.ctb` or `.ctb` v5 encrypted, by model |
| Phrozen (Sonic, Mini, Mega, Mighty, Shuffle 16), EPAX | `.ctb`, `.ctb` v5 encrypted or `.goo` |
| Creality LD, Peopoly Phenom, QIDI | `.ctb` v4 |
| Nova3D Whale3 Pro | `.ctb` v5 encrypted |
| Prusa SL1 / SL1S SPEED | `.sl1` / `.sl1s` |
| Generic 4K / 8K (placeholders, edit before use) | `.goo`, `.ctb` v4 |

Printer profiles hold the screen, volume, mirroring and format only; exposure comes from the resin profile.

Resin profiles: 3 generic presets (untested guesses) plus 144 published Elegoo, Phrozen, Anycubic, Siraya Tech, eSun, Monocure and Liqcreate settings in [`profiles/resins`](profiles/resins). **None is tested on hardware: print a calibration piece first.** The picker shows those for the selected printer, and `sslicer profiles --printer ID` / `--info NAME` shows each source. "(approx.)" profiles were published for a different machine. Anycubic and Creality Halot are not supported: their file formats are not written yet.

UVtools 7.0.0 read sample files of each format correctly. Details: [docs/EXPORT.md](docs/EXPORT.md).

**Your own profiles:** in the app, "Printer profile" and "Resin profile" edit, duplicate, create and delete them. Built-in profiles never change: editing one saves a copy, and "Reset to built-in" brings the original values back.

They are TOML files in `printers/` and `resins/` inside `~/.config/sslicer` (`%APPDATA%\sslicer` on Windows, or `$SSLICER_CONFIG_DIR`), which the MCP server reads too; the command line knows only the built-in ones. A file that reuses a built-in id or name is listed as a copy and no longer replaces it.

## Graphics card and fallback

Slicing uses the graphics card through Vulkan, Metal or DirectX 12. In "Automatic", it switches to the processor when there is no usable card, when the card fails midway, or for single layers too complex for it. The result shows what was used. "Graphics card" gives an error instead of switching.

The card is not always faster: a 650-layer test took 20 s on a GTX 1650 Ti and 11 s on the processor. Try both.

The desktop app needs a graphics driver to open its window. The command line and MCP server do not.

## Known limitations

- Nothing has been printed, and no printer has loaded these files.
- The app was checked on Linux in a virtual display. The system file dialogs, dropping files, and real Windows, macOS or Wayland desktops were not.
- Cancel stops slicing and saving right away. Other steps finish in the background and their result is dropped.
- Suction cups are reported, not fixed, and do not add to the support load. Vents under 0.2 mm count as closed.
- Automatic supports were tuned with a load model, not with prints. See [docs/SUPPORTS.md](docs/SUPPORTS.md).
- Self-intersecting meshes are not detected. Splitting a 200,000-triangle part takes about 33 s. See [docs/MODEL_PREP.md](docs/MODEL_PREP.md).
- Anycubic formats are not supported.

## Development

```
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

`crates/core` holds all slicing logic; `gui`, `mcp` and `cli` are thin. The end-to-end tests are `crates/core/tests/e2e.rs`, `crates/mcp/tests/client.rs` and the tests in `crates/gui/src/app.rs`.

## License

AGPL-3.0-or-later for our own code. `vendor/msla` is GPL-3.0-only, so built programs are under version 3 only. Read the encrypted CTB section of [docs/EXPORT.md](docs/EXPORT.md) before publishing binaries.
