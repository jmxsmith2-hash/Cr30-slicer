//! G-code generation for the CR-30 (Klipper or Marlin) plus print time and
//! filament estimates.

use crate::geom::{dist, EdgeGrid, Point};
use crate::paths::{ExtrusionPath, LayerPaths, Role};
use crate::pipeline::BeltChange;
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
    /// Retraction length set by a calibration change.
    retract_override: Option<f64>,
}

/// Where the current layer sits, for scarf seams.
#[derive(Clone, Copy)]
struct LayerZ {
    /// Nozzle position on the belt (top of the layer).
    top: f64,
    step: f64,
    /// Belt direction and scale for written Z values.
    zsign: f64,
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

/// Klipper's cornering model: the speed the toolhead keeps through a corner
/// between unit directions `a` and `b` (square_corner_velocity `scv`).
pub fn junction_speed(a: Point, b: Point, accel: f64, scv: f64) -> f64 {
    let cos_theta = -(a[0] * b[0] + a[1] * b[1]);
    if cos_theta < -0.999999 {
        return f64::MAX; // straight on
    }
    if cos_theta > 0.999999 {
        return 0.0; // full reversal
    }
    let jd = scv * scv * (2f64.sqrt() - 1.0) / accel.max(1.0);
    let sin_half = (0.5 * (1.0 - cos_theta)).sqrt();
    let r = sin_half / (1.0 - sin_half);
    (accel.max(1.0) * jd * r).sqrt()
}

/// Append `v` with `p` decimals, exactly as `{:.p$}` would write it, but
/// several times faster: G-code is mostly numbers. Values within a hair of
/// a rounding tie (or not finite) go through the standard formatter, so the
/// output is the same to the last digit.
fn push_fixed(out: &mut String, v: f64, p: usize) {
    const POW: [f64; 6] = [1.0, 10.0, 100.0, 1e3, 1e4, 1e5];
    let x = v.abs() * POW[p];
    let r = x.round();
    if !(x < 1e15) || ((x - x.floor()) - 0.5).abs() < 1e-6 {
        let _ = write!(out, "{v:.p$}");
        return;
    }
    if v.is_sign_negative() {
        out.push('-');
    }
    let mut n = r as u64;
    let mut buf = [0u8; 24];
    let mut i = buf.len();
    let mut digits = 0;
    loop {
        if digits == p && p > 0 {
            i -= 1;
            buf[i] = b'.';
        }
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        digits += 1;
        if n == 0 && digits > p {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&buf[i..]).unwrap());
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

    fn retraction(&self) -> (f64, f64) {
        let (len, speed) = self.s.retraction();
        (self.retract_override.unwrap_or(len), speed)
    }

    fn retract(&mut self) {
        let (len, rspeed) = self.retraction();
        if self.retracted || len <= 0.0 {
            return;
        }
        let pr = &self.s.printer;
        let f = rspeed * 60.0;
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
                    self.time += (len - wipe_e) / rspeed;
                    self.retracted = true;
                    self.feed = f;
                    return;
                }
            }
        }
        self.line(&format!("G1 E{:.5} F{f:.0}", -len));
        self.time += len / rspeed;
        self.feed = f;
        self.retracted = true;
    }

    fn unretract(&mut self) {
        if !self.retracted {
            return;
        }
        let (rlen, rspeed) = self.retraction();
        let len = rlen + self.s.printer.deretract_extra;
        let f = rspeed * 60.0;
        self.line(&format!("G1 E{len:.5} F{f:.0}"));
        self.time += len / rspeed;
        self.feed = f;
        self.retracted = false;
    }

    fn travel(&mut self, to: Point, grid: Option<&EdgeGrid>, no_retract_below: f64) {
        let d = dist(self.pos, to);
        if d < 1e-4 {
            return;
        }
        let pr = &self.s.printer;
        let needs_retract = d > pr.retract_min_travel.max(no_retract_below) && {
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
        let o = &mut self.out;
        o.push_str("G0 X");
        push_fixed(o, to[0], 3);
        o.push_str(" Y");
        push_fixed(o, to[1], 3);
        o.push_str(" F");
        push_fixed(o, f, 0);
        o.push('\n');
        self.feed = f;
        self.time += move_time(d, pr.travel_speed, self.accel, pr.square_corner_velocity);
        self.pos = to;
        let _ = old_accel;
    }

    fn extrude_path(
        &mut self,
        path: &ExtrusionPath,
        h: f64,
        base_speed: f64,
        accel: f64,
        speed_factor: f64,
        layer_initial: bool,
        lz: LayerZ,
        grid: Option<&EdgeGrid>,
    ) {
        let s = self.s;
        let p = &s.process;
        let m = &s.material;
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
        speed = speed.min(s.printer.max_speed);
        let slowable = path.role != Role::Ironing;
        self.set_accel(accel);
        let fil_per_mm3 = 1.0 / self.filament_area;
        let seg_area = |j: usize| -> f64 {
            let w = path.segment_width(j);
            let a = if path.role == Role::Bridge {
                // Bridges hang in the air as round strands.
                std::f64::consts::PI * (w * 0.5).powi(2)
            } else {
                line_area(w, h)
            };
            a * path.flow * m.flow_ratio
        };

        // Scarf seam: the outer loop starts low and thin, ramps up to full
        // height, and its end runs over the ramp again, filling it in.
        let scarf = p.scarf_seam
            && path.closed
            && path.role == Role::OuterWall
            && !initial
            && p.scarf_length > 0.5
            && lz.step > 0.0
            && path.length() > p.scarf_length * 2.5;
        // Points to visit, each with the index of the original segment that starts there.
        let mut seq: Vec<(Point, usize)> = pts.iter().copied().zip(0..).collect();
        if path.closed {
            seq.push((pts[0], pts.len() - 1));
            // Small seam gap on outer walls hides the start/end blob.
            if path.role == Role::OuterWall && !scarf {
                let gap = 0.12 * path.width;
                let n = seq.len();
                let a = seq[n - 2].0;
                let b = seq[n - 1].0;
                let d = dist(a, b);
                if d > gap * 2.0 {
                    let t = (d - gap) / d;
                    seq[n - 1].0 = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                }
            }
        }
        let perimeter = path.length();
        let scarf_len = p.scarf_length;
        let sh = p.scarf_start_height.clamp(0.0, 0.9);
        if scarf {
            // Run on over the start of the loop for the overlap.
            let mut left = scarf_len;
            for j in 0..pts.len() {
                let a = pts[j];
                let b = pts[(j + 1) % pts.len()];
                let d = dist(a, b);
                if d >= left {
                    let t = left / d.max(1e-9);
                    seq.push(([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], j));
                    break;
                }
                left -= d;
                seq.push((b, j + 1));
            }
            // Split the ramps into small steps.
            let step_len = scarf_len / p.scarf_steps.max(2) as f64;
            let mut fine: Vec<(Point, usize)> = vec![seq[0]];
            let mut arc = 0.0;
            for k in 1..seq.len() {
                let (a, ja) = seq[k - 1];
                let (b, _) = seq[k];
                let d = dist(a, b);
                let in_ramp = |s0: f64| s0 < scarf_len || s0 + d > perimeter;
                if d > step_len && in_ramp(arc) {
                    let cnt = (d / step_len).ceil() as usize;
                    for q in 1..cnt {
                        let t = q as f64 / cnt as f64;
                        fine.push(([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], ja));
                    }
                }
                fine.push(seq[k]);
                arc += d;
            }
            seq = fine;
        }
        // (flow multiplier, nozzle Z) at arc length `at` along the scarf loop
        let ramp = |mid: f64, end: f64| -> (f64, f64) {
            if !scarf {
                return (1.0, lz.top);
            }
            // On a belt, lowering the nozzle for the ramp would mean running
            // the belt backwards, so the ramp is done with flow alone.
            let _ = end;
            if mid < scarf_len {
                (sh + (1.0 - sh) * mid / scarf_len, lz.top)
            } else if mid > perimeter {
                ((1.0 - sh) * (1.0 - ((mid - perimeter) / scarf_len).min(1.0)), lz.top)
            } else {
                (1.0, lz.top)
            }
        };
        let band = p.belt_contact_band;
        // Wavy infill: the belt follows a gentle egg-crate wave, the same in
        // every layer, faded out near walls and at both ends of the line so
        // the path starts and ends at the layer.
        let wave = match path.wave {
            Some([frac, lambda]) if path.role == Role::SparseInfill && !initial && lz.step > 0.0 && frac > 0.0 => {
                Some((frac.min(0.5) * lz.step, lambda.max(2.0)))
            }
            _ => None,
        };
        let total_len: f64 = seq.windows(2).map(|w| dist(w[0].0, w[1].0)).sum();
        let wall_band = p.wall_count as f64 * p.line_width;
        let wave_z = |q: Point, at: f64| -> f64 {
            let Some((amp, lambda)) = wave else { return lz.top };
            let fade = (lambda * 0.125).max(1.0);
            let mut t = (at.min(total_len - at) / fade).clamp(0.0, 1.0);
            if let Some(g) = grid {
                let d = g.nearest_edge(q, wall_band + fade);
                t = t.min(((d - wall_band) / fade).clamp(0.0, 1.0));
            }
            let t = t * t * (3.0 - 2.0 * t);
            let k = std::f64::consts::TAU / lambda;
            lz.top + amp * t * (k * q[0]).sin() * (k * q[1]).sin()
        };
        let piece = wave.map(|(_, l)| (l / 16.0).clamp(0.25, 1.0));
        // Work out every segment first, then write them (arcs need look-ahead).
        let mut segs: Vec<Seg> = Vec::with_capacity(seq.len());
        let mut arc = 0.0;
        let mut prev_z = lz.top;
        for j in 0..seq.len() - 1 {
            let (a0, orig) = seq[j];
            let b0 = seq[j + 1].0;
            let d0 = dist(a0, b0);
            if d0 < 1e-5 {
                continue;
            }
            let n = piece.map(|pc| (d0 / pc).ceil().max(1.0) as usize).unwrap_or(1);
            for k in 0..n {
                let lerp = |t: f64| [a0[0] + (b0[0] - a0[0]) * t, a0[1] + (b0[1] - a0[1]) * t];
                let (a, b) = (lerp(k as f64 / n as f64), lerp((k + 1) as f64 / n as f64));
                let d = d0 / n as f64;
                let (ramp_flow, mut z) = ramp(arc + d * 0.5, arc + d);
                arc += d;
                if wave.is_some() {
                    z = wave_z(b, arc);
                }
                let area = seg_area(orig.min(pts.len() - 1));
                let mut v = speed;
                // Volumetric limit: never ask the hotend for more plastic than it can melt.
                if area > 0.0 && slowable {
                    v = v.min(m.max_volumetric_flow / area);
                }
                if slowable {
                    v = (v * speed_factor).max(m.min_print_speed.min(v));
                }
                // The belt has to keep up with the wave.
                let slope = (z - prev_z).abs() * lz.zsign.abs() / d;
                if slope > 1e-9 {
                    v = v.min(crate::check::BELT_MAX_SPEED * 0.95 / slope);
                }
                prev_z = z;
                let mut flow_mul = ramp_flow;
                if a[1] < band && b[1] < band {
                    // Lines touching the belt: this is what holds the part down.
                    v = v.min(p.belt_contact_speed);
                    flow_mul *= p.belt_contact_flow;
                }
                if let Some(ov) = &path.overhang {
                    if ov.get(orig).copied().unwrap_or(false) {
                        v = v.min(p.overhang_speed);
                    }
                }
                let e = d * area * flow_mul * fil_per_mm3;
                segs.push(Seg { from: a, to: b, d, e, f: (v * 60.0).round(), z });
            }
        }
        let seq: Vec<Point> = seq.into_iter().map(|q| q.0).collect();
        let mut cur_z = lz.top;
        if scarf && !segs.is_empty() {
            // Tells the self-check that the thin ramp lines are on purpose.
            self.line(";SCARF");
        }
        if let Some((amp, _)) = wave {
            // Tells the self-check that the belt runs back on purpose, by at most this much.
            // Rounded up, plus the rounding of the Z values themselves, so the
            // deepest dip is never read as going past it.
            let a = (amp * lz.zsign.abs() * 1e4).ceil() / 1e4 + 1e-4;
            self.line(&format!(";WAVY A={a:.4}"));
        }
        let arcs = s.printer.arc_fitting && path.role != Role::Ironing && segs.len() >= 3 && wave.is_none();
        let mut cur_f = -1.0;
        let mut j = 0;
        while j < segs.len() {
            if arcs {
                if let Some(fit) = fit_arc(&segs, j, s.printer.arc_tolerance.max(0.001)) {
                    let (e, d): (f64, f64) =
                        segs[j..fit.end].iter().fold((0.0, 0.0), |acc, sg| (acc.0 + sg.e, acc.1 + sg.d));
                    let start = segs[j].from;
                    let end = segs[fit.end - 1].to;
                    let f = segs[j].f;
                    let mut line = format!(
                        "{} X{:.3} Y{:.3} I{:.3} J{:.3} E{:.5}",
                        if fit.ccw { "G3" } else { "G2" },
                        end[0],
                        end[1],
                        fit.centre[0] - start[0],
                        fit.centre[1] - start[1],
                        e
                    );
                    if (f - cur_f).abs() > 0.5 {
                        let _ = write!(line, " F{f:.0}");
                        cur_f = f;
                    }
                    self.line(&line);
                    // arcs keep their speed through the curve
                    let t = move_time(d, f / 60.0, self.accel, f / 60.0 * 0.7);
                    self.time += t;
                    *self.role_time.entry(path.role).or_default() += t;
                    self.e_total += e;
                    self.pos = end;
                    j = fit.end;
                    continue;
                }
            }
            let sg = segs[j];
            let o = &mut self.out;
            o.push_str("G1 X");
            push_fixed(o, sg.to[0], 3);
            o.push_str(" Y");
            push_fixed(o, sg.to[1], 3);
            if (sg.z - cur_z).abs() > 1e-6 {
                o.push_str(" Z");
                push_fixed(o, sg.z * lz.zsign, 4);
                cur_z = sg.z;
            }
            o.push_str(" E");
            push_fixed(o, sg.e, 5);
            if (sg.f - cur_f).abs() > 0.5 {
                o.push_str(" F");
                push_fixed(o, sg.f, 0);
                cur_f = sg.f;
            }
            o.push('\n');
            let scv = s.printer.square_corner_velocity;
            let dir = |k: usize| {
                let g = &segs[k];
                [(g.to[0] - g.from[0]) / g.d, (g.to[1] - g.from[1]) / g.d]
            };
            let v_in = if j > 0 { junction_speed(dir(j - 1), dir(j), self.accel, scv) } else { scv };
            let v_out = if j + 1 < segs.len() { junction_speed(dir(j), dir(j + 1), self.accel, scv) } else { scv };
            let t = move_time(sg.d, sg.f / 60.0, self.accel, v_in.min(v_out));
            self.time += t;
            *self.role_time.entry(path.role).or_default() += t;
            self.e_total += sg.e;
            self.pos = sg.to;
            j += 1;
        }
        self.feed = cur_f;
        self.last_loop = if path.closed && path.role == Role::OuterWall { Some(seq) } else { None };
    }
}

#[derive(Clone, Copy, Debug)]
struct Seg {
    from: Point,
    to: Point,
    d: f64,
    e: f64,
    f: f64,
    /// Nozzle Z at the end of the segment (differs from the layer only on scarf seams).
    z: f64,
}

struct ArcFit {
    /// One past the last segment covered.
    end: usize,
    centre: Point,
    ccw: bool,
}

fn circumcentre(a: Point, b: Point, c: Point) -> Option<Point> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-12 {
        return None;
    }
    let a2 = a[0] * a[0] + a[1] * a[1];
    let b2 = b[0] * b[0] + b[1] * b[1];
    let c2 = c[0] * c[0] + c[1] * c[1];
    Some([
        (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d,
        (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d,
    ])
}

/// Longest arc starting at segment `start` that stays within `tol` of every
/// point and segment, with constant feed rate and flow. Needs >= 3 segments.
fn fit_arc(segs: &[Seg], start: usize, tol: f64) -> Option<ArcFit> {
    const MIN_SEGS: usize = 3;
    const MAX_SEGS: usize = 400;
    let flow = |s: &Seg| s.e / s.d;
    let f0 = segs[start].f;
    let z0 = segs[start].z;
    let fl0 = flow(&segs[start]);
    let check = |end: usize| -> Option<ArcFit> {
        // points: segs[start].from, then every .to up to end-1
        let p0 = segs[start].from;
        let pe = segs[end - 1].to;
        let pm = segs[start + (end - start) / 2].from;
        let c = circumcentre(p0, pm, pe)?;
        let r = dist(c, p0);
        if !(0.5..=1000.0).contains(&r) {
            return None;
        }
        let cross = |a: Point, b: Point| (a[0] - c[0]) * (b[1] - c[1]) - (a[1] - c[1]) * (b[0] - c[0]);
        let ccw = cross(p0, segs[start].to) > 0.0;
        let mut sweep = 0.0;
        for sg in &segs[start..end] {
            if sg.f != f0 || sg.z != z0 || (flow(sg) - fl0).abs() > fl0 * 0.01 + 1e-9 {
                return None;
            }
            if (dist(c, sg.to) - r).abs() > tol {
                return None;
            }
            // chord sag must stay within tolerance, and keep turning one way
            if sg.d >= 2.0 * r {
                return None;
            }
            let sag = r - (r * r - sg.d * sg.d * 0.25).sqrt();
            if sag > tol {
                return None;
            }
            let cr = cross(sg.from, sg.to);
            if (cr > 0.0) != ccw || cr.abs() < 1e-12 {
                return None;
            }
            sweep += 2.0 * (sg.d * 0.5 / r).asin();
        }
        if sweep > std::f64::consts::TAU * 0.95 {
            return None;
        }
        Some(ArcFit { end, centre: c, ccw })
    };
    let mut best = None;
    let mut end = start + MIN_SEGS;
    while end <= segs.len() && end - start <= MAX_SEGS {
        match check(end) {
            Some(f) => {
                best = Some(f);
                end += 1;
            }
            None => break,
        }
    }
    best
}

/// Longest move between supports without a retraction, mm.
const SUPPORT_HOP: f64 = 6.0;

fn role_speed_accel(s: &Settings, r: Role) -> (f64, f64) {
    let p = &s.process;
    match r {
        Role::OuterWall => (p.outer_wall_speed, p.outer_wall_accel),
        Role::InnerWall => (p.inner_wall_speed, p.inner_wall_accel),
        Role::GapFill => (p.gap_fill_speed, p.inner_wall_accel),
        Role::SparseInfill => (p.infill_speed, p.infill_accel),
        Role::SolidInfill => (p.solid_infill_speed, p.infill_accel),
        Role::TopSolid => (p.top_speed, p.top_accel),
        Role::Bridge => (p.bridge_speed, p.top_accel),
        Role::Ironing => (p.ironing_speed, p.top_accel),
        Role::Support | Role::SupportInterface => (p.support_speed, p.infill_accel),
        Role::Brim => (p.belt_contact_speed, p.initial_layer_accel),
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
        Role::Bridge => "Bridge infill",
        Role::Ironing => "Ironing",
        Role::Support => "Support material",
        Role::SupportInterface => "Support material interface",
        Role::Brim => "Skirt/Brim",
    }
}

/// Rough time for a layer at full speed (used for minimum layer time).
fn estimate_layer_time(s: &Settings, layer: &LayerPaths) -> f64 {
    let mut t = 0.0;
    let h = layer.height;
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

/// Text from a settings or project file, safe to put in a G-code comment: a
/// line break there would start a new line the printer runs as a command.
fn comment_text(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Belt (Z) feed rate: the CR-30's belt is limited to 5 mm/s
/// (Klipper's reference config: max_z_velocity: 5).
pub const BELT_FEED: f64 = 300.0;

fn template(src: &str, s: &Settings) -> String {
    src.replace("{bed_temp}", &format!("{:.0}", s.material.bed_temp))
        .replace("{nozzle_temp}", &format!("{:.0}", s.material.nozzle_temp))
        .replace("{first_layer_nozzle_temp}", &format!("{:.0}", s.material.first_layer_nozzle_temp))
        .replace("{purge_end_x}", &format!("{:.1}", (s.printer.bed_width - 5.0).max(10.0)))
        // Belt moves that follow the belt's direction and scale, so a
        // reversed belt still moves the print away from the nozzle.
        .replace("{purge_advance}", &short(3.0 * belt_sign(s)))
        .replace("{roll_out}", &short(20.0 * belt_sign(s)))
}

/// Up to 3 decimals without trailing zeros ("3", "-20", "3.15").
fn short(v: f64) -> String {
    let t = format!("{v:.3}");
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Machine Z per mm of real belt travel, sign included.
fn belt_sign(s: &Settings) -> f64 {
    s.printer.belt_direction.signum() * s.printer.belt_scale
}

/// `slices` is the union of every object per layer (used to keep travel
/// moves inside the parts).
///
/// `changes` are calibration settings that switch at belt positions
/// (absolute machine Z); `z_origin` is the absolute position of layer z = 0.
pub fn write_gcode(
    s: &Settings,
    layers: &[LayerPaths],
    slices: &[LayerSlice],
    changes: &[BeltChange],
    z_origin: f64,
) -> GcodeOutput {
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
        retract_override: None,
    };
    let mut changes: Vec<&BeltChange> = changes.iter().collect();
    changes.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap());
    let mut next_change = 0;
    let mut target_temp = s.material.nozzle_temp;
    let mut fan_override: Option<f64> = None;

    w.line("; generated by CR30 Slicer (Rust) for the Creality CR-30 belt printer");
    w.line(&format!("; printer = {}", comment_text(&pr.name)));
    w.line(&format!("; process = {}", comment_text(&s.process.name)));
    w.line(&format!("; material = {}", comment_text(&s.material.name)));
    w.line(&format!("; layer_height = {:.3}", s.process.layer_height));
    if s.process.adaptive_layers {
        w.line(&format!(
            "; adaptive_layers = {:.3}..{:.3}",
            s.process.adaptive_min_height, s.process.adaptive_max_height
        ));
    }
    w.line(&format!("; filament_type = {}", comment_text(&s.material.filament_type)));
    if pr.arc_fitting {
        w.line("; arc_fitting = 1 (Klipper needs [gcode_arcs] in printer.cfg)");
    }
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
        // The nozzle sits at the top of the layer it prints.
        let top = layer.z + layer.step * 0.5;
        let z = top * zsign;
        w.line(";LAYER_CHANGE");
        w.line(&format!(";Z:{:.3}", top));
        w.line(&format!(";HEIGHT:{:.3}", layer.height));
        w.line(&format!("; layer {} of {}", li + 1, n_layers));
        // Calibration changes that start in this layer.
        while next_change < changes.len() && changes[next_change].at <= z_origin + top {
            let c = changes[next_change];
            next_change += 1;
            w.line(&format!("; calibration: {}", if c.label.is_empty() { "change".to_string() } else { comment_text(&c.label) }));
            if let Some(t) = c.nozzle_temp {
                target_temp = t;
                if li >= s.process.initial_layers as usize {
                    w.line(&format!("M104 S{t:.0}"));
                }
            }
            if let Some(k) = c.pressure_advance {
                match pr.firmware {
                    Firmware::Klipper => w.line(&format!("SET_PRESSURE_ADVANCE ADVANCE={k:.4}")),
                    Firmware::Marlin => w.line(&format!("M900 K{k:.4}")),
                }
            }
            if let Some(r) = c.retract_length {
                w.retract_override = Some(r);
            }
            if let Some(f) = c.fan {
                fan_override = Some(f);
            }
        }
        if li == s.process.initial_layers as usize {
            w.line(&format!("M104 S{:.0}", target_temp));
        }
        w.line(&format!("G1 Z{:.4} F{BELT_FEED:.0}", z));
        w.time += (top - w.z).abs() / (BELT_FEED / 60.0) + 0.05;
        w.z = top;

        // Minimum layer time: slow everything down a little for tiny layers.
        let lt = estimate_layer_time(s, layer);
        let mut factor = 1.0;
        if s.material.min_layer_time > 0.0 && lt < s.material.min_layer_time && lt > 0.0 {
            factor = lt / s.material.min_layer_time;
        }
        let mat = &s.material;
        let fan_off = li < mat.fan_off_first_layers as usize;
        // More fan for quicker layers: fan_max at min_layer_time (or faster),
        // easing down to fan_min at full_fan_layer_time.
        let layer_fan = if fan_off {
            0.0
        } else if let Some(f) = fan_override {
            f
        } else if factor < 1.0 || lt <= mat.min_layer_time {
            mat.fan_max
        } else if lt < mat.full_fan_layer_time && mat.full_fan_layer_time > mat.min_layer_time {
            let k = (lt - mat.min_layer_time) / (mat.full_fan_layer_time - mat.min_layer_time);
            mat.fan_max + (mat.fan_min - mat.fan_max) * k
        } else {
            mat.fan_min
        };
        w.set_fan(layer_fan);
        let layer_initial = li < s.process.initial_layers as usize;
        let grid = slices.get(li).filter(|sl| !sl.shapes.is_empty()).map(|sl| EdgeGrid::new(&sl.shapes, 4.0));
        let mut last_role: Option<Role> = None;
        let mut after_support = false;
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
            // Short hops from one support to the next need no retraction: a
            // string between supports does no harm (one across the part would).
            let over_part = || grid.as_ref().is_some_and(|g| !g.clip_polyline(&[w.pos, path.first()]).is_empty());
            let hop = if support_role && after_support && !over_part() { SUPPORT_HOP } else { 0.0 };
            after_support = support_role;
            w.travel(path.first(), if support_role { None } else { grid.as_ref() }, hop);
            w.unretract();
            // Cooling per feature: bridges and overhangs want more air,
            // support interfaces their own amount.
            let overhang = path.overhang.as_ref().is_some_and(|o| o.iter().any(|x| *x));
            let fan = if fan_off || fan_override.is_some() {
                layer_fan
            } else if path.role == Role::Bridge {
                mat.bridge_fan.max(layer_fan)
            } else if overhang {
                mat.overhang_fan.max(layer_fan)
            } else if path.role == Role::SupportInterface {
                mat.support_interface_fan
            } else {
                layer_fan
            };
            w.set_fan(fan);
            let (v, a) = role_speed_accel(s, path.role);
            w.extrude_path(path, layer.height, v, a, factor, layer_initial, LayerZ { top, step: layer.step, zsign }, grid.as_ref());
        }
        w.retract();
    }
    w.line(";TYPE:Custom");
    // Park the gantry above the highest point printed, inside its travel.
    let max_y = layers.iter().flat_map(|l| l.paths.iter()).flat_map(|p| p.points.iter()).map(|q| q[1]).fold(0.0, f64::max);
    let park_y = (max_y + 10.0).min(pr.gantry_travel - 1.0).max(0.0);
    w.out.push_str(&template(&pr.end_gcode, s).replace("{park_y}", &format!("{park_y:.1}")));

    let filament_mm = w.e_total;
    let vol = filament_mm * w.filament_area;
    let grams = vol / 1000.0 * s.material.density;
    let belt_len = layers.last().map(|l| l.z + l.step * 0.5).unwrap_or(0.0);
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
        "estimated printing time (normal mode) = {}\n; filament used [mm] = {:.1}\n; filament used [g] = {:.2}",
        fmt_time(stats.time_s),
        stats.filament_mm,
        stats.filament_g
    );
    let gcode = w.out.replacen("ESTIMATE_PLACEHOLDER", &est, 1);
    let gcode = crate::level::apply(&gcode, &pr.belt_level, pr.gantry_travel);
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

    #[test]
    fn push_fixed_matches_the_standard_formatter() {
        let mut vals: Vec<f64> = vec![0.0, -0.0, 0.5, 1.5, 2.5, -2.5, 0.0005, 1.0005, 0.00049999, -0.0001, 123.4565, 1e9 + 0.25, f64::NAN, f64::INFINITY, -f64::INFINITY, 1e20];
        let mut x: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..200_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let mag = [1.0, 10.0, 1000.0, 0.01, 1e6][(x % 5) as usize];
            vals.push(((x >> 11) as f64 / (1u64 << 53) as f64 - 0.5) * 2.0 * mag);
            // values on and near decimal ties
            vals.push(((x % 2_000_000) as f64 - 1e6) / 2000.0);
        }
        for &v in &vals {
            for p in 0..=5 {
                let mut a = String::new();
                push_fixed(&mut a, v, p);
                assert_eq!(a, format!("{v:.p$}"), "{v:e} with {p} decimals");
            }
        }
    }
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

    #[test]
    fn cornering() {
        let scv = 5.0;
        // 90° corner = square corner velocity
        let v = junction_speed([1.0, 0.0], [0.0, 1.0], 3000.0, scv);
        assert!((v - scv).abs() < 1e-9, "{v}");
        // straight on: no slowdown; gentle bend: faster than a square corner
        assert_eq!(junction_speed([1.0, 0.0], [1.0, 0.0], 3000.0, scv), f64::MAX);
        let a = 10f64.to_radians();
        assert!(junction_speed([1.0, 0.0], [a.cos(), a.sin()], 3000.0, scv) > 4.0 * scv);
    }

    #[test]
    fn arc_fit_on_circle() {
        // 36-gon of radius 10: should become one or two arcs
        let pts: Vec<Point> = (0..=36)
            .map(|k| {
                let a = k as f64 / 36.0 * std::f64::consts::PI * 1.5;
                [10.0 * a.cos(), 10.0 * a.sin()]
            })
            .collect();
        let segs: Vec<Seg> = pts
            .windows(2)
            .map(|w| {
                let d = dist(w[0], w[1]);
                Seg { from: w[0], to: w[1], d, e: d * 0.03, f: 3000.0, z: 0.0 }
            })
            .collect();
        let fit = fit_arc(&segs, 0, 0.05).expect("arc");
        assert_eq!(fit.end, segs.len());
        assert!(dist(fit.centre, [0.0, 0.0]) < 1e-6);
        assert!(fit.ccw);
        // a straight line is not an arc
        let line: Vec<Seg> = (0..5)
            .map(|k| Seg { from: [k as f64, 0.0], to: [k as f64 + 1.0, 0.0], d: 1.0, e: 0.03, f: 3000.0, z: 0.0 })
            .collect();
        assert!(fit_arc(&line, 0, 0.05).is_none());
    }
}
