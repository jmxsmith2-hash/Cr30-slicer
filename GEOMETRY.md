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

## Own code in place of general libraries

| Was | Now | Where |
|---|---|---|
| rayon | threads | `cr30-core/src/par.rs` |
| serde, toml | settings and project text | `cr30-core/src/config.rs` |
| zip | 3MF container and compression | `cr30-core/src/zip.rs`, `deflate.rs` |
| quick-xml | 3MF model tags | `cr30-core/src/xml.rs` |
| thiserror | the error type | `cr30-core/src/mesh.rs` |
| ureq | talking to the printer | `cr30-gui/src/http.rs` |
| serde_json | the printer's replies | `cr30-gui/src/json.rs` |
| image | webcam JPEG and PNG | `cr30-gui/src/picture.rs` |
| rfd | open and save windows | `cr30-gui/src/dialog.rs` |
| chrono | local clock time | `cr30-gui/src/clock.rs` |

The only libraries named by the project now are eframe and egui_glow (the window,
widgets, text and OpenGL). They bring others in underneath, some of which are the
ones replaced above (serde, image, thiserror), and the fonts in
`cr30-gui/assets` are Inter and JetBrains Mono.
