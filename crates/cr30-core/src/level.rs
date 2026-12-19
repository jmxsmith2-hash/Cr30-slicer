//! Belt levelling: follow a belt that is not parallel to the X rail.
//!
//! On a CR-30 the belt can sit closer to the nozzle on one side than the
//! other, and not always in a straight line. The user measures, at a few
//! points across the belt, the gantry height (machine Y) where a sheet of
//! paper just drags under the nozzle. That height becomes the zero there:
//! every absolute move in the finished G-code is raised by the measured
//! height at its X, interpolated between points (and carried on past the
//! outer points along the last slope), and moves that cross a measured
//! point are split there so the nozzle follows the belt's shape exactly.

use std::fmt::Write;

/// Gantry height (machine Y) of the belt surface at `x`.
pub fn belt_height(pts: &[[f64; 2]], x: f64) -> f64 {
    match pts.len() {
        0 => 0.0,
        1 => pts[0][1],
        n => {
            let k = (1..n - 1).find(|&k| x < pts[k][0]).unwrap_or(n - 1);
            let (a, b) = (pts[k - 1], pts[k]);
            let dx = b[0] - a[0];
            if dx.abs() < 1e-9 {
                return b[1];
            }
            a[1] + (b[1] - a[1]) * (x - a[0]) / dx
        }
    }
}

fn sorted(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut v: Vec<[f64; 2]> = pts.iter().copied().filter(|p| p[0].is_finite() && p[1].is_finite()).collect();
    v.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap());
    v
}

/// Raise every absolute X/Y move by the belt height at its X. `y_max` caps
/// the result (the gantry's travel).
pub fn apply(gcode: &str, pts: &[[f64; 2]], y_max: f64) -> String {
    let pts = sorted(pts);
    if pts.is_empty() || pts.iter().all(|p| p[1] == 0.0) {
        return gcode.to_string();
    }
    let breaks: Vec<f64> = if pts.len() > 2 { pts[1..pts.len() - 1].iter().map(|p| p[0]).collect() } else { vec![] };
    let mut out = String::with_capacity(gcode.len() + gcode.len() / 20);
    let (mut x, mut y, mut z, mut e) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut abs_xyz = true;
    let mut abs_e = true;
    for raw in gcode.lines() {
        let (code, comment) = match raw.find(';') {
            Some(i) => (&raw[..i], &raw[i..]),
            None => (raw, ""),
        };
        let mut words = code.split_whitespace();
        let cmd = words.next().unwrap_or("").to_ascii_uppercase();
        let mut vals: [Option<f64>; 5] = [None; 5]; // X Y Z E F
        let mut other = false;
        for w in words {
            let (c, v) = w.split_at(1);
            let v: Option<f64> = v.parse().ok();
            match (c.to_ascii_uppercase().as_str(), v) {
                ("X", Some(v)) => vals[0] = Some(v),
                ("Y", Some(v)) => vals[1] = Some(v),
                ("Z", Some(v)) => vals[2] = Some(v),
                ("E", Some(v)) => vals[3] = Some(v),
                ("F", Some(v)) => vals[4] = Some(v),
                _ => other = true,
            }
        }
        match cmd.as_str() {
            "G90" => abs_xyz = true,
            "G91" => abs_xyz = false,
            "M82" => abs_e = true,
            "M83" => abs_e = false,
            "G92" => {
                if let Some(v) = vals[0] { x = v; }
                if let Some(v) = vals[1] { y = v; }
                if let Some(v) = vals[2] { z = v; }
                if let Some(v) = vals[3] { e = v; }
            }
            _ => {}
        }
        let is_move = cmd == "G0" || cmd == "G1";
        if !is_move || other || (vals[0].is_none() && vals[1].is_none()) || !abs_xyz {
            // track position through relative moves too
            if is_move {
                let rel = |cur: f64, v: Option<f64>, abs: bool| v.map(|v| if abs { v } else { cur + v }).unwrap_or(cur);
                x = rel(x, vals[0], abs_xyz);
                y = rel(y, vals[1], abs_xyz);
                z = rel(z, vals[2], abs_xyz);
                e = rel(e, vals[3], abs_e);
            }
            out.push_str(raw);
            out.push('\n');
            continue;
        }
        let (x1, y1) = (vals[0].unwrap_or(x), vals[1].unwrap_or(y));
        let z1 = vals[2].unwrap_or(z);
        let e1 = vals[3].map(|v| if abs_e { v } else { e + v });
        // split points along the move: fractions where X crosses a break
        let mut ts: Vec<f64> = breaks
            .iter()
            .filter(|&&b| (x < b && b < x1) || (x1 < b && b < x))
            .map(|&b| (b - x) / (x1 - x))
            .collect();
        ts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        ts.push(1.0);
        let mut t0 = 0.0;
        for (k, &t) in ts.iter().enumerate() {
            let px = x + (x1 - x) * t;
            let py = y + (y1 - y) * t;
            let ly = (py + belt_height(&pts, px)).min(y_max);
            let _ = write!(out, "{cmd} X{px:.3} Y{ly:.3}");
            if vals[2].is_some() {
                let _ = write!(out, " Z{:.4}", z + (z1 - z) * t);
            }
            if let (Some(e1), Some(ev)) = (e1, vals[3]) {
                if abs_e {
                    let _ = write!(out, " E{:.5}", e + (e1 - e) * t);
                } else {
                    let _ = write!(out, " E{:.5}", ev * (t - t0));
                }
            }
            if k == 0 {
                if let Some(f) = vals[4] {
                    let _ = write!(out, " F{f:.0}");
                }
            }
            if k + 1 == ts.len() && !comment.is_empty() {
                out.push(' ');
                out.push_str(comment);
            }
            out.push('\n');
            t0 = t;
        }
        x = x1;
        y = y1;
        z = z1;
        if let Some(e1) = e1 {
            e = e1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PTS: [[f64; 2]; 3] = [[15.0, 1.3], [100.0, 1.5], [190.0, 2.385]];

    #[test]
    fn height_follows_the_points() {
        assert!((belt_height(&PTS, 15.0) - 1.3).abs() < 1e-9);
        assert!((belt_height(&PTS, 100.0) - 1.5).abs() < 1e-9);
        assert!((belt_height(&PTS, 190.0) - 2.385).abs() < 1e-9);
        assert!((belt_height(&PTS, 57.5) - 1.4).abs() < 1e-9);
        // past the ends, along the last slope
        assert!((belt_height(&PTS, 0.0) - (1.3 - 15.0 * 0.2 / 85.0)).abs() < 1e-9);
        assert!(belt_height(&PTS, 200.0) > 2.385);
        assert_eq!(belt_height(&[], 50.0), 0.0);
    }

    #[test]
    fn moves_are_raised_and_split_at_points() {
        let g = "G90\nM83\nG0 X10 Y0.5 F6000\nG1 X150 Y0.5 E1.4 F3000 ; wall\nG91\nG1 Z40\nG90\nG1 X150 Y5 E0.1\nM104 S0\n";
        let out = apply(g, &PTS, 240.0);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[2], format!("G0 X10.000 Y{:.3} F6000", 0.5 + belt_height(&PTS, 10.0)));
        // the long wall is split at X100, E shared by length
        assert_eq!(lines[3], "G1 X100.000 Y2.000 E0.90000 F3000");
        assert_eq!(lines[4], format!("G1 X150.000 Y{:.3} E0.50000 ; wall", 0.5 + belt_height(&PTS, 150.0)));
        assert_eq!(lines[5], "G91");
        assert_eq!(lines[6], "G1 Z40"); // relative moves untouched
        assert!(lines[8].starts_with("G1 X150.000 Y"));
        assert_eq!(lines[9], "M104 S0");
        // E total unchanged
        let e: f64 = out.lines().filter_map(|l| l.split_whitespace().find(|w| w.starts_with('E'))).map(|w| w[1..].parse::<f64>().unwrap()).sum();
        assert!((e - 1.5).abs() < 1e-6);
        // nothing to do without points
        assert_eq!(apply(g, &[], 240.0), g);
    }
}
