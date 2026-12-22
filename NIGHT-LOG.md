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
