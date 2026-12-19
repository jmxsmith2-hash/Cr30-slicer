# CR30 Slicer

A fast slicer written in Rust, built specifically for the **Creality CR-30 belt printer**
(including a CR-30 running Klipper through a **Creality Sonic Pad**).

Most slicers are built for flat beds and need workarounds for belt printers. This one
works in belt space from the start:

- **Belt-native slicing.** The model is sheared into the CR-30's machine coordinates
  (X across the belt, Y up the 45° gantry, Z along the belt), so every layer is a flat
  slice and G-code coordinates come out directly. Layer height is the real,
  perpendicular layer thickness; the belt advances `layer / sin 45°` per layer.
- **Belt-aware supports.** Overhangs are measured against the layer they are printed
  onto, but support columns drop *straight down* onto the belt, and they are printed
  before the part reaches them on the belt. Ceilings that run along the belt print
  without support; only their floating leading edge is held up. Choose **grid** supports
  (sturdy) or **tree** supports (branches that merge on the way to the belt and steer
  around the part: less plastic, smaller scars).
- **Painting.** Paint on the model with a brush: support **enforcers** and **blockers**
  (enforced areas get support even with automatic supports off), **seam here** / **no
  seam** areas, and **fine layers** (the painted heights print with thin layers, the rest
  at your normal height). Large triangles are split under the brush so the paint stays
  where you put it.
- **Belt-aware shells.** World-top and world-bottom surfaces (which appear as edges
  inside each tilted layer) get proper solid skins, plus a solid floor against the belt.
- **Long parts and batch production.** The belt never ends: print parts longer than any
  bed, or N copies of the whole plate one after another down the belt.
- **Multiple objects, each with its own settings.** Put several models on the belt,
  arrange them automatically, and override walls, top/bottom layers, infill, supports,
  seam and ironing per object.
- **3MF projects.** Save the plate (every object, its placement, its settings and its
  paint) plus your profile into one `.3mf`, and open it again later. Other slicers can
  open the models too.
- **Variable-width walls (Arachne-style).** Where a wall is thick enough, walls print at
  their normal width with infill inside. Where it is thinner, the number of lines across
  it follows its thickness and the thickness is shared evenly between them: every loop
  moves and widens or narrows along its length, and an odd number of lines gets one
  centre line along the medial axis (found with a Delaunay/Voronoi construction). Thin
  ribs, tapers, text and walls around holes come out solid, with no gaps, overlapping
  loops or zig-zag gap fill.
- **Bridges.** Unsupported solid areas are detected and printed as round strands in the
  direction that anchors best, with their own speed, flow and full fan.
- **Adaptive layer height.** Thin layers where curves and slopes would show stair-steps,
  thick layers where walls run along the layers. On a belt, layers are tilted, so this
  is worked out against the tilted layer, not the world.
- **Quality features.** Walls ordered Inner/Outer/Inner, gap fill and thin walls,
  aligned seams that prefer hidden concave corners, a seam gap and wipe, **scarf seams**
  (the outer wall starts low and thin and ramps up, and its end tapers over the start, so
  the seam nearly disappears), overhang slowdown, small-perimeter slowdown, a slower
  belt-contact band with extra flow for grip, continuous zig-zag top surfaces, optional
  ironing, and optional **fuzzy skin** (a textured outer wall).
- **Infill.** Gyroid, grid, rectilinear, honeycomb, **cubic**, **adaptive cubic**
  (dense only near top surfaces, sparse deep inside) and **lightning** (branching
  supports that only hold up the top surfaces: the fastest and lightest, for parts that
  only need to look right).
- **Belt grip.** A **brim** or **mouse ears** at the corners of the face that touches the
  belt, and a warning when a part's belt contact looks too small or too narrow for its
  height.
- **Cooling per feature.** The fan ramps from min to max as layers get quicker, with its
  own settings for overhang walls, bridges and support interfaces.
- **Calibration prints.** Flow ratio, pressure advance (Klipper or Marlin linear advance),
  temperature, retraction, and a **belt angle & scale** test. Each test prints its
  variants one after another down the belt, changing the setting at exact belt positions,
  and a results panel saves what you find straight into your profile (the belt test
  works out the real gantry angle from two diagonals).
- **Mesh repair, cut and split.** Models are repaired as they load (flipped faces, holes,
  duplicate and degenerate triangles, inside-out shells). Cut a model along X, Y or Z with
  a flat cap on both halves, or split separate pieces into their own objects.
- **Speed features.** A volumetric flow limit (the hotend is never asked for more than
  it can melt), per-feature acceleration (`SET_VELOCITY_LIMIT` on Klipper, `M204` on
  Marlin), pressure advance, retraction skipped on travels that stay inside the part,
  a minimum layer time, and optional **arc fitting** (G2/G3) for smoother curves and
  smaller files. Print times are estimated with Klipper's own cornering model.
- **Materials.** PLA, Silk PLA, PETG, TPU 95A, ABS and ASA presets, each with its own
  temperatures, flow limit, fan, pressure advance and retraction.
- **Fast.** Multi-threaded. A 160,000-triangle torus slices in about 1.1 s, and a
  90,000-triangle sphere in about 0.5 s (measured on a 4-core cloud machine).
- **Printer monitoring.** Watch the print on the Sonic Pad from the app: state, progress,
  time left, temperatures and the webcam, with pause, resume and cancel.
- **Open G-code files.** Load any `.gcode` (this slicer's, or PrusaSlicer, OrcaSlicer,
  Bambu Studio or Cura files) into the preview to inspect it, or send it to the Sonic Pad.
- **Desktop app.** 3D belt view with an object list, painting, and a **solid
  toolpath preview** that draws every line as a shaded bead at its real width and layer
  height. Also: layer sliders, a legend, settings panels, presets
  (0.12 detail / 0.20 standard / 0.28 speed), TOML profile import and export,
  **Save G-code**, and **Send to Sonic Pad** (uploads over Wi-Fi and can start the print).

## Getting it on Windows

- **Download:** every push builds `cr30-slicer.exe` in GitHub Actions. Open the
  repository's **Actions** tab, then the latest **build** run, then download the
  `cr30-slicer-windows` artifact.
- **Or build it yourself:** install Rust from <https://rustup.rs>, then run:

  ```
  cargo build --release -p cr30-gui -p cr30-cli
  target\release\cr30-slicer.exe
  ```

## Before your first print: Klipper / Sonic Pad setup

The CR-30's belt is the Z axis and has no real home position. Klipper refuses to move an
axis it thinks is un-homed, so add this to `printer.cfg` on the Sonic Pad (adjust it if
your config already has a `[homing_override]`):

```ini
[homing_override]
set_position_z: 0      # the belt is "homed" wherever it is
gcode:
  G28 X
  G28 Y
```

The default start G-code then runs `G28`, heats up, draws a purge line across the belt,
and advances the belt 3 mm.

**First print checklist**

1. Slice a 20 mm calibration cube and look at it in **Preview**.
2. Check the belt direction. Parts must move *away* from the nozzle. If your belt runs
   the other way, tick **Printer > Reverse belt direction**.
3. Check the belt scale. If a 20 mm cube comes out a different length along the belt,
   set **Printer > Belt scale** to `20 / measured length`. (This only matters if your
   firmware's belt steps/mm are off.)
4. Calibrate pressure advance and input shaping on the Sonic Pad, then raise the
   acceleration values. The defaults are deliberately conservative (3000 mm/s² max).
5. Tune **Material > Max volumetric flow**. The default of 11 mm³/s suits the stock
   CR-30 hotend with a hardened or steel nozzle. If you see under-extrusion at speed,
   lower it.

**Stock Marlin:** choose **Printer > Firmware > Marlin (stock)**, or use
`profiles/cr30-marlin-pla-standard.toml`.

**Arc fitting on Klipper:** if you turn on **Printer > Arc fitting**, add this to
`printer.cfg` first:

```ini
[gcode_arcs]
resolution: 0.1
```

## Using the app

1. **Open...** a model or project, **Add model...** for more (or drag files onto the
   window). New models go on the belt behind the ones already there; **Arrange** packs
   them across and along the belt.
2. Click an object to select it. Move it, rotate it (long parts should lie along Y,
   along the belt) and scale it in the **Plate** panel. Red-tinted faces point down,
   so check those with supports on.
3. Optional: tick **Settings for this object** to give it its own walls, infill, flow,
   fuzzy skin and so on. Use **Painting** to mark where supports must or must not go,
   where the seam should (or should not) be, and which heights need fine layers;
   **Enforce all downward faces** paints every steep underside at once. **Cut & repair**
   cuts the selected object, splits it into separate pieces, or repairs it.
4. Choose a process and material preset, adjust settings, and click **Slice**.
5. **Preview**: drag the layer sliders (or use the Up/Down keys), toggle feature types
   in the legend, and switch **Solid toolpaths** off if your graphics card is slow.
6. **Save G-code...** or **Send to Sonic Pad**. Enter the pad's IP address under
   **Sonic Pad connection** first (it uses port 7125 unless you add one).
   **Save project...** keeps everything for next time.
7. **Printer** opens a live view of the Sonic Pad: progress, temperatures, webcam, and
   pause / resume / cancel.

**Calibrating.** With a new filament or nozzle, run the tests in the **Calibrate** menu in
this order: belt angle & scale (once), temperature, flow ratio, pressure advance,
retraction. Each one replaces the plate; slice and print it, then enter the best value in
the results panel and click **Save to material profile**. Your nozzle isn't brass, so
flow and pressure advance are worth doing before anything else.

Mouse controls: left-drag orbits, right-drag pans, scroll zooms, click selects,
double-click frames the plate. While painting: left-drag paints, right-drag orbits.

## Command line

```
cr30-slice model.stl -o model.gcode --preset standard --infill 20 --supports --copies 5
cr30-slice bracket.stl hinge.stl --tree --material petg --save-project plate.3mf
cr30-slice figurine.stl --preset detail --adaptive --arcs
cr30-slice part.stl --scarf --brim ears --infill-pattern adaptive-cubic
cr30-slice --calibrate flow                       # also: pa, temp, retraction, belt
cr30-slice --inspect print.gcode                  # stats of any G-code file
cr30-slice plate.3mf                              # a saved project keeps its settings
cr30-slice --dump-config > my-profile.toml        # edit, then:
cr30-slice model.3mf -c my-profile.toml
```

## Project layout

| Path | What it is |
|---|---|
| `crates/cr30-core` | Slicing engine: mesh I/O and repair, belt transform, (adaptive) slicing, variable-width walls, bridges, infill (incl. lightning and adaptive cubic), grid/tree supports, brims, G-code with arcs and scarf seams, G-code import, calibration prints, 3MF projects |
| `crates/cr30-gui` | Desktop app (egui + OpenGL), Moonraker upload and monitoring |
| `crates/cr30-cli` | `cr30-slice` command-line tool |
| `profiles/` | Ready-made TOML profiles |

`cargo test -p cr30-core` runs the engine tests. To test uploads against a real Sonic Pad,
run `CR30_MOONRAKER=<ip> cargo test -p cr30-gui -- --ignored` (this uploads a tiny test
file and starts printing it, so only run it with the printer idle).

## Limitations

- Variable-width walls follow Arachne's rules (line count from local thickness, width
  shared evenly, extra lines only where the sides run nearly parallel) but are built by
  reshaping offset loops rather than Arachne's full skeletal trapezoidation. Where the
  line count changes, the end of a loop and the start of a centre line can overlap a
  little.
- Tree supports are generated layer by layer in belt space; they are not yet tuned on
  real prints, so check them in Preview, and use grid supports for heavy overhangs.
- Painting covers supports, seams and fine layers; there is no multi-material painting.
- Fine-layer paint works on whole layers: anything else on the belt in the same layers
  prints thin there too, not just the painted object.
- Lightning infill only holds up top surfaces. Use another pattern for strong parts.
- Mesh repair fixes the usual export faults but can't rebuild badly broken models;
  self-intersecting meshes are left as they are.
- The webcam view shows snapshots every few seconds, not a live video stream.
- Time estimates for opened G-code files from other slicers ignore acceleration, so they
  read short.
- None of this has been tested on a real CR-30 yet. Start with the calibration prints.
