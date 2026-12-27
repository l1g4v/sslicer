# UI improvement spec

Date: 2026-12-27. Audited: `wt/integration` at 328bb26, release build, 1280x800 and 900x560 in a virtual display, with a table-shaped part (four pegs hanging in mid-air) and a 15 mm cube.

**Build on `wt/integration` (or `wt/ui-spec`, which adds only this file).** `main` and `wt/multi-bed` lack the features referred to below. Line numbers are for 328bb26.

Six items, in priority order. One commit each. No new dependencies: egui 0.38 has everything needed. Interaction patterns only: no icons, artwork, names or code from the reference apps. Use text labels, as the app does now.

## Current UI

One window: step tabs and Undo/Redo/Save/Help on top, a fixed 330 px left panel, the 3D view, and a status bar (progress, Cancel, notices).

| Area | Now |
|---|---|
| Every step | Printer and resin pickers, Beds panel, then the step's controls, then "Check these" (warnings), all in one scroll area |
| Import | File dialog, typed path, drop on window; hint text in the empty 3D view |
| Prepare | Part list, duplicate/remove/arrange, Move/Rotate/Scale with handles, auto-orient, repair, hollow and holes, split |
| Support | Light/Medium/Heavy, Auto/Lattice/Tree/Bars, flat "Advanced" list, generate, contact editing as a draft with Apply/Discard |
| Slice | Device, advanced resin form, result, 2D layer panel with a horizontal slider and previous/next island |
| Export | Path, save print file, STL, all beds |
| 3D view | "Inspect inside" cut above it; no other buttons; no preset views |

Already as good as the reference apps, so not changed: numbered steps, undo/redo, F1 key list, plain-language warnings, coloured contacts, profile editor, inspect mode.

## 1. Keep the main action and the problem count on screen

**Problem.** Everything shares one scroll area, and egui's scrollbar shows only on hover.
- After generating supports at 1280x800, the panel ends at "Remove supports". "Next: Slice" and the warning "1 contact could not reach the plate" are below the edge, with no sign that they exist.
- Opening Support > Advanced pushes "Generate supports" off screen.
- On Export, the same warning is out of view while "Save print file" is visible.
- "Move the selected part to:" shows with nothing after it when there is one bed.

**Change.** Split `side_panel` into the scroll area and a fixed footer below it. The footer holds:
1. One line, only when there are problems: "2 problems" in `WARN` with a "Show" button that scrolls to "Check these".
2. The step's main button. Support: "Generate supports" / "Generate again", or "Apply edits" and "Discard edits" while a draft exists. Slice: "Slice this plate". Export: "Save print file".
3. "Next: ...", highlighted by the existing `ready` rule. Once Slice has a result, "Next: Export" is the highlighted button and "Slice again" the plain one.

Move these buttons, do not duplicate them. Keep all labels, because the tests find buttons by label. Put "Check these" directly above the step controls when it is not empty. Hide the "Move the selected part to:" row when there is one bed. Disable Undo and Redo when there is nothing to undo or redo.

**Inspired by.** PrusaSlicer (slice button always in the side panel), OrcaSlicer (warnings stay on screen over the 3D view).

**Files.** `gui/src/panels.rs`: `side_panel`, `next`, `support_step`, `slice_step`, `export_step`, `warnings` (split building the list from drawing it), `beds_panel`, `top_bar`. `core/src/prep/history.rs`: `can_undo`, `can_redo`; use the draft's history while a draft exists.

**Accept when**
- At 1280x800 and 900x560, the main button and "Next" of every step lie inside the window with Advanced open, without scrolling.
- With one unreachable contact, "1 problem" is visible in Support, Slice and Export without scrolling, and its button brings the warning into view.
- No button label appears twice in a step.
- With one bed, "Move the selected part to:" is absent; with two it works as before.
- Undo and Redo are disabled on a new project; Undo enables after an edit.

## 2. Warn when parts overlap, and step through every problem

**Problem.** Import two parts, generate supports for one, slice: its raft (64 mm wide, was 40) grew into the cube beside it. The two are one solid shape on layer 1 and would print fused. Nothing warns; the layer panel says "No unsupported areas found". Separately, "Show" in Support jumps only to the *first* item of each kind, so with 5 bad contacts the other 4 must be found by eye.

**Change.**
- New warning on every step after Import: "table and block may overlap. Use Arrange all in Prepare." with "Show". Compare `Info.bounds` (it includes supports) of each pair on the active bed; report when the boxes intersect by more than 0.01 mm on all three axes. It says "may" because boxes overestimate. Mark this with a `ponytail:` comment: outline test if false alarms annoy.
- For kinds with several positions (islands, low points, unreachable contacts, collisions), replace "Show" by "Previous" and "Next" with "2 of 5". They cycle, move the camera and, when the contact still exists, select it.

**Inspired by.** DragonFruit (searchable island list that selects), Lychee (island list with step-through), OrcaSlicer (conflict warnings).

**Files.** `gui/src/panels.rs`: `warnings`; `gui/src/app.rs`: one field for the current position per kind, reset in `changed`.

**Accept when**
- Test: two cubes 5 mm apart give no overlap warning; moved to intersect, exactly one, naming both; on different beds, none.
- The audit case above shows the warning right after supports are generated. "Arrange all" clears it and both parts keep their supports.
- With 3 unreachable contacts, Next visits 3 different positions, then returns to the first.

Do not change support generation; t_48a67759 owns `core/src/support/`.

## 3. Buttons in the 3D view: tools, preset views, lay flat

**Problem.** Tool buttons are only in the scrolling panel. There are no preset views, though checking supports means looking from below, now a long right-drag. A part can be laid on a chosen face only by typing angles.

**Change.**
- Extend the strip above the 3D view (`inspect_bar`), which must then show whenever the bed has a part. Left: Move, Rotate, Scale, "Lay flat" (Prepare only). Then "Inspect inside". Right: a "View" menu.
- The menu has Default, Top, Bottom, Front, Back, Left, Right, keys 0 to 6 in that order. Views change angles only and keep target and distance; Default does what Home does. Plain digits are free: steps use Ctrl+digit.
- "Lay flat" (L): click a face; the part turns so that face points down. `App::pick` already returns the triangle. Rotate by `Quat::from_rotation_arc(normal, -Vec3::Z)` through `Project::rotate`. One undo step, then back to Move. F stays "focus".
- Remove the tool row from the panel; its number fields stay. If the strip gets too narrow, wrap it.

**Inspired by.** DragonFruit (tool row above the view, on-face placement), PrusaSlicer and Lychee (number keys for views, place on face), OrcaSlicer (preset views).

**Files.** `gui/src/inspect.rs`: `inspect_bar`, `section_panel` unchanged; `gui/src/camera.rs`: `look(yaw, pitch)`; `gui/src/app.rs`: `Tool::LayFlat`, `shortcuts`, Esc; `gui/src/viewport.rs`: `click`, `pick_handle`, hint; `gui/src/panels.rs`: `prepare_step`, `help`.

**Accept when**
- Test: for each view, the direction from target to eye matches the name (Front = -Y, Right = +X, Bottom = -Z, within 5 degrees for Top and Bottom, which the pitch limit stops short of vertical).
- Test: turn a cube 30 degrees about X, lay it flat on a former side: height is the edge length and lowest Z is 0, both within 0.01 mm. One undo restores it.
- Digits typed in a number field do not change the view.
- Laying flat a part with supports shows the existing "removes this part's supports" note first.
- F1 lists the new keys; every button has a tooltip with its key and is reachable with Tab.

## 4. Group the advanced support settings and mark changes

**Problem.** Support > Advanced is 31 rows in one flat list with no headings. Related values are apart ("Raft height" and "Raft margin" are twelve rows from each other). Nothing shows which values differ from the preset; the only way back is resetting all of them.

**Change.** Same fields, ranges and help texts, in collapsible groups. Only the first starts open.

| Group | Fields |
|---|---|
| Placement | Overhang angle, Contact spacing, Edge spacing, Lowest spacing, Lowest zone, Lift |
| Contact tip | Contact width, depth, ball, Tip length, Tip base width, Head tilt |
| Bars | Bar width, sides, bracing, Merge distance, Clearance, supports may stand on the part |
| Lattice (Auto and Lattice only) | Cell, angle, reach, widening, Widening rings |
| Foot and raft | Foot radius, height, Raft height, margin, edge angle |
| Strength and detection | Film peel stress, Tip strength, Safety factor, Detection cell |

A value that differs from `SupportParams::preset(preset).with_film(film)` gets an accent-coloured label and a small "Reset" button for that value. A group heading shows its count, for example "Contact tip (2 changed)". Keep "Reset to defaults" for all.

**Inspired by.** Lychee (tip, middle and base tabs), Voxeldance Tango (tip, middle, base and plate settings), DragonFruit (contact, trunk, roots), PrusaSlicer (common settings first, the rest a step further).

**Files.** `gui/src/panels.rs`: `support_params`, `help_number` (optional default value).

**Accept when**
- All 31 fields and the checkbox are present once in Auto mode. Lattice group is absent in Tree and Bars.
- Changing Contact width marks only it and shows "(1 changed)"; its Reset restores the preset value and removes the mark.
- Switching the preset leaves no marks. A project saved with changed values shows them marked after opening.
- Supports generated with untouched settings are identical to before (existing tests pass).

## 5. Vertical layer slider with problem marks

**Problem.** The layer slider is horizontal: 242 px for 740 layers, so about 3 layers per pixel, and it runs across the direction it stands for. Islands are reachable only one at a time. At 900x560 the layer panel leaves 48 px for the 3D view.

**Change.** Put a full-height vertical slider at the right edge of the layer panel, layer 1 at the bottom (`Slider::vertical`). Beside it, draw a short `BAD` tick at each layer with an island and a `WARN` tick at each suction cup; a click on a tick goes there through `show_layer_at`. Keep the number field, -/+, Previous/Next and height in the row above. Shift+Up/Down moves 5 layers. Use the same slider for Inspect inside, in the section panel, without ticks. Limit the layer panel's width so the 3D view keeps at least 240 px.

**Inspired by.** DragonFruit, PrusaSlicer and OrcaSlicer (vertical layer slider; the Shift step is Orca's and Lychee's). The ticks are our addition.

**Files.** `gui/src/panels.rs`: `layer_panel`, `main_area`, `help`; `gui/src/inspect.rs`: `inspect_bar`, `section_panel`; `gui/src/app.rs`: `shortcuts`.

**Accept when**
- At 1280x800 the slider is at least 500 px tall. Dragging up raises the layer.
- Slicing the audit part without supports shows ticks for its 4 islands; clicking one selects that layer and circles the island.
- Up, Down, Page Up, Page Down work as before; Shift+Up moves 5 and stops at the last layer.
- At 900x560 the 3D view is at least 240 px wide in Slice and Export.

## 6. Faster contact editing

**Problem.** Removing a contact takes a click plus Delete. There is no select-all. Applying or discarding edits needs the mouse. The on-screen hint is one long line that is cut off at 900 px.

**Change**, in Support only:
- Right-click a contact: remove it. Right-*drag* still turns the view (`secondary_clicked` is not raised by a drag).
- Ctrl+A: select all contacts of the part.
- Enter: apply edits. Esc: clear the selection first; with nothing selected, notices close as now. Esc never discards edits.
- Shorten and wrap the hint: "Click part: add. Right-click dot: remove. Drag dot: move. Shift+drag: select."

**Inspired by.** PrusaSlicer's support point editing (right-click removes, Ctrl+A selects all).

**Files.** `gui/src/viewport.rs`: `view3d`, `overlay`; `gui/src/app.rs`: `shortcuts`; `gui/src/panels.rs`: `help`.

**Accept when**
- Right-click on a contact lowers the count by one and starts a draft; Ctrl+Z restores it. Right-click elsewhere does nothing.
- Right-dragging from a contact turns the view and removes nothing.
- Ctrl+A then Delete empties the draft; in a text field Ctrl+A still selects text.
- Enter applies a draft and does nothing while a field or button has focus.
- The hint is fully visible at 900x560.

## Left out

| Idea | Seen in | Why not now |
|---|---|---|
| Global Simple/Advanced/Expert switch | PrusaSlicer | Each section already hides its advanced part; item 4 solves the real problem |
| Floating or dockable panels, resizable sidebar | DragonFruit, Lychee | Large layout change; the guided steps are a decision in SPEC.md section 8 |
| Multi-select, copy/paste, hide part, right-click menus | All | `selected` is a single part throughout the app; needs its own task |
| Support types by modifier key, bracing by hand, joint editing | DragonFruit, Lychee | Supports are rebuilt from contacts; needs a new support data model |
| Painted support areas | PrusaSlicer, OrcaSlicer | New picking and storage; "No supports here" covers the common case |
| Saved support presets of the user's own | Tango, Lychee, DragonFruit | Useful, but needs file handling and a manager. Best next candidate |
| Custom shortcuts, 3D mouse, themes, translations | OrcaSlicer, Tango, Lychee | Low value at this stage; English only is decided |
| Orientation cube | Lychee, DragonFruit | The View menu and keys give the same result with far less drawing code |
| Range slider (hide layers below) | DragonFruit, PrusaSlicer | Needs a second clipping plane in the renderer |
| Network sending, monitoring, model library, G-code views | OrcaSlicer, Lychee, Tango | Outside this project's scope |

## Sources and limits

- DragonFruit: [interface tour](https://github.com/Open-Resin-Alliance/DragonFruit/blob/HEAD/docs/getting-started/interface-tour.md), [island workflow](https://github.com/Open-Resin-Alliance/DragonFruit/blob/HEAD/docs/workflows/island-analysis-workflow.md), [layer preview](https://github.com/Open-Resin-Alliance/DragonFruit/blob/HEAD/docs/workflows/printing-preview-and-send.md), [on-face](https://github.com/Open-Resin-Alliance/DragonFruit/blob/HEAD/docs/workflows/place-on-face-and-mirror.md), screenshots on [dragonfruit-slicer.com](https://dragonfruit-slicer.com/)
- PrusaSlicer: [UI overview](https://help.prusa3d.com/article/ui-overview_1766), [modes](https://help.prusa3d.com/article/simple-advanced-expert-modes_1765), [SLA support editing](https://help.prusa3d.com/article/tree-supports_1515), [shortcuts](https://help.prusa3d.com/article/keyboard-shortcuts_1764)
- OrcaSlicer: [shortcuts](https://www.orcaslicer.com/wiki/general_settings/keyboard_shortcuts), [notifications (DeepWiki)](https://deepwiki.com/SoftFever/OrcaSlicer/3-gui-system)
- Lychee: [shortcuts](https://lychee.co/whats-new/lychee-slicer-50-useful-shortcuts), [features and screenshot](https://lychee.co/lychee-slicer-features). Its manual site did not answer, so the island list is known only from search extracts
- Tango: [function list](https://voxeldance.com/mobile/tangognlb.html), text only; no screenshot was examined

The reference apps were studied from documents and screenshots, not run. Not tried in sslicer: file dialogs, dropping files, Windows, macOS, Wayland.
