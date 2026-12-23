# Geometry notes

The slicing geometry is this project's own code. No slicing library is used.

| File (`crates/cr30-core/src`) | What it does |
|---|---|
| `clip.rs` | Union, difference, intersection: snap rounding on a 0.00001 mm grid, a left-to-right sweep for winding numbers, then walking the boundary into outlines and holes |
| `offset.rs` | Grow, shrink and thick lines: move every edge sideways, join the corners, keep the area that winds forwards |
| `delaunay.rs` | Delaunay triangulation with fixed edges: centre lines of thin walls, and the flat cap on a cut model |
| `geom.rs` | What the rest of the slicer calls, plus scan lines, hulls and point tests |

Key sizes:

- Corners sharper than 1.5 rad (about 86°) are cut across when offsetting; blunter ones stay sharp.
- Results under 1e-4 mm² are dropped; offset output is simplified to 0.0125 mm.
- Shrinking stops 2e-5 mm short, so a stretch exactly one line wide (a support foot)
  keeps its line.

`tests/geometry.rs` checks booleans, offsets and thick lines against brute force.

General libraries still used (not slicing code): rayon (threads), serde and toml
(settings files), zip and quick-xml (3MF), thiserror (error types), and for the
app eframe/egui, rfd, ureq, serde_json, image, chrono.
