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
}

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
    match s.process.support_style {
        SupportStyle::Grid => generate_grid(all, ov, s, t),
        SupportStyle::Tree => tree::generate(all, ov, s, t),
    }
}

fn generate_grid(slices: &[LayerSlice], ov: &[Shapes], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
    let n = slices.len();
    let p = &s.process;
    let w = p.line_width;
    let m_contact = p.support_interface_layers.max(1) as usize;
    let clip = rect(0.0, 0.0, s.printer.bed_width, s.printer.gantry_travel);

    // Propagate downward (towards the start of the print).
    let mut support: Vec<Shapes> = vec![Vec::new(); n];
    let mut carry: Shapes = Vec::new();
    for i in (0..n).rev() {
        let vshift = if i + 1 < n { layer_vshift(slices, t, i + 1) } else { 0.0 };
        let mut here = geom::translate(&carry, 0.0, -vshift);
        let mut printable = Vec::new();
        let contact = if here.is_empty() { Vec::new() } else { contact_zone(slices, ov, t, i, m_contact, w) };
        if !contact.is_empty() {
            // Hold up the next layers where they are actually laid down.
            here = geom::union(&here, &contact);
        }
        if !here.is_empty() {
            // The column stops where it runs into the part itself...
            here = geom::difference(&here, &slices[i].shapes);
            here = geom::intersection(&here, &clip);
            // ...and keeps a side gap from it, except where it holds it up.
            printable = geom::difference(&here, &keepout(&slices[i].shapes, &contact, p.support_xy_gap, w));
        }
        // Print only areas big enough for a line; carry everything downward.
        let printable = geom::opening(&printable, p.line_width * 0.4);
        support[i] = printable
            .into_iter()
            .filter(|sh| geom::shapes_area(&vec![sh.clone()]) >= p.support_min_area)
            .collect();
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
    }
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

/// Side clearance between support and the part on layer `i`: the full gap,
/// except a hairline where the next layers rest on the support.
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
                return SupportLayer { body: support[i].clone(), interface: Vec::new() };
            }
            let near = contact_zone(slices, ov, t, i, m, p.line_width);
            let interface = geom::intersection(&support[i], &geom::offset(&near, p.line_width * 0.5));
            let body = geom::difference(&support[i], &interface);
            SupportLayer { body, interface }
        })
        .collect()
}

/// Tree supports: branches start under each overhang, drop straight down
/// toward the belt, lean towards their neighbours and merge into thicker
/// trunks, and steer around the part.
mod tree {
    use super::*;
    use crate::geom::{EdgeGrid, Point};
    use crate::geom::HashMap;

    #[derive(Clone, Copy)]
    struct Node {
        p: Point,
        age: u32,
    }

    fn circle(c: Point, r: f64) -> Vec<Point> {
        let n = if r < 1.0 { 10 } else if r < 3.0 { 16 } else { 24 };
        (0..n)
            .map(|k| {
                let a = k as f64 / n as f64 * std::f64::consts::TAU;
                [c[0] + r * a.cos(), c[1] + r * a.sin()]
            })
            .collect()
    }

    fn collides(g: Option<&EdgeGrid>, p: Point, r: f64) -> bool {
        let Some(g) = g else { return false };
        if g.contains(p) {
            return true;
        }
        (0..8).any(|k| {
            let a = k as f64 / 8.0 * std::f64::consts::TAU;
            g.contains([p[0] + r * a.cos(), p[1] + r * a.sin()])
        })
    }

    /// Points that hold up an overhang island: a grid inside it plus samples
    /// along its outline (thin slivers have no grid points).
    fn tip_points(ov: &Shapes, spacing: f64) -> Vec<Point> {
        let mut pts = Vec::new();
        for sh in ov {
            let one = vec![sh.clone()];
            let bb = geom::bbox(&one);
            let mut found = false;
            let mut y = (bb.min[1] / spacing).ceil() * spacing;
            while y <= bb.max[1] {
                let mut x = (bb.min[0] / spacing).ceil() * spacing;
                while x <= bb.max[0] {
                    if geom::point_in_shapes(&one, [x, y]) {
                        pts.push([x, y]);
                        found = true;
                    }
                    x += spacing;
                }
                y += spacing;
            }
            if let Some(outer) = sh.first() {
                let len = geom::contour_length(outer, true);
                let k = (len / spacing).floor() as usize;
                if k >= 2 {
                    let mut acc = 0.0;
                    let mut next = 0.0;
                    for j in 0..outer.len() {
                        let a = outer[j];
                        let b = outer[(j + 1) % outer.len()];
                        let d = geom::dist(a, b);
                        while next <= acc + d {
                            let tt = ((next - acc) / d.max(1e-9)).clamp(0.0, 1.0);
                            pts.push([a[0] + (b[0] - a[0]) * tt, a[1] + (b[1] - a[1]) * tt]);
                            next += spacing;
                        }
                        acc += d;
                    }
                } else if !found {
                    let c = [(bb.min[0] + bb.max[0]) * 0.5, (bb.min[1] + bb.max[1]) * 0.5];
                    pts.push(if geom::point_in_shapes(&one, c) { c } else { outer[0] });
                }
            }
        }
        pts
    }

    pub(super) fn generate(all: &[LayerSlice], ov: &[Shapes], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
        let n = all.len();
        let p = &s.process;
        let w = p.line_width;
        let r_tip = (p.tree_tip_diameter * 0.5).max(w);
        let r_max = (p.tree_max_diameter * 0.5).max(r_tip);
        let spacing = p.tree_tip_spacing.max(w * 2.0);
        // Under the roof the tips are closer, so its lines bridge short gaps.
        let roof_spacing = spacing.min(2.5).max(w * 2.0);
        let lean = p.tree_branch_angle.clamp(0.0, 75.0).to_radians().tan();
        let gap = p.support_xy_gap;
        let clip = rect(0.0, 0.0, s.printer.bed_width, s.printer.gantry_travel);
        let m_roof = p.support_interface_layers as usize;
        let radius = |age: u32, vshift: f64| (r_tip + age as f64 * vshift * t.sin * 0.04).min(r_max);

        let mut nodes: Vec<Node> = Vec::new();
        let mut body: Vec<Shapes> = vec![Vec::new(); n];
        let mut roof: Vec<Shapes> = vec![Vec::new(); n];
        for i in (0..n).rev() {
            let vshift = if i + 1 < n { layer_vshift(all, t, i + 1) } else { 0.0 };
            let keep = if all[i].shapes.is_empty() {
                None
            } else {
                Some(EdgeGrid::new(&geom::offset(&all[i].shapes, gap), 2.0))
            };
            let ns = if i + 1 < n { t.normal_shift_dz(all[i + 1].z - all[i].z) } else { 0.0 };
            // How far a branch may move per layer, measured against the layer
            // it is printed onto (along the layer normal): half a line, so each
            // ring still sits on the ring below. Straight down in the world
            // would use almost all of that on a 45° belt, so branches drop a
            // little less steeply and leaning, merging and steering share the rest.
            let budget = w * 0.5;
            // Keep a margin: right at the limit a ring overhangs the one below
            // by half its width.
            let down = [0.0, -(vshift - ns).min(budget * 0.6)];
            let lean_max = (vshift * t.sin * lean).min(budget);
            let clamp = |d: Point| {
                let l = (d[0] * d[0] + d[1] * d[1]).sqrt();
                if l > budget { [d[0] / l * budget, d[1] / l * budget] } else { d }
            };
            // 1. carry every branch to this layer along the layer normal
            for nd in &mut nodes {
                nd.p[1] -= ns;
                nd.age += 1;
            }
            // 2. each branch's move: as near straight down as allowed, leaning
            //    towards its nearest neighbour
            let mut want: Vec<Point> = vec![clamp(down); nodes.len()];
            if nodes.len() > 1 && lean_max > 0.0 {
                let cell = 8.0f64.max(spacing * 2.0);
                let key = |q: Point| ((q[0] / cell).floor() as i64, (q[1] / cell).floor() as i64);
                let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::default();
                for (k, nd) in nodes.iter().enumerate() {
                    grid.entry(key(nd.p)).or_default().push(k);
                }
                for (k, nd) in nodes.iter().enumerate() {
                    let (cx, cy) = key(nd.p);
                    let mut best = (f64::MAX, None);
                    for dx in -1..=1 {
                        for dy in -1..=1 {
                            if let Some(v) = grid.get(&(cx + dx, cy + dy)) {
                                for &o in v {
                                    if o != k {
                                        let d = geom::dist(nd.p, nodes[o].p);
                                        if d < best.0 && d < cell {
                                            best = (d, Some(o));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let (d, Some(o)) = best {
                        if d > 1e-9 {
                            let q = nodes[o].p;
                            let step = (d * 0.5).min(lean_max);
                            want[k] = clamp([down[0] + (q[0] - nd.p[0]) / d * step, down[1] + (q[1] - nd.p[1]) / d * step]);
                        }
                    }
                }
            }
            // 3. move, steering around the part; a branch that can't get past
            //    it within the budget rests on it
            let keep_ref = keep.as_ref();
            nodes = nodes
                .into_iter()
                .zip(want)
                .filter_map(|(mut nd, d)| {
                    let r = radius(nd.age, vshift);
                    let at = |d: Point| [nd.p[0] + d[0], nd.p[1] + d[1]];
                    if !collides(keep_ref, at(d), r) {
                        nd.p = at(d);
                        return Some(nd);
                    }
                    let mut best: Option<(f64, Point)> = None;
                    for frac in [1.0, 0.5, 0.0] {
                        for k in 0..12 {
                            let a = k as f64 / 12.0 * std::f64::consts::TAU;
                            let c = [a.cos() * budget * frac, a.sin() * budget * frac];
                            let q = at(c);
                            if !collides(keep_ref, q, r) {
                                let cost = geom::dist(c, d);
                                if best.is_none_or(|b| cost < b.0) {
                                    best = Some((cost, q));
                                }
                            }
                        }
                    }
                    best.map(|(_, q)| {
                        nd.p = q;
                        nd
                    })
                })
                .collect();
            // 4a. branches that have met become one; the survivor stays put so
            //     the ring above still sits on it
            if nodes.len() > 1 {
                let mcell = budget * 1.5;
                let mkey = |q: Point| ((q[0] / mcell).floor() as i64, (q[1] / mcell).floor() as i64);
                let mut merged: Vec<Node> = Vec::with_capacity(nodes.len());
                let mut mgrid: HashMap<(i64, i64), Vec<usize>> = HashMap::default();
                'outer: for nd in nodes.drain(..) {
                    let (cx, cy) = mkey(nd.p);
                    for dx in -1..=1 {
                        for dy in -1..=1 {
                            if let Some(v) = mgrid.get(&(cx + dx, cy + dy)) {
                                for &o in v {
                                    if geom::dist(merged[o].p, nd.p) < mcell {
                                        let m = &mut merged[o];
                                        m.age = m.age.max(nd.age) + 2;
                                        continue 'outer;
                                    }
                                }
                            }
                        }
                    }
                    mgrid.entry((cx, cy)).or_default().push(merged.len());
                    merged.push(nd);
                }
                nodes = merged;
            }
            // 4. branches below the belt are done
            nodes.retain(|nd| nd.p[1] > -radius(nd.age, vshift) * 0.5);

            // 5. this layer's support: roof under recent overhangs + branch circles
            let contact = if m_roof > 0 { contact_zone(all, ov, t, i, m_roof, w) } else { Vec::new() };
            let keepout = keepout(&all[i].shapes, &contact, gap, w);
            if !contact.is_empty() {
                let r = geom::intersection(&geom::difference(&contact, &keepout), &clip);
                roof[i] = geom::opening(&r, w * 0.3);
            }
            if !nodes.is_empty() {
                let circles: Vec<Vec<Point>> = nodes.iter().map(|nd| circle(nd.p, radius(nd.age, vshift))).collect();
                let c = geom::from_contours(&circles, i_overlay::core::fill_rule::FillRule::NonZero);
                let c = geom::intersection(&geom::difference(&c, &keepout), &clip);
                body[i] = geom::difference(&c, &roof[i]);
                body[i].retain(|sh| geom::shapes_area(&vec![sh.clone()]) > w * w * 0.5);
            }

            // 6. new tips under this layer's roof (it bridges between them) and
            //    under any overhang the roof doesn't cover
            // Specks smaller than the minimum support area get no branch, as
            // with grid supports.
            let big = |sh: &Shapes| -> Shapes {
                sh.iter().filter(|x| geom::shapes_area(&vec![(*x).clone()]) >= p.support_min_area).cloned().collect()
            };
            let mut tips: Vec<Point> = Vec::new();
            if !roof[i].is_empty() {
                tips.extend(tip_points(&big(&roof[i]), roof_spacing));
            }
            if !ov[i].is_empty() {
                let bare = if roof[i].is_empty() { ov[i].clone() } else { geom::difference(&ov[i], &roof[i]) };
                tips.extend(tip_points(&big(&bare), spacing));
            }
            for q in tips {
                let near = nodes.iter().any(|nd| geom::dist(nd.p, q) < roof_spacing * 0.6);
                if !near && !collides(keep.as_ref(), q, r_tip) {
                    nodes.push(Node { p: q, age: 0 });
                }
            }
        }
        (0..n).map(|i| SupportLayer { body: std::mem::take(&mut body[i]), interface: std::mem::take(&mut roof[i]) }).collect()
    }
}
