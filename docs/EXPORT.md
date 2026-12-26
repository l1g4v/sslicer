# Export formats

**Every format and every printer profile is untested on hardware. No print was made.**

```
sslicer export model.stl --printer elegoo-mars-5-ultra -o model.goo [--resin "Standard 50µm"] [--overwrite]
```

The file extension picks the format among those the printer accepts. Library: `sslicer_core::export::{export, Writer}`.

## Formats

| Format (profile name) | Grey | Notes |
|---|---|---|
| `.goo` V3.0 (`goo`) | 8-bit, exact | Two-stage lift/retract and rest times written. 8-bit checksum per layer |
| `.ctb` v4 (`ctb`) | 7-bit (difference up to 1) | XOR-scrambled layers. Only Mars 2 Pro uses it here |
| `.ctb` v5 encrypted (`ctbencrypted`) | 7-bit | AES-CBC settings, SHA-256 signature. Cargo feature `ctb-encrypted` (default on) |
| `.sl1`, `.sl1s` (`sl1`, `sl1s`) | 8-bit, exact | `config.ini`, `prusaslicer.ini`, layer PNGs, two thumbnails |

Limits:

- SL1: the vat tilts, so lift/retract/rest settings are not written. It has no bottom-layer count; `numFade` = bottom + transition layers, so the firmware fades from the first exposure instead of holding it. `config.json` / `prusaslicer.json` are not written, and it is not verified that printer firmware accepts the file without them.
- Light PWM is always 255. A resin with `pwm` set, or a stage `delay_s`, is refused rather than dropped.
- Transition layers are written as per-layer exposure times; motion switches from bottom to normal after the bottom layers.
- The model must sit on the plate and fit the build volume.
- Mirroring comes from the printer profile and is applied to the pixels by the slicer. Physical orientation is unverified.
- Previews are a height-shaded top view.
- Encoded layers are held in memory until the file is written. Writing is temp file, sync, rename; an existing file is kept unless `--overwrite`.

## Not supported

- Anycubic `.pwmx` family and ZIP variants: no official layout document; spec 6.1 defers it.
- `.goo` V5.1 (Jupiter 2), `.cbddlp`, `.ctb` v2/v3 writing, other encrypted formats (for example Phrozen `.prz`).

## Encrypted CTB: before publishing binaries

The layout carries a CBD Technology notice forbidding reverse engineering and decryption. The code (vendored from mslicer, keys found by UVtools) is GPL; that does not settle CBD's claims or anti-circumvention law. Leon decides whether a public binary includes it (see spec 6.3). Build without it: `cargo build -p sslicer-core --no-default-features`, or set `default-features = false` on the CLI's `sslicer-core` dependency.

## Printer profiles

`profiles/printers/*.toml`, all built in by `crates/core/build.rs`; each file cites its source (see also `NOTICE`). Plain-CTB machines that UVtools lists as v3 get a v4 file; that is unconfirmed.

## Checks

- `cargo test -p sslicer-core --test export`: pixel and metadata round trips. GOO/CTB decoders share code with the writers.
- `scripts/uvtools-check`: independent check with UVtools. Result on 2026-12-26, UVtools 7.0.0, 20-layer asymmetric wedge, layers compared with `sslicer slice` PNGs:

| Printer | Format | Layers | Largest grey difference |
|---|---|---|---|
| Elegoo Mars 5 Ultra | goo | 20/20 | 0 |
| Elegoo Mars 2 Pro | ctb v4 | 20/20 | 1 |
| Elegoo Saturn 2 | ctb v5 | 20/20 | 1 |
| Prusa SL1 | sl1 | 20/20 | 0 |
| Prusa SL1S SPEED | sl1s | 20/20 | 0 |

UVtools also read back resolution, volume, layer height, exposures, layer counts, mirroring and (GOO/CTB) both lift and retract stages as written. It recalculates print time and gets a higher figure than the header. SL1 lift values it shows are its own defaults.

## Task decisions (2026-12-26)

No question was sent: spec section 1 records Leon's "no further questions". Defaults used: `.goo`, `.ctb`, `.sl1`/`.sl1s`; Anycubic deferred.
