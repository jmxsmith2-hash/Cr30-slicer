//! G-code generation for the CR-30 (Klipper or Marlin) plus print time and
//! filament estimates.

use crate::geom::{dist, EdgeGrid, Point};
use crate::paths::{ExtrusionPath, LayerPaths, Role};
use crate::settings::{Firmware, Settings};
use crate::slice::LayerSlice;
use std::fmt::Write;

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub time_s: f64,
    pub filament_mm: f64,
    pub filament_g: f64,
    pub cost: f64,
    pub layers: usize,
    pub belt_length_mm: f64,
    pub time_by_role: Vec<(Role, f64)>,
}

pub struct GcodeOutput {
    pub gcode: String,
    pub stats: Stats,
}

struct Writer<'a> {
    s: &'a Settings,
    out: String,
    pos: Point,
    z: f64,
    feed: f64,
    accel: f64,
    retracted: bool,
    fan: i32,
    time: f64,
    e_total: f64,
    role_time: std::collections::HashMap<Role, f64>,
    filament_area: f64,
    last_loop: Option<Vec<Point>>,
}

/// Cross-section of an extruded line (Slic3r's rounded rectangle model).
pub fn line_area(width: f64, height: f64) -> f64 {
    let h = height.min(width);
    (width - h) * h + std::f64::consts::PI * (h / 2.0).powi(2)
}

/// Time for a straight move with trapezoidal acceleration, junction speed `vj`.
pub fn move_time(d: f64, v: f64, a: f64, vj: f64) -> f64 {
    if d <= 0.0 || v <= 0.0 {
        return 0.0;
    }
    let vj = vj.min(v);
    let a = a.max(1.0);
    let d_acc = (v * v - vj * vj) / (2.0 * a);
    if 2.0 * d_acc <= d {
        2.0 * (v - vj) / a + (d - 2.0 * d_acc) / v
    } else {
        // triangular profile
        let vp = (a * d + vj * vj).sqrt();
        2.0 * (vp - vj) / a
    }
}

impl<'a> Writer<'a> {
    fn line(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn set_accel(&mut self, a: f64) {
        let a = a.min(self.s.printer.max_accel).max(100.0).round();
        if (a - self.accel).abs() < 1.0 {
            return;
        }
        self.accel = a;
        match self.s.printer.firmware {
            Firmware::Klipper => self.line(&format!("SET_VELOCITY_LIMIT ACCEL={a:.0}")),
            Firmware::Marlin => self.line(&format!("M204 P{a:.0} T{a:.0}")),
        }
    }

    fn set_fan(&mut self, f: f64) {
        let v = (f.clamp(0.0, 100.0) * 2.55).round() as i32;
        if v != self.fan {
            self.fan = v;
            if v == 0 {
                self.line("M107");
            } else {
                self.line(&format!("M106 S{v}"));
            }
        }
    }

    fn retract(&mut self) {
        if self.retracted || self.s.printer.retract_length <= 0.0 {
            return;
        }
        let pr = &self.s.printer;
        let len = pr.retract_length;
        let f = pr.retract_speed * 60.0;
        // Wipe: move back along the loop we just printed while retracting.
        if pr.wipe_distance > 0.0 {
            if let Some(lp) = self.last_loop.take() {
                let mut remaining = pr.wipe_distance;
                let mut pts = Vec::new();
                let mut prev = self.pos;
                for q in lp.iter().skip(1) {
                    let d = dist(prev, *q);
                    if d >= remaining {
                        let t = remaining / d.max(1e-9);
                        pts.push([prev[0] + (q[0] - prev[0]) * t, prev[1] + (q[1] - prev[1]) * t]);
                        break;
                    }
                    remaining -= d;
                    pts.push(*q);
                    prev = *q;
                }
                let total: f64 = {
                    let mut l = 0.0;
                    let mut p0 = self.pos;
                    for q in &pts {
                        l += dist(p0, *q);
                        p0 = *q;
                    }
                    l
                };
                if total > 0.05 {
                    // retract 70% during wipe, the rest in place
                    let wipe_e = len * 0.7;
                    let wf = (pr.travel_speed * 0.5).min(150.0);
                    for q in pts {
                        let d = dist(self.pos, q);
                        let e = -wipe_e * d / total;
                        self.line(&format!("G1 X{:.3} Y{:.3} E{:.5} F{:.0}", q[0], q[1], e, wf * 60.0));
                        self.time += move_time(d, wf, self.accel, 5.0);
                        self.pos = q;
                    }
                    self.line(&format!("G1 E{:.5} F{f:.0}", -(len - wipe_e)));
                    self.time += (len - wipe_e) / pr.retract_speed;
                    self.retracted = true;
                    self.feed = f;
                    return;
                }
            }
        }
        self.line(&format!("G1 E{:.5} F{f:.0}", -len));
        self.time += len / pr.retract_speed;
        self.feed = f;
        self.retracted = true;
    }

    fn unretract(&mut self) {
        if !self.retracted {
            return;
        }
        let pr = &self.s.printer;
        let len = pr.retract_length + pr.deretract_extra;
        let f = pr.retract_speed * 60.0;
        self.line(&format!("G1 E{len:.5} F{f:.0}"));
        self.time += len / pr.retract_speed;
        self.feed = f;
        self.retracted = false;
    }

    fn travel(&mut self, to: Point, grid: Option<&EdgeGrid>) {
        let d = dist(self.pos, to);
        if d < 1e-4 {
            return;
        }
        let pr = &self.s.printer;
        let needs_retract = d > pr.retract_min_travel && {
            // Skip retraction when the whole move stays inside the part:
            // any ooze lands inside, where nobody sees it.
            match grid {
                Some(g) => {
                    let pieces = g.clip_polyline(&[self.pos, to]);
                    !(pieces.len() == 1 && (crate::geom::contour_length(&pieces[0], false) - d).abs() < 1e-3)
                }
                None => true,
            }
        };
        if needs_retract {
            self.retract();
        } else {
            self.last_loop = None;
        }
        let old_accel = self.accel;
        self.set_accel(pr.travel_accel);
        let f = pr.travel_speed * 60.0;
        self.line(&format!("G0 X{:.3} Y{:.3} F{f:.0}", to[0], to[1]));
        self.feed = f;
        self.time += move_time(d, pr.travel_speed, self.accel, pr.square_corner_velocity);
        self.pos = to;
        let _ = old_accel;
    }

    fn extrude_path(&mut self, path: &ExtrusionPath, base_speed: f64, accel: f64, speed_factor: f64, layer_initial: bool) {
        let s = self.s;
        let p = &s.process;
        let m = &s.material;
        let h = p.layer_height;
        let pts = &path.points;
        if pts.len() < 2 {
            return;
        }
        let initial = path.initial || layer_initial;
        let mut accel = accel;
        let mut speed = base_speed;
        if initial {
            speed = speed.min(p.initial_layer_speed);
            accel = accel.min(p.initial_layer_accel);
        }
        let is_wall = matches!(path.role, Role::OuterWall | Role::InnerWall);
        if is_wall && path.closed && path.length() < p.small_perimeter_threshold {
            speed = speed.min(p.small_perimeter_speed);
        }
        let area = line_area(path.width, h) * path.flow * m.flow_ratio;
        // Volumetric limit: never ask the hotend for more plastic than it can melt.
        if area > 0.0 && path.role != Role::Ironing {
            speed = speed.min(m.max_volumetric_flow / area);
        }
        speed = speed.min(s.printer.max_speed);
        if path.role != Role::Ironing {
            speed = (speed * speed_factor).max(m.min_print_speed.min(speed));
        }
        self.set_accel(accel);
        let fil_per_mm3 = 1.0 / self.filament_area;

        let mut seq: Vec<Point> = pts.clone();
        if path.closed {
            seq.push(pts[0]);
            // Small seam gap on outer walls hides the start/end blob.
            if path.role == Role::OuterWall {
                let gap = 0.12 * path.width;
                let n = seq.len();
                let a = seq[n - 2];
                let b = seq[n - 1];
                let d = dist(a, b);
                if d > gap * 2.0 {
                    let t = (d - gap) / d;
                    seq[n - 1] = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                }
            }
        }
        let band = p.belt_contact_band;
        let mut cur_f = -1.0;
        for j in 0..seq.len() - 1 {
            let a = seq[j];
            let b = seq[j + 1];
            let d = dist(a, b);
            if d < 1e-5 {
                continue;
            }
            let mut v = speed;
            let mut flow_mul = 1.0;
            if a[1] < band && b[1] < band {
                // Lines touching the belt: this is what holds the part down.
                v = v.min(p.belt_contact_speed);
                flow_mul = p.belt_contact_flow;
            }
            if let Some(ov) = &path.overhang {
                if ov.get(j).copied().unwrap_or(false) {
                    v = v.min(p.overhang_speed);
                }
            }
            let e = d * area * flow_mul * fil_per_mm3;
            let f = (v * 60.0).round();
            if (f - cur_f).abs() > 0.5 {
                self.line(&format!("G1 X{:.3} Y{:.3} E{:.5} F{:.0}", b[0], b[1], e, f));
                cur_f = f;
            } else {
                self.line(&format!("G1 X{:.3} Y{:.3} E{:.5}", b[0], b[1], e));
            }
            let t = move_time(d, v, self.accel, s.printer.square_corner_velocity);
            self.time += t;
            *self.role_time.entry(path.role).or_default() += t;
            self.e_total += e;
            self.pos = b;
        }
        self.feed = cur_f;
        self.last_loop = if path.closed && path.role == Role::OuterWall { Some(seq) } else { None };
    }
}

fn role_speed_accel(s: &Settings, r: Role) -> (f64, f64) {
    let p = &s.process;
    match r {
        Role::OuterWall => (p.outer_wall_speed, p.outer_wall_accel),
        Role::InnerWall => (p.inner_wall_speed, p.inner_wall_accel),
        Role::GapFill => (p.gap_fill_speed, p.inner_wall_accel),
        Role::SparseInfill => (p.infill_speed, p.infill_accel),
        Role::SolidInfill => (p.solid_infill_speed, p.infill_accel),
        Role::TopSolid => (p.top_speed, p.top_accel),
        Role::Ironing => (p.ironing_speed, p.top_accel),
        Role::Support | Role::SupportInterface => (p.support_speed, p.infill_accel),
    }
}

fn type_comment(r: Role) -> &'static str {
    match r {
        Role::OuterWall => "External perimeter",
        Role::InnerWall => "Perimeter",
        Role::GapFill => "Gap fill",
        Role::SparseInfill => "Internal infill",
        Role::SolidInfill => "Solid infill",
        Role::TopSolid => "Top solid infill",
        Role::Ironing => "Ironing",
        Role::Support => "Support material",
        Role::SupportInterface => "Support material interface",
    }
}

/// Rough time for a layer at full speed (used for minimum layer time).
fn estimate_layer_time(s: &Settings, layer: &LayerPaths) -> f64 {
    let mut t = 0.0;
    let h = s.process.layer_height;
    for p in &layer.paths {
        let (mut v, a) = role_speed_accel(s, p.role);
        let area = line_area(p.width, h) * p.flow;
        if area > 0.0 {
            v = v.min(s.material.max_volumetric_flow / area);
        }
        t += p.length() / v + v / a.max(100.0);
    }
    t
}

fn template(src: &str, s: &Settings) -> String {
    src.replace("{bed_temp}", &format!("{:.0}", s.material.bed_temp))
        .replace("{nozzle_temp}", &format!("{:.0}", s.material.nozzle_temp))
        .replace("{first_layer_nozzle_temp}", &format!("{:.0}", s.material.first_layer_nozzle_temp))
        .replace("{purge_end_x}", &format!("{:.1}", (s.printer.bed_width - 5.0).max(10.0)))
}

pub fn write_gcode(s: &Settings, layers: &[LayerPaths], slices: &[LayerSlice]) -> GcodeOutput {
    let pr = &s.printer;
    let mut w = Writer {
        s,
        out: String::with_capacity(layers.len() * 20_000),
        pos: [0.0, 0.0],
        z: 0.0,
        feed: 0.0,
        accel: 0.0,
        retracted: false,
        fan: -1,
        time: 0.0,
        e_total: 0.0,
        role_time: Default::default(),
        filament_area: std::f64::consts::PI * (pr.filament_diameter / 2.0).powi(2),
        last_loop: None,
    };

    w.line("; generated by CR30 Slicer (Rust) for the Creality CR-30 belt printer");
    w.line(&format!("; printer = {}", pr.name));
    w.line(&format!("; process = {}", s.process.name));
    w.line(&format!("; material = {}", s.material.name));
    w.line(&format!("; layer_height = {:.3}", s.process.layer_height));
    w.line(&format!("; belt_step = {:.4}", s.belt_step()));
    w.line(&format!("; gantry_angle = {:.1}", pr.gantry_angle));
    w.line("; ESTIMATE_PLACEHOLDER");
    w.line("");
    let start = template(&pr.start_gcode, s);
    w.out.push_str(&start);
    if !start.ends_with('\n') {
        w.out.push('\n');
    }
    w.line("G90");
    w.line("M83 ; relative extrusion");
    w.line(&format!("M104 S{:.0}", s.material.first_layer_nozzle_temp));
    if pr.firmware == Firmware::Klipper {
        if s.material.pressure_advance > 0.0 {
            w.line(&format!("SET_PRESSURE_ADVANCE ADVANCE={:.4}", s.material.pressure_advance));
        }
        w.line(&format!(
            "SET_VELOCITY_LIMIT VELOCITY={:.0} SQUARE_CORNER_VELOCITY={:.1}",
            pr.max_speed, pr.square_corner_velocity
        ));
    }
    let zsign = pr.belt_direction.signum() * pr.belt_scale;
    let n_layers = layers.len();
    for (li, layer) in layers.iter().enumerate() {
        if layer.paths.is_empty() {
            continue;
        }
        let z = layer.z * zsign;
        w.line(";LAYER_CHANGE");
        w.line(&format!(";Z:{:.3}", layer.z));
        w.line(&format!(";HEIGHT:{:.3}", s.process.layer_height));
        w.line(&format!("; layer {} of {}", li + 1, n_layers));
        if li == s.process.initial_layers as usize {
            w.line(&format!("M104 S{:.0}", s.material.nozzle_temp));
        }
        w.line(&format!("G1 Z{:.4} F1200", z));
        w.time += (layer.z - w.z).abs() / 20.0;
        w.z = layer.z;

        // Minimum layer time: slow everything down a little for tiny layers.
        let lt = estimate_layer_time(s, layer);
        let mut factor = 1.0;
        if s.material.min_layer_time > 0.0 && lt < s.material.min_layer_time && lt > 0.0 {
            factor = lt / s.material.min_layer_time;
        }
        if li < s.material.fan_off_first_layers as usize {
            w.set_fan(0.0);
        } else if factor < 1.0 {
            w.set_fan(s.material.fan_max);
        } else {
            w.set_fan(s.material.fan_min);
        }
        let layer_initial = li < s.process.initial_layers as usize;
        let grid = slices.get(li).filter(|sl| !sl.shapes.is_empty()).map(|sl| EdgeGrid::new(&sl.shapes, 4.0));
        let mut last_role: Option<Role> = None;
        for path in &layer.paths {
            if path.points.len() < 2 {
                continue;
            }
            if last_role != Some(path.role) {
                w.line(&format!(";TYPE:{}", type_comment(path.role)));
                w.line(&format!(";WIDTH:{:.3}", path.width));
                last_role = Some(path.role);
            }
            let support_role = matches!(path.role, Role::Support | Role::SupportInterface);
            w.travel(path.first(), if support_role { None } else { grid.as_ref() });
            w.unretract();
            let (v, a) = role_speed_accel(s, path.role);
            w.extrude_path(path, v, a, factor, layer_initial);
        }
        w.retract();
    }
    w.line(";TYPE:Custom");
    w.out.push_str(&template(&pr.end_gcode, s));

    let filament_mm = w.e_total;
    let vol = filament_mm * w.filament_area;
    let grams = vol / 1000.0 * s.material.density;
    let belt_len = layers.last().map(|l| l.z).unwrap_or(0.0);
    let stats = Stats {
        time_s: w.time,
        filament_mm,
        filament_g: grams,
        cost: grams / 1000.0 * s.material.cost_per_kg,
        layers: layers.len(),
        belt_length_mm: belt_len,
        time_by_role: {
            let mut v: Vec<(Role, f64)> = w.role_time.iter().map(|(r, t)| (*r, *t)).collect();
            v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
            v
        },
    };
    let mut est = String::new();
    let _ = write!(
        est,
        "estimated printing time (normal mode) = {}\n; filament used [mm] = {:.1}\n; filament used [g] = {:.2}\n; filament_type = PLA",
        fmt_time(stats.time_s),
        stats.filament_mm,
        stats.filament_g
    );
    let gcode = w.out.replacen("ESTIMATE_PLACEHOLDER", &est, 1);
    GcodeOutput { gcode, stats }
}

pub fn fmt_time(t: f64) -> String {
    let t = t.max(0.0) as u64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 {
        format!("{h}h {m}m {s}s")
    } else {
        format!("{m}m {s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trapezoid() {
        // long move: ~ d/v
        let t = move_time(1000.0, 100.0, 5000.0, 0.0);
        assert!((t - 10.02).abs() < 0.01, "{t}");
        // short move: triangular
        let t2 = move_time(1.0, 300.0, 1000.0, 0.0);
        assert!((t2 - 2.0 * (1000.0f64).sqrt() / 1000.0).abs() < 1e-6);
    }
}
