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
  onto, but supports stand *straight up* from the belt (or from the model's own floor
  inside a cavity), and they are printed before the part reaches them on the belt.
  Level undersides (within about 8° of flat) are always held up, whatever the overhang
  threshold: on a 45° layer they lean as much as a plain vertical wall, which needs
  nothing. Use a support blocker where you would rather let one print in the air.
  - **Grid** supports are sturdy blocks with an outer wall and cross ribs. They reach
    right up to the edge of an overhang that grows each layer (the XY gap only applies
    beside the part, not under it).
  - **Tree** supports are planned in the world, then cut into tilted layers. Tips spread
    under every overhang (closer together where a roof runs ahead of them), branches
    lean together and merge into trunks that thicken towards the belt, and neighbouring
    trunks are tied together with diagonal braces, so they stand as a frame instead of
    single posts that sway. Less plastic than grid, smaller scars.
  - Every support stands on a **foot**: a pad on the belt reaching 3 mm round it. A bare
    post meets the belt in a spot a few lines wide and gets knocked over.
  - **No support in gaps up to** (off by default): hole ceilings and gaps that close
    above the model print without support, which would stand inside them and be
    hard to get out. 5–7 mm suits bolt holes; ledges standing on the belt and tall
    cavity roofs keep their support. A warning says when support stands on the model.
  - Every support line lands on the layer below; anything that wouldn't is trimmed.
    The tests check this, and check that each support stands on the belt by itself,
    with at least 4 mm² of belt per mm of height, not counting the sheet under the part.
- **Painting.** Paint on the model with a brush: support **enforcers** and **blockers**
  (enforced areas get support even with automatic supports off), **seam here** / **no
  seam** areas, and **fine layers** (the painted heights print with thin layers, the rest
  at your normal height). Large triangles are split under the brush so the paint stays
  where you put it.
- **Belt-aware shells.** World-top and world-bottom surfaces (which appear as edges
  inside each tilted layer) get proper solid skins, plus a solid floor against the belt.
  Those skins are narrow strips in each layer, so they're filled with variable-width
  lines that run along the strip, not short zig-zags across it: fewer turns, no gaps
  where the lines meet the walls, and 2–13% shorter prints for boxy parts.
- **Long parts and batch production.** The belt never ends: print parts longer than any
  bed, or N copies of the whole plate one after another down the belt.
- **Multiple objects, each with its own settings.** Put several models on the belt,
  arrange them automatically, and override walls, top/bottom layers, infill, supports,
  seam and ironing per object.
- **Belt-aware auto orient.** On a 45° belt a flat ceiling prints without support but a
  face pointing down *and* back at the nozzle doesn't. Auto orient tries every axis and
  the largest flat faces down, in eight turns each, and picks the stance with the least
  (and lowest) support and a good footing on the belt. In the app, or `--orient`.
- **Opens STL (binary or text), OBJ and 3MF models,** and repairs common faults (holes,
  flipped faces, stray bits) on the way in.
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
  (the outer wall starts thin and ramps up to full flow, and its end tapers off over the
  start, so the seam nearly disappears), overhang slowdown, small-perimeter slowdown, a slower
  belt-contact band with extra flow for grip, continuous zig-zag top surfaces, optional
  ironing, and optional **fuzzy skin** (a textured outer wall).
- **Infill.** Gyroid, grid, rectilinear, honeycomb, **cubic**, **adaptive cubic**
  (dense only near top surfaces, sparse deep inside) and **lightning** (branching
  supports that only hold up the top surfaces: the fastest and lightest, for parts that
  only need to look right).
- **Wavy infill** (optional). The belt rolls slightly back and forth under the infill,
  in the same egg-crate wave on every layer, so the layers nest into each other instead
  of lying flat. It fades out near walls and at line ends, and those lines slow down so
  the belt never goes faster than 5 mm/s. In a first snap test the wavy bar broke across
  several layers instead of along one, and was slightly stronger.
- **Bowden or direct drive.** The stock CR-30's Bowden extruder (motor on the frame) is
  the default, with longer retraction and more pressure advance to match, and calibration
  ranges that suit it. Switch it off for a direct-drive conversion.
- **Belt levelling.** If the belt isn't level across its width, enter where the nozzle
  just touches it at a few points across (**Printer > Belt levelling**), and every move is
  raised to follow the belt.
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
- **G-code self-check.** After every slice the G-code is replayed move by move and
  checked against the CR-30: it stays inside the travel limits and on the belt, the belt
  only ever moves forward (wavy infill may roll it back, but only by its wave height), the hotend is hot before it extrudes, every line lays down a
  sensible amount of plastic for its feature, flow stays within what the hotend can melt,
  the commands are ones your firmware (Klipper or Marlin) knows, and the start and end
  code home, heat, purge and shut down in the right order. Problems show in the print
  summary, and sending to the printer is held back until you've looked at them.
  `cr30-slice --check file.gcode` runs the same check on any file.
- **Predictable.** The same model and settings always give byte-identical G-code.
- **Fast.** Multi-threaded. A 160,000-triangle torus slices in about 1.1 s, and a
  90,000-triangle sphere in about 0.5 s (measured on a 4-core cloud machine).
- **Printer monitoring.** Watch the print on the Sonic Pad from the app: state, progress,
  time left, temperatures and the webcam, with pause, resume and cancel.
- **Open G-code files.** Load any `.gcode` (this slicer's, or PrusaSlicer, OrcaSlicer,
  Bambu Studio or Cura files) into the preview to inspect it, or send it to the Sonic Pad.
- **Desktop app.** Four screens: **Prepare** (the plate, objects, painting and
  settings), **Preview** (a **solid toolpath preview** that draws every line as a shaded
  bead at its real width and height, colour by feature, width or layer, layer sliders and
  playback, and a print summary with time, finish time, filament, cost and time by
  feature), **Device** (the Sonic Pad's webcam, progress, temperatures, speed, queue and
  recent prints) and **Calibrate** (the five tests as guided steps). Undo and redo,
  keyboard shortcuts, recent files, a simple/advanced settings view with search, and
  **Save G-code** or **Print on Sonic Pad** (uploads over Wi-Fi, starts or queues it).

## Getting it on Windows

- **Download:** `cr30-slicer-windows.zip` holds `cr30-slicer.exe` (the app),
  `cr30-slice.exe` (command line), the profiles and this README. Unzip it anywhere and
  run `cr30-slicer.exe`; nothing needs installing. Pushes also build it in GitHub
  Actions (the repository's **Actions** tab, latest **build** run, `cr30-slicer-windows`
  artifact).
- **Or build it yourself:** install Rust from <https://rustup.rs>, then run:

  ```
  cargo build --release -p cr30-gui -p cr30-cli
  target\release\cr30-slicer.exe
  ```

## Before your first print

### 1. Read your printer's settings

Before printing anything, check what your printer's firmware is set to, so the slicer's
limits match it.

**Sonic Pad (Klipper).** Open the Sonic Pad's web page (its IP address in a browser, or
Fluidd/Mainsail on port 80) and open `printer.cfg`. Note:

- `[stepper_x]` and `[stepper_y]` `position_max`: the slicer assumes X 0..220 and Y
  0..240 (Klipper's reference CR-30 config). The belt is 200 mm wide; the slicer keeps
  prints inside 0..200.
- `[printer]` `max_velocity`, `max_accel`, `max_z_velocity` (the belt). The reference
  config has 300, 3000 and 5. If yours are lower, lower **Printer > Max speed** and the
  accelerations to match.
- `[extruder]` `max_temp` (250 in the reference config) and `rotation_distance`.
- Whether there is a `[homing_override]` section (see step 2) and `[gcode_arcs]` (only
  needed for arc fitting).

**Stock Marlin (USB).** Connect with a terminal such as Pronterface or the Arduino serial
monitor at 115200 baud and send `M503`. Note `M203` (max feed rates), `M201` (max
accelerations), `M92` (steps/mm, including the belt's Z) and whether `M900` appears
(linear advance; stock Creality firmware usually doesn't have it, so leave pressure
advance at 0 on Marlin).

### 2. Klipper: make sure the belt counts as homed

The CR-30's belt is the Z axis and has no real home position. Klipper refuses to move an
axis it thinks is un-homed. Klipper's reference CR-30 config already handles this; if
yours has no `[homing_override]`, add one:

```ini
[homing_override]
set_position_z: 0      # the belt is "homed" wherever it is
gcode:
  G28 X
  G28 Y
```

The default start G-code heats the belt and nozzle together, runs `G28` and `G92 Z0`,
waits for the belt and then the nozzle to reach temperature,
draws a purge line across the belt, lifts off it and advances the belt 3 mm. On Marlin it
runs `G28 X Y` instead, so it never tries to home the belt. The end G-code turns the
heaters and fan off, lifts the gantry clear of the part, rolls the belt 20 mm forward and
turns the motors off. Belt moves run at 5 mm/s, the stock limit.

Custom start and end G-code can use these placeholders: `{bed_temp}`, `{nozzle_temp}`,
`{first_layer_nozzle_temp}`, `{purge_end_x}`, `{park_y}` (end only), and `{purge_advance}` /
`{roll_out}`, the 3 mm and 20 mm belt moves with the sign flipped if your belt runs the
other way (`belt_direction = -1`). Use those two instead of a fixed `G1 Z3` or `G1 Z20`.

Settings that can't work, such as a layer height of 0, a NaN, a speed of 0 or a nozzle
temperature above the hotend's limit, show up as a warning on the plate. Slicing refuses
them and names the setting and its allowed range, rather than writing broken G-code.

### 3. A safe first test

1. With the printer idle, **Device** should show it online. Use **Printer setup** to set
   the Sonic Pad's IP address and firmware, and **Test** the connection.
2. Heat test: from the printer's own screen, heat the nozzle to 210 °C and the belt to
   60 °C and check both reach temperature.
3. Homing test: send `G28` (Klipper) or `G28 X Y` (Marlin) from the console and watch it.
   The gantry should home without the nozzle touching the belt. If the nozzle scrapes the
   belt at Y=0, fix the Y endstop before printing; the slicer assumes Y=0 is the nozzle
   just touching the belt.
4. Print the **Belt angle & scale** test from **Calibrate** first: it is small, flat and
   quick, and it checks the belt direction, the belt's steps/mm and the gantry angle. Stay
   by the printer for the purge line and the first layers.
5. Then a 20 mm cube at 0.20 standard. If the belt runs the wrong way (the part moves
   towards the nozzle), stop and tick **Printer > Reverse belt direction**.
6. Then the other calibration tests in order: temperature, flow, pressure advance,
   retraction.

**Other things to know**

- **Max volumetric flow** defaults to 11 mm³/s for PLA, which suits the stock CR-30
  hotend with a hardened or steel nozzle. If you see under-extrusion at speed, lower it.
- **Speed.** The firmware allows 300 mm/s, but a stock CR-30 grinds and skips steps
  above about 150 mm/s, so print and travel speeds are capped at 150 by default.
- Accelerations default to the reference config's 3000 mm/s². Raise them only after
  tuning input shaping on the Sonic Pad: tape the Sonic Pad's G-sensor firmly to the print
  head, uncomment `[mcu rpi]`, `[adxl345]` and `[resonance_tester]` in `printer.cfg`,
  restart, then run `SHAPER_CALIBRATE` and `SAVE_CONFIG`. On one stock CR-30 the gantry
  (Y) direction was the weak one: it allowed about 6400 mm/s² against 20,000 across the
  belt.
- **Uneven belt.** Home, then at the left, middle and right of the belt lower the nozzle
  (from the console, e.g. `G1 X15 Y1.5`) and measure the gap with feeler gauges. The
  touch height there is the Y you moved to minus the gap; enter the three points under
  **Printer > Belt levelling**. Redo them (or clear them) after levelling the belt by hand.
- **Stock Marlin:** choose **Marlin (stock)** in **Printer setup**, or use
  `profiles/cr30-marlin-pla-standard.toml`.
- **Arc fitting on Klipper:** if you turn on **Printer > Arc fitting**, add this to
  `printer.cfg` first:

  ```ini
  [gcode_arcs]
  resolution: 0.1
  ```

- Profiles saved by an older version get the new start and end G-code when they load,
  unless you edited them yourself.

## Using the app

1. **Prepare.** Open a model or a project (or drag STL, OBJ, 3MF or G-code files onto the
   window), or try the sample bar. New models go on the belt behind the ones already
   there; **Arrange** packs them across and along the belt.
2. Click an object to select it. Move, rotate (long parts should lie along the belt; use
   **Along belt**), scale, **Lay flat** or duplicate it from its card in the left panel.
   **Auto orient** picks the stance that needs the least support on the belt, with a
   good footing, and turns parts that are too tall or wide so they fit. The plate's
   **···** menu does it for every object at once and re-arranges the plate.
   Red-tinted faces point down, so check those with supports on.
3. Optional: **Settings for this object** gives it its own walls, infill, flow, fuzzy
   skin and so on. The **Paint** tool marks where supports must or must not go, where the
   seam should (or should not) be, and which heights need fine layers. **Cut & repair**
   cuts the selected object, splits it into separate pieces, or repairs it.
4. Pick the filament and a quality (Detail, Standard, Speed) on the right. **Advanced**
   shows every setting, with a search box. Then **Slice plate** (Ctrl+R).
5. **Preview**: drag the layer slider (or use Up/Down), press play to watch the print
   build up, click features in the legend to hide them, and colour by line width or
   layer height. The summary shows the time, when it would finish, filament and cost,
   time per feature, warnings and the G-code self-check.
6. **Print on Sonic Pad** uploads and starts the print, **Add to queue** puts it in the
   Sonic Pad's queue, **Save G-code to disk** saves the file. **Save project** (Ctrl+S)
   keeps everything for next time.
7. **Device** shows the Sonic Pad live: webcam, progress, temperatures with a graph,
   pause / resume / cancel, a speed slider, the job queue and recent prints.

**Calibrating.** With a new filament or nozzle, run the tests on the **Calibrate** screen
in this order: belt angle & scale (once), temperature, flow ratio, pressure advance,
retraction. Each test loads in place of your plate (it comes back when you leave); print
it, pick the best variant and click **Save to material**. Your nozzle isn't brass, so
flow and pressure advance are worth doing before anything else.

Mouse controls: left-drag orbits, right-drag pans, scroll zooms, click selects,
double-click frames the plate. While painting: left-drag paints, right-drag orbits.
Press **?** for every keyboard shortcut.

## Command line

```
cr30-slice model.stl -o model.gcode --preset standard --infill 20 --supports --copies 5
cr30-slice bracket.stl hinge.stl --tree --material petg --save-project plate.3mf
cr30-slice figurine.stl --preset detail --adaptive --arcs
cr30-slice part.stl --scarf --brim ears --infill-pattern adaptive-cubic
cr30-slice bracket.stl --wavy                     # wavy infill
cr30-slice bracket.stl --orient --supports        # turn it to need the least support
cr30-slice --wavy-test                            # plain vs wavy test bars, to snap
cr30-slice --calibrate flow                       # also: pa, temp, retraction, belt
cr30-slice --inspect print.gcode                  # stats of any G-code file
cr30-slice --check print.gcode                    # replay it and report problems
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

The engine and command-line tool use no outside libraries: geometry, threads, settings,
3MF and compression are this project's own code. The desktop app adds only the
egui window toolkit. See [GEOMETRY.md](GEOMETRY.md).

`cargo test -p cr30-core` runs the engine tests. To test uploads against a real Sonic Pad,
run `CR30_MOONRAKER=<ip> cargo test -p cr30-gui -- --ignored` (this uploads a tiny test
file and starts printing it, so only run it with the printer idle).

## Limitations

- Variable-width walls follow Arachne's rules (line count from local thickness, width
  shared evenly, extra lines only where the sides run nearly parallel) but are built by
  reshaping offset loops rather than Arachne's full skeletal trapezoidation. Where the
  line count changes, the end of a loop and the start of a centre line can overlap a
  little.
- The support redesign (feet, braces, ribbed grid) is checked by measurement, not yet
  by real prints: look at supports in Preview before a long print. Supports inside a
  cavity stand on the model's floor and can be hard to get out of a narrow opening;
  paint a blocker there, or turn the part, if you'd rather not.
- Big batches with tree supports are slow to slice: about 1 s per copy of a small
  part (50 copies take about a minute and up to 1 GB of memory). Grid supports cost about
  40 ms per copy.
- Painting covers supports, seams and fine layers; there is no multi-material painting.
- Fine-layer paint works on whole layers: anything else on the belt in the same layers
  prints thin there too, not just the painted object.
- Lightning infill only holds up top surfaces. Use another pattern for strong parts.
- Mesh repair fixes the usual export faults but can't rebuild badly broken models;
  self-intersecting meshes are left as they are.
- The webcam view shows snapshots every few seconds, not a live video stream.
- Time estimates for opened G-code files from other slicers ignore acceleration, so they
  read short.
- Scarf seams ramp the flow, not the height: a height ramp would mean running the belt
  backwards by a whole layer mid-loop. (Wavy infill only rolls it back by a fraction of a
  layer.)
- Round parts lying on their side touch the belt along a thin strip and print badly even
  with supports. Stand them up where they fit. The gantry reaches about 167 mm above the
  belt (240 mm of travel at about 44°).
- The self-check knows the CR-30's reference limits, not your printer's actual config:
  if your `printer.cfg` or `M503` shows different limits, change the printer settings to
  match.
- Tested on one stock CR-30 (Bowden, Klipper on a Sonic Pad) with the calibration
  prints and test parts. Other machines will differ, so follow the safe first test above.
