//! Read a G-code file back into toolpaths, for the preview.
//!
//! Understands the files this slicer writes (belt layers, `; gantry_angle`)
//! and ordinary planar files from PrusaSlicer, OrcaSlicer, Bambu Studio and
//! Cura. Line widths are worked out from the extruded filament, so even files
//! without width comments show at their real width.

use crate::gcode::Stats;
use crate::paths::{ExtrusionPath, LayerPaths, Role};
use crate::pipeline::SliceResult;

/// Feature names used by the common slicers, mapped to our roles.
fn role_from_type(t: &str) -> Option<Role> {
    let t = t.trim().to_ascii_lowercase();
    Some(match t.as_str() {
        "external perimeter" | "outer wall" | "wall-outer" | "overhang perimeter" | "overhang wall" => Role::OuterWall,
        "perimeter" | "inner wall" | "wall-inner" => Role::InnerWall,
        "gap fill" | "gap infill" => Role::GapFill,
        "internal infill" | "sparse infill" | "fill" | "infill" => Role::SparseInfill,
        "solid infill" | "internal solid infill" | "bottom surface" | "skin" => Role::SolidInfill,
        "top solid infill" | "top surface" => Role::TopSolid,
        "bridge infill" | "bridge" | "internal bridge" | "overhang" => Role::Bridge,
        "ironing" => Role::Ironing,
        "support material" | "support" | "support transition" | "support-tower" => Role::Support,
        "support material interface" | "support interface" | "support-interface" | "support-roof" | "support-floor" => {
            Role::SupportInterface
        }
        "skirt" | "skirt/brim" | "brim" | "prime-tower" | "wipe tower" | "prime tower" | "custom" => Role::Brim,
        _ => return None,
    })
}

/// Value of a G-code word such as `X12.5`, if present.
fn word(fields: &[&str], letter: u8) -> Option<f64> {
    fields
        .iter()
        .find(|f| f.as_bytes().first().map(|c| c.to_ascii_uppercase()) == Some(letter))
        .and_then(|f| f[1..].parse().ok())
}

struct Builder {
    layers: Vec<LayerPaths>,
    cur: Option<LayerPaths>,
    path: Option<(Role, Vec<[f64; 2]>, Vec<f64>)>,
}

impl Builder {
    fn end_path(&mut self) {
        if let Some((role, pts, widths)) = self.path.take() {
            if pts.len() >= 2 {
                let mut p = ExtrusionPath::variable(role, pts, widths);
                p.closed = false;
                if let Some(l) = self.cur.as_mut() {
                    l.paths.push(p);
                }
            }
        }
    }

    fn end_layer(&mut self) {
        self.end_path();
        if let Some(l) = self.cur.take() {
            if !l.paths.is_empty() {
                self.layers.push(l);
            }
        }
    }
}

/// Parse G-code into a result the preview can show. `filament_diameter`
/// is used when the file does not state its own.
pub fn import_gcode(text: &str, filament_diameter: f64) -> SliceResult {
    let started = std::time::Instant::now();
    let mut gantry: Option<f64> = None;
    let mut fil_d = filament_diameter;
    for line in text.lines().take(400).chain(text.lines().rev().take(600)) {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("; gantry_angle =") {
            gantry = v.trim().parse().ok();
        }
        if let Some(v) = l.strip_prefix("; filament_diameter =").or_else(|| l.strip_prefix(";Filament diameter:")) {
            if let Some(d) = v.split(',').next().and_then(|s| s.trim().parse::<f64>().ok()) {
                if d > 0.5 {
                    fil_d = d;
                }
            }
        }
    }
    let belt = gantry.is_some();
    let sin = gantry.map(|g| g.to_radians().sin()).unwrap_or(1.0);
    let fil_area = std::f64::consts::PI * (fil_d / 2.0).powi(2);

    let (mut abs_xyz, mut abs_e) = (true, true);
    let (mut x, mut y, mut z, mut e) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let mut feed = 3000.0f64;
    let mut role = Role::SparseInfill;
    let mut height: Option<f64> = None;
    let mut layer_top = 0.0f64;
    let mut last_top: Option<f64> = None;
    // Files that mark their layers: anything before the first marker (purge
    // lines in the start G-code) is not part of the print.
    let has_layer_markers = text.contains(";LAYER_CHANGE") || text.contains(";LAYER:");
    let mut seen_marker = false;
    let mut b = Builder { layers: Vec::new(), cur: None, path: None };
    let (mut time_s, mut filament) = (0.0f64, 0.0f64);
    let mut time_by_role: Vec<(Role, f64)> = Role::all().iter().map(|r| (*r, 0.0)).collect();
    let mut belt_min = f64::INFINITY;
    let mut belt_max = f64::NEG_INFINITY;

    let start_layer = |b: &mut Builder, top: f64, height: Option<f64>, last_top: Option<f64>| {
        b.end_layer();
        let h = height.unwrap_or_else(|| {
            let d = last_top.map(|t| top - t).unwrap_or(top);
            if belt { d * sin } else { d }
        });
        let h = if h > 0.01 && h < 2.0 { h } else { 0.2 };
        let step = if belt { h / sin } else { h };
        b.cur = Some(LayerPaths { index: b.layers.len(), z: top - step / 2.0, height: h, step, paths: Vec::new() });
    };

    for raw in text.lines() {
        let (code, comment) = match raw.find(';') {
            Some(i) => (&raw[..i], raw[i + 1..].trim()),
            None => (raw, ""),
        };
        if !comment.is_empty() {
            if let Some(t) = comment.strip_prefix("TYPE:") {
                if let Some(r) = role_from_type(t) {
                    if r != role {
                        b.end_path();
                    }
                    role = r;
                }
            } else if let Some(h) = comment.strip_prefix("HEIGHT:") {
                height = h.trim().parse().ok();
                if let (Some(h), Some(l)) = (height, b.cur.as_mut()) {
                    if l.paths.is_empty() && h > 0.01 {
                        l.height = h;
                        let step = if belt { h / sin } else { h };
                        l.z = layer_top - step / 2.0;
                        l.step = step;
                    }
                }
            } else if comment == "LAYER_CHANGE" || comment.starts_with("LAYER:") {
                seen_marker = true;
                b.end_layer();
                b.cur = None;
            } else if let Some(v) = comment.strip_prefix("Z:") {
                if let Ok(t) = v.trim().parse::<f64>() {
                    layer_top = t;
                }
            }
        }
        let fields: Vec<&str> = code.split_whitespace().collect();
        let Some(cmd) = fields.first().map(|c| c.to_ascii_uppercase()) else { continue };
        match cmd.as_str() {
            "G90" => abs_xyz = true,
            "G91" => abs_xyz = false,
            "M82" => abs_e = true,
            "M83" => abs_e = false,
            "G92" => {
                if let Some(v) = word(&fields, b'E') {
                    e = v;
                }
                if let Some(v) = word(&fields, b'X') {
                    x = v;
                }
                if let Some(v) = word(&fields, b'Y') {
                    y = v;
                }
                if let Some(v) = word(&fields, b'Z') {
                    z = v;
                }
            }
            "G0" | "G1" | "G2" | "G3" => {
                if let Some(f) = word(&fields, b'F') {
                    if f > 0.0 {
                        feed = f;
                    }
                }
                let get = |l: u8, cur: f64| match word(&fields, l) {
                    Some(v) if abs_xyz => v,
                    Some(v) => cur + v,
                    None => cur,
                };
                let (nx, ny, nz) = (get(b'X', x), get(b'Y', y), get(b'Z', z));
                let de = match word(&fields, b'E') {
                    Some(v) if abs_e => v - e,
                    Some(v) => v,
                    None => 0.0,
                };
                if let Some(v) = word(&fields, b'E') {
                    e = if abs_e { v } else { e + v };
                }
                // Points along the move: arcs are split into short chords.
                let mut pts: Vec<[f64; 2]> = Vec::new();
                if cmd == "G2" || cmd == "G3" {
                    let (ci, cj) = (word(&fields, b'I').unwrap_or(0.0), word(&fields, b'J').unwrap_or(0.0));
                    let (cx, cy) = (x + ci, y + cj);
                    let r = (ci * ci + cj * cj).sqrt();
                    let a0 = (y - cy).atan2(x - cx);
                    let mut a1 = (ny - cy).atan2(nx - cx);
                    if cmd == "G2" {
                        while a1 >= a0 - 1e-9 {
                            a1 -= std::f64::consts::TAU;
                        }
                    } else {
                        while a1 <= a0 + 1e-9 {
                            a1 += std::f64::consts::TAU;
                        }
                    }
                    let n = ((r * (a1 - a0).abs() / 0.4).ceil() as usize).clamp(2, 720);
                    for k in 1..=n {
                        let a = a0 + (a1 - a0) * k as f64 / n as f64;
                        pts.push([cx + r * a.cos(), cy + r * a.sin()]);
                    }
                    if let Some(p) = pts.last_mut() {
                        *p = [nx, ny];
                    }
                } else {
                    pts.push([nx, ny]);
                }
                let mut len = 0.0;
                let mut prev = [x, y];
                for p in &pts {
                    len += ((p[0] - prev[0]).powi(2) + (p[1] - prev[1]).powi(2)).sqrt();
                    prev = *p;
                }
                let len3 = (len * len + (nz - z).powi(2)).sqrt();
                if len3 > 0.0 {
                    let t = len3 / (feed / 60.0);
                    time_s += t;
                    if de > 0.0 && len > 1e-6 {
                        if let Some(rt) = time_by_role.iter_mut().find(|r| r.0 == role) {
                            rt.1 += t;
                        }
                    }
                }
                if de > 0.0 && len > 1e-6 && (seen_marker || !has_layer_markers) {
                    filament += de;
                    // A new layer starts at an extrusion above the current
                    // one, unless the file marks its layers itself.
                    let need_layer = match &b.cur {
                        None => true,
                        Some(_) if has_layer_markers => false,
                        Some(_) => nz > layer_top + 1e-4,
                    };
                    if need_layer {
                        let top = if has_layer_markers && layer_top > 0.0 && (layer_top - nz).abs() < 5.0 { layer_top.max(nz) } else { nz };
                        layer_top = top;
                        start_layer(&mut b, top, height.filter(|_| has_layer_markers), last_top);
                        last_top = Some(top);
                    }
                    let h = b.cur.as_ref().map(|l| l.height).unwrap_or(0.2);
                    let area = de * fil_area / len;
                    let w = (area / h + h * (1.0 - std::f64::consts::FRAC_PI_4)).clamp(0.05, 5.0);
                    let continues = matches!(&b.path, Some((r, p, _)) if *r == role
                        && p.last().map(|q| (q[0] - x).abs() < 1e-6 && (q[1] - y).abs() < 1e-6).unwrap_or(false));
                    if !continues {
                        b.end_path();
                        b.path = Some((role, vec![[x, y]], vec![w]));
                    }
                    if let Some((_, pp, ww)) = b.path.as_mut() {
                        for p in &pts {
                            pp.push(*p);
                            ww.push(w);
                        }
                    }
                    if belt {
                        belt_min = belt_min.min(nz);
                        belt_max = belt_max.max(nz);
                    }
                } else if len > 1e-6 {
                    b.end_path();
                }
                x = nx;
                y = ny;
                z = nz;
            }
            _ => {}
        }
    }
    b.end_layer();
    for (i, l) in b.layers.iter_mut().enumerate() {
        l.index = i;
    }
    let mut warnings = Vec::new();
    if b.layers.is_empty() {
        warnings.push("No extrusion moves found in this file.".into());
    } else if !belt {
        warnings.push(
            "This file wasn't made for a belt printer (no gantry angle in it). It is shown as a normal flat-bed print, and printing it on the CR-30 would not work.".into(),
        );
    }
    let filament_g = filament * fil_area / 1000.0 * 1.24;
    let belt_length_mm = if belt && belt_max > belt_min { belt_max - belt_min } else { 0.0 };
    let stats = Stats {
        time_s,
        filament_mm: filament,
        filament_g,
        cost: 0.0,
        layers: b.layers.len(),
        belt_length_mm,
        time_by_role: time_by_role.into_iter().filter(|r| r.1 > 0.0).collect(),
    };
    SliceResult {
        layers: b.layers,
        gcode: text.to_string(),
        stats,
        warnings,
        slice_ms: started.elapsed().as_millis(),
        z_origin: 0.0,
        gantry_angle: gantry.unwrap_or(90.0),
        planar: !belt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::Mesh;
    use crate::pipeline::{slice_plate, Plate, PlateObject};
    use crate::settings::Settings;

    #[test]
    fn reads_back_our_own_gcode() {
        let s = Settings::default();
        let obj = PlateObject::new("cube", Mesh::cube([20.0, 20.0, 10.0]));
        let plate = Plate { objects: vec![obj], changes: Vec::new() };
        let r = slice_plate(&plate, &s, &|_, _| {}).unwrap();
        let back = import_gcode(&r.gcode, s.printer.filament_diameter);
        let mut r = r;
        r.layers.retain(|l| !l.paths.is_empty());
        assert!(!back.planar);
        assert!(back.warnings.is_empty(), "{:?}", back.warnings);
        assert_eq!(back.layers.len(), r.layers.len(), "layer count");
        // Same extruded length, near enough.
        let len = |ls: &[LayerPaths], role: Role| -> f64 {
            ls.iter().flat_map(|l| &l.paths).filter(|p| p.role == role).map(|p| p.length()).sum()
        };
        let (a, b) = (len(&r.layers, Role::OuterWall), len(&back.layers, Role::OuterWall));
        assert!((a - b).abs() / a < 0.05, "outer wall {a} vs {b}");
        // Widths come back from the extrusion amounts.
        let w: Vec<f64> = back.layers[back.layers.len() / 2]
            .paths
            .iter()
            .filter(|p| p.role == Role::OuterWall)
            .flat_map(|p| p.widths.clone().unwrap())
            .collect();
        let avg = w.iter().sum::<f64>() / w.len() as f64;
        assert!((avg - s.process.line_width).abs() < 0.12, "width {avg}");
        // Layer heights survive, and the layers line up with the original.
        let mid = r.layers.len() / 2;
        assert!((back.layers[mid].height - r.layers[mid].height).abs() < 1e-3);
        assert!((back.layers[mid].z - r.layers[mid].z).abs() < 0.01, "{} {} {} {}", back.layers[mid].z, r.layers[mid].z, back.layers[0].z, r.layers[0].z);
    }

    #[test]
    fn reads_planar_gcode_with_arcs() {
        let g = "M83\nG90\n;LAYER_CHANGE\n;Z:0.2\n;HEIGHT:0.2\nG1 Z0.2 F600\n;TYPE:Outer wall\nG1 X10 Y10 F1200\nG1 X20 Y10 E0.4\nG3 X20 Y20 I0 J5 E0.6\n;TYPE:Sparse infill\nG1 X10 Y20 E0.4\n;LAYER_CHANGE\n;Z:0.4\n;HEIGHT:0.2\nG1 Z0.4\nG1 X20 Y20 E0.4\n";
        let r = import_gcode(g, 1.75);
        assert!(r.planar);
        assert_eq!(r.layers.len(), 2);
        let l0 = &r.layers[0];
        assert_eq!(l0.paths.len(), 2);
        assert_eq!(l0.paths[0].role, Role::OuterWall);
        // The arc is a half circle of radius 5 after a 10 mm line.
        let len = l0.paths[0].length();
        assert!((len - (10.0 + 5.0 * std::f64::consts::PI)).abs() < 0.1, "len {len}");
        assert!((l0.z - 0.1).abs() < 1e-6);
        assert_eq!(l0.paths[1].role, Role::SparseInfill);
    }
}
