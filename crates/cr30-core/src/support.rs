//! Belt-aware supports.
//!
//! On a belt printer gravity is not along the layer stacking direction. An
//! overhang is detected relative to the layer below *along the layer normal*
//! (that is what the new line is printed onto), but the support column under
//! it must drop straight down in the world onto the belt. In machine space a
//! world-vertical line moves down the gantry by `ΔZ / cos θ` every layer, so
//! supports are propagated layer by layer with that shift, clipped against
//! the part (with an XY gap) and against the belt surface (Y >= 0).

use crate::belt::BeltTransform;
use crate::geom::{self, Shapes};
use crate::settings::{Settings, SupportStyle};
use crate::slice::LayerSlice;
use rayon::prelude::*;

#[derive(Clone, Debug, Default)]
pub struct SupportLayer {
    pub body: Shapes,
    pub interface: Shapes,
    /// Wide pad on the belt round every support that stands on it.
    pub foot: Shapes,
}

impl SupportLayer {
    pub fn is_empty(&self) -> bool {
        self.body.is_empty() && self.interface.is_empty() && self.foot.is_empty()
    }
}

/// How far a support's foot reaches past it on the belt, mm.
pub const FOOT_REACH: f64 = 3.0;

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Shapes {
    vec![vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]]
}

/// How far from level an underside may slope and still be held up like a flat
/// one, degrees.
const FLAT_MARGIN: f64 = 8.0;

/// Overhanging areas of every layer of one object.
///
/// One threshold cannot serve every direction on a tilted layer. At a gantry
/// angle θ a level underside creeps down the gantry at 90° − θ from the layer
/// normal, and a plain vertical wall creeps up it at θ: near 45° those are the
/// same number, although only the underside hangs in the air. So growth down
/// the gantry gets a tighter limit, set just under a level underside, and
/// every other direction keeps `support_angle`.
pub fn overhangs(slices: &[LayerSlice], s: &Settings, t: &BeltTransform) -> Vec<Shapes> {
    let p = &s.process;
    let w = p.line_width;
    let tan = p.support_angle.clamp(5.0, 89.0).to_radians().tan();
    let flat_tan = (90.0 - t.sin.atan2(t.cos).to_degrees() - FLAT_MARGIN).clamp(5.0, 89.0).to_radians().tan();
    let belt = rect(-1e4, -1e4, 1e4, w);
    (0..slices.len())
        .into_par_iter()
        .map(|i| {
            let cur = &slices[i].shapes;
            if cur.is_empty() {
                return Vec::new();
            }
            let supported = if i == 0 || slices[i - 1].shapes.is_empty() {
                Vec::new()
            } else {
                let dz = slices[i].z - slices[i - 1].z;
                let shift = t.normal_shift_dz(dz);
                let allow = slices[i].height * tan;
                let below = &slices[i - 1].shapes;
                let held = geom::offset(&geom::translate(below, 0.0, shift), allow);
                // Moving the same reach up the gantry shortens it downward only.
                let less = allow - slices[i].height * flat_tan;
                if less > 0.0 {
                    let up = geom::offset(&geom::translate(below, 0.0, shift + less), allow);
                    geom::intersection(&held, &up)
                } else {
                    held
                }
            };
            let mut ov = geom::difference(cur, &supported);
            ov = geom::difference(&ov, &belt);
            // Keep thin slivers: a gradual overhang adds a thin ring every layer,
            // and the rings accumulate into a solid support area further down.
            ov = geom::opening(&ov, w * 0.02);
            ov.retain(|sh| geom::shapes_area(&vec![sh.clone()]) >= p.support_min_area * 0.1);
            // Floating starts: an island that touches neither the previous layer
            // nor the belt is printed in mid-air. Later layers build on it (a belt
            // printer can extend a ceiling along the belt indefinitely), so it is
            // this leading edge that must be held up, however thin it is.
            let mut floating: Shapes = Vec::new();
            for sh in cur {
                let island = vec![sh.clone()];
                if geom::intersection(&island, &supported).is_empty()
                    && geom::intersection(&island, &belt).is_empty()
                {
                    floating.extend(geom::offset(&island, w));
                }
            }
            if !floating.is_empty() {
                ov = geom::union(&ov, &floating);
            }
            ov
        })
        .collect()
}

/// Leave out overhangs that the model sits close beneath: the ceiling of a
/// hole, a short gap. Looking straight down in the world from points of
/// each overhang island, if the model is met within `max_gap` mm from every
/// one of them, the island gets no support. Gaps down to the belt keep theirs.
pub fn skip_short_gaps(slices: &[LayerSlice], ov: Vec<Shapes>, t: &BeltTransform, max_gap: f64) -> Vec<Shapes> {
    if max_gap <= 0.0 {
        return ov;
    }
    let layer_at = |z: f64| -> Option<usize> {
        let k = slices.partition_point(|l| l.z < z);
        [k.wrapping_sub(1), k]
            .into_iter()
            .filter(|&i| i < slices.len())
            .min_by(|&a, &b| (slices[a].z - z).abs().total_cmp(&(slices[b].z - z).abs()))
            .filter(|&i| (slices[i].z - z).abs() <= slices[i].step)
    };
    // Is the model within `max_gap` straight below this point of layer `i`?
    let short = |i: usize, q: geom::Point| -> bool {
        let top = t.machine_to_world([q[0], q[1], slices[i].z]);
        let mut h = 0.8;
        while h <= max_gap {
            let p = [top[0], top[1], top[2] - h];
            if p[2] <= 0.0 {
                return false;
            }
            let m = t.world_to_machine(p);
            if let Some(j) = layer_at(m[2]) {
                let y = m[1] - t.normal_shift_dz(m[2] - slices[j].z);
                if geom::point_in_shapes(&slices[j].shapes, [m[0], y]) {
                    return true;
                }
            }
            h += 0.25;
        }
        false
    };
    ov.into_par_iter()
        .enumerate()
        .map(|(i, o)| {
            o.into_iter()
                .filter(|sh| {
                    // samples about every millimetre round the outline
                    let mut pts: Vec<geom::Point> = Vec::new();
                    for c in sh {
                        for k in 0..c.len() {
                            let (a, b) = (c[k], c[(k + 1) % c.len()]);
                            let n = geom::dist(a, b).ceil().max(1.0) as usize;
                            pts.extend((0..n).map(|j| {
                                let f = j as f64 / n as f64;
                                [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
                            }));
                        }
                    }
                    // Points on the part's own side faces see only its edge
                    // below them, so most points, not all, decide.
                    let n_short = pts.iter().filter(|&&q| short(i, q)).count();
                    (n_short as f64) < pts.len() as f64 * 0.8
                })
                .collect()
        })
        .collect()
}

/// Combine automatic overhangs with painted enforcers and blockers.
/// `auto` is false when automatic supports are off for the object: then only
/// enforced areas get support.
pub fn apply_paint(
    slices: &[LayerSlice],
    ov: Vec<Shapes>,
    enforce: &[Shapes],
    block: &[Shapes],
    auto: bool,
    w: f64,
) -> Vec<Shapes> {
    ov.into_par_iter()
        .enumerate()
        .map(|(i, o)| {
            let mut o = if auto { o } else { Vec::new() };
            if let Some(b) = block.get(i).filter(|b| !b.is_empty()) {
                o = geom::difference(&o, &geom::offset(b, w));
            }
            if let Some(e) = enforce.get(i).filter(|e| !e.is_empty()) {
                let e = geom::intersection(e, &geom::offset(&slices[i].shapes, w * 0.5));
                o = geom::union(&o, &e);
            }
            o
        })
        .collect()
}

fn layer_vshift(slices: &[LayerSlice], t: &BeltTransform, i: usize) -> f64 {
    // shift between layer i and i-1
    if i == 0 {
        return t.vertical_shift_dz(slices[0].step);
    }
    t.vertical_shift_dz(slices[i].z - slices[i - 1].z)
}

/// Support regions for the whole plate. `all` is the union of every object
/// per layer (supports keep clear of all of them); `ov` is the area to hold up.
pub fn generate(all: &[LayerSlice], ov: &[Shapes], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
    let n = all.len();
    if n == 0 || ov.iter().all(|o| o.is_empty()) {
        return vec![SupportLayer::default(); n];
    }
    let mut sup = match s.process.support_style {
        SupportStyle::Grid => generate_grid(all, ov, s, t),
        SupportStyle::Tree => tree::generate(all, ov, s, t),
    };
    let feet = feet(all, &sup, s);
    for (l, f) in sup.iter_mut().zip(feet) {
        l.foot = f;
    }
    sup
}

/// Support plastic standing on the model itself rather than on the belt
/// (inside a cavity, or on a lower surface of the part), mm³.
pub fn volume_on_model(slices: &[LayerSlice], sup: &[SupportLayer], t: &BeltTransform, w: f64) -> f64 {
    (1..slices.len().min(sup.len()))
        .into_par_iter()
        .map(|i| {
            let body = &sup[i].body;
            if body.is_empty() || slices[i - 1].shapes.is_empty() {
                return 0.0;
            }
            let up = geom::translate(&slices[i - 1].shapes, 0.0, t.normal_shift_dz(slices[i].z - slices[i - 1].z));
            let on = geom::intersection(body, &geom::offset(&up, w * 0.5));
            geom::shapes_area(&on) * slices[i].height
        })
        .sum()
}

/// X ranges where `shapes` come within `y` mm of the belt.
fn belt_ranges(shapes: &Shapes, y: f64) -> Vec<(f64, f64)> {
    if shapes.is_empty() {
        return Vec::new();
    }
    geom::intersection(shapes, &rect(-1e4, -1.0, 1e4, y))
        .into_iter()
        .map(|sh| {
            let b = geom::bbox(&vec![sh]);
            (b.min[0], b.max[0])
        })
        .collect()
}

/// Pads, two lines high, on the belt round everything that stands on it. A
/// bare branch meets the belt in a spot a few lines wide and gets knocked over.
fn feet(slices: &[LayerSlice], sup: &[SupportLayer], s: &Settings) -> Vec<Shapes> {
    let w = s.process.line_width;
    let high = w * 2.0;
    let gap = s.process.support_xy_gap;
    let clip = rect(0.0, 0.0, s.printer.bed_width, high);
    let on_belt: Vec<Vec<(f64, f64)>> = sup
        .par_iter()
        .map(|l| {
            let mut v = belt_ranges(&l.body, w);
            v.extend(belt_ranges(&l.interface, w));
            v
        })
        .collect();
    let part: Vec<Vec<(f64, f64)>> = slices.par_iter().map(|l| belt_ranges(&l.shapes, high + gap)).collect();
    // Ranges of nearby layers, each widened to a disc of radius `r` on the belt.
    let grown = |v: &[Vec<(f64, f64)>], j: usize, r: f64, high: f64| -> Shapes {
        let z = slices[j].z;
        let mut out: Shapes = Vec::new();
        let mut add = |i: usize| -> bool {
            let d = (slices[i].z - z).abs();
            if d > r {
                return false;
            }
            let e = (r * r - d * d).sqrt();
            out.extend(v[i].iter().flat_map(|&(a, b)| rect(a - e, 0.0, b + e, high)));
            true
        };
        for i in (0..=j).rev() {
            if !add(i) {
                break;
            }
        }
        for i in j + 1..v.len() {
            if !add(i) {
                break;
            }
        }
        if out.is_empty() { out } else { geom::union_all(&[out]) }
    };
    (0..sup.len())
        .into_par_iter()
        .map(|j| {
            // One line high at the rim, two inside it, so the upper line
            // always lands on a lower one.
            let pad = geom::union(&grown(&on_belt, j, FOOT_REACH, w), &grown(&on_belt, j, FOOT_REACH - 0.8, high));
            if pad.is_empty() {
                return pad;
            }
            // Never under or against the part, along the belt either.
            let pad = geom::difference(&pad, &grown(&part, j, gap + slices[j].step, high));
            geom::opening(&geom::intersection(&pad, &clip), w * 0.4)
        })
        .collect()
}

fn generate_grid(slices: &[LayerSlice], ov: &[Shapes], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
    let n = slices.len();
    let p = &s.process;
    let w = p.line_width;
    let m_contact = p.support_interface_layers.max(1) as usize;
    let clip = rect(0.0, 0.0, s.printer.bed_width, s.printer.gantry_travel);

    // Propagate downward (towards the start of the print). Only the carried
    // column depends on the layer before; the side gap and the clean-up of
    // what gets printed are done for all layers in parallel afterwards.
    let contact: Vec<Shapes> = (0..n).into_par_iter().map(|i| contact_zone(slices, ov, t, i, m_contact, w)).collect();
    let mut column: Vec<Shapes> = vec![Vec::new(); n];
    let mut carry: Shapes = Vec::new();
    for i in (0..n).rev() {
        let vshift = if i + 1 < n { layer_vshift(slices, t, i + 1) } else { 0.0 };
        let mut here = geom::translate(&carry, 0.0, -vshift);
        if !here.is_empty() && !contact[i].is_empty() {
            // Hold up the next layers where they are actually laid down.
            here = geom::union(&here, &contact[i]);
        }
        if !here.is_empty() {
            // The column stops where it runs into the part itself.
            here = geom::difference(&here, &slices[i].shapes);
            here = geom::intersection(&here, &clip);
        }
        carry = geom::union(&here, &ov[i]);
        // Layers are tilted against the vertical support columns, so a curved
        // underside leaves thin stripes ~vshift apart. Close the gaps so the
        // stripes merge into one solid support area, then keep it out of the part.
        if !carry.is_empty() {
            let r = layer_vshift(slices, t, i) * 0.5 + 0.05;
            carry = geom::offset(&geom::offset(&carry, r), -r);
            carry = geom::union(&geom::difference(&carry, &slices[i].shapes), &ov[i]);
        }
        carry = geom::simplify_shapes(&carry, 0.02);
        column[i] = here;
    }
    let support: Vec<Shapes> = column
        .into_par_iter()
        .enumerate()
        .map(|(i, here)| {
            if here.is_empty() {
                return Vec::new();
            }
            // Keep a side gap from the part, except where the column holds
            // it up or stands on it.
            let keep = keepout(&slices[i].shapes, &geom::union(&contact[i], &floor_zone(slices, t, i, p.support_xy_gap, w)), p.support_xy_gap, w);
            // Print only areas big enough for a line; everything was carried downward.
            geom::opening(&geom::difference(&here, &keep), p.line_width * 0.4)
                .into_iter()
                .filter(|sh| geom::shapes_area(&vec![sh.clone()]) >= p.support_min_area)
                .collect()
        })
        .collect();
    split_interface(slices, ov, support, s, t)
}

/// Where the next layers' overhangs will rest on layer `i`: each overhang of
/// layers `i+1..=i+m`, carried back along the layer normal (where the plastic
/// is actually laid onto) and straight down (where the column runs).
///
/// On a tilted layer a curved underside grows a little outward every layer,
/// right next to the part. A side gap there would leave each new ring hanging
/// in the air, so supports come right up to the part inside this zone.
fn contact_zone(slices: &[LayerSlice], ov: &[Shapes], t: &BeltTransform, i: usize, m: usize, w: f64) -> Shapes {
    let n = slices.len();
    let mut parts: Vec<Shapes> = Vec::new();
    for k in 1..=m.max(1) {
        if i + k >= n || ov[i + k].is_empty() {
            continue;
        }
        let dz = slices[i + k].z - slices[i].z;
        parts.push(geom::translate(&ov[i + k], 0.0, -t.normal_shift_dz(dz)));
        parts.push(geom::translate(&ov[i + k], 0.0, -t.vertical_shift_dz(dz)));
    }
    if parts.is_empty() {
        return Vec::new();
    }
    geom::offset(&geom::union_all(&parts), w * 0.5)
}

/// Space on layer `i` standing directly on top of the part (a floor inside a
/// hollow model, say), up to `gap` above it. Supports may come right down to
/// it there; with a gap their first lines would have nothing under them.
fn floor_zone(slices: &[LayerSlice], t: &BeltTransform, i: usize, gap: f64, w: f64) -> Shapes {
    let mut parts: Vec<Shapes> = Vec::new();
    for j in (0..i).rev() {
        let up = t.vertical_shift_dz(slices[i].z - slices[j].z);
        if !slices[j].shapes.is_empty() {
            parts.push(geom::translate(&slices[j].shapes, 0.0, up));
        }
        // height gained along the vertical, against the gap to close
        if up * t.sin > gap + w {
            break;
        }
    }
    if parts.is_empty() { Vec::new() } else { geom::union_all(&parts) }
}

/// Side clearance between support and the part on layer `i`: the full gap,
/// except a hairline where the next layers rest on the support or the support
/// rests on the part.
fn keepout(part: &Shapes, contact: &Shapes, gap: f64, w: f64) -> Shapes {
    let tight = geom::offset(part, (w * 0.2).min(gap));
    if contact.is_empty() {
        return geom::union(&tight, &geom::offset(part, gap));
    }
    geom::union(&tight, &geom::difference(&geom::offset(part, gap), contact))
}

/// Interface (dense roof) directly under an overhang, within N layers.
fn split_interface(
    slices: &[LayerSlice],
    ov: &[Shapes],
    support: Vec<Shapes>,
    s: &Settings,
    t: &BeltTransform,
) -> Vec<SupportLayer> {
    let n = slices.len();
    let p = &s.process;
    let m = p.support_interface_layers as usize;
    (0..n)
        .into_par_iter()
        .map(|i| {
            if support[i].is_empty() || m == 0 {
                return SupportLayer { body: support[i].clone(), ..Default::default() };
            }
            let near = contact_zone(slices, ov, t, i, m, p.line_width);
            let interface = geom::intersection(&support[i], &geom::offset(&near, p.line_width * 0.5));
            let body = geom::difference(&support[i], &interface);
            SupportLayer { body, interface, ..Default::default() }
        })
        .collect()
}

mod tree;
