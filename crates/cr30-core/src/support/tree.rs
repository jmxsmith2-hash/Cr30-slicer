//! Tree supports, planned in the world and then cut into tilted layers.
//!
//! 1. **Tips** are spread evenly under every overhang.
//! 2. Going down level by level, branches lean together and merge. A merged
//!    branch is as stiff as the branches it carries together, and every
//!    branch also thickens on the way down, so trunks are strongest at the belt.
//! 3. Neighbouring trunks are tied together with diagonal **braces**: a frame
//!    stands where single posts would sway and get knocked over.
//! 4. The skeleton is swept with a ball, and each layer prints the slice of
//!    that solid lying in its own tilted plane.
//! 5. Walking the layers in print order, anything that would not rest on the
//!    layer below is trimmed off.
//!
//! What a tilted layer can print depends on the angle to the *layer normal*,
//! not to the vertical. An upright post is already θ away from it; leaning so
//! the foot is printed earlier gets closer to it, leaning the other way
//! further from it. All leaning is limited by that angle.

use super::*;
use crate::geom::{EdgeGrid, HashMap, Point};

/// World position: across the belt, along the belt, height.
type P3 = [f64; 3];

/// Height of one planning level, mm.
const LEVEL: f64 = 0.5;
/// How much a branch's radius grows per mm of height, going down.
const TAPER: f64 = 0.03;
/// Branches flare below this height, mm, by `FLARE` of radius per mm.
const FLARE_HEIGHT: f64 = 3.0;
const FLARE: f64 = 0.5;
/// A branch widens into a capital under the roof: extra radius, mm, and height.
const CAPITAL: f64 = 1.0;
const CAPITAL_HEIGHT: f64 = 1.8;
/// Steepest angle to the layer normal a branch may have, degrees.
const MAX_CREEP: f64 = 53.0;
/// Branches further apart than this do not look for each other, mm.
const MERGE_REACH: f64 = 16.0;
/// The part of a thick trunk that must clear the model; the rest is trimmed.
const STEER_RADIUS: f64 = 2.0;
/// Braces: height between them, longest span, and radius, mm.
const BRACE_EVERY: f64 = 9.0;
const BRACE_SPAN: f64 = 18.0;
const BRACE_RADIUS: f64 = 1.0;

fn circle(c: Point, r: f64) -> Vec<Point> {
    let n = if r < 1.0 { 12 } else if r < 3.0 { 18 } else { 28 };
    (0..n)
        .map(|k| {
            let a = k as f64 / n as f64 * std::f64::consts::TAU;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

/// The model in the world, seen through its tilted slices.
struct Model<'a> {
    slices: &'a [LayerSlice],
    grids: Vec<Option<EdgeGrid>>,
    t: &'a BeltTransform,
}

impl Model<'_> {
    /// Layer plane nearest to machine position `z`.
    fn layer_at(&self, z: f64) -> Option<usize> {
        let s = self.slices;
        let k = s.partition_point(|l| l.z < z);
        let best = [k.wrapping_sub(1), k]
            .into_iter()
            .filter(|&i| i < s.len())
            .min_by(|&a, &b| (s[a].z - z).abs().total_cmp(&(s[b].z - z).abs()))?;
        ((s[best].z - z).abs() <= s[best].step).then_some(best)
    }

    /// Does a ball of radius `r` at `p` touch the model?
    fn hits(&self, p: P3, r: f64) -> bool {
        let n = self.t.layer_normal();
        [0.0, -0.5, 0.5, -1.0, 1.0].iter().any(|&f| {
            let q = [p[0], p[1] + n[1] * r * f, p[2] + n[2] * r * f];
            let m = self.t.world_to_machine(q);
            let Some(g) = self.layer_at(m[2]).and_then(|i| self.grids[i].as_ref()) else { return false };
            let rr = r * (1.0 - f * f).max(0.0).sqrt();
            g.contains([m[0], m[1]])
                || (rr > 0.0
                    && (0..8).any(|k| {
                        let a = k as f64 / 8.0 * std::f64::consts::TAU;
                        g.contains([m[0] + rr * a.cos(), m[1] + rr * a.sin()])
                    }))
        })
    }

    fn segment_hits(&self, a: P3, b: P3, r: f64) -> bool {
        let l = len(sub(b, a));
        let n = (l / 0.7).ceil().max(1.0) as usize;
        (0..=n).any(|k| self.hits(lerp(a, b, k as f64 / n as f64), r))
    }
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn len(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}
fn lerp(a: P3, b: P3, f: f64) -> P3 {
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

/// Which leans can be printed.
struct Lean {
    normal: P3,
    min_cos: f64,
    max_tan: f64,
}

impl Lean {
    fn new(t: &BeltTransform, max_deg: f64) -> Self {
        let theta = t.sin.atan2(t.cos).to_degrees();
        Lean {
            normal: t.layer_normal(),
            min_cos: MAX_CREEP.max(theta + 9.0).to_radians().cos(),
            max_tan: max_deg.clamp(0.0, 60.0).to_radians().tan(),
        }
    }

    /// Can a branch rise by `up`?
    fn ok(&self, up: P3) -> bool {
        let l = len(up).max(1e-9);
        let c = (up[0] * self.normal[0] + up[1] * self.normal[1] + up[2] * self.normal[2]) / l;
        up[2] > 0.0 && c >= self.min_cos - 1e-9 && up[0].hypot(up[1]) <= up[2] * self.max_tan + 1e-9
    }

    /// The largest printable part of moving by `d` while going down one level.
    fn limit(&self, d: Point) -> Point {
        let along = [d[0], d[1].min(0.0)];
        for base in [d, along] {
            for f in [1.0, 0.75, 0.5, 0.25] {
                let m = [base[0] * f, base[1] * f];
                if self.ok([-m[0], -m[1], LEVEL]) {
                    return m;
                }
            }
        }
        [0.0, 0.0]
    }
}

/// Points that hold up an overhang island: a grid inside it plus samples
/// along its outline (thin slivers have no grid points).
fn tip_points(ov: &Shapes, spacing: f64) -> Vec<Point> {
    let mut pts = Vec::new();
    for sh in ov {
        let one = vec![sh.clone()];
        let bb = geom::bbox(&one);
        let before = pts.len();
        let mut y = (bb.min[1] / spacing).ceil() * spacing;
        while y <= bb.max[1] {
            let mut x = (bb.min[0] / spacing).ceil() * spacing;
            while x <= bb.max[0] {
                if geom::point_in_shapes(&one, [x, y]) {
                    pts.push([x, y]);
                }
                x += spacing;
            }
            y += spacing;
        }
        let Some(outer) = sh.first() else { continue };
        if geom::contour_length(outer, true) >= spacing * 2.0 {
            let (mut acc, mut next) = (0.0, 0.0);
            for j in 0..outer.len() {
                let (a, b) = (outer[j], outer[(j + 1) % outer.len()]);
                let d = geom::dist(a, b);
                while next <= acc + d {
                    let f = ((next - acc) / d.max(1e-9)).clamp(0.0, 1.0);
                    pts.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
                    next += spacing;
                }
                acc += d;
            }
        } else if pts.len() == before {
            let c = [(bb.min[0] + bb.max[0]) * 0.5, (bb.min[1] + bb.max[1]) * 0.5];
            pts.push(if geom::point_in_shapes(&one, c) { c } else { outer[0] });
        }
    }
    pts
}

/// Keeps points at least `gap` apart.
struct Spread {
    gap: f64,
    cells: HashMap<(i64, i64, i64), Vec<P3>>,
}

impl Spread {
    fn new(gap: f64) -> Self {
        Spread { gap, cells: HashMap::default() }
    }
    /// Add `p` unless another point lies within `gap` (at most the cell size).
    fn add(&mut self, p: P3, gap: f64) -> bool {
        let k = |v: f64| (v / self.gap).floor() as i64;
        let c = (k(p[0]), k(p[1]), k(p[2]));
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    if let Some(v) = self.cells.get(&(c.0 + x, c.1 + y, c.2 + z)) {
                        if v.iter().any(|q| len(sub(*q, p)) < gap) {
                            return false;
                        }
                    }
                }
            }
        }
        self.cells.entry(c).or_default().push(p);
        true
    }
}

#[derive(Clone, Copy)]
struct Node {
    id: usize,
    p: Point,
    r: f64,
}

/// A tapered rod of the skeleton.
struct Rod {
    a: P3,
    ra: f64,
    b: P3,
    rb: f64,
}

/// Neighbour lookup among the nodes of one level.
fn node_cells(nodes: &[Node], cell: f64) -> HashMap<(i64, i64), Vec<usize>> {
    let mut m: HashMap<(i64, i64), Vec<usize>> = HashMap::default();
    for (k, n) in nodes.iter().enumerate() {
        m.entry(((n.p[0] / cell).floor() as i64, (n.p[1] / cell).floor() as i64)).or_default().push(k);
    }
    m
}

fn near<'a>(m: &'a HashMap<(i64, i64), Vec<usize>>, p: Point, cell: f64) -> impl Iterator<Item = usize> + 'a {
    let (cx, cy) = ((p[0] / cell).floor() as i64, (p[1] / cell).floor() as i64);
    (-1..=1).flat_map(move |x| (-1..=1).map(move |y| (cx + x, cy + y))).filter_map(move |k| m.get(&k)).flatten().copied()
}

/// Grow the branches from the tips down to the belt.
fn plan(tips: Vec<(P3, P3)>, model: &Model, s: &Settings, r_tip: f64, r_max: f64) -> Vec<Rod> {
    let p = &s.process;
    let lean = Lean::new(model.t, p.tree_branch_angle);
    let gap = p.support_xy_gap;
    let min_b = model.slices[0].z + FOOT_REACH;
    let on_bed = |q: Point, r: f64| q[0] >= r && q[0] <= s.printer.bed_width - r && q[1] >= min_b;
    let mut rods: Vec<Rod> = Vec::new();
    let top = tips.iter().map(|q| (q.1[2] / LEVEL).floor() as usize).max().unwrap_or(0);
    let mut starts: Vec<Vec<P3>> = vec![Vec::new(); top + 1];
    for (roof, q) in tips {
        // The tip itself, from the roof to where the branch is clear of the part.
        rods.push(Rod { a: roof, ra: r_tip + CAPITAL, b: q, rb: r_tip });
        starts[(q[2] / LEVEL).floor() as usize].push(q);
    }
    // Position of every branch at every level, for the braces.
    let mut levels: Vec<HashMap<usize, Node>> = (0..=top).map(|_| HashMap::default()).collect();
    let mut nodes: Vec<Node> = Vec::new();
    let mut next_id = 0;
    for k in (0..=top).rev() {
        let h = k as f64 * LEVEL;
        // 1. bring every branch down to this level, leaning towards a
        //    neighbour it can still reach before the belt
        let h_up = h + LEVEL;
        let cells = node_cells(&nodes, MERGE_REACH);
        let moved: Vec<Option<Node>> = nodes
            .par_iter()
            .enumerate()
            .map(|(i, nd)| {
                let mut best: Option<(f64, Point)> = None;
                for o in near(&cells, nd.p, MERGE_REACH) {
                    let d = geom::dist(nd.p, nodes[o].p);
                    if o != i && d < MERGE_REACH && d * 0.5 < h_up * 0.8 * lean.max_tan && best.is_none_or(|b| d < b.0) {
                        best = Some((d, nodes[o].p));
                    }
                }
                let want = best.map_or([0.0, 0.0], |(d, q)| {
                    let l = (d * 0.5).min(LEVEL * lean.max_tan) / d.max(1e-9);
                    lean.limit([(q[0] - nd.p[0]) * l, (q[1] - nd.p[1]) * l])
                });
                let r = (nd.r + TAPER * LEVEL).min(r_max);
                let clear = r.min(STEER_RADIUS.max(r_tip)) + gap;
                let at = |m: Point| [nd.p[0] + m[0], nd.p[1] + m[1]];
                let free = |m: Point| {
                    let q = at(m);
                    on_bed(q, r_tip) && !model.hits([q[0], q[1], h], clear)
                };
                if free(want) {
                    return Some(Node { p: at(want), r, ..*nd });
                }
                // 2. steer round the model
                let reach = LEVEL * lean.max_tan;
                let mut found: Option<(f64, Point)> = None;
                for f in [0.0, 0.5, 1.0] {
                    for a in 0..16 {
                        let a = a as f64 / 16.0 * std::f64::consts::TAU;
                        let m = lean.limit([a.cos() * reach * f, a.sin() * reach * f]);
                        let c = geom::dist(m, want);
                        if found.is_none_or(|b| c < b.0) && free(m) {
                            found = Some((c, m));
                        }
                    }
                }
                found.map(|(_, m)| Node { p: at(m), r, ..*nd })
            })
            .collect();
        for (nd, m) in nodes.iter().zip(&moved) {
            let a = [nd.p[0], nd.p[1], h_up];
            match m {
                Some(q) => rods.push(Rod { a, ra: nd.r, b: [q.p[0], q.p[1], h], rb: q.r }),
                // No way past: the branch stands on the model here.
                None => {
                    let mut b = a;
                    while b[2] > 0.0 && a[2] - b[2] < 8.0 && !model.hits(b, 0.0) {
                        b[2] -= LEVEL * 0.5;
                    }
                    rods.push(Rod { a, ra: nd.r, b, rb: nd.r });
                }
            }
        }
        nodes = moved.into_iter().flatten().collect();
        // 3. branches that have met become one, as strong as both
        nodes.sort_by(|a, b| b.r.total_cmp(&a.r).then(a.id.cmp(&b.id)));
        let cells = node_cells(&nodes, r_max * 2.0);
        let mut gone = vec![false; nodes.len()];
        for i in 0..nodes.len() {
            if gone[i] {
                continue;
            }
            for o in near(&cells, nodes[i].p, r_max * 2.0) {
                if o <= i || gone[o] {
                    continue;
                }
                let (a, b) = (nodes[i], nodes[o]);
                if geom::dist(a.p, b.p) < (0.6 * (a.r + b.r)).max(0.4) {
                    gone[o] = true;
                    nodes[i].r = (a.r.powi(3) + b.r.powi(3)).cbrt().min(r_max);
                }
            }
        }
        let mut g = gone.iter();
        nodes.retain(|_| !g.next().unwrap());
        // 4. new branches start here
        for q in &starts[k] {
            rods.push(Rod { a: *q, ra: r_tip, b: [q[0], q[1], h], rb: r_tip });
            nodes.push(Node { id: next_id, p: [q[0], q[1]], r: r_tip });
            next_id += 1;
        }
        levels[k] = nodes.iter().map(|n| (n.id, *n)).collect();
    }
    braces(&levels, model, &lean, gap, &mut rods);
    rods
}

/// Tie neighbouring trunks together with diagonals, turning them into a frame.
fn braces(levels: &[HashMap<usize, Node>], model: &Model, lean: &Lean, gap: f64, rods: &mut Vec<Rod>) {
    let every = (BRACE_EVERY / LEVEL) as usize;
    let mut k = (FLARE_HEIGHT / LEVEL) as usize;
    let mut flip = false;
    while k < levels.len() {
        let mut nodes: Vec<Node> = levels[k].values().copied().collect();
        nodes.sort_by_key(|n| n.id);
        let cells = node_cells(&nodes, BRACE_SPAN);
        let mut done: std::collections::HashSet<(usize, usize)> = Default::default();
        for i in 0..nodes.len() {
            let mut close: Vec<(f64, usize)> = near(&cells, nodes[i].p, BRACE_SPAN)
                .filter(|&o| o != i)
                .map(|o| (geom::dist(nodes[i].p, nodes[o].p), o))
                .filter(|&(d, o)| d < BRACE_SPAN && d > nodes[i].r + nodes[o].r)
                .collect();
            close.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for &(d, o) in close.iter().take(2) {
                let pair = (i.min(o), i.max(o));
                if !done.insert(pair) {
                    continue;
                }
                let order = if flip { [pair, (pair.1, pair.0)] } else { [(pair.1, pair.0), pair] };
                // The flattest brace that prints and fits.
                let brace = [1.55, 1.9, 2.4, 3.0].iter().flat_map(|&s| order.map(|o| (s, o))).find_map(|(s, (lo, hi))| {
                    let up = k + ((d * s) / LEVEL).ceil() as usize;
                    let to = levels.get(up)?.get(&nodes[hi].id)?;
                    let a = [nodes[lo].p[0], nodes[lo].p[1], k as f64 * LEVEL];
                    let b = [to.p[0], to.p[1], up as f64 * LEVEL];
                    (lean.ok(sub(b, a)) && !model.segment_hits(a, b, BRACE_RADIUS + gap)).then_some((a, b))
                });
                if let Some((a, b)) = brace {
                    rods.push(Rod { a, ra: BRACE_RADIUS, b, rb: BRACE_RADIUS });
                }
            }
        }
        k += every;
        flip = !flip;
    }
}

/// Sweep the skeleton with a ball and cut it with every layer plane.
fn cut(rods: &[Rod], slices: &[LayerSlice], t: &BeltTransform) -> Vec<Vec<Vec<Point>>> {
    // A rod whose radius changes linearly is a convex solid (the hull of the
    // balls at its ends), so each layer cuts it in one convex outline: the
    // hull of the circles the balls along it leave in that layer. The flare at
    // the belt bends the radius, so rods are split where it starts.
    let found: Vec<Vec<(usize, Vec<Point>)>> = rods
        .par_iter()
        .map(|rod| {
            let mut pieces = vec![(rod.a, rod.ra, rod.b, rod.rb)];
            let (za, zb) = (rod.a[2], rod.b[2]);
            if (za - FLARE_HEIGHT) * (zb - FLARE_HEIGHT) < 0.0 {
                let f = (FLARE_HEIGHT - za) / (zb - za);
                let (m, rm) = (lerp(rod.a, rod.b, f), rod.ra + (rod.rb - rod.ra) * f);
                pieces = vec![(rod.a, rod.ra, m, rm), (m, rm, rod.b, rod.rb)];
            }
            let mut out = Vec::new();
            for (a, ra, b, rb) in pieces {
                let mut per_layer: Vec<(usize, Vec<Point>)> = Vec::new();
                let n = (len(sub(b, a)) / (ra.min(rb) * 0.3).max(0.15)).ceil().max(1.0) as usize;
                for k in 0..=n {
                    let f = k as f64 / n as f64;
                    let c = lerp(a, b, f);
                    let r = ra + (rb - ra) * f + (FLARE_HEIGHT - c[2].max(0.0)).max(0.0) * FLARE;
                    let m = t.world_to_machine(c);
                    let reach = r / t.sin;
                    let first = slices.partition_point(|l| l.z < m[2] - reach);
                    for (i, l) in slices.iter().enumerate().skip(first) {
                        if l.z > m[2] + reach {
                            break;
                        }
                        let dz = m[2] - l.z;
                        let rr = (r * r - (dz * t.sin).powi(2)).max(0.0).sqrt();
                        let y = m[1] - t.normal_shift_dz(dz);
                        if rr > 0.15 && y + rr > 0.0 {
                            let pts = circle([m[0], y], rr);
                            match per_layer.iter_mut().find(|e| e.0 == i) {
                                Some(e) => e.1.extend(pts),
                                None => per_layer.push((i, pts)),
                            }
                        }
                    }
                }
                out.extend(per_layer.into_iter().map(|(i, pts)| (i, geom::convex_hull(&pts))).filter(|(_, h)| h.len() >= 3));
            }
            out
        })
        .collect();
    let mut by_layer: Vec<Vec<Vec<Point>>> = vec![Vec::new(); slices.len()];
    for (i, c) in found.into_iter().flatten() {
        by_layer[i].push(c);
    }
    by_layer
}

pub(super) fn generate(all: &[LayerSlice], ov: &[Shapes], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
    let n = all.len();
    let p = &s.process;
    let w = p.line_width;
    let r_tip = (p.tree_tip_diameter * 0.5).max(w);
    let r_max = (p.tree_max_diameter * 0.5).max(r_tip);
    let spacing = p.tree_tip_spacing.max(w * 2.0);
    // Between the capitals of neighbouring tips the roof bridges a short gap.
    // Candidates lie closer than the tips, to let those pack evenly.
    let apart = spacing.max(r_tip * 2.0 + 0.5);
    let roof_spacing = apart * 0.5;
    let edge_apart = apart.min(r_tip * 2.0 + 1.5);
    let gap = p.support_xy_gap;
    let clip = rect(0.0, 0.0, s.printer.bed_width, s.printer.gantry_travel);
    let m_roof = p.support_interface_layers as usize;

    // Dense roof right under the overhangs, and what may not be printed.
    let (roof, keep): (Vec<Shapes>, Vec<Shapes>) = (0..n)
        .into_par_iter()
        .map(|i| {
            let contact = if m_roof > 0 { contact_zone(all, ov, t, i, m_roof, w) } else { Vec::new() };
            let keep = if all[i].shapes.is_empty() {
                Vec::new()
            } else {
                keepout(&all[i].shapes, &geom::union(&contact, &floor_zone(all, t, i, gap, w)), gap, w)
            };
            let roof = if contact.is_empty() {
                Vec::new()
            } else {
                geom::opening(&geom::intersection(&geom::difference(&contact, &keep), &clip), w * 0.3)
            };
            (roof, keep)
        })
        .unzip();

    let model = Model {
        slices: all,
        grids: all.par_iter().map(|l| (!l.shapes.is_empty()).then(|| EdgeGrid::new(&l.shapes, 2.0))).collect(),
        t,
    };
    // Specks smaller than the minimum support area get no branch.
    let big = |sh: &Shapes| -> Shapes {
        sh.iter().filter(|x| geom::shapes_area(&vec![(*x).clone()]) >= p.support_min_area).cloned().collect()
    };
    let wanted: Vec<Vec<(P3, Option<P3>, f64)>> = (0..n)
        .into_par_iter()
        .map(|i| {
            // Where a roof starts, or runs ahead faster than a line can lean
            // on the strip before it, it only bridges from tip to tip: there
            // the tips stand closer.
            let before = if i > 0 && !roof[i].is_empty() {
                let b = geom::union(&all[i - 1].shapes, &roof[i - 1]);
                geom::offset(&geom::translate(&b, 0.0, t.normal_shift_dz(all[i].z - all[i - 1].z)), w * 0.6)
            } else {
                Vec::new()
            };
            let edge = if roof[i].is_empty() { Vec::new() } else { geom::opening(&geom::difference(&roof[i], &before), w * 0.05) };
            let mut pts: Vec<(Point, f64)> = Vec::new();
            pts.extend(tip_points(&edge, r_tip).into_iter().map(|q| (q, edge_apart)));
            pts.extend(tip_points(&big(&roof[i]), roof_spacing).into_iter().map(|q| (q, apart)));
            if !ov[i].is_empty() {
                pts.extend(tip_points(&big(&geom::difference(&ov[i], &roof[i])), spacing).into_iter().map(|q| (q, apart)));
            }
            pts.into_iter()
                .map(|(q, a)| {
                    let top = t.machine_to_world([q[0], q[1], all[i].z]);
                    (top, clear_start(&model, top, r_tip, gap), a)
                })
                .collect()
        })
        .collect();
    // In print order, so the leading edge of an overhang gets its tips first.
    let mut spread = Spread::new(apart);
    let tips: Vec<(P3, P3)> =
        wanted.into_iter().flatten().filter_map(|(a, b, d)| b.filter(|_| spread.add(a, d)).map(|b| (a, b))).collect();
    if tips.is_empty() {
        return roof.into_iter().map(|interface| SupportLayer { interface, ..Default::default() }).collect();
    }
    let rods = plan(tips, &model, s, r_tip, r_max);
    let rough: Vec<Shapes> = cut(&rods, all, t)
        .into_par_iter()
        .enumerate()
        .map(|(i, c)| {
            if c.is_empty() {
                return Vec::new();
            }
            let b = geom::from_contours(&c, i_overlay::core::fill_rule::FillRule::NonZero);
            let b = geom::difference(&geom::intersection(&b, &clip), &keep[i]);
            geom::simplify_shapes(&geom::opening(&geom::difference(&b, &roof[i]), w * 0.4), 0.02)
        })
        .collect();

    // In print order: keep only what rests on the layer below or the belt.
    let creep = MAX_CREEP.to_radians().tan();
    let belt = rect(-1e4, -1e4, 1e4, w);
    let mut out: Vec<SupportLayer> = Vec::with_capacity(n);
    for (i, (mut body, interface)) in rough.into_iter().zip(roof).enumerate() {
        if !body.is_empty() {
            let mut base = belt.clone();
            if i > 0 {
                let prev = &out[i - 1];
                let under = geom::union_all(&[all[i - 1].shapes.clone(), prev.body.clone(), prev.interface.clone()]);
                if !under.is_empty() {
                    let up = geom::translate(&under, 0.0, t.normal_shift_dz(all[i].z - all[i - 1].z));
                    base = geom::union(&base, &geom::offset(&up, all[i].height * creep));
                }
            }
            body = geom::intersection(&body, &base);
            body.retain(|sh| geom::shapes_area(&vec![sh.clone()]) > w * w);
        }
        out.push(SupportLayer { body, interface, ..Default::default() });
    }
    out
}

/// Where a branch can start below a point of the roof: straight under it, or
/// a little to the side where the model is in the way.
fn clear_start(model: &Model, top: P3, r: f64, gap: f64) -> Option<P3> {
    for down in [1.0, 1.6, 2.4] {
        let h = (top[2] - CAPITAL_HEIGHT * down).max(0.0);
        for side in [0.0, 0.5, 1.0] {
            for k in 0..if side == 0.0 { 1 } else { 12 } {
                let a = k as f64 / 12.0 * std::f64::consts::TAU;
                let q = [top[0] + a.cos() * r * side * down, top[1] + a.sin() * r * side * down, h];
                if !model.hits(q, r * 0.8 + gap * 0.5) {
                    return Some(q);
                }
            }
        }
    }
    None
}
