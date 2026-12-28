# Papers worth using

Searched 2026-12-27. Ordered by expected benefit for this program. "Abstract" means the full text was behind a paywall or blocked, so check it before relying on details. None of the results were measured on our printers, films or resins.

## 1. Route supports out of concavities

- **Done 2026-12-27**, with a sweep of the free space instead of the method in the paper. Measured with default settings, before and after:

| Part | Contacts | Without support | Unsupported islands | Same, landing on the part allowed |
|---|---|---|---|---|
| `obj_1_77da…` (1.5M triangles) | 6394 | 759, now 265 | 180, now 50 | 361 and 94, now 62 and 8 |
| `obj_1_Assembly` | 3338 | 190, now 97 | 3, now 1 | 50 and 1, now 14 and 0 |

- Landing on the part made 120 and 6 collisions, now none.
- **Paper:** ET-Sup sorts contacts into clear, obstructed and enclosed, and links obstructed ones to clear ones so that they still reach the plate. It has no solution for enclosed ones, and its long thin trunks can be unstable.[2]
- **Left:** contacts straight above the part with no way out at 45° can only stand on the part. In gaps under about 1.4 mm (Medium) nothing fits; those are now listed as a warning.

## 2. Correct the size of the print

- **Now:** no correction at all.
- **Paper:** on an Anycubic M3 Premium with one resin, a scale factor and then a contour offset brought the mean error of inner dimensions from -0.159 to -0.074 to -0.017 mm.[1] Outer dimensions hardly gained, from -0.060 to -0.053 mm.[1] The abstract calls the inner result a 72% reduction, which does not match these figures; they are from its Table 5.
- **Change:** a scale and an XY offset in the resin profile, applied while slicing. The offset widens or narrows the pixel runs. Needs a test piece to measure.

## 3. Correct the depth of the print

- **Now:** light that passes through a layer thickens every downward face.
- **Paper:** remove a zone under downward faces so that the lowest surface gets exactly the critical exposure.[3] The authors simulated this and had not yet printed it.[3]
- **Watch out:** it needs the penetration depth of the resin. 24 laboratories measuring one batch differed by up to 7 times in that value, and by up to 70 times in critical exposure.[4] So measure it on the printer itself and never take it from a data sheet.
- **Change:** leave out the first layers above a downward face, except at support tips, on the plate and in thin features.

## 4. Lift speed for each layer

- **Now:** one speed for all normal layers, although `.goo` and `.ctb` store it per layer and our writers already fill in those fields.
- **Papers:** force rises linearly with speed[5] and with area.[16] At the same area it also depends on the shape: 6.16 N for a circle and 4.9 N for a star.[5] Both were measured on PDMS, not on the films in our printers. A study on an LCD printer chose layer height and lift speed for each layer from measured forces and saved over 40% of the time.[6] (Abstract.)
- **Change:** small layers fast, large ones slow, within limits from the resin profile. Our load model uses only the area; add area divided by perimeter. Not known: whether each printer's firmware obeys the values of each layer.

## 5. Hollowing on an adaptive grid

- **Now:** a uniform grid makes 2.8 million triangles for one of our parts, and simplifying them took 59 of 71 s in the worst case. Cancel cannot interrupt that step.
- **Papers:** dual contouring on an adaptive octree uses much less memory and time than a uniform grid, and gave closed surfaces for all of the Thingi10k models.[7] (Abstract.) A newer method keeps sharp edges and allows a different wall thickness for each face, with exact arithmetic in critical steps.[8]
- **Change:** replace the grid and the simplification in `prep/hollow.rs`. Large work; the first paper fits better.

## 6. Hollow and repair broken models

- **Now:** hollowing refuses anything that is not a closed surface.
- **Papers:** the generalized winding number tells inside from outside even with holes and self-intersections.[9] A 2026 method computes it 22 times faster on average than earlier precise ones.[10] Its C++ code is under the MIT licence.
- **Change:** take the sign of the hollowing grid from it. It also suits tests: it confirmed that the false cavities fixed on 2026-12-27 are gone.

## 7. Pack more parts on a plate

- **Now:** `prep/arrange.rs` places bounding boxes.
- **Papers:** `jagua-rs` checks collisions between irregular outlines,[11] and `sparrow` packs with it better than earlier published methods.[12] Both are in Rust, under MPL-2.0 and MIT.
- **Change:** pack outlines instead of boxes. A new dependency, so only worth it once plates get crowded.

## 8. Grey levels and even light

- **Now:** an edge pixel that is half covered gets half the grey value.
- **Papers:** light intensity does not follow the grey value linearly.[14][1] Light also varies across an LCD enough to change parts, and a grey mask evened out the size differences.[13] On one printer such a mask cut the spread from 0.26 to 0.17 mW/cm².[1]
- **Change:** a grey curve and an optional mask in the printer profile. Needs a UV meter.

## Looked at, not for now

- Auto-support 2025 reports far fewer contacts than commercial software, by simulating a few typical layers.[15] (Abstract.) Interesting once item 1 works; it needs a force simulation.
- Support-free hollowing with ellipses is made for filament printers;[17] closed pockets would trap resin.
- Accelerated lifting lowers the force in theory,[18] but our print files carry speeds, not acceleration.
- Injecting resin during printing saves supports,[19] but needs a pump on the printer.
- Relevant by title, not read: "Waiting time prediction for bottom-up vat photopolymerization" (10.1016/j.addma.2023.103693) and "Warpage correction for vat photopolymerization 3D printing" (10.1016/j.addma.2025.104740).

## Sources

[1] https://www.mdpi.com/2076-3417/15/13/7412 — Turek et al. 2025, Calibration procedure of the additive masked stereolithography method (Applied Sciences)
[2] https://users.encs.concordia.ca/~thkwok/publication/RPJ21_ETSup.pdf — Escaping Tree-Support (ET-Sup), Rapid Prototyping Journal 2021
[3] http://utw10945.utweb.utexas.edu/Manuscripts/2005/2005-30-Limaye.pdf — Limaye and Rosen 2005, Compensation zone approach to avoid Z errors in mask projection stereolithography
[4] https://pmc.ncbi.nlm.nih.gov/articles/PMC10986335 — Results of an interlaboratory study on the working curve in vat photopolymerization, 2024
[5] https://yayuepan.lab.uic.edu/wp-content/uploads/sites/779/2021/01/8edafea83b2e3d9d65896da53bcf9ab108dc.pdf — Pan et al. 2017, Study of separation force in constrained surface projection stereolithography
[6] https://doi.org/10.1109/iecon51785.2023.10311701 — Adaptive layer thickness and lifting force control for bottom lighting LCD based additive manufacturing, IECON 2023 (abstract)
[7] https://doi.org/10.1111/cgf.14906 — Zint et al. 2023, Feature-preserving offset mesh generation from topology-adapted octrees (abstract)
[8] https://arxiv.org/abs/2412.15564 — Cao et al. 2024, Robust and feature-preserving offset meshing
[9] https://www.dgp.toronto.edu/projects/fast-winding-numbers — Barill et al. 2018, Fast winding numbers for soups and clouds
[10] https://arxiv.org/abs/2605.01536 — Martens et al. 2026, The antipodal method: fast, accurate, and robust 3D generalized winding numbers
[11] https://arxiv.org/abs/2508.08341 — Gardeyn et al. 2025, Decoupling geometry from optimization in 2D irregular cutting and packing (jagua-rs)
[12] https://arxiv.org/abs/2509.13329 — Gardeyn et al. 2025, An open-source heuristic to reboot 2D nesting research (sparrow)
[13] https://pmc.ncbi.nlm.nih.gov/articles/PMC9890382 — Characterizing light engine uniformity and its influence on LCD based vat photopolymerization printing
[14] https://pmc.ncbi.nlm.nih.gov/articles/PMC6499595 — Grayscale digital light processing 3D printing for highly functionally graded materials
[15] https://doi.org/10.1080/17452759.2025.2466189 — Cao et al. 2025, Auto-support: traction force constrained support structures optimization (abstract)
[16] https://pmc.ncbi.nlm.nih.gov/articles/PMC10302688 — A review of critical issues in high-speed vat photopolymerization, Polymers 2023
[17] https://arxiv.org/abs/1708.06577 — Support-free hollowing for 3D printing via Voronoi diagram of ellipses
[18] https://www.mdpi.com/2076-3417/12/1/442 — Gritsenko et al. 2022, The effect of acceleration on the separation force
[19] https://doi.org/10.1145/3623263.3623354 — Printing atom-efficiently: faster fabrication of farther unsupported overhangs, 2023 (abstract)
