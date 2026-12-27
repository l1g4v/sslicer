# sslicer specification

Desktop slicer for SLA/MSLA resin printers, written in Rust. This file is the contract for every worker. If code and spec disagree, fix one of them in the same commit.

Date: 2026-12-26. Repo: `/home/leon/Documents/Code/sslicer`, branch `main`.

**Labels.** `[n]` is a source in the list at the end. **[inferred]** means worked out from video frames, source code or calculation, not stated by a vendor. **[choice]** is a decision made here; change it only through this file. **[tested]** was run on this machine for this spec.

Nothing here has been tried on a physical printer.

## 1. Decisions

| Topic | Decision | From |
|---|---|---|
| Printers | `.goo`, `.ctb` and `.sl1` machines | Leon, Telegram, 2026-12-26 |
| OS | Linux, Windows, macOS desktop | Leon |
| License | GPL/AGPL is fine; reuse allowed, record the license of reused code | Leon |
| Project license | `AGPL-3.0-or-later` for our own files. Vendored GPL-3.0-only code makes the combined binary AGPL/GPL **version 3** only | [choice] |
| GUI | `eframe`/`egui` 0.38 with the `wgpu` backend | Leon: "your pick" |
| Toolchain | Rust 1.98.0, edition 2024, pinned in `rust-toolchain.toml`. The host default (1.85) is too old for `eframe` 0.38 (needs 1.95) | [tested] |
| Export order | 1. `.goo` V3.0, 2. `.ctb` v4 and v5-encrypted, 3. `.sl1`/`.sl1s`. Anycubic later | [choice] |
| Supports | Two generators: V-support lattice (default) and bar/tree | [choice] |
| GUI language | English | Leon |
| Units | mm, seconds, mm/min, degrees in the UI. Z up, plate at Z=0, origin at plate centre | [choice] |

Leon also said: no further questions. Workers should use these defaults instead of asking again about the same topics.

### Prior art to know about

Two open Rust resin slicers already exist, and their licenses are compatible with ours:

- **mslicer**, GPL-3.0-only: egui + wgpu, `.goo`, `.ctb`, `.nanodlp` [24]. Its docs say its own support placement is still under development.
- **Breadslicer**, AGPL-3.0: about 485k lines of Rust, Windows builds only, 171 printers, supports, hollowing, cutting, peel-force view, SL1/CTB/GOO/Anycubic writers [26].

Forking Breadslicer would cover much of the requested feature list sooner. This project stays a separate, small codebase because that is what was asked for. What we add: V-support lattice, MCP server, smart split, and Linux/macOS builds. A text search of Breadslicer's `libs/supports` for scaffold/diamond/lattice found nothing. The fork option is Leon's to take up; do not switch to it without him.

## 2. Features

C = CHITUBOX [10][11][12], L = Lychee [13][15], P = PrusaSlicer [17][18], T = Tango [1]. UVtools is a post-processor for sliced files [19], not a full slicer. "Seen in" lists only what the sources above confirm.

| Tool | Seen in | When | v1 behaviour |
|---|---|---|---|
| Import STL (binary/ASCII), OBJ, 3MF | C L P T | **v1** | Reject NaN, empty and out-of-range indices with a clear error. Apply 3MF units, build items and nested component transforms |
| STEP, PLY, SLC, CLI import | T (no STEP) | later | |
| Move, rotate, scale, mirror, duplicate, drop to plate | T; most in L | **v1** | Undo/redo |
| Auto-orient | C L T | **v1** | Score listed in 2.1 |
| Arrange on plate | C L T | **v1** | 2D, by projected hull including supports; configurable gap |
| Repair | C L T | **v1 basic** | Weld, drop degenerate/duplicate faces, fix winding, fill small holes |
| Full re-mesh repair, booleans in the UI | C T | later | |
| Hollow | C L P T | **v1** | Wall thickness; optional voxel size |
| Infill lattice, honeycomb | C L T | later | |
| Drain holes | C L T | **v1** | Cylinder, along surface normal, must reach the cavity |
| Hole plugs, hollow blockers | C L | later | |
| Plane cut, smart split, pegs | C T (cut) | **v1** | See 2.1 |
| Auto supports: V-support and bar/tree | T; tree in P | **v1** | Section 3 |
| Manual support edit, no-support zones | C L P T | **v1** | Section 3.6 |
| Raft/base plate, perforated | C L T | **v1** | Section 3.3 |
| Slice preview with slider | L T | **v1** | Real exported pixels |
| Island detection | L T | **v1** | Section 4.1, per layer at the print layer height |
| Suction cup detection | L | **v1 warn** | Section 4.1 |
| Anti-aliasing | C T | **v1** | Section 5 |
| Grey/blur controls, support-only AA | T | later | |
| Printer and resin profiles | all | **v1** | TOML files; built-in plus user copies |
| Two-stage lift, transition layers | T | **v1** | In the profile types; see 6.4 for writer limits |
| Export print files | all | **v1** | Section 6 |
| Export STL with supports | T | **v1** | |
| MCP server | none found | **v1** | Section 8 |
| Per-region exposure, variable layer height | | later | |
| Network send, print monitoring | T | later | |
| Exposure calibration prints | | later | |

### 2.1 Algorithms for the model tools

- **Auto-orient [choice]:** candidates are the 6 axes, the largest 20 convex-hull facets, and those tilted by 30° and 45°. Score = weighted sum of normalised support-needed area, peak layer area, height, and suction cup area. Default weights 0.35 / 0.35 / 0.15 / 0.15. Return the top 5 with their scores. Peak layer area matters because pull force grows with it [28].
- **Hollow [choice]:** signed distance grid, take the iso-surface at `-wall`, mesh with surface nets, flip it, append as an inner shell. Voxel = min(wall/4, 0.5 mm), raised if the grid would exceed 512³. Drop cavities smaller than 1 mm³. Default wall 2.0 mm. arXiv 1708.06577 covers support-free cavities [35]; later.
- **Drain holes [choice]:** default 3.0 mm diameter, at least 2 per cavity, one near the lowest point of the cavity. Lychee suggests 3–5 mm as a starting point for small to medium prints [15].
- **Smart split [choice]:** beam search over plane cuts, in the spirit of Chopper [36]. Beam width 4. Candidate planes: 3 axes plus the part's principal axes, offsets every 5 mm. Reject a cut that yields a section thinner than 2 mm or a non-watertight part. Score = number of parts, cut area, thin sections, seam visibility. Build-volume margin 2 mm. Pegs: 4 mm diameter, 0.15 mm clearance per side. Return the plan first; apply only on request; keep the original.

## 3. Tango-style supports

### 3.1 What Tango does (sourced)

- Two support types: **bar support** and **smart support** [2]. Launch material names them columnar support and **V-Support**, and describes V-Support as a scaffold structure that avoids neighbouring parts and allows very fine tips [8]. The product page also calls V-support a scaffold, stronger than bar supports and easy to remove [40].
- A *support script* is a saved set of connection, bar and base parameters. Scripts are chosen by model size and can be created, imported and exported. Default Z lift is 5 mm [2].
- Smart support is built from **interconnected, crossed diamonds** [3].
- Bar support offers automatic bracing, a break point, and three cross types: MST, Min2 and Border [1].

| Parameter | Meaning | Value given by the source |
|---|---|---|
| Critical angle | Supports surfaces whose angle to horizontal is **below** this | 45° default [3] |
| Anchor distance | Spacing of contact points | normally 1.5–3.5 mm [3] |
| Border anchor distance | Spacing along the edge of a region, normally smaller | [3] |
| Reinforce lowest points | Denser anchors near the lowest point: lowest anchor distance + reinforce height | height normally 2.5 mm [3] |
| Diamond angle | Strut angle to horizontal; not below the self-supporting angle | 45° shown [6] |
| Diamond width | Cell width | 10 mm shown [6] |
| Edge width | Strut diameter | normally 1 mm [3] |
| Polygon edge number | Strut cross-section sides | normally 12 [3] |
| Column height-to-width ratio | Number of diamonds in a column before the grid expands. Smaller = wider and more stable | 2, 3, 4, 8 shown [6] |
| Maximum extend | Diamonds allowed outside the part's Z projection; -1 = no limit, 0 = none | [6] |
| Simplify level | Thins mainly the bottom and middle of the lattice (level 2 or 3) | [6] |
| Avoid nearby parts / locate on nearby parts as needed | Route around other parts, or land on their top surface | [6] |

**Top connection** [4]: distance in part (depth), top width (contact), bottom width (between top width and strut diameter), tip length (outside the part), optional ball contact with ball diameter, and tip type. Tip types are vertical, perpendicular to surface, and perpendicular as needed [1]; Tango recommends perpendicular [4].

**Bottom connection** (support landing on the part) [4]: distance in part, top width, optional ball. **Platform connection** [4]: a short cylinder at the foot with height and radius.

**Base plate:** rectangle, convex hull, minimum area (joins feet with lines), or projected area; offset, height, slot angle (side wall angle); perforation with hole radius, interval and edge count. Holes avoid the columns [5].

**Manual editing:** supports are hidden and only anchor points are shown; click to add or delete, Ctrl+drag to box-delete, drag to move, then Apply regenerates [7]. Tango also lists no-support zones and a support area preview [1].

**Print evidence.** AmeraLabs printed test parts with one resin on one Saturn 2. Good results were 1.5–2 mm anchor distance with 0.25 mm tips for a small hemisphere, and 2 mm with 0.25–0.35 mm tips for a large disc and figurine. Lowest anchor distance was 1 mm, over 2–3 mm of height [9].

### 3.2 Lattice geometry we build

Tango's exact algorithm is not public. The geometry below is **[inferred]** from frames of video [6] and the parameter definitions, so compare it by eye with that video, not byte for byte.

Seen in the frames: vertical bars at grid nodes plus crossed diagonals; cells about 10 mm wide and 10 mm high at 45°; the footprint widens in steps of one cell, not as a smooth taper; several tips fan out from one top node; some interior bars stop partway down.

Let `W` = diamond width, `A` = diamond angle, `H = W·tan(A)`, `R` = height-to-width ratio.

1. **Grid.** Square XY grid of pitch `W/2`, rotated by `rotate_angle`, one grid per part. Nodes at `(i·W/2, j·W/2, k·H/2)` where `i+j+k` is even. Edges join nodes that differ by ±1 in `k` and ±1 in exactly one of `i`, `j`. This yields crossed diamonds in the XZ and YZ planes.
2. **Columns.** Vertical bars join `(i,j,k)` to `(i,j,k+2)` where `i` and `j` are both even, giving a column pitch of `W`.
3. **Occupied cells.** Start from cells under the anchors. Remove any strut whose capsule (radius + clearance) hits the part.
4. **Tips to nodes.** Each anchor gets a head (3.3), then one branch to a node below it. The branch is at most 45° from vertical, at most 10 mm long, and collision-free. Up to 6 tips per node, 16 where contacts are dense. No reachable node: use a bar support for that anchor.
5. **Widening.** Going down, after every `R` diamonds of height add one ring, `W` wide, around the footprint, up to `max_extend` rings beyond the part's projection.
6. **Simplify.** Level 1 keeps all struts. Level 2 removes interior diagonals in the lower half. Level 3 also removes every second interior column in the lower two thirds. Never remove a strut if the load check (4.4) then fails or a node loses its path to the plate.
7. **Obstacles.** Lattice that cannot reach the plate reroutes sideways through free cells. If that fails, it lands on the part only when `allow_part_landing` is on.
8. **Foot.** Struts are clipped at the base plate; columns get a foot.

Emit supports as separate closed shells. The slicer uses the non-zero winding rule (section 5), so no 3D boolean is needed to merge them with the part.

### 3.3 Parameters and presets

All presets are **[choice]**, set inside the sourced ranges above, and unproven until printed. Store them as TOML "support scripts".

| Parameter | Light | Medium (default) | Heavy |
|---|---|---|---|
| `critical_angle_deg` | 45 | 45 | 45 |
| `anchor_distance_mm` | 1.5 | 2.0 | 2.0 |
| `border_anchor_distance_mm` | 1.2 | 1.5 | 1.5 |
| `lowest_anchor_distance_mm` | 1.0 | 1.0 | 1.0 |
| `reinforce_height_mm` | 2.0 | 2.5 | 3.0 |
| `tip_diameter_mm` (top width) | 0.20 | 0.30 | 0.40 |
| `tip_depth_mm` (distance in part) | 0.10 | 0.15 | 0.20 |
| `tip_length_mm` | 1.5 | 2.0 | 2.5 |
| `tip_base_diameter_mm` (bottom width) | 0.6 | 0.8 | 1.0 |
| `ball_diameter_mm` (0 = off) | 0 | 0 | 0.6 |
| `tip_direction` | normal as needed | normal as needed | normal as needed |
| `strut_diameter_mm` (edge width) | 0.8 | 1.0 | 1.4 |
| `strut_sides` | 12 | 12 | 12 |
| `diamond_width_mm` | 8 | 10 | 10 |
| `diamond_angle_deg` | 45 | 45 | 45 |
| `height_width_ratio` | 4 | 4 | 3 |
| `max_extend` | 0 | 1 | 2 |
| `simplify_level` | 3 | 2 | 1 |
| `foot_height_mm` / `foot_radius_mm` | 0.5 / 1.0 | 0.5 / 1.5 | 0.8 / 2.0 |
| `base_plate` | convex hull | convex hull | convex hull |
| `base_height_mm` / `base_offset_mm` | 0.8 / 2 | 1.0 / 2 | 1.5 / 3 |
| `base_slot_angle_deg` | 45 | 45 | 45 |
| `perforation` radius / interval mm | 1.5 / 5 | 1.5 / 5 | 1.5 / 6 |
| `z_lift_mm` | 5 | 5 | 6 |
| `clearance_mm` (strut to part) | 0.5 | 0.5 | 0.5 |

Validation: `tip_diameter < tip_base_diameter <= strut_diameter`; `diamond_angle >= 30`; every length above 0 except where 0 means off. "Normal as needed" follows the surface normal but clamps the head to at most 60° from vertical; if that head collides, try vertical.

**Head:** a cone from tip diameter to tip base diameter along the head direction, starting `tip_depth` inside the surface, with a sphere joint at the lower end.

### 3.4 Bar/tree generator

- One vertical shaft per anchor, or merged trees (4.3). Shaft uses `strut_diameter`.
- Bracing joins shafts no more than 10 mm apart with 45° crossed bars, starting 3 mm above the base and repeating every 10 mm. For reference, PrusaSlicer's source uses a 10 mm maximum pillar link distance and a 45° bridge slope [18].
- Cross types: `mst` (minimum spanning tree over feet), `min2` (each shaft to its 2 nearest), `border` (outer ring only). The names are Tango's [1]; these meanings are **[inferred]**.

### 3.5 Automatic choice

`auto` builds lattice when at least 12 anchors are at least `H` above the base; lower anchors get bar/tree. The user can force either one; forcing lattice raises the lift until one cell fits. **[choice]**

### 3.6 Regions and manual edits

- `SupportSet` stores **anchors** as source data; heads, struts and base are derived. An anchor has an id, position, normal, tip override, kind (`Island`, `LocalMin`, `Overhang`, `Border`, `Manual`) and `locked`.
- Operations: add, move, delete, edit tip, box-select, paint or box a region, `regenerate(region)`, and add/remove no-support zones.
- `regenerate(region)` replaces only unlocked automatic anchors inside the region. Manual and locked anchors stay, count toward spacing and load, and are never moved. A deleted automatic anchor leaves a tombstone so it does not return until "Reset region".
- Generation skips no-support zones, then reports any island left unsupported there.
- Colour by kind: islands, overhangs, manual, and failed-load anchors.

## 4. Automatic support algorithm

### 4.1 Detection

Work on slices at the real layer height, on a grid of max(printer pixel, 0.05 mm). Mask = coverage at least 50 %.

1. **Island:** a connected region (8-neighbour) in layer `i` with no overlap with layer `i-1`. This matches how Lychee defines it: a part not connected to the rest until later in the print [16].
2. **Local minimum:** a mesh vertex or flat patch lower than all its neighbours. It gets one anchor at the exact low point, so slicing resolution cannot miss it.
3. **Overhang:** the area of layer `i` outside layer `i-1` grown by `layer_height / tan(critical_angle)`. Cross-check with face normals.
4. **Peninsula:** an overhang patch wider than 2 mm attached on one side. Support it like an island. PrusaSlicer's source has the same concept and default width [18].
5. **Suction cup:** an empty region enclosed by the part in layer `i`, sealed above, with no opening. Warn. Adding it to the load is later.

Islands under 0.04 mm² are listed as "ignored, tiny" and not supported. Lychee also advises against supporting islands smaller than a light tip [16].

### 4.2 Placement

Survey of what others do:

- PrusaSlicer 2.9.1+: small islands get one point at the centre of mass, medium ones use a Voronoi diagram, large ones are split into thin and thick areas. Overhang density depends on height and angle [17].
- Lychee 7.5 splits needs into islands, reinforcement, overhang and stabilisation [14].
- RapidMade's reference proposes variable-density Poisson-disc sampling with edge and tip seeding [32].
- Cao et al. 2025 optimise supports under traction-force and overhang constraints for bottom-up printing. Their abstract reports fewer contact points than commercial software [30]. Only the abstract was available to us.
- A 2020 paper discusses slice-based detection of floating islands and calls comparing all consecutive layer pairs inefficient [33]. We already slice, so that cost is shared.
- arXiv searches gave little on resin supports. The closest, 2302.05510, builds skeleton-based tree supports for robot-assisted curved-layer printing [34].

**Recommended: force-budgeted, slice-driven placement [choice].** The improvement over plain spacing is step 5.

1. Seed anchors in this order: manual, local minima, islands, region borders, region interiors.
2. Islands: one anchor at the centre of mass if the longest axis is up to 1.65 mm; two up to 6.5 mm; beyond that, sample the medial axis of thin parts and the border plus interior of thick parts. Both lengths come from notes in PrusaSlicer's source for a 0.4 mm head [18]. If the centre of mass is outside the shape, use the deepest interior point.
3. Interiors: deterministic Poisson-disc sampling. Spacing = `anchor_distance`, times 1.0 for flat faces rising to 1.5 at the critical angle. Use `lowest_anchor_distance` within `reinforce_height` (straight-line distance) of the tip the part starts on. Borders are edges sharper than 30°.
4. Project anchors onto the mesh, reject any whose head collides, and try 8 nearby positions within half the spacing before reporting failure.
5. **Load pass:** walk layers from the plate up. For every connected body in the layer, compute demand and capacity (4.4). Where capacity is short, add anchors at the point of lowest coverage, then raise tip diameter by up to 1.5 times, then report the layer as at risk. Maximum 10 rounds.
6. **Prune:** remove automatic overhang anchors, highest first, while spacing, island and load rules still hold.

Determinism: sort all work by (layer, y, x), use a fixed seed, and never let thread order affect results.

### 4.3 Tree routing

Greedy merging in the family of Vanek et al., who build supports progressively while minimising total length [31]. PrusaSlicer's branching tree merges Y-shaped pairs under a maximum slope [18].

1. Put all head ends in a queue, highest first. Ties go to the lower id.
2. For the top item, find the partner within 10 mm with the cheapest merge point, at most 45° from vertical.
3. Accept if the capsule of radius `r + clearance` misses the part and the merge is shorter than two separate shafts.
4. Otherwise drop straight to the plate. If blocked, try 16 directions sideways, then land on the part only if allowed, then report the anchor as unroutable.
5. Merged radius: `r = max(strut/2, sqrt(r1² + r2²))`, capped at 2 times the strut radius.

Check Euler buckling on unbraced lengths and add bracing where it fails.

### 4.4 Load model

For each connected body in layer `z`:

```
demand(z)   = sigma_film * A(z) + p_cup * A_cup(z)
capacity(z) = sum over anchors at or below z holding this body of (tau_tip * pi * d² / 4)
require      capacity >= SF * demand
```

| Constant | Low | Typical | High | Basis |
|---|---|---|---|---|
| `sigma_film` FEP, kPa | 10 | 15 | 25 | AmeraLabs measured 12 kPa for ACF and 13 kPa for 50 µm FEP and 127 µm nFEP; thicker FEP was worse [29]. Band from Breadslicer's Apache-2.0 `libs/peel` [26] |
| `sigma_film` ACF, kPa | 8 | 12 | 20 | Same |
| `p_cup`, kPa | 20 | 50 | 100 | Breadslicer [26] |
| `tau_tip`, MPa | 4 | 8 | 16 | Breadslicer [26]; not a measurement of any given resin |

Defaults **[choice]**: `sigma_film` high, `tau_tip` low, `SF = 1.0`. The pessimistic pair already includes a margin of about 3.3 over typical values. Expose film type and SF; keep the rest in the resin profile.

**Why linear in area.** Rigid-surface theory gives force proportional to `R⁴` and to speed, and rising with area/perimeter [28]. AmeraLabs fitted flexible-film data with a straight line against area [29]. Common MSLA printers use flexible film, so we use the linear form. The `R⁴` form would badly overestimate large layers.

**Rough check [inferred].** Treat each tip as holding one spacing-squared of area, using the pessimistic values, and compare with the AmeraLabs disc [9]:

| Tip, spacing | Capacity | Demand | Model | Print |
|---|---|---|---|---|
| 0.15 mm, 2 mm | 0.07 N | 0.10 N | fail | fail |
| 0.15 mm, 3 mm | 0.07 N | 0.23 N | fail | fail |
| 0.25 mm, 2 mm | 0.20 N | 0.10 N | pass | pass |
| 0.25 mm, 3 mm | 0.20 N | 0.23 N | fail | fail |
| 0.35 mm, 2 mm | 0.38 N | 0.10 N | pass | pass |
| 0.35 mm, 3 mm | 0.38 N | 0.23 N | pass | **fail** |

Five of six agree. The miss shows that spacing limits are still needed: sagging between tips is not a load failure. This is one resin and one printer, so it is a sanity check, not a calibration.

### 4.5 Acceptance criteria for the generator

Baseline: vertical bars on a uniform 2 mm grid under all faces below 45°, medium tips, no bracing.

Test models, generated in code: flat overhang 40×40 mm, arch with a 30 mm span, sphere of 20 mm diameter, a body with three floating islands, and an organic model (a sphere cluster with 1 mm limbs).

| Metric | Required |
|---|---|
| Unsupported islands of at least 0.04 mm², after re-slicing part + supports | 0, or each one reported with layer and position |
| Local minima without an anchor within 0.5 mm | 0, or reported |
| Shaft or strut intersecting the part outside tip contacts | 0, checked by capsule-to-mesh distance |
| Every support connected to the plate or an allowed landing | 100 % |
| Layers where capacity < demand | 0, or reported |
| Tree mode contacts vs baseline | at most 80 % on sphere and organic, with no more unsupported islands |
| Tree mode support volume vs baseline | at most 70 % on the organic model |
| Lattice mode support volume | report it; no limit |
| Same input twice, and with 1 or N threads | identical anchor list and mesh hash |
| Organic model, 200k triangles, 50 µm layers | under 10 s on the dev laptop, release build |

The volume, contact and time limits are targets **[choice]**. If one cannot be met, report the measured number; do not weaken the test silently.

## 5. Slicing

- **Sample plane:** middle of each layer, `z = (i + 0.5) * layer_height`.
- **Fill rule: non-zero winding** over all shells. This merges overlapping parts, supports and base with no boolean step. A cavity is an inner shell with reversed winding.
- **Grey:** 8-bit coverage. The CPU reference uses exact horizontal coverage and 8 sub-scanlines per pixel. AA levels 1, 2, 4, 8 select the sub-scanline count; level 1 thresholds at 50 %.
- **CPU:** scanline per layer, parallel over layers with `rayon`. Looks only at the triangles near a layer and the pixels on an edge, and writes runs directly.
- **GPU:** `wgpu`, orthographic view, accumulate +1/-1 per facing for surfaces beyond the slice plane, non-zero = solid. Use tiles of at most 8192 px and read back per tile.
- **Adapter:** request `HighPerformance`. On this laptop that returned the GTX 1650 Ti, with a 32768 px texture limit; the Intel iGPU allows 16384 [tested]. Request the limits explicitly, since wgpu defaults are lower.
- **Choice:** `--device auto|gpu|cpu`. `auto` is the CPU, which was faster in every test (3.4 s against 80 s for 2365 layers at 8K). `gpu` without an adapter, or with a card that fails midway, is an error.
- **CPU vs GPU tolerance:** layer area within 0.1 % or 2 pixels per edge row, whichever is larger; mean absolute grey difference at most 1.0; fully interior and exterior pixels identical.
- **Memory:** a 15120×6230 layer is 94 MB raw. Stream through a bounded channel and keep only run-length encoded layers.

## 6. Export formats

### 6.1 Comparison

Profile counts are from the 154 printer files bundled with UVtools, counted on 2026-12-26 [19]. They measure catalogue coverage, not sales.

| Format | Profiles | Documentation | Encryption | Grey | v1 |
|---|---|---|---|---|---|
| Elegoo `.goo` V3.0 | 10 (one of them, Jupiter 2, is V5.1) | Official PDF, spec V1.2 [22]; byte offsets [23] | None; 8-bit checksum | 8-bit | **Yes, first** |
| `.goo` V5.1 | 1 | None official found. New tables, different byte order and a file checksum [21]; UVtools reads it | None; MD5 | 8-bit | Later; reject with a clear message |
| `.ctb` v2–v4 plain | 28 | None official; reverse engineered [19][24] | Optional XOR on layer data | 7-bit | **Yes, v4** (25 of the 28 profiles ask for v3, see 6.4) |
| `.ctb` v5 encrypted | 21 | None official; reverse engineered [19][24] | AES-CBC on settings and signature, SHA-256, XOR on layers | 7-bit | **Yes, see 6.3** |
| Anycubic `.pwmx`, `.pwma`, `.pm3` … | 22 | None official; UVtools code [19] | None found in the UVtools code | 4-bit in most | Later |
| Anycubic ZIP `.pm7`, `.pm4u`, `.pwsz` … | 6 | None official; UVtools code [19] | None found in the UVtools code | varies | Later |
| Prusa `.sl1`, `.sl1s` | 2 | Open source writer [18] | None | 8-bit PNG | **Yes** |

Anycubic binary files carry a version number, and each model accepts only some: 1, 515, 516, 517, 518 [19]. Examples from the UVtools profiles: `.pwmx` and `.pwma` 516, `.pm5` 517, `.pm5s` 518. When we add them, port Breadslicer's `libs/sla-formats-uvtools` (AGPL-3.0-or-later, from UVtools) instead of writing them again.

### 6.2 Which format per printer

The list is the directory [`profiles/printers/`](../profiles/printers), one TOML file per machine; every file there is built in (`crates/core/build.rs`). Each header cites its source, mostly the UVtools v7.2.4 printer files [19]. A profile lists allowed formats in order, plus mirror and orientation flags; do not hard-code any of this in a writer. No profile is tested on hardware.

| UVtools format | Profile format |
|---|---|
| `GOO` V3.0 | `goo` |
| `ENCRYPTED.CTB` | `ctbencrypted` |
| `CTB` v3 or v4 | `ctb` (always a v4 file, unconfirmed on v3 machines, see 6.4) |
| Prusa SL1 / SL1S | `sl1` / `sl1s` |

Where a machine is known to prefer another format, the profile says why: Mars 5 Ultra takes `.goo` first (a Breadslicer tester asks for it [27], mslicer lists it as verified [25]), then `.ctb` v5; Saturn 4 Ultra 16K likewise.

Not included, because we cannot write their format: Anycubic (all), Creality Halot and CT series (`.cxdlp`), most Nova3D (`.cws`), Elegoo Jupiter 2 (`.goo` V5.1), UniFormation GKtwo (CTB with its own magic number) and GKone (`.jxs`), and the other ZIP, SVGX, FDG, LGS, PHZ and OSF machines.

Some panels have non-square pixels (Saturn 3 and 4 series, Sonic Mighty Revo); `crates/core/tests/profiles.rs` lists them and fails on any other profile whose X and Y pitch differ by more than 5 %.

### 6.3 Encrypted CTB: legal note

- The files carry a CBD Technology notice that claims copyright in the layout and forbids reverse engineering and decryption. UVtools and mslicer implement the format anyway, using keys found by reverse engineering [19][24]. The UVtools author describes the encryption as a way to stop others using the format freely [20].
- The GPL license on that code covers the code. It does not settle CBD's claims or anti-circumvention law, which differs by country.
- **Decision:** put it behind a Cargo feature, `ctb-encrypted`, on by default for local builds, so it can be removed from a public binary. Never print the keys in docs or logs.
- **Before publishing binaries, Leon should decide whether to include this feature, with legal advice if it matters commercially.**

### 6.4 Implementation

**`.goo` and `.ctb`: vendor mslicer's format crates.** Do not write these again.

- Source: `github.com/connorslade/mslicer` at commit `fbf553f`, directories `common`, `format/ctb_format`, `format/goo_format`. License **GPL-3.0-only**. Put them in `vendor/msla/`, with the license and a `NOTICE` naming the commit and changes.
- Why not the published crate: `msla_format` 0.2 pins `image = "=0.25.6"`, and `eframe` 0.38 needs `^0.25.10`, so Cargo cannot resolve both [tested]. The older MIT `goo` crate is deprecated by its author.
- Changes needed: relax `image` to `0.25.10`, remove the `[[bin]]` and `[[bench]]` targets and `clap`. With only that, both crates built on Rust 1.98.0 [tested].
- Workspace dependency versions that worked: `aes` 0.8.4, `cbc` 0.1.2, `sha2` 0.10.9, `nalgebra` 0.34, `rayon` 1.11, `chrono` 0.4, `crc32fast` 1.5, `rand` 0.10.

Round trip of 6 anti-aliased layers at 8520×4320 [tested]:

| Format | Result |
|---|---|
| `.goo` | Pixel exact. Also passed a separate Python check against the published V1.2 offsets, checksum, run lengths and end marker |
| `.ctb` v4 | Largest grey difference 1 |
| `.ctb` v5 encrypted | Largest grey difference 1 |

Traps:

- **CTB panics with a division by zero if no preview image is set** [tested]. Always call `set_preview` before `serialize`.
- CTB keeps 7 bits of grey, so tests must allow a difference of 1.
- The vendored code writes v4 and v5 only. Most plain-CTB profiles in UVtools are marked v3. mslicer reports v4 working on a Mars 2 Pro [25], but do not assume that for the other v3 machines. Either label them "v4 file, unconfirmed" or port the v2–v4 writer from Breadslicer's `ctb_legacy` (AGPL-3.0-or-later).
- `goo` runs must cover every pixel. The author warns that a printer may show old buffer contents otherwise.
- The vendored `ExposureConfig` has one lift stage. Our profile keeps two. Extend the writer for `.goo`, whose header has second-stage fields [23]; until then return an error if a profile sets a second stage, never drop it silently.
- `encode` takes run-length layers, which fits the streaming rule in section 5.

**`.sl1` / `.sl1s`: write our own**, about 150 lines with `zip` and `png`. Contents, from PrusaSlicer's writer [18]:

- `config.ini`: `key = value` lines: `action = print`, `jobDir`, `expTime`, `expTimeFirst`, `expUserProfile`, `fileCreationTimestamp`, `hollow`, `layerHeight`, `numFade`, `numFast`, `numSlow`, `printTime`, `printerModel`, `printerVariant`, `prusaSlicerVersion`, `usedMaterial`.
- `config.json` (same values plus an `exposure_profile` for tilt), `prusaslicer.ini`, `prusaslicer.json`.
- Layers `<jobDir>00000.png`, 5 digits, 8-bit grey, and `thumbnail/thumbnail400x400.png`, `thumbnail/thumbnail800x480.png`.
- The printer tilts the vat, so lift settings do not apply. Check orientation and mirroring against a file exported by PrusaSlicer.

**All writers:** write to a temporary file in the target directory, flush, sync, then rename. Refuse to overwrite unless asked. Check that resolution and layer count match the profile. Decode the finished file in tests. Mark each printer "untested on hardware" until someone prints on it.

## 7. Crates

Versions, licenses and minimum Rust versions are from crates.io on 2026-12-26 [37]. All of them compiled together on Rust 1.98.0 on Linux [tested].

| Job | Crate | License | Notes |
|---|---|---|---|
| STL | `stl_io` 0.11 | MIT | |
| OBJ | `tobj` 4.0 | MIT | |
| 3MF | `quick-xml` 0.42 + `zip` | MIT | We parse the few elements we need. `threemf` 0.8 drops `p:path`, so files from Bambu Studio and OrcaSlicer cannot be resolved with it |
| Math | `glam` 0.33 | MIT/Apache-2.0 | Use 0.33, the version `parry3d` uses; 0.34 adds a duplicate |
| BVH, ray and distance queries | `parry3d` 0.31 | Apache-2.0 | |
| 2D polygons | `i_overlay` 9 | MIT/Apache-2.0 | Offsets, unions, raft outlines |
| 3D booleans, plane split, hull | `manifold3d` 0.5 | Apache-2.0 | `split_by_plane`, `status`, `volume` [38]. C++ library: the build needs network, git, CMake and a C++ compiler |
| Iso-surface for hollowing | `fast-surface-nets` 0.2 | MIT/Apache-2.0 | Pulls its own `glam` 0.29; pass plain arrays across the boundary |
| GPU | `wgpu` **30** | MIT/Apache-2.0 | **Not 31.** `eframe` 0.38 uses 30, and sharing a device needs the same version |
| GUI | `eframe`/`egui` 0.38 | MIT/Apache-2.0 | |
| File dialogs | `rfd` 0.18 | MIT | |
| MCP | `rmcp` 3.17, features `server`, `transport-io` | Apache-2.0 | Official SDK [39] |
| Threads | `rayon` 1.12 | MIT/Apache-2.0 | |
| CLI, errors | `clap` 4.6, `thiserror` 2 | MIT/Apache-2.0 | |
| Profiles | `serde` 1, `toml` 1 | MIT/Apache-2.0 | |
| Images, archives | `image` 0.25.10+, `png` 0.18, `zip` 9 | MIT/Apache-2.0, MIT | |

**egui over iced:** `eframe` shares its `wgpu` device with our viewport, and mslicer proves the pairing for this exact job [24].

**Not used:** `transform-gizmo-egui` 0.11 pulls in egui 0.36 next to 0.38, so its types do not match ours [tested]. Write a small move/rotate/scale gizmo, or check for a newer release. `egui_dock` is unnecessary for a fixed layout.

### 7.1 Reusing GPL and AGPL code

- Allowed: PrusaSlicer (AGPL-3.0), UVtools (AGPL-3.0), mslicer (GPL-3.0-only), Breadslicer (AGPL-3.0; some crates Apache-2.0 or MIT, so check each `Cargo.toml`).
- Consequence: we must offer full source with every binary, and AGPL section 13 extends that to users who reach a modified version over a network. The project cannot later be closed or relicensed as MIT without removing that code.
- For every reused file keep the original header, add `SPDX-License-Identifier`, and add a line to `NOTICE` with project, commit, license and changes.
- Tango, CHITUBOX and Lychee are proprietary. Use only public behaviour and documents. Do not decompile them or copy assets, and do not use the "V-Support" or "Tango" names in the UI; call it **Lattice support**.

Reused so far: the mslicer format crates in `vendor/msla/` (GPL-3.0-only, see its `NOTICE`). Planned: peel constants from Breadslicer `libs/peel` (Apache-2.0). Export details and limits: `docs/EXPORT.md`.

## 8. Architecture

```
Cargo.toml                workspace
rust-toolchain.toml       1.98.0
crates/core/src/          package sslicer-core
  mesh/ scene.rs profile.rs slice/   core task
  export/                            export task
  supports/                          supports task
  tools/                             model tools task
crates/cli/               binary sslicer
crates/gui/               added by the integration task
crates/mcp/               added by the integration task
vendor/msla/              added by the export task (GPL-3.0-only)
profiles/{printers,resins,supports}/*.toml
```

Create a crate only when it has code. The three parallel tasks stay in their own directories and touch shared files only to register a module or CLI subcommand.

Shared types, owned by the core task:

```rust
pub struct Mesh { pub vertices: Vec<Vec3>, pub triangles: Vec<[u32; 3]> } // f32, mm
pub struct Printer { /* id, name, px: [u32;2], volume_mm: [f32;3], mirror: [bool;2],
                        rotate90: bool, formats: Vec<Format>, film: Film */ }
pub struct Resin   { /* layer_height, exposure, bottom_exposure, bottom_layers,
                        transition_layers, normal: Motion, bottom: Motion, pwm,
                        origin (flattened): source, source_date, printer,
                        printer_class, note; all optional */ }
pub struct Motion  { /* lift: [Stage;2], retract: [Stage;2], rest_before_lift,
                        rest_after_lift, rest_after_retract */ }
pub struct Run     { pub len: u32, pub value: u8 }
pub struct Layer   { pub index: u32, pub z_top_mm: f32, pub runs: Vec<Run> } // row-major, full image

/// Calls `sink` in layer order. Returning Err or a set cancel flag stops the job.
pub fn slice(scene: &Scene, printer: &Printer, resin: &Resin, opts: &SliceOptions,
             ctx: &JobCtx, sink: &mut dyn FnMut(Layer) -> Result<()>) -> Result<SliceStats>;
```

- `JobCtx` has a progress callback and an `AtomicBool` for cancel. Every operation that can exceed 100 ms takes one.
- Core code has no GUI, printing to stdout, or global state. The CLI, GUI and MCP server call the same functions.
- Errors use one `thiserror` enum. Library code does not panic on bad input files.
- Import limits: 2 GB per file, 50 million triangles, 4 GB uncompressed for 3MF.

**Resin profiles:** three generic presets in code plus every `profiles/resins/*.toml` (built in by `crates/core/build.rs`; users add their own in the config folder, keyed by `name`). Built-in files carry `source`, `source_date` and exactly one of `printer` (a printer id) or `printer_class` (`mono-lcd-4k`, `-6k`, `-12k`; approximate, taken from one other machine, never averaged). Pickers list exact matches, then class matches, then profiles with neither field. `Resin::validate` rejects impossible values; `Resin::exposure_warning` only warns about unusual exposure. Only published values are stored. Fields a source omits use sslicer defaults and the file's header says which (lift motion, transition and, for Elegoo, bottom layer counts). Ranges use the lower bound, tolerances the nominal value. **No profile is tested on hardware.**

**MCP:** stdio by default. Tools: `import_model`, `inspect_scene`, `transform`, `orient`, `arrange`, `hollow`, `add_drain_hole`, `split_plan`, `split_apply`, `generate_supports`, `edit_supports`, `slice`, `check_islands`, `list_profiles`, `export`, `save_project`, `open_project`. File access only inside directories given by `--allow-dir`, or, without it, one private default projects folder in the user data directory (created on first use, mode 0700 on Unix; `--allow-dir` replaces it). Paths are checked after resolving symlinks and `..`; the folders in use are logged at startup (Leon, Telegram, 2026-12-26). No overwrite without `overwrite: true`. Logs go to stderr, since stdout carries the protocol.

**GUI flow:** Import, Prepare, Support, Slice, Export, as five steps in one window. Basic view shows the printer, resin and light/medium/heavy; the rest sits under Advanced. Show plain-language warnings for out of bounds, islands, suction cups and at-risk layers, with a button that jumps to the problem.

## 9. Not verified

- No print was made. Presets, load constants and profiles need physical tests.
- The crate set was compiled, not exercised, apart from the format round trip and the `wgpu` adapter query.
- CTB files were checked only by reading them back with the same code. Open samples in UVtools during the export task.
- Tango's lattice algorithm, cross-type meanings and tip fan-out are inferred. Its full defaults were not available; blurry video values are listed only as "shown".
- The Cao and Vanek papers were read as abstracts only, and Chopper and the 2020 paper from titles and search extracts.
- The crate set was built on Linux only. Windows and macOS builds, `manifold3d` above all, need CI.

## Sources

[1] https://voxeldance.com/mobile/tangognlb.html — VoxelDance Tango function list
[2] https://voxeldance.com/newsinfo/3039561.html — Tango auto support Part 1: scripts
[3] https://www.youtube.com/watch?v=nENaZXbsDz4 — Tango auto support Part 2: tuning smart support (transcript)
[4] https://www.youtube.com/watch?v=w7SN-Gnyi_I — Tango auto support Part 3: connection settings (transcript)
[5] https://www.youtube.com/watch?v=sI63BBzAs7I — Tango auto support Part 4: base settings (transcript)
[6] https://www.youtube.com/watch?v=7MY8Oppkhuw — Tango auto support Part 5: structure settings (transcript, frames)
[7] https://www.youtube.com/watch?v=ZugAAsE3Rhs — Tango manual support editing (transcript)
[8] https://nanjixiong.com/thread-148626-1-1.html — Tango launch article, V-Support (Chinese)
[9] https://ameralabs.com/blog/finding-the-optimal-smart-support-settings-in-tango-slicer-for-tgm-7-resin — AmeraLabs: Tango smart support print tests
[10] https://docs.chitubox.com/en-US/chitubox-basic/latest/ui-and-features/configure-support-parameters — CHITUBOX Basic: support parameters
[11] https://docs.chitubox.com/en-US/chitubox-basic/latest/ui-and-features/operations — CHITUBOX Basic: operations
[12] https://docs.chitubox.com/en-US/chitubox-pro/v1.4.1/application-overview/prepare — CHITUBOX Pro: prepare
[13] https://lychee.co/lychee-slicer-features — Lychee Slicer features
[14] https://lychee.co/whats-new/lychee-slicer-7-5-0 — Lychee 7.5 auto support
[15] https://sites.google.com/mango3d.io/lycheesliceredu/hollowing — Lychee hollowing and suction cups
[16] https://doc.mango3d.link/doc/resin-documentation/resin-support/island — Lychee island detector
[17] https://help.prusa3d.com/article/tree-supports_1515 — PrusaSlicer SLA tree supports
[18] https://github.com/prusa3d/PrusaSlicer — PrusaSlicer source (AGPL-3.0)
[19] https://github.com/sn4k3/UVtools — UVtools source (AGPL-3.0)
[20] https://github.com/sn4k3/UVtools/issues/249 — UVtools #249: encrypted CTB
[21] https://github.com/sn4k3/UVtools/issues/1114 — UVtools #1114: GOO V5.1 on Jupiter 2
[22] https://github.com/elegooofficial/GOO — Elegoo GOO Format Spec V1.2
[23] https://fileformats.org/3d/printing/goo — GOO layout, byte offsets
[24] https://github.com/connorslade/mslicer — mslicer (GPL-3.0-only)
[25] https://mslicer.com/docs/printer-compatibility — mslicer printer compatibility
[26] https://github.com/breadslicer-app/breadslicer — Breadslicer (AGPL-3.0)
[27] https://github.com/breadslicer-app/breadslicer/issues/751 — Breadslicer #751: Mars 5 Ultra prefers .goo
[28] https://yayuepan.lab.uic.edu/wp-content/uploads/sites/779/2021/01/8edafea83b2e3d9d65896da53bcf9ab108dc.pdf — Pan et al.: separation force in constrained surface SL
[29] https://ameralabs.com/?p=45569 — AmeraLabs: peel stress of FEP, nFEP, ACF
[30] https://doi.org/10.1080/17452759.2025.2466189 — Cao et al. 2025: Auto-support, traction force constrained
[31] https://doi.org/10.1111/cgf.12437 — Vanek et al. 2014: Clever Support
[32] https://rapidmade.com/support-generation-for-sla-dlp-lcd-3d-printing — RapidMade: SLA support generation reference
[33] https://www.sciencedirect.com/science/article/pii/S0010448520301019 — Free-Floating Support Structure Generation (2020)
[34] https://arxiv.org/abs/2302.05510 — arXiv 2302.05510: skeleton supports for curved layers
[35] https://arxiv.org/abs/1708.06577 — arXiv 1708.06577: Support-Free Hollowing
[36] https://doi.org/10.1145/2366145.2366148 — Luo et al. 2012: Chopper
[37] https://crates.io — crates.io registry (queried 2026-12-26)
[38] https://github.com/zmerlynn/manifold-csg — manifold3d Rust bindings
[39] https://github.com/modelcontextprotocol/rust-sdk — rmcp, official MCP Rust SDK
[40] https://voxeldance.com/mobile/tango.html — VoxelDance Tango product page
