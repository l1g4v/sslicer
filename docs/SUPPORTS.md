# Supports: API and status

Implements SPEC sections 3-4 in `sslicer_core::support`.

## Defaults used
No answer was given to the Telegram questions, so the spec defaults apply: Medium preset,
`auto` mode, landing on the part off, pessimistic load model (sigma_film 25 kPa FEP / 20 kPa ACF,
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
| `validate(&part, &set, &supports) -> Report` | islands, minima, collisions, weak layers, unrouted, union volume |

`SupportSet` is serde (TOML/JSON); persist it, not the mesh.

CLI: `sslicer support model.stl -o out.stl [--preset light|medium|heavy] [--params script.toml]
[--mode auto|lattice|tree|bar|grid] [--lift mm] [--allow-landing] [--save set.toml] [--load set.toml]
[--supports-only] [--printer id]`

## Comparison with the 2 mm uniform-grid baseline (Medium, lift 5 mm)
`cargo test -p sslicer-core --test supports acceptance -- --nocapture`

| Model | Anchors grid / auto | Volume mm3 grid / auto | Islands grid / auto | Missed minima grid / auto |
|---|---|---|---|---|
| flat 40x40 | 400 / 478 | 2738 / 2950 | 0 / 0 | 0 / 0 |
| arch 30 mm | 76 / 92 | 1263 / 1105 | 0 / 0 | 2 / 0 |
| sphere 20 mm | 37 / 159 | 375 / 697 | 0 / 0 | 0 / 0 |
| floating islands | 22 / 35 | 320 / 361 | 1 / 0 | 3 / 0 |
| organic | 22 / 43 | 401 / 381 | 3 / 0 | 4 / 0 |

Auto also has no collisions, weak layers or unrouted anchors on all five.
206k triangles: 5.2 s end to end (release, 12 threads). Nothing has been printed.

## Targets from SPEC 4.5 NOT met
- Contacts at most 80 % of baseline (sphere, organic): measured 430 % and 195 %.
  The spec's own 1 mm reinforced spacing in the lowest 2.5 mm drives this.
- Organic volume at most 70 % of baseline: measured 95 %.

## Deviations and limits
- Flat faces (under 10 degrees) get no lowest-point reinforcement; per-island lowest point is not reinforced.
- Lattice needs anchors about one diamond (10 mm) above the raft: use `--lift 15` or more.
  `auto` picks it for the whole part, not per region. Lattice geometry is inferred; compare with Tango by eye.
- Not done: suction-cup detection, prune pass, Euler buckling check, base perforation and
  non-hull base shapes, slot-angle variants, lattice grid rotation, painted regions (box only).
- Load pass treats anything touching the plate as held.
