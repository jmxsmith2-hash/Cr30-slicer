//! Polygon boolean operations (union, difference, intersection) on closed
//! contours with holes. Written for this slicer.
//!
//! Everything is computed on an integer grid of 0.00001 mm, so every test is
//! exact and the same input always gives the same output. In order:
//!
//! 1. **Snap rounding.** Every vertex and every crossing point is rounded to
//!    a grid cell, and every edge that runs through such a cell is bent to
//!    its centre. Afterwards edges only meet at their ends, or coincide.
//! 2. **Merge** coinciding edges, adding up how much each one winds.
//! 3. **Sweep** from left to right to get the winding number on both sides
//!    of every edge.
//! 4. Keep the edges with the result on exactly one side, **walk** them into
//!    contours and sort the holes into their outlines.

use crate::geom::{Contour, HashMap, Point, Shapes};

/// Grid units per mm.
const SCALE: f64 = 1e5;

/// An integer point. Ordered by x, then y (the order of the sweep).
type P = (i64, i64);

/// An edge from `a` to `b` with `a < b`. `w[k]` is how much crossing it
/// upwards (to the left of a→b) changes the winding number of input `k`.
#[derive(Clone, Copy)]
struct Edge {
    a: P,
    b: P,
    w: [i32; 2],
    /// Moved off its original line, so it must be tested for crossings again.
    moved: bool,
}

impl Edge {
    fn new(from: P, to: P, mut w: [i32; 2], moved: bool) -> Option<Edge> {
        if from == to {
            return None;
        }
        let (a, b) = if from < to {
            (from, to)
        } else {
            w = [-w[0], -w[1]];
            (to, from)
        };
        Some(Edge { a, b, w, moved })
    }
}

fn snap(p: Point) -> P {
    ((p[0] * SCALE).round() as i64, (p[1] * SCALE).round() as i64)
}

fn unsnap(p: P) -> Point {
    [p.0 as f64 / SCALE, p.1 as f64 / SCALE]
}

#[inline]
fn sub(a: P, b: P) -> P {
    (a.0 - b.0, a.1 - b.1)
}

#[inline]
fn cross(a: P, b: P) -> i128 {
    a.0 as i128 * b.1 as i128 - a.1 as i128 * b.0 as i128
}

#[inline]
fn dot(a: P, b: P) -> i128 {
    a.0 as i128 * b.0 as i128 + a.1 as i128 * b.1 as i128
}

/// Positive when `p` is left of (above) the line a→b.
#[inline]
fn orient(a: P, b: P, p: P) -> i128 {
    cross(sub(b, a), sub(p, a))
}

/// `n / d` rounded to the nearest integer, halves upwards.
fn div_round(mut n: i128, mut d: i128) -> i128 {
    if d < 0 {
        n = -n;
        d = -d;
    }
    (2 * n + d).div_euclid(2 * d)
}

/// Grid cell of the point where two edges cross in their interiors.
fn crossing(e: &Edge, f: &Edge) -> Option<P> {
    let d1 = orient(e.a, e.b, f.a);
    let d2 = orient(e.a, e.b, f.b);
    if d1 == 0 || d2 == 0 || (d1 > 0) == (d2 > 0) {
        return None;
    }
    let d3 = orient(f.a, f.b, e.a);
    let d4 = orient(f.a, f.b, e.b);
    if d3 == 0 || d4 == 0 || (d3 > 0) == (d4 > 0) {
        return None;
    }
    let r = sub(e.b, e.a);
    let s = sub(f.b, f.a);
    let den = cross(r, s);
    let t = cross(sub(f.a, e.a), s);
    Some((e.a.0 + div_round(t * r.0 as i128, den) as i64, e.a.1 + div_round(t * r.1 as i128, den) as i64))
}

/// A bound `n / d` (d > 0) on the position along an edge.
#[derive(Clone, Copy)]
struct Bound {
    n: i128,
    d: i128,
    open: bool,
}

/// Does the edge pass through the grid cell centred on `h`? A cell is the
/// half-open square reaching half a unit each way, so each point of the
/// plane is in exactly one.
fn passes(e: &Edge, h: P) -> bool {
    let d = sub(e.b, e.a);
    let q = sub(h, e.a);
    // Too far from the line to touch the square.
    if 2 * cross(d, q).abs() > d.0.unsigned_abs() as i128 + d.1.unsigned_abs() as i128 {
        return false;
    }
    // Narrow [0, 1] by both slabs of the square, in doubled coordinates.
    let mut lo = Bound { n: 0, d: 1, open: false };
    let mut hi = Bound { n: 1, d: 1, open: false };
    for (a, dv, c) in [(e.a.0, d.0, h.0), (e.a.1, d.1, h.1)] {
        let (a, dv, c) = (2 * a as i128, 2 * dv as i128, 2 * c as i128);
        let (low, high) = (c - 1, c + 1); // low <= x < high
        if dv == 0 {
            if a < low || a >= high {
                return false;
            }
            continue;
        }
        let (enter, leave) = if dv > 0 {
            (Bound { n: low - a, d: dv, open: false }, Bound { n: high - a, d: dv, open: true })
        } else {
            (Bound { n: a - high, d: -dv, open: true }, Bound { n: a - low, d: -dv, open: false })
        };
        let later = enter.n * lo.d - lo.n * enter.d;
        if later > 0 || (later == 0 && enter.open) {
            lo = enter;
        }
        let sooner = leave.n * hi.d - hi.n * leave.d;
        if sooner < 0 || (sooner == 0 && leave.open) {
            hi = leave;
        }
    }
    let gap = hi.n * lo.d - lo.n * hi.d;
    gap > 0 || (gap == 0 && !lo.open && !hi.open)
}

/// One edge in a bucket, with its box alongside so that far pairs are
/// dismissed without going back to the edge.
#[derive(Clone, Copy)]
struct Entry {
    min: P,
    max: P,
    edge: u32,
    moved: bool,
}

/// A uniform grid of buckets for finding edges near one another.
struct Buckets {
    min: P,
    size: i64,
    nx: usize,
    ny: usize,
    /// Bucket `i` holds `items[start[i]..start[i + 1]]`.
    start: Vec<u32>,
    items: Vec<Entry>,
}

impl Buckets {
    fn new(edges: &[Edge]) -> Buckets {
        let mut min = (i64::MAX, i64::MAX);
        let mut max = (i64::MIN, i64::MIN);
        let mut len = 0i64;
        for e in edges {
            min = (min.0.min(e.a.0), min.1.min(e.a.1.min(e.b.1)));
            max = (max.0.max(e.b.0), max.1.max(e.a.1.max(e.b.1)));
            len += (e.b.0 - e.a.0).max((e.b.1 - e.a.1).abs());
        }
        let n = edges.len().max(1);
        let (w, h) = ((max.0 - min.0).max(1), (max.1 - min.1).max(1));
        let size = ((w as f64 * h as f64 / n as f64).sqrt() as i64).max(len / n as i64).max(w.max(h) / 2048).max(4);
        let min = (min.0 - 2, min.1 - 2);
        let nx = ((max.0 + 2 - min.0) / size) as usize + 1;
        let ny = ((max.1 + 2 - min.1) / size) as usize + 1;
        let mut g = Buckets { min, size, nx, ny, start: vec![0; nx * ny + 1], items: Vec::new() };
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(edges.len() * 2);
        for (i, e) in edges.iter().enumerate() {
            g.cells(e, |c| pairs.push((c as u32, i as u32)));
        }
        for &(c, _) in &pairs {
            g.start[c as usize + 1] += 1;
        }
        for i in 0..nx * ny {
            g.start[i + 1] += g.start[i];
        }
        g.items = vec![Entry { min: (0, 0), max: (0, 0), edge: 0, moved: false }; pairs.len()];
        let mut at = g.start.clone();
        for (c, i) in pairs {
            let e = &edges[i as usize];
            g.items[at[c as usize] as usize] =
                Entry { min: (e.a.0, e.a.1.min(e.b.1)), max: (e.b.0, e.a.1.max(e.b.1)), edge: i, moved: e.moved };
            at[c as usize] += 1;
        }
        g
    }

    fn col(&self, x: i64) -> usize {
        (((x - self.min.0) / self.size).max(0) as usize).min(self.nx - 1)
    }

    fn row(&self, y: i64) -> usize {
        (((y - self.min.1) / self.size).max(0) as usize).min(self.ny - 1)
    }

    fn get(&self, cell: usize) -> &[Entry] {
        &self.items[self.start[cell] as usize..self.start[cell + 1] as usize]
    }

    /// Visit every bucket the edge comes within a unit of.
    fn cells(&self, e: &Edge, mut visit: impl FnMut(usize)) {
        let (lo, hi) = (e.a.1.min(e.b.1), e.a.1.max(e.b.1));
        let (c0, c1) = (self.col(e.a.0 - 1), self.col(e.b.0 + 1));
        let (r0, r1) = (self.row(lo - 1), self.row(hi + 1));
        // In one column or one row, which most edges are, its box is exact.
        if c0 == c1 || r0 == r1 {
            for cy in r0..=r1 {
                for cx in c0..=c1 {
                    visit(cy * self.nx + cx);
                }
            }
            return;
        }
        // Otherwise follow it column by column.
        let slope = if e.b.0 > e.a.0 { (e.b.1 - e.a.1) as f64 / (e.b.0 - e.a.0) as f64 } else { 0.0 };
        for cx in c0..=c1 {
            let (mut y0, mut y1) = (lo, hi);
            if e.b.0 > e.a.0 {
                let left = (self.min.0 + cx as i64 * self.size - 1).max(e.a.0);
                let right = (self.min.0 + (cx as i64 + 1) * self.size + 1).min(e.b.0);
                let u = e.a.1 as f64 + (left - e.a.0) as f64 * slope;
                let v = e.a.1 as f64 + (right - e.a.0) as f64 * slope;
                y0 = (u.min(v).floor() as i64).max(lo);
                y1 = (u.max(v).ceil() as i64).min(hi);
            }
            for cy in self.row(y0 - 1)..=self.row(y1 + 1) {
                visit(cy * self.nx + cx);
            }
        }
    }
}

/// Note that edge `i` has to bend to `p`, if it runs through that cell.
#[inline]
fn touch(e: &Entry, edges: &[Edge], p: P, hits: &mut Vec<(u32, P)>) {
    // Outside the edge's box first: the cheap test.
    if p.0 >= e.min.0 && p.0 <= e.max.0 && p.1 >= e.min.1 && p.1 <= e.max.1 {
        let edge = &edges[e.edge as usize];
        if p != edge.a && p != edge.b && passes(edge, p) {
            hits.push((e.edge, p));
        }
    }
}

/// Snap round `edges` until no two cross and none runs through another's end.
fn snap_round(mut edges: Vec<Edge>) -> Vec<Edge> {
    let mut hits: Vec<(u32, P)> = Vec::new();
    let mut crossings: Vec<P> = Vec::new();
    // Bending edges can make new crossings, so repeat until nothing moves.
    // It settles in one or two rounds; the limit is only a backstop.
    for _ in 0..32 {
        if edges.is_empty() {
            break;
        }
        hits.clear();
        crossings.clear();
        let grid = Buckets::new(&edges);
        // Every pair near each other: an end of one on the other, or a
        // crossing between them.
        for cell in 0..grid.nx * grid.ny {
            let list = grid.get(cell);
            for (k, e) in list.iter().enumerate() {
                for f in &list[k + 1..] {
                    if (!e.moved && !f.moved) || e.max.0 < f.min.0 || f.max.0 < e.min.0 || e.max.1 < f.min.1 || f.max.1 < e.min.1 {
                        continue;
                    }
                    let (ea, eb) = (edges[e.edge as usize].a, edges[e.edge as usize].b);
                    let (fa, fb) = (edges[f.edge as usize].a, edges[f.edge as usize].b);
                    touch(e, &edges, fa, &mut hits);
                    touch(e, &edges, fb, &mut hits);
                    touch(f, &edges, ea, &mut hits);
                    touch(f, &edges, eb, &mut hits);
                    if ea != fa && ea != fb && eb != fa && eb != fb {
                        if let Some(p) = crossing(&edges[e.edge as usize], &edges[f.edge as usize]) {
                            crossings.push(p);
                        }
                    }
                }
            }
        }
        // Every edge through the cell of a crossing bends to it too.
        crossings.sort_unstable();
        crossings.dedup();
        for &p in &crossings {
            for e in grid.get(grid.row(p.1) * grid.nx + grid.col(p.0)) {
                touch(e, &edges, p, &mut hits);
            }
        }
        if hits.is_empty() {
            break;
        }
        hits.sort_unstable();
        hits.dedup();
        let mut out: Vec<Edge> = Vec::with_capacity(edges.len() + hits.len());
        let mut found: Vec<P> = Vec::new();
        let mut moved = false;
        let mut next = 0;
        for (i, e) in edges.iter().enumerate() {
            found.clear();
            while next < hits.len() && hits[next].0 == i as u32 {
                found.push(hits[next].1);
                next += 1;
            }
            if found.is_empty() {
                out.push(Edge { moved: false, ..*e });
                continue;
            }
            let d = sub(e.b, e.a);
            found.sort_unstable_by_key(|&p| (dot(sub(p, e.a), d), cross(d, sub(p, e.a)), p));
            let mut from = e.a;
            for &to in found.iter().chain(std::iter::once(&e.b)) {
                let bent = orient(e.a, e.b, from) != 0 || orient(e.a, e.b, to) != 0;
                if let Some(piece) = Edge::new(from, to, e.w, bent) {
                    // Weights follow the direction from `e.a` to `e.b`.
                    moved |= bent;
                    out.push(piece);
                }
                from = to;
            }
        }
        edges = out;
        if !moved {
            break;
        }
    }
    edges
}

/// Join coinciding edges and drop those that wind nothing.
fn merge(mut edges: Vec<Edge>) -> Vec<Edge> {
    edges.sort_unstable_by_key(|e| (e.a, e.b));
    let mut out: Vec<Edge> = Vec::with_capacity(edges.len());
    for e in edges {
        match out.last_mut() {
            Some(last) if last.a == e.a && last.b == e.b => {
                last.w[0] += e.w[0];
                last.w[1] += e.w[1];
            }
            _ => out.push(e),
        }
    }
    out.retain(|e| e.w != [0, 0]);
    out
}

/// Winding numbers just above (left of) every edge, by sweeping the vertices
/// from left to right and keeping the edges under the sweep in order.
fn windings(edges: &mut [Edge]) -> Vec<[i32; 2]> {
    // Edges are sorted by start point; order those sharing one from the
    // lowest direction to the highest.
    let mut i = 0;
    while i < edges.len() {
        let v = edges[i].a;
        let mut j = i + 1;
        while j < edges.len() && edges[j].a == v {
            j += 1;
        }
        edges[i..j].sort_by(|p, q| 0.cmp(&cross(sub(p.b, v), sub(q.b, v))));
        i = j;
    }
    let mut ends: Vec<P> = edges.iter().map(|e| e.b).collect();
    ends.sort_unstable();
    let mut above = vec![[0i32; 2]; edges.len()];
    let mut status: Vec<u32> = Vec::new();
    let (mut s, mut t) = (0, 0); // next edge to start, next end
    while t < ends.len() {
        let v = if s < edges.len() && edges[s].a < ends[t] { edges[s].a } else { ends[t] };
        let mut ending = 0;
        while t < ends.len() && ends[t] == v {
            t += 1;
            ending += 1;
        }
        let begin = s;
        while s < edges.len() && edges[s].a == v {
            s += 1;
        }
        let pos = status.partition_point(|&k| {
            let e = &edges[k as usize];
            orient(e.a, e.b, v) > 0
        });
        let mut w = if pos > 0 { above[status[pos - 1] as usize] } else { [0, 0] };
        for k in begin..s {
            w = [w[0] + edges[k].w[0], w[1] + edges[k].w[1]];
            above[k] = w;
        }
        let end = (pos + ending).min(status.len());
        status.splice(pos..end, (begin..s).map(|k| k as u32));
    }
    above
}

/// Walk the boundary edges (result on their left) into simple contours.
fn walk(mut arcs: Vec<(P, P)>) -> Vec<Vec<P>> {
    arcs.sort_unstable();
    let mut used = vec![false; arcs.len()];
    let mut contours = Vec::new();
    for first in 0..arcs.len() {
        if used[first] {
            continue;
        }
        let mut ring: Vec<P> = Vec::new();
        let mut cur = first;
        let mut branched = false;
        loop {
            used[cur] = true;
            let (u, v) = arcs[cur];
            ring.push(u);
            // Turn as far towards the result as possible: the next edge
            // clockwise from the way we came.
            let back = sub(u, v);
            let half = |d: P| {
                let c = cross(back, d);
                if c < 0 {
                    0
                } else if c > 0 {
                    2
                } else if dot(back, d) < 0 {
                    1
                } else {
                    3
                }
            };
            let lo = arcs.partition_point(|a| a.0 < v);
            let mut best: Option<usize> = None;
            branched |= lo + 1 < arcs.len() && arcs[lo + 1].0 == v;
            for k in (lo..arcs.len()).take_while(|&k| arcs[k].0 == v) {
                if used[k] && k != first {
                    continue;
                }
                let d = sub(arcs[k].1, v);
                let better = match best {
                    None => true,
                    Some(b) => {
                        let e = sub(arcs[b].1, v);
                        half(d) < half(e) || (half(d) == half(e) && cross(d, e) < 0)
                    }
                };
                if better {
                    best = Some(k);
                }
            }
            match best {
                Some(k) if k != first => cur = k,
                _ => break,
            }
        }
        if branched {
            split_pinches(ring, &mut contours);
        } else {
            contours.push(ring);
        }
    }
    contours
}

/// A walk that passes through a point twice is two contours touching there.
fn split_pinches(ring: Vec<P>, out: &mut Vec<Vec<P>>) {
    let mut seen: HashMap<P, usize> = HashMap::default();
    let mut stack: Vec<P> = Vec::with_capacity(ring.len());
    for p in ring {
        if let Some(&at) = seen.get(&p) {
            let mut lobe: Vec<P> = stack.split_off(at + 1);
            for q in &lobe {
                seen.remove(q);
            }
            lobe.push(p);
            out.push(lobe);
        } else {
            seen.insert(p, stack.len());
            stack.push(p);
        }
    }
    out.push(stack);
}

/// Drop points on straight stretches.
fn straighten(ring: Vec<P>) -> Vec<P> {
    let straight = |a: P, b: P, c: P| orient(a, c, b) == 0;
    let mut out: Vec<P> = Vec::with_capacity(ring.len());
    for p in ring {
        while out.len() >= 2 && straight(out[out.len() - 2], out[out.len() - 1], p) {
            out.pop();
        }
        out.push(p);
    }
    // The seam of the ring.
    let mut start = 0;
    loop {
        let n = out.len() - start;
        if n < 3 {
            return Vec::new();
        }
        if straight(out[out.len() - 2], out[out.len() - 1], out[start]) {
            out.pop();
        } else if straight(out[out.len() - 1], out[start], out[start + 1]) {
            start += 1;
        } else {
            break;
        }
    }
    out.drain(..start);
    out
}

/// Twice the signed area, in grid units.
fn area2(c: &[P]) -> i128 {
    let o = c[0];
    (1..c.len().saturating_sub(1)).map(|i| cross(sub(c[i], o), sub(c[i + 1], o))).sum()
}

/// Is the point (given doubled) inside the contour?
fn inside_doubled(c: &[P], p: P) -> bool {
    let mut wn = 0;
    for i in 0..c.len() {
        let a = (2 * c[i].0, 2 * c[i].1);
        let b = (2 * c[(i + 1) % c.len()].0, 2 * c[(i + 1) % c.len()].1);
        if a.1 <= p.1 {
            if b.1 > p.1 && orient(a, b, p) > 0 {
                wn += 1;
            }
        } else if b.1 <= p.1 && orient(a, b, p) < 0 {
            wn -= 1;
        }
    }
    wn != 0
}

/// Put every hole (clockwise) into the smallest outline around it.
fn nest(rings: Vec<Vec<P>>, min_area: f64) -> Shapes {
    let floor = (2.0 * min_area * SCALE * SCALE) as i128;
    let mut outers: Vec<(Vec<P>, i128, P, P, Vec<Vec<P>>)> = Vec::new();
    let mut holes: Vec<Vec<P>> = Vec::new();
    for r in rings {
        let r = straighten(r);
        if r.len() < 3 {
            continue;
        }
        let a = area2(&r);
        if a == 0 || a.abs() < floor {
            continue;
        }
        if a > 0 {
            let min = r.iter().fold((i64::MAX, i64::MAX), |m, p| (m.0.min(p.0), m.1.min(p.1)));
            let max = r.iter().fold((i64::MIN, i64::MIN), |m, p| (m.0.max(p.0), m.1.max(p.1)));
            outers.push((r, a, min, max, Vec::new()));
        } else {
            holes.push(r);
        }
    }
    for h in holes {
        // The middle of an edge is never on another contour's boundary.
        let m = (h[0].0 + h[1].0, h[0].1 + h[1].1);
        let mut best: Option<usize> = None;
        for (i, (c, a, min, max, _)) in outers.iter().enumerate() {
            if m.0 < 2 * min.0 || m.0 > 2 * max.0 || m.1 < 2 * min.1 || m.1 > 2 * max.1 {
                continue;
            }
            if best.map_or(true, |b| *a < outers[b].1) && inside_doubled(c, m) {
                best = Some(i);
            }
        }
        if let Some(b) = best {
            outers[b].4.push(h);
        }
    }
    let points = |c: Vec<P>| -> Contour { c.into_iter().map(unsnap).collect() };
    outers
        .into_iter()
        .map(|(c, _, _, _, holes)| std::iter::once(points(c)).chain(holes.into_iter().map(points)).collect())
        .collect()
}

/// Combine two sets of closed contours. `inside` gets the winding numbers of
/// `subject` and `clip` at a point and says whether the point is in the
/// result. Outlines come out counter-clockwise, holes clockwise, and shapes
/// smaller than `min_area` (mm²) are dropped.
pub fn combine<'a>(
    subject: impl IntoIterator<Item = &'a Contour>,
    clip: impl IntoIterator<Item = &'a Contour>,
    inside: impl Fn(i32, i32) -> bool,
    min_area: f64,
) -> Shapes {
    let mut edges: Vec<Edge> = Vec::new();
    let mut add = |c: &Contour, w: [i32; 2]| {
        if c.len() < 3 || c.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) {
            return;
        }
        let mut prev = snap(c[c.len() - 1]);
        for &p in c {
            let p = snap(p);
            edges.extend(Edge::new(prev, p, w, true));
            prev = p;
        }
    };
    for c in subject {
        add(c, [1, 0]);
    }
    for c in clip {
        add(c, [0, 1]);
    }
    if edges.is_empty() {
        return Vec::new();
    }
    let mut edges = merge(snap_round(edges));
    let above = windings(&mut edges);
    let mut arcs = Vec::new();
    for (e, a) in edges.iter().zip(&above) {
        let up = inside(a[0], a[1]);
        let down = inside(a[0] - e.w[0], a[1] - e.w[1]);
        if up != down {
            arcs.push(if up { (e.a, e.b) } else { (e.b, e.a) });
        }
    }
    nest(walk(arcs), min_area)
}
