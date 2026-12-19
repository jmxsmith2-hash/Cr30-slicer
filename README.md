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
  without support; only their floating leading edge is held up.
- **Belt-aware shells.** World-top and world-bottom surfaces (which appear as edges
  inside each tilted layer) get proper solid skins, plus a solid floor against the belt.
- **Long parts and batch production.** The belt never ends: print parts longer than any
  bed, or N copies one after another down the belt.
- **Quality features.** Walls ordered Inner/Outer/Inner, gap fill and thin walls,
  aligned seams that prefer hidden concave corners, a seam gap and wipe, overhang
  slowdown, small-perimeter slowdown, a slower belt-contact band with extra flow for
  grip, gyroid/grid/rectilinear/honeycomb infill, continuous zig-zag top surfaces, optional ironing.
- **Speed features.** A volumetric flow limit (the hotend is never asked for more than
  it can melt), per-feature acceleration (`SET_VELOCITY_LIMIT` on Klipper, `M204` on
  Marlin), pressure advance, retraction skipped on travels that stay inside the part,
  and a minimum layer time.
- **Fast.** Multi-threaded. A 160,000-triangle torus slices in about 0.7 s, and a
  90,000-triangle sphere in about 0.4 s (measured on a 4-core cloud machine).
- **Desktop app.** 3D belt view, toolpath preview with layer sliders and a legend,
  settings panels, PLA presets (0.12 detail / 0.20 standard / 0.28 speed), import and
  export of TOML profiles, **Save G-code**, and **Send to Sonic Pad** (uploads over Wi-Fi
  and can start the print).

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

## Using the app

1. **Open model...** (or drag an STL or 3MF onto the window). The model is placed on
   the belt, centred, with its front at the nozzle.
2. Rotate it if needed: long parts should lie along Y (along the belt). Red-tinted faces
   point down, so check those with supports on.
3. Choose a preset, adjust settings, and click **Slice**.
4. **Preview**: drag the layer sliders (or use the Up/Down keys), and toggle feature
   types in the legend.
5. **Save G-code...** or **Send to Sonic Pad**. Enter the pad's IP address under
   **Sonic Pad connection** first (it uses port 7125 unless you add one).

Mouse controls: left-drag orbits, right-drag pans, scroll zooms, double-click frames the model.

## Command line

```
cr30-slice model.stl -o model.gcode --preset standard --infill 20 --supports --copies 5
cr30-slice --dump-config > my-profile.toml      # edit, then:
cr30-slice model.3mf -c my-profile.toml
```

## Project layout

| Path | What it is |
|---|---|
| `crates/cr30-core` | Slicing engine: mesh I/O, belt transform, slicing, walls, infill, supports, G-code |
| `crates/cr30-gui` | Desktop app (egui + OpenGL), Moonraker upload |
| `crates/cr30-cli` | `cr30-slice` command-line tool |
| `profiles/` | Ready-made TOML profiles |

`cargo test -p cr30-core` runs the engine tests. To test uploads against a real Sonic Pad,
run `CR30_MOONRAKER=<ip> cargo test -p cr30-gui -- --ignored` (this uploads a tiny test
file and starts printing it, so only run it with the printer idle).

## Not done yet

These are planned but not built:

- Arachne-style variable-width walls (gap fill covers some of this today).
- Bridge detection with its own speed and flow.
- Tree supports and support blockers or enforcers painted in the GUI.
- Multiple objects with different settings, and 3MF export.
- Arc fitting (G2/G3) and adaptive layer height.
- Filament profiles beyond PLA.
