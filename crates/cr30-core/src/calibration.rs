//! Calibration prints for the CR-30.
//!
//! On a belt, layers are planes tilted at the gantry angle, so instead of a
//! tower that changes with height, each test is a row of blocks along the
//! belt. Each block's front and back faces lean at the gantry angle, which
//! makes every block exactly a run of layers: a setting that changes between
//! blocks changes cleanly. Block 1 is printed first and is the one at the
//! front of the print (it comes off the belt first).

use crate::mesh::Mesh;
use crate::pipeline::{BeltChange, Plate, PlateObject};
use crate::settings::{Firmware, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibrationKind {
    /// Flow ratio: a row of slabs across the belt, each with its own flow.
    Flow,
    /// Pressure advance (Klipper) / linear advance (Marlin): thin-walled boxes.
    PressureAdvance,
    /// Temperature: arches with an overhanging top, one temperature each.
    Temperature,
    /// Retraction length: pairs of pillars; stringing shows between them.
    Retraction,
    /// Gantry angle and belt scale: a square frame standing up.
    BeltAngle,
}

impl CalibrationKind {
    pub fn all() -> [CalibrationKind; 5] {
        [
            CalibrationKind::Flow,
            CalibrationKind::PressureAdvance,
            CalibrationKind::Temperature,
            CalibrationKind::Retraction,
            CalibrationKind::BeltAngle,
        ]
    }
    pub fn label(&self) -> &'static str {
        match self {
            CalibrationKind::Flow => "Flow ratio",
            CalibrationKind::PressureAdvance => "Pressure advance",
            CalibrationKind::Temperature => "Temperature",
            CalibrationKind::Retraction => "Retraction",
            CalibrationKind::BeltAngle => "Belt angle & scale",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "flow" => Some(CalibrationKind::Flow),
            "pa" | "pressure" | "pressure-advance" | "la" => Some(CalibrationKind::PressureAdvance),
            "temp" | "temperature" => Some(CalibrationKind::Temperature),
            "retract" | "retraction" => Some(CalibrationKind::Retraction),
            "belt" | "angle" | "belt-angle" => Some(CalibrationKind::BeltAngle),
            _ => None,
        }
    }
}

pub struct Calibration {
    pub plate: Plate,
    /// What to print, what to look for and how to read the result.
    pub instructions: String,
    /// The value each variant prints with, in print order (empty for the
    /// belt test, which is measured instead).
    pub values: Vec<f64>,
}

impl CalibrationKind {
    /// One-line summary for a calibration screen.
    pub fn summary(&self) -> &'static str {
        match self {
            CalibrationKind::Flow => "Seven slabs print side by side across the belt, each with a slightly different flow. Pick the one whose top is smooth, with no gaps and no ridges.",
            CalibrationKind::PressureAdvance => "Thin-walled boxes print one after another down the belt, each with more pressure advance. Pick the box with the sharpest, most even corners.",
            CalibrationKind::Temperature => "Arches print one after another down the belt, hottest first. Pick the coolest one that still has strong walls and a clean overhang.",
            CalibrationKind::Retraction => "Pairs of pillars print down the belt, each pair with a longer retraction. Pick the shortest retraction that leaves no strings.",
            CalibrationKind::BeltAngle => "A 40 mm square frame. Measure its two diagonals and its length along the belt, and the slicer works out your real gantry angle and belt scale.",
        }
    }
    /// How a variant's value is shown.
    pub fn format_value(&self, v: f64) -> String {
        match self {
            CalibrationKind::Flow => format!("{v:.2}"),
            CalibrationKind::PressureAdvance => format!("{v:.3}"),
            CalibrationKind::Temperature => format!("{v:.0}°"),
            CalibrationKind::Retraction => format!("{v:.1} mm"),
            CalibrationKind::BeltAngle => format!("{v:.2}"),
        }
    }
}

/// An upright box standing on the belt, `len` long along it. Its first
/// layers are thin slivers at its bottom front edge, so it grows up from the
/// belt like any part. It covers the layers from belt position `y0` to
/// `y0 + len + height · cot θ` (see [`layer_block_span`]).
///
/// (Front and back faces leaning along the layers, as before, made the whole
/// front face the first layer, printed in mid-air with only its bottom edge on
/// the belt: every test piece started as a blob.)
pub fn layer_block(x0: f64, width: f64, y0: f64, len: f64, height: f64, _gantry_deg: f64) -> Mesh {
    let x1 = x0 + width;
    let y1 = y0 + len;
    let v = vec![
        [x0, y0, 0.0],
        [x1, y0, 0.0],
        [x1, y1, 0.0],
        [x0, y1, 0.0],
        [x0, y0, height],
        [x1, y0, height],
        [x1, y1, height],
        [x0, y1, height],
    ];
    let t = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 1, 5],
        [0, 5, 4],
        [1, 2, 6],
        [1, 6, 5],
        [2, 3, 7],
        [2, 7, 6],
        [3, 0, 4],
        [3, 4, 7],
    ];
    Mesh { vertices: v, triangles: t }
}

/// Belt length (layers) covered by a [`layer_block`] `len` long.
pub fn layer_block_span(len: f64, height: f64, gantry_deg: f64) -> f64 {
    len + height / gantry_deg.to_radians().tan()
}

fn cuboid(x0: f64, y0: f64, z0: f64, size: [f64; 3]) -> Mesh {
    let mut m = Mesh::cube(size);
    m.translate([x0, y0, z0]);
    m
}

/// Lay out `values.len()` blocks along the belt. `make` builds block `k`
/// starting at belt position y; a change is placed at the start of each.
fn row<F>(s: &Settings, n: usize, block_len: f64, gap: f64, height: f64, mut make: F) -> (Vec<Mesh>, Vec<f64>)
where
    F: FnMut(usize, f64) -> Mesh,
{
    // An upright block covers more layers than its length: its top is
    // printed `height · cot θ` further along the belt than its bottom.
    let span = layer_block_span(block_len, height, s.printer.gantry_angle);
    let start = 1.0;
    let mut meshes = Vec::new();
    let mut at = Vec::new();
    for k in 0..n {
        let y = start + k as f64 * (span + gap);
        meshes.push(make(k, y));
        // switch in the gap before the block, so the whole block gets it
        at.push(if k == 0 { f64::MIN } else { y - gap * 0.5 });
    }
    (meshes, at)
}

/// Two identical bars side by side in the middle of the belt, one with plain
/// infill and one with wavy infill, to compare by snapping them.
pub fn wavy_test(s: &Settings) -> Calibration {
    let bed = s.printer.bed_width;
    let g = s.printer.gantry_angle;
    let (w, len, h, gap) = (16.0, 60.0, 16.0, 8.0);
    let mut plate = Plate::default();
    for (k, wavy) in [false, true].into_iter().enumerate() {
        let x0 = bed * 0.5 - w - gap * 0.5 + k as f64 * (w + gap);
        let name = if wavy { "Wavy infill" } else { "Plain infill" };
        let mut o = PlateObject::new(name.to_string(), layer_block(x0, w, 1.0, len, h, g));
        o.overrides.wavy_infill = Some(wavy);
        o.overrides.wall_count = Some(2);
        o.overrides.top_layers = Some(3);
        o.overrides.bottom_layers = Some(3);
        o.overrides.infill_density = Some(0.2);
        plate.objects.push(o);
    }
    let instructions = format!(
        "Wavy infill test: two identical {len:.0} x {w:.0} x {h:.0} mm bars side by side along the belt, \
         2 walls and 20% infill. The one on the X=0 side (left, facing the printer) has plain infill, \
         the other wavy infill. Once cool, snap each one the same way (over a table edge, or in a vice) \
         and compare how hard they were to break and how the break looks."
    );
    Calibration { plate, instructions, values: Vec::new() }
}

pub fn build(kind: CalibrationKind, s: &Settings) -> Calibration {
    let g = s.printer.gantry_angle;
    let bed = s.printer.bed_width;
    let mut plate = Plate::default();
    let mut text = String::new();
    let mut values = Vec::new();
    match kind {
        CalibrationKind::Flow => {
            let f0 = s.material.flow_ratio;
            let n = 7;
            // One after another along the belt in the middle, not side by
            // side: seven slabs across the belt put ~150 mm of line on the
            // belt every layer, and any unevenness across it makes the nozzle
            // knock (seen on a CR-30).
            let (w, len, gap, h) = (20.0, 12.0, 5.0, 3.0);
            let x0 = ((bed - w) * 0.5).max(0.0);
            let span = layer_block_span(len, h, g);
            text += "Flow ratio: seven slabs one after another along the belt, each printed with a \
                     different flow. Compare their flat tops once cool:\n";
            for k in 0..n {
                let f = ((f0 + (k as f64 - 3.0) * 0.03) * 1000.0).round() / 1000.0;
                let y = 1.0 + k as f64 * (span + gap);
                let mut o = PlateObject::new(format!("Flow {f:.3}"), layer_block(x0, w, y, len, h, g));
                o.overrides.flow_ratio = Some(f);
                values.push(f);
                o.overrides.top_layers = Some(4);
                plate.objects.push(o);
                text += &format!("  slab {} (counting from the first off the belt): flow {f:.3}\n", k + 1);
            }
            text += "Pick the slab whose top is smooth with no gaps between lines and no ridges or \
                     shine from excess plastic, and set the material's flow ratio to its value. \
                     Run it again centred on the new value for a finer result.";
        }
        CalibrationKind::PressureAdvance => {
            // A Bowden tube needs roughly ten times the pressure advance of a
            // direct drive, so the test spans a much wider range.
            let (start, step, n, cmd) = match (s.printer.firmware, s.printer.bowden) {
                (Firmware::Klipper, false) => (0.0, 0.01, 11, "pressure advance"),
                (Firmware::Klipper, true) => (0.0, 0.1, 11, "pressure advance"),
                (Firmware::Marlin, false) => (0.0, 0.02, 11, "linear advance K"),
                (Firmware::Marlin, true) => (0.0, 0.15, 11, "linear advance K"),
            };
            let (meshes, at) = row(s, n, 5.0, 2.0, 7.0, |_, y| layer_block((bed - 30.0) * 0.5, 30.0, y, 5.0, 7.0, g));
            text += &format!(
                "Pressure advance: {n} thin-walled boxes printed one after another along the belt, \
                 each with its own {cmd}. Look at the corners of each box:\n"
            );
            for (k, (m, a)) in meshes.into_iter().zip(at).enumerate() {
                let v = ((start + step * k as f64) * 10000.0).round() / 10000.0;
                values.push(v);
                let mut o = PlateObject::new(format!("PA {v:.3}"), m);
                o.overrides.wall_count = Some(1);
                o.overrides.infill_density = Some(0.0);
                o.overrides.top_layers = Some(0);
                o.overrides.bottom_layers = Some(0);
                plate.objects.push(o);
                plate.changes.push(BeltChange { at: a, pressure_advance: Some(v), label: format!("{cmd} {v:.3}"), ..Default::default() });
                text += &format!("  box {}: {v:.3}\n", k + 1);
            }
            text += "Too little: corners bulge and the line thins just after them. Too much: corners \
                     are rounded or have gaps. Pick the box with the sharpest, even corners and put \
                     its value in the material's pressure advance.";
        }
        CalibrationKind::Temperature => {
            let hi = (s.material.nozzle_temp / 5.0).round() * 5.0 + 15.0;
            let n = 7;
            let (len, gap, h) = (6.0, 3.0, 11.0);
            let x0 = (bed - 34.0) * 0.5;
            let (meshes, at) = row(s, n, len, gap, h, |_, y| {
                // two pillars and an overhanging top: stringing, overhangs and bridging
                let mut m = layer_block(x0, 7.0, y, len, h, g);
                m.append(&layer_block(x0 + 27.0, 7.0, y, len, h, g));
                // The lid sits on top of the pillars, front and back flush with them.
                let top = 3.0;
                let mut lid = layer_block(x0, 34.0, y, len, top, g);
                lid.translate([0.0, 0.0, h - top]);
                m.append(&lid);
                m
            });
            text += "Temperature: arches printed one after another along the belt, hottest first. \
                     Each has two pillars (look for strings between them) and a top that overhangs \
                     the gap (look for sagging and rough undersides):\n";
            for (k, (m, a)) in meshes.into_iter().zip(at).enumerate() {
                let t = hi - 5.0 * k as f64;
                values.push(t);
                plate.objects.push(PlateObject::new(format!("{t:.0} °C"), m));
                plate.changes.push(BeltChange { at: a, nozzle_temp: Some(t), label: format!("{t:.0} °C"), ..Default::default() });
                text += &format!("  arch {}: {t:.0} °C\n", k + 1);
            }
            text += "Pick the coolest arch that still has strong, glossy-even walls and a clean \
                     overhang, then set it as the material's nozzle temperature. Hotter flows better \
                     at speed; cooler strings less and overhangs better.";
        }
        CalibrationKind::Retraction => {
            let n = 8;
            let (len, gap, h) = (8.0, 3.0, 10.0);
            let x0 = (bed - 30.0) * 0.5;
            let (meshes, at) = row(s, n, len, gap, h, |_, y| {
                let mut m = layer_block(x0, 5.0, y, len, h, g);
                m.append(&layer_block(x0 + 25.0, 5.0, y, len, h, g));
                m
            });
            text += "Retraction: pairs of pillars printed one after another along the belt, each pair \
                     with a longer retraction. Look at the strings between the two pillars:\n";
            for (k, (m, a)) in meshes.into_iter().zip(at).enumerate() {
                // Bowden: 1..8 mm. Direct drive: 0.2..1.6 mm.
                let r = if s.printer.bowden { 1.0 } else { 0.2 } * (k + 1) as f64;
                values.push(r);
                plate.objects.push(PlateObject::new(format!("Retract {r:.1} mm"), m));
                plate.changes.push(BeltChange { at: a, retract_length: Some(r), label: format!("retract {r:.1} mm"), ..Default::default() });
                text += &format!("  pair {}: {r:.1} mm\n", k + 1);
            }
            text += "Pick the shortest retraction with no strings (wisps that brush off are fine) and \
                     set it as the material's retraction length. Long retractions can clog, so do \
                     not go higher than you need.";
        }
        CalibrationKind::BeltAngle => {
            let (side, bar, w) = (40.0, 6.0, 10.0);
            let x0 = (bed - w) * 0.5;
            let mut m = cuboid(x0, 0.0, 0.0, [w, side, bar]);
            m.append(&cuboid(x0, 0.0, side - bar, [w, side, bar]));
            m.append(&cuboid(x0, 0.0, 0.0, [w, bar, side]));
            m.append(&cuboid(x0, side - bar, 0.0, [w, bar, side]));
            let mut o = PlateObject::new("Belt square 40 mm", m);
            o.overrides.infill_density = Some(0.4);
            plate.objects.push(o);
            text += "Belt angle & scale: a 40 mm square frame standing upright, lying along the belt.\n\
                     Measure, with calipers, on the outside of the frame:\n\
                     \x20 L = length of the bottom edge along the belt (should be 40.00)\n\
                     \x20 d1 = diagonal from the front-bottom corner to the back-top corner\n\
                     \x20 d2 = diagonal from the back-bottom corner to the front-top corner\n\
                     (front = the end that came off the belt first.) Enter them in the calculator: if \
                     d1 and d2 differ, the gantry angle in the printer settings is off; if L is not 40, \
                     the belt scale is.";
        }
    }
    Calibration { plate, instructions: text, values }
}

/// The real gantry angle, from the frame's diagonals (see [`CalibrationKind::BeltAngle`]).
/// `side` is the nominal frame size, `belt_len` the measured bottom edge.
pub fn gantry_angle_from_diagonals(current_deg: f64, side: f64, belt_len: f64, d1: f64, d2: f64) -> f64 {
    let th = current_deg.to_radians();
    // The top edge comes out shifted along the belt by delta.
    let delta = (d1 * d1 - d2 * d2) / (4.0 * belt_len.max(1.0));
    let k = delta / side.max(1.0);
    let c = (th.cos() - k * th.sin()).clamp(-1.0, 1.0);
    c.acos().to_degrees()
}

/// Corrected belt scale from a measured length that should have been `nominal`.
pub fn belt_scale_from_length(current: f64, nominal: f64, measured: f64) -> f64 {
    if measured <= 0.0 { current } else { current * nominal / measured }
}

#[cfg(test)]
mod tests {
    #[test]
    fn wavy_infill_rides_the_belt_within_its_limits() {
        let s = Settings::default();
        let c = wavy_test(&s);
        let r = slice_plate(&c.plate, &s, &|_, _| {}).unwrap();
        let chk = crate::check::check_gcode(&r.gcode, &s);
        assert!(chk.passed(), "{chk}");
        assert!(r.gcode.contains(";WAVY A="));
        // Inside wavy blocks the belt stays within the wave height of the
        // layer, never moves faster than the belt can, and every block ends
        // back at the layer.
        let (mut x, mut y, mut z, mut f) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let (mut layer, mut amp, mut wavy) = (0.0f64, 0.0f64, false);
        let mut moved = 0.0f64;
        for l in r.gcode.lines() {
            if let Some(a) = l.strip_prefix(";WAVY A=") {
                amp = a.trim().parse().unwrap();
                wavy = true;
                continue;
            }
            if l.starts_with(";TYPE") || l.starts_with(";LAYER_CHANGE") {
                if wavy {
                    assert!((z - layer).abs() < 1e-3, "wavy block ended off the layer: {z} vs {layer}");
                }
                wavy = false;
            }
            if !(l.starts_with("G1") || l.starts_with("G0")) {
                continue;
            }
            let v = |c: char| l.split(';').next().unwrap().split_whitespace().find(|w| w.starts_with(c)).map(|w| w[1..].parse::<f64>().unwrap());
            let (nx, ny, nz) = (v('X').unwrap_or(x), v('Y').unwrap_or(y), v('Z').unwrap_or(z));
            if let Some(nf) = v('F') {
                f = nf / 60.0;
            }
            if v('Z').is_some() && v('X').is_none() && v('Y').is_none() {
                layer = nz;
            }
            if wavy && v('X').is_some() {
                assert!((nz - layer).abs() <= amp + 1e-3, "{l}: {} off the layer, wave height {amp}", nz - layer);
                let len = ((nx - x).powi(2) + (ny - y).powi(2) + (nz - z).powi(2)).sqrt();
                if len > 0.0 {
                    assert!(f * (nz - z).abs() / len <= crate::check::BELT_MAX_SPEED + 0.01, "{l}: belt too fast");
                }
                moved = moved.max((nz - layer).abs());
            }
            (x, y, z) = (nx, ny, nz);
        }
        assert!(moved > 0.05, "the wave never reached any height: {moved}");
        // The plain bar has no wavy lines.
        let plain_x = s.printer.bed_width * 0.5 - 4.0;
        assert!(!r.gcode.lines().skip_while(|l| !l.starts_with(";WAVY")).take(3).any(|l| l.starts_with("G1 X") && l[4..].split_whitespace().next().unwrap().parse::<f64>().unwrap() < plain_x));
    }

    use super::*;
    use crate::pipeline::slice_plate;

    #[test]
    fn angle_from_diagonals() {
        // Simulate a printer whose gantry is really at 46° while set to 45°.
        let (th, tr) = (45f64.to_radians(), 46f64.to_radians());
        let k = (th.cos() - tr.cos()) / th.sin();
        let s = 40.0;
        let h = s * tr.sin() / th.sin();
        let d1 = ((s + s * k).powi(2) + h * h).sqrt();
        let d2 = ((s - s * k).powi(2) + h * h).sqrt();
        let a = gantry_angle_from_diagonals(45.0, s, s, d1, d2);
        assert!((a - 46.0).abs() < 0.02, "{a}");
        assert!((gantry_angle_from_diagonals(45.0, s, s, 50.0, 50.0) - 45.0).abs() < 1e-9);
        assert!((belt_scale_from_length(1.0, 40.0, 39.6) - 1.0101).abs() < 1e-3);
    }

    #[test]
    fn blocks_are_layer_aligned() {
        // A block from belt 10, 6 long and 12 tall, covers machine Z 10..28
        // at 45°, and starts on the belt: only its bottom front edge is in
        // the first layer.
        let m = layer_block(0.0, 10.0, 10.0, 6.0, 12.0, 45.0);
        let t = crate::belt::BeltTransform::new(45.0);
        let zs: Vec<f64> = m.vertices.iter().map(|v| t.world_to_machine(*v)[2]).collect();
        let lo = zs.iter().cloned().fold(f64::MAX, f64::min);
        let hi = zs.iter().cloned().fold(f64::MIN, f64::max);
        assert!((lo - 10.0).abs() < 1e-9 && (hi - 28.0).abs() < 1e-9, "{lo} {hi}");
        assert!((layer_block_span(6.0, 12.0, 45.0) - 18.0).abs() < 1e-9);
        for (v, z) in m.vertices.iter().zip(&zs) {
            if (z - lo).abs() < 1e-9 {
                assert_eq!(v[2], 0.0, "first layer must stand on the belt: {v:?}");
            }
        }
    }

    #[test]
    fn every_calibration_slices() {
        let s = Settings::default();
        for kind in CalibrationKind::all() {
            let c = build(kind, &s);
            let r = slice_plate(&c.plate, &s, &|_, _| {}).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert!(r.stats.filament_mm > 50.0, "{kind:?}");
            // Every piece starts on the belt: its first layer is only its
            // bottom front edge, never a face hanging in the air.
            let t = crate::belt::BeltTransform::new(s.printer.gantry_angle);
            for o in &c.plate.objects {
                let lo = o.mesh.vertices.iter().map(|v| t.world_to_machine(*v)[2]).fold(f64::MAX, f64::min);
                for v in &o.mesh.vertices {
                    if (t.world_to_machine(*v)[2] - lo).abs() < 1e-6 {
                        assert!(v[2].abs() < 1e-6, "{kind:?} {}: first layer in the air at {v:?}", o.name);
                    }
                }
            }
            // The test pieces lean with the gantry but never touch.
            assert!(!r.warnings.iter().any(|w| w.contains("overlap")), "{kind:?}: {:?}", r.warnings);
            let changes = r.gcode.matches("; calibration:").count();
            assert_eq!(changes, c.plate.changes.len(), "{kind:?}");
            assert!(!c.instructions.is_empty());
        }
        // temperatures go down block by block
        let c = build(CalibrationKind::Temperature, &s);
        let r = slice_plate(&c.plate, &s, &|_, _| {}).unwrap();
        let temps: Vec<&str> = r.gcode.lines().filter(|l| l.starts_with("M104 S2")).collect();
        assert!(temps.len() >= 7, "{temps:?}");
    }

    #[test]
    fn real_overlaps_still_warn() {
        let s = Settings::default();
        let mut c = build(CalibrationKind::Retraction, &s);
        let twin = c.plate.objects[0].clone();
        c.plate.objects.push(twin);
        let r = slice_plate(&c.plate, &s, &|_, _| {}).unwrap();
        assert!(r.warnings.iter().any(|w| w.contains("overlap")), "{:?}", r.warnings);
    }

    #[test]
    fn ranges_follow_the_extruder() {
        let mut s = Settings::default();
        s.printer.bowden = true;
        let pa = build(CalibrationKind::PressureAdvance, &s).values;
        assert!(pa[0] == 0.0 && (pa[pa.len() - 1] - 1.0).abs() < 1e-9, "{pa:?}");
        let rt = build(CalibrationKind::Retraction, &s).values;
        assert!((rt[0] - 1.0).abs() < 1e-9 && (rt[rt.len() - 1] - 8.0).abs() < 1e-9, "{rt:?}");
        s.printer.bowden = false;
        let pa = build(CalibrationKind::PressureAdvance, &s).values;
        assert!((pa[pa.len() - 1] - 0.1).abs() < 1e-9, "{pa:?}");
        let rt = build(CalibrationKind::Retraction, &s).values;
        assert!((rt[rt.len() - 1] - 1.6).abs() < 1e-9, "{rt:?}");
    }
}
