//! G-code self-check: replays every line of a G-code file the way the
//! printer would and reports anything that could hurt a print or the
//! machine: moves outside the CR-30's travel, the nozzle reaching into the
//! belt, the belt running backwards, too much or too little plastic,
//! more flow than the hotend can melt, commands the firmware doesn't
//! know, and missing steps at the start (homing, heating, priming) or the
//! end (heaters off).
//!
//! Machine limits come from Klipper's reference CR-30 config
//! (printer-creality-cr30-2021.cfg): X 0..220, Y 0..240, belt at most
//! 5 mm/s, hotend max_temp 250 °C.

use crate::settings::{Firmware, Settings};
use std::fmt;

/// Travel limits of the stock CR-30 (Klipper reference config).
pub const MACHINE_X_MAX: f64 = 220.0;
pub const MACHINE_Y_MAX: f64 = 240.0;
/// Fastest belt move the stock config allows, mm/s.
pub const BELT_MAX_SPEED: f64 = 5.0;
/// Klipper's default min_extrude_temp; Marlin's EXTRUDE_MINTEMP is the same.
pub const MIN_EXTRUDE_TEMP: f64 = 170.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth knowing; prints fine.
    Note,
    /// Probably prints, but something looks off.
    Warning,
    /// Would fail, damage something or be refused by the firmware.
    Error,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub severity: Severity,
    /// 1-based line of the first occurrence.
    pub line: usize,
    pub message: String,
    /// How many lines had the same problem.
    pub count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct CheckReport {
    pub issues: Vec<Issue>,
    pub lines: usize,
    pub moves: usize,
    pub extrusions: usize,
    /// Range the nozzle visited while extruding.
    pub x_range: (f64, f64),
    pub y_range: (f64, f64),
    /// Total belt movement, mm.
    pub belt_travel: f64,
    /// Highest volumetric flow of any extrusion, mm³/s.
    pub peak_flow: f64,
    /// Total filament pushed, mm.
    pub filament_mm: f64,
}

impl CheckReport {
    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Error).count()
    }
    pub fn warnings(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Warning).count()
    }
    pub fn passed(&self) -> bool {
        self.errors() == 0
    }

    /// One line for a status bar.
    pub fn headline(&self) -> String {
        match (self.errors(), self.warnings()) {
            (0, 0) => format!("Self-check passed: {} moves replayed, no problems", self.moves),
            (0, w) => format!("Self-check passed with {w} warning{}", if w == 1 { "" } else { "s" }),
            (e, _) => format!("Self-check found {e} problem{}", if e == 1 { "" } else { "s" }),
        }
    }
}

impl fmt::Display for CheckReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{}", self.headline())?;
        writeln!(
            f,
            "  {} lines, {} moves, {} extrusions, X {:.1}..{:.1}, Y {:.1}..{:.1}, belt {:.1} mm, peak flow {:.1} mm³/s, filament {:.0} mm",
            self.lines,
            self.moves,
            self.extrusions,
            self.x_range.0,
            self.x_range.1,
            self.y_range.0,
            self.y_range.1,
            self.belt_travel,
            self.peak_flow,
            self.filament_mm
        )?;
        for i in &self.issues {
            let tag = match i.severity {
                Severity::Error => "ERROR",
                Severity::Warning => "warning",
                Severity::Note => "note",
            };
            let more = if i.count > 1 { format!(" ({} lines)", i.count) } else { String::new() };
            writeln!(f, "  {tag}: line {}: {}{more}", i.line, i.message)?;
        }
        Ok(())
    }
}

struct Issues(Vec<Issue>);

impl Issues {
    /// Record a problem; repeats of the same message are counted, not listed.
    fn add(&mut self, severity: Severity, line: usize, message: impl Into<String>) {
        let message = message.into();
        if let Some(i) = self.0.iter_mut().find(|i| i.message == message) {
            i.count += 1;
            return;
        }
        self.0.push(Issue { severity, line, message, count: 1 });
    }
}

/// A word like X12.5 from a G-code line.
fn param(words: &[&str], letter: char) -> Option<f64> {
    words.iter().skip(1).find_map(|w| {
        let mut c = w.chars();
        let first = c.next()?;
        if first.eq_ignore_ascii_case(&letter) {
            c.as_str().parse::<f64>().ok()
        } else {
            None
        }
    })
}

/// Klipper extended commands take NAME=value pairs.
fn kparam(words: &[&str], name: &str) -> Option<f64> {
    words.iter().skip(1).find_map(|w| {
        let (k, v) = w.split_once('=')?;
        if k.eq_ignore_ascii_case(name) {
            v.parse::<f64>().ok()
        } else {
            None
        }
    })
}

fn known_klipper(cmd: &str) -> bool {
    matches!(
        cmd,
        "G0" | "G1" | "G2" | "G3" | "G4" | "G10" | "G11" | "G28" | "G90" | "G91" | "G92"
            | "M18" | "M73" | "M82" | "M83" | "M84" | "M104" | "M105" | "M106" | "M107" | "M109" | "M112" | "M114"
            | "M117" | "M118" | "M140" | "M190" | "M204" | "M220" | "M221" | "M400"
            | "SET_PRESSURE_ADVANCE" | "SET_VELOCITY_LIMIT" | "SET_FAN_SPEED" | "SET_PRINT_STATS_INFO"
            | "SET_HEATER_TEMPERATURE" | "TEMPERATURE_WAIT" | "TURN_OFF_HEATERS" | "SET_GCODE_OFFSET"
            | "EXCLUDE_OBJECT_DEFINE" | "EXCLUDE_OBJECT_START" | "EXCLUDE_OBJECT_END" | "SET_IDLE_TIMEOUT"
            | "RESPOND" | "PAUSE" | "RESUME" | "CANCEL_PRINT" | "SAVE_GCODE_STATE" | "RESTORE_GCODE_STATE"
    )
}

fn known_marlin(cmd: &str) -> bool {
    matches!(
        cmd,
        "G0" | "G1" | "G2" | "G3" | "G4" | "G10" | "G11" | "G28" | "G90" | "G91" | "G92"
            | "M17" | "M18" | "M73" | "M82" | "M83" | "M84" | "M104" | "M105" | "M106" | "M107" | "M109" | "M112"
            | "M114" | "M117" | "M118" | "M140" | "M190" | "M201" | "M203" | "M204" | "M205" | "M220" | "M221"
            | "M400" | "M900"
    )
}

/// Replay `gcode` against the machine and settings it was made for.
pub fn check_gcode(gcode: &str, s: &Settings) -> CheckReport {
    let pr = &s.printer;
    let marlin = pr.firmware == Firmware::Marlin;
    let fil_area = std::f64::consts::PI * (pr.filament_diameter / 2.0).powi(2);
    let max_hotend = if marlin { 260.0 } else { 250.0 };
    let belt_sign = if pr.belt_direction < 0.0 { -1.0 } else { 1.0 };
    let mut iss = Issues(Vec::new());
    let mut rep = CheckReport { x_range: (f64::MAX, f64::MIN), y_range: (f64::MAX, f64::MIN), ..Default::default() };

    // Machine state.
    let mut abs_xyz = true;
    let mut abs_e = true;
    let mut e_mode_set = false;
    let mut pos = [0.0f64; 3]; // logical X Y Z (after G92 offsets)
    let mut feed = 3000.0f64;
    let mut homed = false;
    let mut hot_target = 0.0f64;
    let mut hot_waited = 0.0f64; // the temperature last waited for
    let mut bed_set = false;
    let mut first_extrusion: Option<usize> = None;
    let mut first_layer_seen = false;
    let mut primed = false;
    let mut retracted = 0.0f64;
    let mut width: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut heaters_off_after = false;
    let mut bed_off_after = false;
    let mut motors_off = false;
    let mut fan_off = false;
    let mut arcs = false;
    let mut ctype = String::new();
    // Inside a scarf-seam loop, whose ends taper off on purpose.
    let mut scarf = false;
    // Inside wavy infill: the belt may run back to this position (belt
    // direction already applied), but no further.
    let mut wavy_floor: Option<f64> = None;

    for (n, raw) in gcode.lines().enumerate() {
        let ln = n + 1;
        rep.lines = ln;
        let (code, comment) = match raw.find(';') {
            Some(i) => (&raw[..i], raw[i + 1..].trim()),
            None => (raw, ""),
        };
        if let Some(v) = comment.strip_prefix("WIDTH:") {
            width = v.trim().parse().ok();
        } else if let Some(v) = comment.strip_prefix("HEIGHT:") {
            height = v.trim().parse().ok();
        } else if let Some(v) = comment.strip_prefix("TYPE:") {
            ctype = v.trim().to_string();
            scarf = false;
            wavy_floor = None;
        } else if comment == "SCARF" {
            scarf = true;
        } else if let Some(v) = comment.strip_prefix("WAVY A=") {
            let a: f64 = v.trim().parse().unwrap_or(0.0);
            wavy_floor = Some(pos[2] * belt_sign - a.abs() - 1e-4);
        } else if comment == "LAYER_CHANGE" {
            wavy_floor = None;
            if !first_layer_seen {
                first_layer_seen = true;
                primed = rep.extrusions > 0;
            }
        }
        let code = code.trim();
        if code.is_empty() {
            continue;
        }
        let words: Vec<&str> = code.split_whitespace().collect();
        let cmd = words[0].to_ascii_uppercase();
        let known = if marlin { known_marlin(&cmd) } else { known_klipper(&cmd) };
        if !known {
            let looks_klipper = cmd.contains('_') || words.iter().any(|w| w.contains('='));
            if marlin && looks_klipper {
                iss.add(Severity::Error, ln, format!("{cmd} is a Klipper command; stock Marlin will reject it"));
            } else if !marlin && looks_klipper {
                iss.add(Severity::Warning, ln, format!("{cmd} is a macro: it must exist in printer.cfg"));
            } else {
                iss.add(Severity::Warning, ln, format!("{cmd} isn't a command this slicer expects for {}", if marlin { "Marlin" } else { "Klipper" }));
            }
            continue;
        }
        match cmd.as_str() {
            "G90" => abs_xyz = true,
            "G91" => abs_xyz = false,
            "M82" => {
                abs_e = true;
                e_mode_set = true;
            }
            "M83" => {
                abs_e = false;
                e_mode_set = true;
            }
            "G28" => {
                homed = true;
                let homes_z = words.len() == 1 || param(&words, 'Z').is_some() || words.iter().skip(1).any(|w| w.eq_ignore_ascii_case("Z"));
                if marlin && homes_z {
                    iss.add(Severity::Warning, ln, "Bare G28 on Marlin may try to home the belt: use G28 X Y");
                }
                // Homing puts X and Y at 0; the belt doesn't move.
                pos[0] = 0.0;
                pos[1] = 0.0;
            }
            "G92" => {
                for (k, l) in ['X', 'Y', 'Z'].iter().enumerate() {
                    if let Some(v) = param(&words, *l) {
                        pos[k] = v;
                    }
                }
            }
            "M104" | "M109" => {
                let t = param(&words, 'S').or_else(|| param(&words, 'R')).unwrap_or(0.0);
                hot_target = t;
                if cmd == "M109" {
                    hot_waited = t;
                }
                if t > max_hotend {
                    iss.add(Severity::Error, ln, format!("Hotend set to {t:.0} °C, above the CR-30's {max_hotend:.0} °C limit"));
                }
                if t == 0.0 && first_extrusion.is_some() {
                    heaters_off_after = true;
                }
            }
            "SET_HEATER_TEMPERATURE" => {
                let t = kparam(&words, "TARGET").unwrap_or(0.0);
                let is_bed = words.iter().any(|w| w.to_ascii_lowercase().contains("heater_bed"));
                if is_bed {
                    bed_set = true;
                    if t == 0.0 && first_extrusion.is_some() {
                        bed_off_after = true;
                    }
                } else {
                    hot_target = t;
                    if t == 0.0 && first_extrusion.is_some() {
                        heaters_off_after = true;
                    }
                }
            }
            "TURN_OFF_HEATERS" => {
                if first_extrusion.is_some() {
                    heaters_off_after = true;
                    bed_off_after = true;
                }
                hot_target = 0.0;
            }
            "M140" | "M190" => {
                let t = param(&words, 'S').or_else(|| param(&words, 'R')).unwrap_or(0.0);
                bed_set = true;
                if t > 100.0 {
                    iss.add(Severity::Warning, ln, format!("Belt set to {t:.0} °C: the CR-30's belt is rated for about 100 °C"));
                }
                if t == 0.0 && first_extrusion.is_some() {
                    bed_off_after = true;
                }
            }
            "M84" | "M18" => {
                if first_extrusion.is_some() {
                    motors_off = true;
                }
            }
            "M107" => fan_off = true,
            "M106" => {
                let v = param(&words, 'S').unwrap_or(255.0);
                fan_off = v == 0.0;
                if !(0.0..=255.0).contains(&v) {
                    iss.add(Severity::Error, ln, format!("Fan speed S{v} is outside 0..255"));
                }
            }
            "M900" if marlin => {
                iss.add(Severity::Note, ln, "M900 (linear advance) only works if your Marlin build has LIN_ADVANCE; otherwise it is ignored");
            }
            "SET_VELOCITY_LIMIT" => {
                if let Some(v) = kparam(&words, "VELOCITY") {
                    if v > 300.0 + 1e-6 {
                        iss.add(Severity::Warning, ln, format!("Velocity limit {v:.0} mm/s is above the CR-30's 300 mm/s"));
                    }
                }
                if let Some(a) = kparam(&words, "ACCEL") {
                    if a > pr.max_accel + 1e-6 {
                        iss.add(Severity::Warning, ln, format!("Acceleration {a:.0} is above the printer's max {:.0} mm/s²", pr.max_accel));
                    }
                }
            }
            "SET_PRESSURE_ADVANCE" => {
                if let Some(v) = kparam(&words, "ADVANCE") {
                    if !(0.0..=1.0).contains(&v) {
                        iss.add(Severity::Warning, ln, format!("Pressure advance {v} looks wrong (usually 0.02..0.1 for a direct drive, up to 1 for Bowden)"));
                    }
                }
            }
            "G2" | "G3" => arcs = true,
            _ => {}
        }

        // Moves.
        if !matches!(cmd.as_str(), "G0" | "G1" | "G2" | "G3") {
            continue;
        }
        let is_arc = matches!(cmd.as_str(), "G2" | "G3");
        rep.moves += 1;
        if let Some(f) = param(&words, 'F') {
            if f <= 0.0 {
                iss.add(Severity::Error, ln, "Feed rate F must be above 0");
            } else {
                feed = f;
            }
        }
        let mut target = pos;
        for (k, l) in ['X', 'Y', 'Z'].iter().enumerate() {
            if let Some(v) = param(&words, *l) {
                target[k] = if abs_xyz { v } else { pos[k] + v };
            }
        }
        let e = param(&words, 'E');
        if abs_e && e.is_some() {
            iss.add(Severity::Warning, ln, "Absolute extrusion (M82): this check reads E as relative");
        }
        let moves_xyz = (0..3).any(|k| (target[k] - pos[k]).abs() > 1e-9);
        if moves_xyz && !homed {
            iss.add(Severity::Error, ln, "Moves before homing (G28)");
        }
        // Machine travel.
        if target[0] < -0.01 || target[0] > MACHINE_X_MAX + 0.01 {
            iss.add(Severity::Error, ln, format!("X{:.2} is outside the CR-30's travel (0..{MACHINE_X_MAX:.0})", target[0]));
        }
        if target[1] < -0.01 {
            iss.add(Severity::Error, ln, format!("Y{:.2} would drive the nozzle into the belt", target[1]));
        } else if target[1] > MACHINE_Y_MAX + 0.01 {
            iss.add(Severity::Error, ln, format!("Y{:.2} is above the gantry's travel ({MACHINE_Y_MAX:.0})", target[1]));
        }
        // The belt.
        let dz = target[2] - pos[2];
        if dz.abs() > 1e-9 {
            let wavy_ok = wavy_floor.is_some_and(|f| target[2] * belt_sign >= f);
            if dz * belt_sign < -1e-6 && !wavy_ok {
                iss.add(Severity::Error, ln, format!("The belt moves backwards by {:.3} mm (into the print)", dz.abs()));
            }
            let xy = ((target[0] - pos[0]).powi(2) + (target[1] - pos[1]).powi(2)).sqrt();
            let len = (xy * xy + dz * dz).sqrt();
            let vz = feed / 60.0 * dz.abs() / len.max(1e-9);
            if vz > BELT_MAX_SPEED + 0.01 {
                iss.add(Severity::Note, ln, format!("Belt move at {vz:.0} mm/s: the firmware slows it to {BELT_MAX_SPEED:.0} mm/s"));
            }
            rep.belt_travel += dz.abs();
        }
        // Extrusion.
        let len = if is_arc {
            arc_length(pos, target, param(&words, 'I'), param(&words, 'J'), cmd == "G2")
        } else {
            ((target[0] - pos[0]).powi(2) + (target[1] - pos[1]).powi(2) + dz * dz).sqrt()
        };
        if let Some(e) = e {
            if e > 0.0 {
                // Unretract (no XY travel): must undo a retraction.
                if len < 1e-6 {
                    if e > retracted + 1.0 {
                        iss.add(Severity::Warning, ln, format!("Pushes {e:.2} mm of filament without moving"));
                    }
                    // Undoing a retraction uses no new filament; only a push
                    // beyond it (a prime) does.
                    rep.filament_mm += (e - retracted).max(0.0);
                    retracted = (retracted - e).max(0.0);
                } else {
                    rep.extrusions += 1;
                    if first_extrusion.is_none() {
                        first_extrusion = Some(ln);
                        if !e_mode_set {
                            iss.add(Severity::Warning, ln, "Extrudes before setting the extrusion mode (M83)");
                        }
                        if hot_waited < MIN_EXTRUDE_TEMP {
                            iss.add(
                                Severity::Error,
                                ln,
                                if hot_target >= MIN_EXTRUDE_TEMP {
                                    "Extrudes before waiting for the hotend to heat (M109)".to_string()
                                } else {
                                    "Extrudes with a cold hotend".to_string()
                                },
                            );
                        }
                        if !bed_set {
                            iss.add(Severity::Warning, ln, "The belt heater is never set");
                        }
                    }
                    if hot_target < MIN_EXTRUDE_TEMP {
                        iss.add(Severity::Error, ln, "Extrudes after the hotend was turned off");
                    }
                    if retracted > 0.05 {
                        iss.add(Severity::Warning, ln, "Extrudes while still retracted");
                        retracted = 0.0;
                    }
                    if target[1] < 0.05 {
                        iss.add(Severity::Error, ln, "Extrudes with the nozzle on the belt (Y below 0.05)");
                    }
                    if first_layer_seen && (target[0] < -0.5 || target[0] > pr.bed_width + 0.5) {
                        iss.add(Severity::Warning, ln, format!("Prints at X{:.1}, off the {:.0} mm belt", target[0], pr.bed_width));
                    }
                    rep.x_range = (rep.x_range.0.min(target[0]), rep.x_range.1.max(target[0]));
                    rep.y_range = (rep.y_range.0.min(target[1]), rep.y_range.1.max(target[1]));
                    // Plastic per mm: the cross-section the move lays down.
                    let area = e * fil_area / len;
                    let nozzle = pr.nozzle_diameter;
                    if area > 4.0 * nozzle * nozzle {
                        iss.add(Severity::Error, ln, format!("Far too much plastic: {area:.2} mm² cross-section from a {nozzle} mm nozzle"));
                    } else if let (true, Some(w), Some(h)) = (first_layer_seen, width, height) {
                        let expect = crate::gcode::line_area(w, h);
                        let role = ctype.as_str();
                        let lo = if role.contains("Bridge") || role.contains("Ironing") { 0.02 } else { 0.25 };
                        let hi = if role.contains("Bridge") { 4.0 } else { 2.5 };
                        // Variable-width paths vary around the nominal width.
                        if len > 0.2 && area > expect * hi + 0.02 {
                            iss.add(Severity::Warning, ln, format!("{role}: {:.0}% of the expected plastic", area / expect * 100.0));
                        } else if len > 0.5 && area < expect * lo && !role.contains("Ironing") && !scarf {
                            iss.add(Severity::Warning, ln, format!("{role}: only {:.0}% of the expected plastic", area / expect * 100.0));
                        }
                    }
                    // Flow the hotend has to melt.
                    let flow = area * feed / 60.0;
                    // E is rounded in the file, so on very short moves the
                    // flow worked out from it is meaningless.
                    if len >= 0.2 {
                        rep.peak_flow = rep.peak_flow.max(flow);
                    }
                    if flow > s.material.max_volumetric_flow * 1.15 + 0.2 && len > 1.0 {
                        iss.add(
                            Severity::Warning,
                            ln,
                            format!("Asks for {flow:.1} mm³/s, more than the {:.0} mm³/s the hotend can melt", s.material.max_volumetric_flow),
                        );
                    }
                    rep.filament_mm += e;
                }
            } else if e < 0.0 {
                retracted += -e;
                if -e > 8.0 {
                    iss.add(Severity::Warning, ln, format!("Retracts {:.1} mm at once", -e));
                }
            }
        }
        let xy_speed = feed / 60.0;
        if xy_speed > pr.max_speed * 1.01 && (target[0] != pos[0] || target[1] != pos[1]) {
            iss.add(Severity::Note, ln, format!("Moves at {xy_speed:.0} mm/s; the firmware caps it at {:.0}", pr.max_speed));
        }
        pos = target;
    }

    // The start and the end.
    if !homed {
        iss.add(Severity::Error, 1, "Never homes (G28)");
    }
    match first_extrusion {
        None => iss.add(Severity::Error, rep.lines, "Nothing is extruded"),
        Some(_) => {
            if first_layer_seen && !primed {
                iss.add(Severity::Warning, 1, "No purge line before the first layer");
            }
            if !heaters_off_after {
                iss.add(Severity::Error, rep.lines, "The hotend is left on at the end (add M104 S0)");
            }
            if !bed_off_after {
                iss.add(Severity::Warning, rep.lines, "The belt heater is left on at the end (add M140 S0)");
            }
            if !motors_off {
                iss.add(Severity::Note, rep.lines, "Motors stay on at the end (M84)");
            }
            if !fan_off {
                iss.add(Severity::Note, rep.lines, "The part fan stays on at the end (M107)");
            }
        }
    }
    if arcs && !marlin {
        iss.add(Severity::Note, 1, "Uses arcs (G2/G3): printer.cfg needs a [gcode_arcs] section");
    }
    if rep.x_range.0 > rep.x_range.1 {
        rep.x_range = (0.0, 0.0);
        rep.y_range = (0.0, 0.0);
    }
    iss.0.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.line.cmp(&b.line)));
    rep.issues = iss.0;
    rep
}

/// Length of a G2/G3 arc (I/J centre form) in XY. Falls back to the chord
/// when the centre is missing or doesn't fit both ends.
fn arc_length(from: [f64; 3], to: [f64; 3], i: Option<f64>, j: Option<f64>, clockwise: bool) -> f64 {
    let chord = ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt();
    let (Some(i), Some(j)) = (i, j) else { return chord };
    let c = [from[0] + i, from[1] + j];
    let r0 = i.hypot(j);
    let r1 = (to[0] - c[0]).hypot(to[1] - c[1]);
    if r0 < 1e-9 || (r0 - r1).abs() > 0.05 + r0 * 0.01 {
        return chord;
    }
    let a0 = (from[1] - c[1]).atan2(from[0] - c[0]);
    let a1 = (to[1] - c[1]).atan2(to[0] - c[0]);
    let tau = std::f64::consts::TAU;
    let mut sweep = if clockwise { a0 - a1 } else { a1 - a0 };
    sweep = sweep.rem_euclid(tau);
    // Same start and end: a full circle.
    if sweep < 1e-9 {
        sweep = tau;
    }
    sweep * (r0 + r1) * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Settings {
        Settings::default()
    }

    const START: &str = "G28\nM140 S60\nM104 S210\nM190 S60\nM109 S210\nG90\nM83\nG1 X5 Y0.3 F6000\nG1 X100 Y0.3 E8 F1200\n;LAYER_CHANGE\n;HEIGHT:0.2\n;WIDTH:0.45\n;TYPE:Perimeter\n";
    const END: &str = "M104 S0\nM140 S0\nM107\nM84\n";

    #[test]
    fn clean_file_passes() {
        let g = format!("{START}G1 Z0.28 F300\nG1 X10 Y5 F6000\nG1 X20 Y5 E0.35 F1800\n{END}");
        let r = check_gcode(&g, &s());
        assert!(r.passed(), "{r}");
        assert_eq!(r.warnings(), 0, "{r}");
    }

    #[test]
    fn catches_belt_backwards_and_nozzle_in_belt() {
        let g = format!("{START}G1 Z1 F300\nG1 Z0.5 F300\nG1 X20 Y-1 F3000\n{END}");
        let r = check_gcode(&g, &s());
        assert!(r.issues.iter().any(|i| i.message.contains("backwards")), "{r}");
        assert!(r.issues.iter().any(|i| i.message.contains("into the belt")), "{r}");
    }

    #[test]
    fn catches_cold_extrusion_and_missing_end() {
        let g = "G28\nM83\nG1 X10 Y5 F3000\nG1 X20 Y5 E0.4\n";
        let r = check_gcode(g, &s());
        assert!(r.issues.iter().any(|i| i.message.contains("cold")), "{r}");
        assert!(r.issues.iter().any(|i| i.message.contains("left on")), "{r}");
    }

    #[test]
    fn catches_klipper_commands_on_marlin_and_blobs() {
        let mut st = s();
        st.printer.firmware = Firmware::Marlin;
        let g = format!("{START}SET_VELOCITY_LIMIT ACCEL=1000\nG1 X20 Y5 F6000\nG1 X21 Y5 E5 F1800\n{END}");
        let r = check_gcode(&g, &st);
        assert!(r.issues.iter().any(|i| i.message.contains("Klipper command")), "{r}");
        assert!(r.issues.iter().any(|i| i.message.contains("too much plastic")), "{r}");
    }

    #[test]
    fn retractions_are_not_filament() {
        // 0.35 mm printed, a 5 mm Bowden retract and unretract, 0.35 mm more.
        let g = format!(
            "{START}G1 Z0.28 F300\nG1 X10 Y5 F6000\nG1 X20 Y5 E0.35 F1800\nG1 E-5 F2400\nG0 X10 Y8 F6000\nG1 E5 F2400\nG1 X20 Y8 E0.35 F1800\n{END}"
        );
        let r = check_gcode(&g, &s());
        assert!((r.filament_mm - (8.0 + 0.7)).abs() < 1e-6, "{}", r.filament_mm);
        // A tiny move with a rounded E does not count towards the peak flow.
        let g = format!("{START}G1 Z0.28 F300\nG1 X10 Y5 F6000\nG1 X10.001 Y5 E0.00007 F6000\n{END}");
        assert!(check_gcode(&g, &s()).peak_flow < 5.0);
    }

    #[test]
    fn catches_out_of_travel() {
        let g = format!("{START}G1 X230 Y250 F3000\n{END}");
        let r = check_gcode(&g, &s());
        assert_eq!(r.errors(), 2, "{r}");
    }

    #[test]
    fn arc_length_follows_direction() {
        let from = [1.0, 0.0, 0.0];
        let to = [0.0, 1.0, 0.0];
        let q = std::f64::consts::FRAC_PI_2;
        // Counter-clockwise from +X to +Y is a quarter turn, clockwise three.
        assert!((arc_length(from, to, Some(-1.0), Some(0.0), false) - q).abs() < 1e-9);
        assert!((arc_length(from, to, Some(-1.0), Some(0.0), true) - 3.0 * q).abs() < 1e-9);
        assert!((arc_length(from, from, Some(-1.0), Some(0.0), false) - 4.0 * q).abs() < 1e-9);
    }
}
