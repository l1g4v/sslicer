# Supports: API and status

Implements SPEC sections 3-4 in `sslicer_core::support`.

## Defaults used
No answer was given to the Telegram questions, so the spec defaults apply: Medium preset,
`auto` mode, landing on the part on (off in the spec), pessimistic load model (sigma_film 25 kPa FEP / 20 kPa ACF,
tau_tip 4 MPa, SF 1.0).

## API (GUI / MCP)
World space, mm, plate at Z=0. Pass the part already lifted (`lift(&mesh, params.z_lift_mm)`).

| Call | Effect |
|---|---|
| `SupportParams::preset(Light\|Medium\|Heavy).with_film(film)` | editable parameters, `validate()` |
| `SupportSet::generate(&part, params)` | automatic anchors |
| `set.add(pos) -> id`, `move_anchor(id,pos)`, `delete(id)`, `set_tip(id,Some(d))`, `set_locked(id,bool)`, `get_mut(id)` | single-support edits |
| `set.select(Region)`, `regenerate(&part, Region)`, `reset_region(Region)` | region edits; manual and locked anchors stay, deletions are remembered |
| `set.zones.push(Region)` | no-support zone (applies on next regenerate) |
| `set.build(&part) -> Supports { mesh, struts, lattice, unrouted }` | geometry (closed shells, union by non-zero winding) |
| `validate(&part, &set, &supports) -> Report` | islands, minima, overhangs without room, collisions, weak layers, unrouted, union volume |
| `Surface::new(&part)`, then `regenerate_on`, `build_on`, `validate_on` | the same three steps, preparing the part only once |

`SupportSet` is serde (TOML/JSON); persist it, not the mesh.

CLI: `sslicer support model.stl -o out.stl [--preset light|medium|heavy] [--params script.toml]
[--mode auto|lattice|tree|bar|grid] [--lift mm] [--allow-landing|--no-landing] [--save set.toml] [--load set.toml]
[--supports-only] [--printer id]`

## Comparison with the 2 mm uniform-grid baseline (Medium, lift 5 mm)
`cargo test -p sslicer-core --test supports acceptance -- --nocapture`

| Model | Anchors grid / auto | Volume mm3 grid / auto | Islands grid / auto | Missed minima grid / auto |
|---|---|---|---|---|
| flat 40x40 | 400 / 478 | 2736 / 2949 | 0 / 0 | 0 / 0 |
| arch 30 mm | 76 / 92 | 1253 / 1937 (lattice; tree 1105) | 0 / 0 | 2 / 0 |
| sphere 20 mm | 37 / 40 | 375 / 313 | 0 / 0 | 0 / 0 |
| floating islands | 22 / 34 | 319 / 358 | 1 / 0 | 3 / 0 |
| organic | 22 / 26 | 401 / 202 | 3 / 0 | 4 / 0 |

Auto also has no collisions, weak layers or unrouted anchors on all five.
Nothing has been printed.

## Speed
`Project::generate_supports`, Medium, release build, i7-10750H (12 threads). Fixed cost is mostly
sorting triangles; the rest grows with the outline length of all layers, not with their area.

| Part | Triangles | Contacts | Time |
|---|---|---|---|
| cube 20 mm | 12 | 123 | 0.04 s |
| chess rook 30x30x50 mm | 206k | 357 | 0.6 s |
| flat machine part 127x100x9 mm | 371k | 2910 | 2.6 s |
| detailed part 85x123x120 mm | 1.5M | 6396 | 6.1 s |
| part with 240 mm slivers, upright | 386k | 3762 | 3.0 s |
| the same, slanted (slowest pose found) | 386k | 3341 | 11.6 s |

Queries go through a tree of boxes (`geom::Bvh`). It splits where the halves have the least surface,
and gives a long triangle several boxes. With one box each and splits by count, the slanted slivers
took 2 to 7 minutes.

## Targets from SPEC 4.5
- NOT met: contacts at most 80 % of baseline. Measured 108 % (sphere) and 118 % (organic). The
  sphere needs 28 tips by the load model alone, 76 % of baseline. On organic the baseline leaves
  3 islands and 4 low points unsupported.
- Met: organic volume at most 70 % of baseline, measured 50 %.

## How contacts are kept few
- The tight 1 mm spacing applies only within `reinforce_height_mm` of the tip a part starts on,
  not to the whole lowest zone. Elsewhere the load pass adds contacts where peel force asks.
- The line where a curved surface passes the critical angle is not a border; only edges sharper
  than 30 degrees get border spacing.
- This is less support than a height-based zone gives. It passes the load model with the
  pessimistic constants, but needs a test print.

## Deviations and limits
- Per-island lowest points are not reinforced.
- Lattice needs one cell below the contacts. `SupportParams::fit_lift()` raises the lift for `lattice`
  mode (13 mm for Medium); `Project::generate_supports` and the CLI call it.
- `auto` builds a lattice when at least 12 contacts are one cell above the raft; lower ones get trees.
- A node takes 6 tips, or up to 16 where contacts are dense, before a tip falls back to a tree.
  Tips prefer a node at least `branch_min_mm` away (Tango `shortSupLength`) and take a nearer one
  only when no farther one fits.
- `lattice_rotate_deg` turns the grid about Z (Tango `rotateAngle`). `lattice_taper` thickens members
  linearly towards the raft, to `(1 + taper)` times the strut radius at the foot (Tango cluster
  `bottomWidth`/`topWidth`); which members exist is decided at the nominal radius.
- Lattice geometry is inferred; compare with Tango by eye.
- Contacts that cannot be routed, or lie over 2 mm off the part, get no geometry at all, and are
  reported as unrouted. Where some have no short way to the plate, the search for a longer one adds
  up to 1 s.
- Under a low overhang the head is shortened or tilted, but only where neither a contact nor a wall or
  bend within half the contact distance holds the surface. `Report::no_room` lists overhangs where no
  head fits at all: flat gaps under about 1 mm with Light, 1.4 mm with Medium, 1.7 mm with Heavy.
- Just above that height a contact fits but cannot stand on the part below, so it is reported as
  unrouted. Flat gaps from about 1.1 mm (Light), 1.7 mm (Medium) and 2 mm (Heavy) work with landing on.
  Measured under a 40 mm ceiling.
- A lattice node counts as held only by a path that goes down all the way to the raft, or to the
  foot of a column the part cuts off from the raft that can drop straight down onto the raft without
  touching the part. Tips on other nodes move to trees.
- Landing on the part comes last, for contacts with no way to the plate, e.g. inside a hollow: first a
  lattice whose columns may stand on the highest surface below (Tango `locateOnNeightbor`), then
  single shafts. Landings inside a hollow stay there; no tool reaches them.
- `find_cups` warns about suction cups; they do not add to the load model.
- Not done: prune pass, Euler buckling check, base perforation and
  non-hull base shapes, slot-angle variants, painted regions (box only).
- Load pass treats anything touching the plate as held.
