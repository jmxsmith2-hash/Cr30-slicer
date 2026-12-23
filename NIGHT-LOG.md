# Night log

Overnight work on the slicer, newest at the bottom. Each entry says what was done,
what was checked, and any decision taken without asking (the safe default).

## 2026-12-22, 05:35 UTC: start

- Set up an hourly check-in on this same cloud session, so work carries on after a
  usage limit resets. It is removed when you say stop.
- **Branch:** work happens on `claude/relaxed-faraday-ujk6rs`, the branch this session
  is allowed to push to. The PC's `claude/stronger-supports` (2cb27a6) was brought in
  by fast-forward, so nothing from it is lost. That commit's own message says to merge
  it here once it passes.
- **CI:** commits carry `[skip ci]`, so pushes don't start the Windows build. Nothing
  is merged to main, released, or opened as a PR.

## Supports redesign (from 2cb27a6): finished

The last edit was untested. It builds, and every test passes.

**Support table** (plastic on air, mm³; lower is better):

| shape | part on air, no supports | grid part / support | tree part / support |
|---|---|---|---|
| cylinder across belt | 46.8 | 0.0 / 6.7 | 0.0 / 5.7 |
| cone on its tip | 29.4 | 0.0 / 0.8 | 0.0 / 1.1 |
| sphere r15 | 20.9 | 0.1 / 1.5 | 0.1 / 0.8 |
| vase with cone roof | 18.1 | 0.0 / 0.9 | 0.0 / 1.6 |
| vase on a foot | 0.3 | 0.0 / 1.0 | 0.0 / 2.7 |

The commit's goal was tree support air under about 7, with the part at 0. Met:
5.7 on the cylinder, 1.1 on the cone.

**The vase failure, checked hard.** The last real vase failed on six thin posts that
gripped 96 mm² of belt, while a check counted the sheet on top as support. So I wrote
a new, independent check (`structures()` in `tests/support_quality.rs`). It traces
every support structure through the layers in 3D and measures:

- the belt it stands on
- its height
- whether it stands on the belt, the part, or nothing

It can also leave the interface sheet out, so posts that only join up through the
sheet count as separate posts. That matters because the sheet is printed last, as
each post reaches the part, and braces nothing while the post grows.

Results with the sheet left out:

- No support structure floats, on any test shape, with either style.
- The failed print's shape (a 118 mm vase on a 60 mm foot) now stands on one connected
  structure gripping about 9000 mm² of belt (grid 8958, tree 9479), against 96 mm²
  before. The feet join it up, not the sheet.
- The weakest stance on any test shape is a tree under the T's arm: 116 mm² of belt
  under a 22 mm support.

New guard test `supports_stand_without_their_sheet`: every structure stands on the
belt or the part, with at least 4 mm² of belt per mm of height, sheet excluded. Run
against the code before the redesign (477e898) it **fails** (cone: 74 mm² under 24 mm).
On the redesign it passes.

**Other checks:**

- The G-code self-check passes on all 35 standard runs and 9 extra supported slices.
- Slicing time is 0.1–2.9 s. Trees are about twice as slow as before; to look at
  later.

**Profiles:** the 8 profiles get the new defaults (support_speed 80, tree tip 2.0 mm,
max 12 mm, spacing 6 mm), plus keys they were missing (`belt_level`, the wavy-infill
settings). Every profile slices a cube cleanly. New test `tests/profiles.rs` fails if
a profile doesn't load or is missing a setting.

**README:** the support section describes the redesign: feet, ribbed grid, braced
trees, cavity floors, and what the tests check.

**Decision (safe default): supports inside a cavity.** The redesign stands supports on
the model's own floor inside a cavity. A vase lying lengthwise along the belt now gets
600–1300 mm of support inside it, under the narrow level strip at the top of its inner
wall. With no supports, only 0.5 mm³ of that vase prints on air. I left the design as
the PC session built it, since level undersides really do hang 0.4 mm per layer.
The README now says supports inside a cavity can be hard to get out, and to paint a
blocker or turn the part.

Possible follow-up: a warning in the app when support stands inside a cavity with a
narrow opening.

## 06:30 UTC: option sweep, a wavy-infill bug, faster tree cutting

**Option sweep.** I slice the test models with random combinations of every CLI
option and run each result through the self-check. There were 320 runs: supports,
trees, adaptive, arcs, Marlin, scarf, fuzzy, wavy, brims, presets, materials, extreme
infill/walls/layers, copies, rotations, scales and every infill pattern. The only
real failure is the one below. Everything else passed, or was correctly refused for
being too big for the printer.

**Bug fixed: wavy infill could look like the belt running backwards.** The
`;WAVY A=` note tells the self-check how far the belt may dip back. It rounded the
amplitude to 4 decimals, sometimes down. Together with the rounding of the Z values,
the deepest dip could read as 0.002–0.003 mm past the limit, so the self-check
failed. It showed on the torus with wavy infill, with or without copies, on both
firmwares. The printed path was always right; only the stated limit was short.

- Fix: the amplitude is rounded up, plus 0.0001 for the Z rounding.
- New test `wavy_infill_passes_the_self_check`: four layer heights, Marlin with a
  calibrated belt scale, and a check that the stated amplitude is never below the
  real one. It fails without the fix.

**Tree supports: faster cutting into layers.** A rod whose radius changes linearly is a
convex solid. So each layer now gets one convex outline per rod (the hull of its
circles), instead of dozens of overlapping circles to union. Rods are split where the
foot flare starts, which keeps every piece convex.

- The support table comes out identical to the old code.
- Best of 3, back to back: the T is 30% faster (0.59 → 0.42 s), the sphere 10%
  (1.28 → 1.16 s), the torus unchanged.
- The earlier "trees are twice as slow" was mostly the background sweep competing
  for CPU.
- New `geom::convex_hull`, with a unit test.

## 07:40 UTC: supports-on-model warning, broken and odd model files

**New warning: supports standing on the model.** When over 5 mm³ of support stands on
the model itself rather than the belt (inside a cavity, or on a lower surface), slicing
now warns: such supports leave marks and can be hard to get out of a narrow opening;
paint a blocker or turn the part. Measured on the test shapes:

- The two vases with supports inside score 10–81 mm³, so they warn.
- Every shape whose supports stand on the belt scores 2.4 at most, so none warns.

The app and the CLI already show slicing warnings. Test:
`warns_about_supports_on_the_model`.

**Broken and odd model files.** I made 24 bad inputs and sliced each one:

- empty and zero-byte files
- one triangle, a flat square
- NaN and infinite coordinates
- flipped normals, duplicate faces, overlapping and nested cubes
- degenerate triangles
- a 0.05 mm speck, a 0.3 mm needle, a model 100 m away
- truncated files, wrong triangle counts
- good and bad ASCII files, random bytes
- broken 3MFs

Nothing crashed. Fixed:

- **Binary STL with a wrong triangle count** (some exporters write 0) was refused. It
  now loads by the file size, as other slicers do. Stray bytes after the triangles
  are ignored.
- **A cut-short STL** now says "the STL file is cut short: it should hold 12 triangles
  but holds only 11". Random bytes say "not a readable STL file".
- **Infinite coordinates** gave "inf is inf mm wide". Triangles with NaN, infinite or
  absurd (>10 km) coordinates are now left out on load.
- **A speck smaller than one line** got "Is the model watertight?". It now says it's
  too small to print.
- **A model thinner than one line** now gets a warning that it won't print. The
  trigger is one line width, so legitimate 0.8 mm walls don't warn.

Tests: `stl_with_a_wrong_count_loads_by_its_size`,
`cut_short_and_garbage_stl_files_say_so`, `non_finite_triangles_are_left_out`,
`specks_are_refused_and_needles_warned`.

## 08:30 UTC: support in small holes, two CLI bugs, Windows build

**Windows build:** cross-compiles cleanly with everything so far (GUI and CLI). Since
`[skip ci]` keeps GitHub from building it, I checked it here.

**Supports inside small holes.** A new test block (24 mm, round hole through it)
shows the level-underside rule puts support inside holes that run *across* the belt,
even small ones:

| hole across the belt | 3 mm | 6 mm | 10 mm | 16 mm |
|---|---|---|---|---|
| grid support (mm of filament) | 33 | 110 | 220 | 480 |
| tree support (mm of filament) | 66 | 135 | 317 | 533 |

Inside a bolt hole that's very hard to clear, and other slicers bridge holes that
small. Holes running *along* the belt only get support from about 10 mm.

**Decision (safe default):** I didn't change the PC session's policy, since level
undersides really did print in the air on a real print. Instead there's a new setting,
**"No support in gaps up to"** (`support_skip_gap`, CLI `--skip-gap <mm>`), **off by
default**.

- How it works: from points round each overhang island, it looks straight down in
  the world. If the model is met within that distance under at least 80% of them,
  the island gets no support. Gaps down to the belt always keep theirs.
- At 7 mm: 3 and 6 mm holes get no support. Their ceilings sag a little (4.5 and
  9 mm³ by the strict measure, normal for holes that size).
- 10 and 16 mm holes keep most of their support.
- Sphere, T, both vases and the vase on a foot are unchanged.
- **Recommendation:** try 5–7 mm for parts with bolt holes.
- Added to the app (Supports section, with a note), the profiles, the README and the
  CLI. Test: `small_holes_can_skip_support`.

**CLI bug fixed: option order mattered.** `--preset` and `-c` replaced the settings
when they were read, so `part.stl --supports --preset speed` silently dropped the
supports. A CR30 project's saved profile was applied after every option too, so
`plate.3mf --supports` or `--walls 5` was ignored. Now the base settings are picked
first (the project's profile, then `-c`, then `--preset`), and every other option is
applied on top, whatever the order. An unknown preset is now an error instead of
silently meaning "standard". New test file `crates/cr30-cli/tests/cli.rs` runs the
real binary: option order, options on top of a project, and a bad preset.

Also: the app's support note now says supports can stand on the model's floor
inside a cavity.

## 09:15 UTC: 26–35% faster, same output to the byte

I timed every step of a CLI run on the 160k-triangle torus (new `CR30_TIMING=1`
marks in the CLI and in the early pipeline steps), with 1 and 4 threads.

- **Toolpaths** scale almost perfectly: 2.36 s on 1 thread, 0.56 s on 4.
- **Three steps ran on one thread and took a third of the run:**
  - mesh repair: 300 ms
  - G-code writing: 256 ms
  - self-check: 125 ms

  On a Windows PC with 8–16 threads they would be most of the wait.

**What changed:**
- **Mesh repair: 300 → 59 ms.** It built four hash maps of edge lists (one `Vec`
  per edge), then walked them with lookups. Now one edge table is built with a
  parallel sort, and each triangle knows where its three edges sit in it, so the
  winding and shell walks look neighbours up directly. The order of triangles on
  each edge matches the old lists, so the walks visit triangles in the same order.
  `Mesh::open_edges` uses the same table.
- **G-code writing: 256 → ~110 ms.** Float formatting (`{:.3}`) and a temporary
  `String` per move line were most of it. A small fixed-point writer now appends
  numbers straight into the output. Within 1e-6 of a rounding tie it hands the
  value to the standard formatter, so the digits are identical. A test checks this
  on 1.2 million values at 0–5 decimals: ties, -0.0, NaN, infinities.

**Proof the output didn't change:** I built the last commit (716fede) separately and
sliced every test model and all 24 broken files three ways (plain; supports; arcs +
Marlin + scarf). G-code and messages are byte-identical in all 117 runs. Full test
suite passes, and 35/35 self-check runs pass.

| best of 3 | before | after |
|---|---|---|
| torus (160k triangles) | 1.48 s | 1.09 s |
| sphere (89k) | 0.70 s | 0.53 s |
| sample part | 0.10 s | 0.08 s |
| tall part | 0.11 s | 0.07 s |

Not changed, on purpose: the wall offsets. In the profile, `i_overlay`'s
intersection solver accounts for most of them, and that cost comes from the number
of contour vertices, not from repeated calls: each island needs each offset once.
Coarser contours would be faster but cost surface accuracy, which isn't worth it.

## 10:05 UTC: skins filled along their strips: fewer gaps, shorter prints

**New measure.** `coverage()` and `skin_gaps()` in `tests/support_quality.rs`, with
ignored tables: `coverage_table`, `overlap_table`, `skin_gap_table`. They draw every
line at its real width and measure what part area is left uncovered.

- At 100% infill, even a plain cube was 0.6% gaps.
- A picture of one layer showed why. On a belt printer, every tilted layer cuts the
  part's level top and bottom faces, so each layer has a narrow skin strip (~1 mm)
  along them. That strip was filled with 45° lines: ~30 tiny zig-zags across an
  18 mm strip, a turn every 0.6 mm, with a triangle of gap at each end against the wall.

**Fixes:**
1. At 100% infill, the skin strips and the rest were filled as two regions with a
   band between them. Now it's one region (`layers.rs`).
2. Solid islands up to ~8 lines wide are filled by the variable-width wall generator
   (`solid_fill` in `layers.rs`): lines follow the strip at whatever width fits it
   exactly. A 1 mm strip is now one loop of two long lines. Wider islands keep 45°
   lines, unchanged.

Results:

| | before | after |
|---|---|---|
| skin gaps, cube (mm³) | 66 | 43 |
| skin gaps, sphere | 47 | 32 |
| skin gaps, vase with cone roof | 185 | 98 |
| skin gaps, vase on its side | 62 | 12 |
| print time, cube | 16m 27s | 15m 41s |
| print time, wide part | 21m 03s | 18m 14s |
| print time, tall part | 59m 30s | 57m 30s |
| print time, sphere | 59m 12s | 57m 34s |

(The gap numbers include the planned open space beside sparse infill; compare
before with after, not with zero.)

These gaps are inside the part. On a 45° belt the visible top face is made by the
outer walls' edges, so this is about strength, sealing and print time, not looks.

**Cost:** slicing is 8–14% slower on big models, and ~40–60 ms on small ones (the
wall generator's thin-section analysis). Worth it for prints minutes shorter.

**Considered and left alone:** raising the infill/wall overlap (15% → 35% closes most
remaining V-gaps on a cube). It puts noticeably more plastic into the innermost wall
for internal gaps that don't show, so I kept 15%.

**Checks:**
- New test `skin_strips_are_filled_along_their_length`: fails on the old code (mean
  solid segment 0.70 mm), passes now.
- Full test suite passes; 35/35 self-check runs pass.
- Random sweep seed 303: 100 runs, 0 failures (3 correct "too big" refusals). Seeds
  101 and 202 (240 runs, before this change) were also clean.

## 13:29 UTC: no more empty middles in thin walls

**Problem found:** the variable-width walls left *nothing at all* down the middle of
any section exactly 1.5, 3.5, 5.5… lines thick (0.68, 1.58, 2.48, 3.38 mm with the
0.45 mm line). A sweep of strip widths showed 0% filled at 0.68 mm, 53% at 1.58 mm,
and 70–83% at the others. Two rules disagreed right at those thicknesses: the next
loop only fits from 1.5 lines up, but the centre line was told "an even number of
lines fits here, the loops will cover it". So neither printed. This hits ordinary
thin walls as well as skin strips; it caused the 16 mm² hole next to the 6 mm
hole in the test block.

**Fixes (walls.rs):**
- The line count now asks whether the loop that would make it even really exists at
  that spot, and uses one line less plus a centre line where it doesn't.
- Loops and centre lines measure thickness the same way (rays straight across), so
  they agree near the boundaries.
- Infill takes over only where the part is thick enough *and* inside the infill
  region. The region's sharp tips are no longer mitred millimetres past where infill
  fits: a fin tapering from 0.3 to 3.6 mm had a 1.4 mm² hole where loops, centre line
  and infill all thought another one covered it.
- The medial axis is cut further out, so its bent end lies inside the infill.

**Also (slice.rs):** sliver holes in a slice under 0.05 mm wide (polygon round-off
where two faces almost touch) are closed. One 0.02 mm-wide "hole" in the vase on its
side made the walls loop around it and left 9 mm² empty.

| at 100% infill | before | after |
|---|---|---|
| vase on its side, gaps (mm³) | 253 | 10 |
| vase with cone roof | 235 | 126 |
| block with 6 mm hole | 59 | 56 |
| …its worst layer (mm²) | 16.3 | 3.3 |
| cone on its tip | 49 | 46 |
| other test shapes | same | same |

Plastic outside the part is unchanged (within 0.5 mm³). Print times change by
seconds.

**Cost:** torus and long parts slice at the same speed; the sphere is ~70 ms slower
(its skin strips are all thin sections).

**Checks:**
- New tests: `strips_of_every_thickness_are_filled` (every thickness 0.5–3.5 mm in
  0.02 mm steps, plus the exact boundaries, for 2–4 walls), `tapered_fins_have_no_holes`
  (1–4 walls), `sliver_holes_are_closed`, and `solid_parts_have_no_big_gaps`
  (whole-model; fails on the old code with 253 mm³).
- Full test suite passes; 35/35 self-check runs pass.
- Random sweep seed 404: 100 runs, 0 failures (8 correct "too big" refusals).

## 13:58 UTC: sharp corners no longer spike out of offsets

**Problem found:** every outline offset (walls, infill regions, brims) used a mitre
join that only gave up on corners sharper than ~34°. Anything a bit blunter, like
the ends of a thin sliver hole or a pointed tip of the part, grew a spike up to
~3× the offset distance long. Two visible effects:
- Outer walls poked out past sharp corners of the part (plastic outside the model).
- At the bottom of the domed vase, a 4.7 × 0.3 mm sliver hole's spikes carved the
  infill region away on both sides of it: 9 mm² of that layer got nothing.

**Fix (geom.rs):** corners sharper than ~86° are cut off about one offset distance
past the corner, close to where a true round offset reaches. Square and blunter
corners stay exactly sharp, so boxes come out identical.

**Also (layers.rs):** solid infill islands that are wide on average but have narrow
stretches (rings, curved bands) now get loops that follow those stretches, instead
of straight lines that leave a gap on each side where they run along one.

| at 100% infill | before | after |
|---|---|---|
| vase with cone roof, gaps (mm³) | 126 | 111 |
| …its worst layer (mm²) | 9.5 | 5.7 |
| …plastic outside the part (mm³) | 9.3 | 4.2 |
| vase on its side, outside the part | 16.1 | 7.6 |
| cylinder along the belt, outside | 7.3 | 3.1 |
| sphere, outside | 0.49 | 0.22 |
| vase on its side, gaps | 9.8 | 12.8 |
| boxes, cubes, holed block | same | same |

The vase on its side has 3 mm³ more small gaps but a better worst layer and half
the plastic outside it. Slicing speed and print times are unchanged (seconds).

**Checks:**
- New test `sliver_hole_tips_leave_no_gaps` (that vase layer): 8.8 mm² empty with the
  old corner rule, under 1.5 now.
- Full test suite passes; 35/35 self-check runs pass.
- Random sweep seed 505: 100 runs, 0 failures (3 correct "too big" refusals).
- Windows zip in `dist/` rebuilt at 13:30 with the earlier fixes; it will be rebuilt
  again at the end.

## 14:09 UTC: gap fill beside solid infill

**Problem found:** where a curved wall runs nearly parallel to the 45° solid infill
lines, a sliver is left between the last line and the wall: too thin for another
line, too thick to leave empty. On a sphere at 100% infill these slivers were most
of the remaining 92 mm³ of gaps.

**Fix (layers.rs, geom.rs):** after the straight lines are laid, the slicer works out
what they don't cover (a new `geom::stroke` gives the area each line really covers)
and fills any sliver wider than ~0.2 lines with a single line of its own, varying
in width to match (the same centre-line generator the thin walls use). Sparse infill
is left alone; its open space is on purpose.

| at 100% infill, gaps (mm³) | before | after |
|---|---|---|
| sphere | 92 | 37 |
| cylinder along the belt | 118 | 56 |
| cone on its tip | 46 | 27 |
| vase with cone roof | 111 | 69 |
| vase on a foot | 121 | 74 |
| boxes, holed block, T | same | same |

Worst single layers roughly halve too (sphere 5.3 → 2.0 mm²). Plastic outside the
part is unchanged (within 0.4 mm³). Slicing speed and print times are unchanged.
At normal infill, skin gaps on the cone-roof vase drop 98 → 67 mm³; the rest stay
about the same.

**Checks:** full test suite passes (the sphere is now in `solid_parts_have_no_big_gaps`,
limit 60 mm³); 35/35 self-check runs pass; random sweep seed 606: 100 runs, 0 failures
(8 correct "too big" refusals).

## 14:15 UTC: OBJ models open

Many models on Printables and Thingiverse come as OBJ, so the slicer now opens them
alongside STL and 3MF: in the app (Open dialog, drag and drop) and on the command line.
It reads vertices and faces in all four index styles (`7`, `7/1`, `7//3`, `7/1/3`),
negative (counted-back) indices, faces with more than three corners, and continued
lines. Normals, textures, materials and groups are ignored. Units are millimetres.
A face that points past the vertices gives an error naming the line; a file with only
points or lines says so. A 30 mm sphere written as an OBJ of quads slices and passes
the self-check. New test: `obj_files_load`. Full suite passes.

## 17:41 UTC: belt-aware auto orient

New **Auto orient** (button in the object panel and its right-click menu; `--orient`
on the command line). On a 45° belt, a face needs support when it points back against
the build direction (forward along the belt and up) more steeply than the support
angle. A flat ceiling is only 45° off and prints without support, but a face pointing
down *and* back at the nozzle doesn't. The new `orient` module tries each axis and the
12 largest flat faces turned down, each in eight 45° turns about the vertical. It skips
stances that don't fit across the belt or under the gantry, then picks the one with
the least support, weighted by how high it sits (taller columns cost more), plus a
penalty for less than 150 mm² of footing on the belt. The part stays as it is unless
turning it is clearly better.

Checked against the real slicer (support on, filament and print time):

| model | as it was | after auto orient |
|---|---|---|
| ramp, slope facing down-back | 1.89 m, 21m 45s | 1.05 m, 12m 4s (no support) |
| overhang test part | 2.51 m, 31m 55s | 1.15 m, 16m 47s |
| T-shape | 2.89 m, 32m 58s | 1.10 m, 16m 46s |
| tall part | 3.83 m, 57m 23s | 3.48 m, 26m 56s |
| torus stood on edge | 17.29 m, 2h 57m | 13.17 m, 2h 12m (laid flat) |
| sample bar stood up (250 mm, too tall) | refused | 4.51 m, 1h 25m |
| torus / sphere / thin wall / long bar as they were | | left alone |

**Mistake caught on the way:** the first version scored face area only, and turned the
flat torus on edge (less face area, but its overhangs then sit high, so real support
grew 13.2 → 15.8 m). Weighting by height fixed it. Another test caught "already stands
well" for a part too big every way round; that now says so.

**Known limit:** the face rule doesn't see the thin line of support a ceiling needs
along its leading edge. One stance it keeps (the overhang part rotated x:−90) prints in
21 min where its best takes 17.

Also: the object panel's Lay flat / Along belt / Duplicate / Reset buttons now fill the
panel width (they were text-width).

**Checks:** 7 new orient tests and a CLI test; full suite passes; 35/35 self-check runs.
- 17:44: **Auto orient every object** in the plate's ··· menu: turns each object that
  benefits, then re-arranges the plate, as one undo step; says how many were turned and
  whether any are too big every way round. Tried in the app with a T-shape, the ramp and
  the overhang part: all three turned and the plate re-arranged.

## 18:15 UTC: fuzzing the file loaders found a crash

New test file `fuzz_inputs.rs`: thousands of mangled versions of good STL (binary and
text), OBJ, 3MF and G-code files (bytes flipped, cut short, chunks dropped or
repeated, "nan"/"1e308" spliced in, pure garbage) go through the loaders, repair, the
G-code preview importer and the self-check. Not one crash in ~12,000 files.

A second test takes the mangled meshes that still load **all the way through slicing**
and the self-check. A long run (6,000 meshes) found a real crash. A 690-byte STL with one
vertex flipped to 668 m down the belt made the slicer plan millions of layers and
abort on a 28 GB allocation. In the app that would close the window with no message.
Wrong units (a model in micrometres) would do the same.

**Fix:** a single part longer than 5 m along the belt, or a whole run (copies included)
longer than 30 m, is refused up front with a message pointing at units or a stray
point. The run check comes before the copies are made, so `--copies 100000` can't fill
memory first. The app also warns on load, before you slice.

After the fix: 6,000 meshes (seed 77) gave 2,286 sliced and 455 refused, and 8,000
(seed 4242) gave 2,852 sliced and 615 refused. No crashes, and every sliced one passed
its G-code self-check. The default test runs 240 (2 s); `FUZZ_N` and `FUZZ_SEED` set a
long run.

## 18:36 UTC: settings fuzzing: validator, ASA preset, reversed belt

Survey: each of the 98 numeric settings set to 0, -1, 1e-6, 1e6, NaN and inf, one at a
time, sliced by the CLI under a 3 GB memory cap, 564 runs in all. **75 went wrong:**

- 13 panics (NaN or inf widths inside the geometry library, layer height 0).
- 7 out-of-memory aborts (line width 1e-6, 1e6 walls).
- 55 that wrote G-code failing its own self-check (zero speeds giving F0, flow ratio
  1e6, temperature 0).

**Fix:** `Settings::problems()` checks every number against a wide range. The machine
limits match the self-check's (220 mm X, 240 mm gantry, 250 °C Klipper / 260 °C Marlin),
and sizes are scaled to the nozzle (layer height 0.04 mm up to the nozzle size, line widths
0.5 to 2.5 nozzles). Slicing refuses with the setting named ("Layer height
(layer_height) is 0; it must be 0.04 to 0.4 mm"). Per-object overrides are checked too,
and the app shows the problems on the plate before you slice. Survey after the fix: 486
refused, 77 OK, 0 crashes.

**Real bugs this found in shipped settings:**

1. **The Generic ASA preset asked for 255 °C** on a printer limited to 250 °C, so choosing
   ASA on the default Klipper setup gave G-code that failed its own self-check. It is
   now 250 °C (ASA's range is 240–260 °C).
2. **A reversed belt (`belt_direction = -1`) was broken by the stock start and end G-code.**
   Their fixed `G1 Z3` and `G1 Z20` rolled the belt *back* into the purge line and the
   finished part. New placeholders `{purge_advance}` and `{roll_out}` follow the belt's
   direction and scale. The defaults and all 8 shipped profiles use them, and stored copies
   of the old defaults are upgraded on load. Normal-belt motion is byte-identical; only the
   comment spacing changed.

`extreme_settings_never_crash_or_hang` (in `fuzz_inputs.rs`) now changes one or two
settings at a time, half to values no profile should have and half across the usual
range, and slices each in a thread with a time limit. 9,000 cases over three seeds: about
2,100 accepted by the validator, all sliced and passed the self-check, and the rest
refused.

## 18:50 UTC: odd models: thin pins print, empty output refused

New `tests/odd_models.rs` covers 20 valid but odd models: a 0.3 mm cube, a 0.05 mm
wall, a zero-thickness sheet, a full-width plate, a 1 m rail, a tall spike, overlapping
cubes, a sealed cavity, every face twice, an inside-out cube, 225 separate parts, a lone
triangle, a cube missing its lid, a floating part, an 8k-face sphere, a 0.6 mm pin, a
180 mm disc, a tilted cube and a model a kilometre from the origin. Each must slice
cleanly or be refused with a reason. No crashes, but two came out silently wrong:

1. **Pins 0.5 and 0.6 mm across printed nothing.** Each tilted layer cuts such a pin into a
   0.6 × 0.85 mm blob: too small for a loop, and its medial axis is shorter than the
   one-line minimum, so it was dropped. This is exactly the fine detail on miniatures
   (spears, antennae). New fallback: an island that got no extrusion at all, but is at
   least one minimum line wide, gets one short line along its long axis, sized to its
   area. Pins now print at 86–89% of their solid volume, the same as 0.8–1 mm pins with
   real walls (82–87%). The standard models are unchanged (same filament, time and move
   count), so it only fires where nothing printed before.
2. **A 0.05 mm wall "sliced" to an empty file.** It is now refused: "Nothing to print:
   the model is thinner than the thinnest line the nozzle can lay (0.2 mm) everywhere."

Checked and fine: a sealed cavity (inner shell facing inward) prints as a cavity, with
walls and skins around the void.

## 19:00 UTC: faster grid supports

Timing the support stage: with grid supports (the default) on, `generate_grid` was about
870 ms of the torus's 1.75 s, all in one sequential layer-by-layer pass of about 17
boolean operations per layer. Only the carried column depends on the layer before; the
side-gap keep-out and the clean-up of what gets printed don't. Those now run for all
layers in parallel after the sequential pass, and the contact zones are worked out in
parallel beforehand. **The G-code is byte-identical** on the torus, sphere, overhang
part, T-shape, ramp, tall part and pin. Torus with supports: 1.73–1.89 s down to
1.41–1.55 s (about 19% less). Sphere: 0.63–0.71 s down to 0.57–0.62 s.

## 19:13 UTC: Sonic Pad address: accept what users paste

`base_url` (used for upload and every monitor request) broke on an address pasted from
the browser. `http://192.168.1.5/#/` became `http://192.168.1.5/#:7125`, so every request
went to the web UI on port 80: the connection test reported "unknown" and uploads failed.
A path after the host, a login, or a bracketed IPv6 address broke it the same way. It
now keeps only the scheme, host and port (adding Moonraker's 7125 when no port is
given), with unit tests for each form.

Checked end to end against a mock Moonraker (a small Python server that parses the
multipart upload). `127.0.0.1`, `http://127.0.0.1/#/` and `127.0.0.1:7125/server` all
connect ("ready") and upload with root=gcodes and print=true. The file name
`test part (1).gcode` arrives as `test_part__1_.gcode`.
Decision: performance work on walls stopped here. An exact shortcut that skips the
thin-zone opening fires on 0% of torus and sphere islands (their tilted cuts really do
have thin crescents) and saved nothing measurable on boxy parts, so it was reverted.
Walls are now bound by the offset library's speed.

## 19:24 UTC: Sonic Pad errors in plain words

Moonraker explains every failure in its JSON reply. The app was throwing that away and
showing "http status: 503". It now shows what Moonraker said, everywhere it talks to the
printer (connection test, upload, queue, pause/resume/cancel, speed, monitor):

- Sonic Pad on, Klipper down: "the Sonic Pad says: Klippy Host not connected".
- A file that is printing: "the Sonic Pad says: File currently in use".
- Can't connect at all: "nothing answers at 192.168.1.5:7125: is that the Sonic Pad, and
  is Moonraker running?", or "can't find …" / "didn't answer in time".
- An address that isn't Moonraker: "… isn't Moonraker (no such page): check the address
  and port".

**Test** used to say "Connected (Klipper is shutdown)" in green. A Klipper that is up but
not ready (printer off, MCU shut down, config error) now gives an amber warning with
Klipper's own message, folded onto one line. The Device card said **"Ready for the next
print."** while showing an ERROR state. It now says Klipper has stopped and that
FIRMWARE_RESTART is needed once the cause is fixed. A cancelled print asks you to clear
the belt.

The webcam snapshot link also uses the shared address parser, so https and IPv6 work.

`tools/mock_moonraker.py` stands in for the Sonic Pad: one port per situation (ready,
Klipper disconnected, shutdown, upload refused, not Moonraker). The two ignored live
tests in `upload.rs` pass against it. The app was checked against it too: the pasted
address `http://127.0.0.1:7127/#/` connects, and the shutdown state shows correctly.

Note (19:30): the times in the headings above were wrong, running up to an hour ahead of
the clock. They are now corrected to each change's commit time. From here on they come
from `date`.
- 19:31: rebuilt `dist/cr30-slicer-windows.zip` (untracked) with everything through fc573a7:
  both exes, README and the 8 profiles with the new belt placeholders.

## 19:45 UTC: batches no longer warn about supports on the model

Batch production check (T-shape, 1 to 200 copies): slicing scales linearly (40 ms per
copy with grid supports, ~370 ms per copy with trees and the app's settings) and every
G-code passes the self-check. 200 copies: 8.6 s, 800 MB peak in the CLI.

Found: any batch of 5 or more copies with tree supports warned "Some supports stand on
the model itself", though one copy didn't. The check adds up support plastic touching the
model over the whole plate against a fixed 5 mm³; one T-shape touches 1.35 mm³ (a 2 × 0.3 mm
strip where a branch brushes the stem), so 4 copies crossed the line. The limit is now 5 mm³
per object. I tried tightening the measure itself (shrinking or opening the contact zone),
but a shrink also hides the real cavity cases in `warns_about_supports_on_the_model`, so I
kept the measure. The test now also slices 4 tree-supported cones on their tips (2.7 mm³ each)
and fails without the fix.

## 23:50 UTC: big batches: half the memory, same G-code

Batch of 50 T-shapes with the app's own settings (tree supports, gyroid, 3 walls):
- Memory: the CLI peaked at 1.97 GB; 1.5 GB of that appeared during tree supports, while
  slicing itself used 27 MB. Cause: `geom::convex_hull` reserved room for twice its input
  points (often 200+) for a result of ~17 points, and tree supports keep ~876k of these hulls
  at once. Trimming each hull once built gives a peak of 0.89 GB. In the app, slicing the same
  batch now adds about 0.5 GB instead of 1.7 GB (peak 1.17 GB vs 2.29 GB under software GL).
  The G-code is byte-identical on the 50-copy batch and on T-shape, torus and sphere with grid
  and tree supports.
- Speed: left alone, deliberately. 50 copies take ~57 s with trees, about 1.1 s per copy, and
  time grows linearly with the number of copies. Of that, about 12 s is cutting branches into
  layers (already parallel), about 13 s is the pass that keeps only branches resting on
  something (each layer depends on the one before, so it can't be split), and about 25 s is
  toolpaths (already parallel). The only big win would be slicing one copy and repeating it,
  but copies share layers at the slant, so that is a redesign, not a safe fix. With grid
  supports a copy costs about 40 ms.

## 00:17 UTC (Dec 23): finished state

Final checks on 4fad456 plus this README note:
- `cargo test --release --workspace`: all pass (core 93 + 1 ignored, cli 4, determinism,
  fuzz 6, odd models, profiles, support quality 10, GUI 6). No build warnings.
- Slow ignored tests: support quality tables 9/9 pass. Live Sonic Pad tests against
  `tools/mock_moonraker.py` 2/2 pass (`CR30_MOCK=1 CR30_MOONRAKER=127.0.0.1`).
- Self-check run (35 G-code files: Klipper and Marlin, every material, every calibration
  print, supports, trees, arcs, adaptive layers, scarf, brims, copies, multi-object):
  35/35 pass.
- README: big batches with tree supports cost about 1 s per copy; added under Limitations.
- `dist/cr30-slicer-windows.zip` (untracked) rebuilt at 00:16: both exes, README, 8 profiles.
  It's cross-compiled here; there is no Windows machine or Wine to start it on.

Still needs a person:
- A real print on the CR-30. The supports redesign, thin pins, scarf seams and the
  reversed-belt moves are checked by measurement and the self-check, not on a printer.
  Follow "A safe first test" in the README.
- Start the Windows build on Windows once (it has only been cross-compiled and tested on Linux).
- Point the app at the real Sonic Pad: only the mock server has been tested.
- The branch has not been merged; merge, PR and release are left to you.
