# Model preparation and smart splitting

Code: `crates/core/src/prep/`. Every function takes `&Mesh` (or `&mut Scene`), errors leave the input unchanged.

## Defaults
Asked on Telegram 2026-12-26, no reply in 5 minutes, so these were used:
- Pegs off by default; 4 mm diameter, 4 mm long, 0.15 mm clearance per side.
- Hollow: 2.0 mm wall, voxel `min(wall/4, 0.5)` mm, 3.0 mm drain holes, 2 per cavity, cavities under 1 mm³ dropped.
- Split: 2 mm margin, 2 mm minimum section, max 64 parts. Parts keep model orientation; a 90° turn about Z is allowed for the fit test.

## API (GUI / MCP)
| Call | Returns |
|---|---|
| `SceneObject::move_by`, `transform_about_center(Transform)`, `drop_to_plate` | in place |
| `prep::history::History<Scene>`: `record`, `undo`, `redo` | snapshot undo |
| `prep::repair::repair(&Mesh, &RepairOptions)` | `(Mesh, RepairReport)` |
| `prep::orient::auto_orient(&Mesh)` | up to 5 `Orientation { rotation, score, .. }`, best first |
| `prep::arrange::arrange(&mut Scene, [x, y], gap)` | all placed, or error and no change |
| `prep::hollow::hollow(&Mesh, &HollowOptions, &JobCtx)` | `Hollowed { mesh, cavities, holes }` |
| `prep::hollow::drill(&Mesh, &[DrainHole])` | manual holes |
| `Project::add_drain_holes(id, &HollowOptions)` | automatic holes for cavities still closed; the app hollows with `drain_holes: 0` and offers this as its own button |
| `prep::split::plane_cut(&Mesh, Plane)` | capped pieces, negative side first |
| `prep::split::plan_split(&Mesh, &SplitOptions)` | `SplitPlan { cuts, parts (preview), connectors, pegs, score }` |
| `prep::split::apply_split(&Mesh, &SplitPlan)` | final parts with connectors |
| `prep::{edge_defects, volume, bodies}`, `export_stl` | helpers |

`SplitOptions::new(printer.volume_mm)`. `Cut`, `Plane`, `Connector`, `PegOptions` are serde types; `SplitPlan` itself is not (it holds meshes), so an MCP server keeps the plan and mesh in its session. Apply a plan only to the mesh it was made from.

Errors: `Error::NotManifold`, `Error::Unsplittable`, `Error::Prep`.

CLI: `sslicer hollow model.stl -o out.stl [--wall --voxel --drain-diameter --drain-holes --repair]`, `sslicer split model.stl -o dir [--printer --margin --pegs --peg-diameter --clearance --plan-only --repair]`.

## Accuracy and limits
- Volume without connectors: within 1e-4 relative (f32 round trip).
- Wall thickness: tested within 0.25 mm at the 0.5 mm voxel.
- Self-intersections are not detected (the check is topological).
- Hole filling is a centroid fan (small, flat holes).
- Arrange packs bounding boxes, not hulls; supports are not considered yet.
- Split score: `10*parts + Σ(area/ref + 2*thin + seam/ref)`; seam is outline length, with no view-direction weighting.
- Splitting a 200k-triangle model takes about 33 s (release, 12 threads), and 89 s for a 220 mm ball that
  needs 24 pieces.
