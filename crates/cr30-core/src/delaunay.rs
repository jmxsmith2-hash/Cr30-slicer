//! Delaunay triangulation of points in the plane, with optional fixed edges.
//! Written for this slicer: it finds the centre lines of thin walls and caps
//! the flat face of a cut model.
//!
//! Points are added one at a time: the triangles whose circumcircle holds the
//! new point are removed and the hole is filled with a fan around it. The
//! outside of the hull is covered by "ghost" triangles that share one point at
//! infinity, so points outside the hull need no special handling. Points are
//! rounded to a fine integer grid, which makes every test exact.

use crate::geom::Point;

/// The point at infinity.
const GHOST: u32 = u32::MAX;
const NONE: u32 = u32::MAX;
/// Coordinates span at most this many grid units, so that the circle test
/// below cannot overflow.
const SPAN: f64 = (1u64 << 29) as f64;

type P = (i64, i64);

#[derive(Clone, Copy)]
struct Tri {
    /// Counter-clockwise. A ghost is `[a, b, GHOST]`, with the outside of the
    /// hull to the left of a→b.
    v: [u32; 3],
    /// `n[k]` is the triangle across the edge facing `v[k]`.
    n: [u32; 3],
    /// Bit `k` set: the edge facing `v[k]` is fixed.
    fixed: u8,
    alive: bool,
}

pub struct Triangulation {
    pts: Vec<P>,
    tris: Vec<Tri>,
    /// One triangle touching each point, or `NONE` for a repeated point.
    at: Vec<u32>,
    /// For a repeated point, the earlier one at the same place; otherwise
    /// the point itself.
    same: Vec<u32>,
}

/// Twice the area of a b c, positive when counter-clockwise.
fn orient(a: P, b: P, c: P) -> i128 {
    (b.0 - a.0) as i128 * (c.1 - a.1) as i128 - (b.1 - a.1) as i128 * (c.0 - a.0) as i128
}

/// Is `d` strictly inside the circle through the counter-clockwise a b c?
fn in_circle(a: P, b: P, c: P, d: P) -> bool {
    let rel = |p: P| {
        let (x, y) = ((p.0 - d.0) as i128, (p.1 - d.1) as i128);
        (x, y, x * x + y * y)
    };
    let (ax, ay, al) = rel(a);
    let (bx, by, bl) = rel(b);
    let (cx, cy, cl) = rel(c);
    // Each minor is below 2^89 and each term below 2^118.
    al * (bx * cy - by * cx) + bl * (cx * ay - cy * ax) + cl * (ax * by - ay * bx) > 0
}

/// Position of a point along a Hilbert curve: nearby in the order means
/// nearby in the plane, so each search starts close to its target.
fn hilbert(mut x: u32, mut y: u32) -> u64 {
    let mut d = 0u64;
    let mut s = 1u32 << 15;
    while s > 0 {
        let rx = u32::from(x & s > 0);
        let ry = u32::from(y & s > 0);
        d += s as u64 * s as u64 * ((3 * rx) ^ ry) as u64;
        if ry == 0 {
            if rx == 1 {
                x = (s - 1).wrapping_sub(x) & 0xffff;
                y = (s - 1).wrapping_sub(y) & 0xffff;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    d
}

/// The corner of `t` that is not on the edge it shares with triangle `from`.
fn facing(t: &Tri, from: u32) -> usize {
    t.n.iter().position(|&n| n == from).expect("neighbours point at each other")
}

impl Triangulation {
    /// Triangulate `points`. A repeated point shares the corner of the first. `None` when every
    /// point is on one line.
    pub fn new(points: &[Point]) -> Option<Triangulation> {
        let mut min = [f64::MAX; 2];
        let mut max = [f64::MIN; 2];
        for p in points {
            for k in 0..2 {
                if !p[k].is_finite() {
                    return None;
                }
                min[k] = min[k].min(p[k]);
                max[k] = max[k].max(p[k]);
            }
        }
        let extent = (max[0] - min[0]).max(max[1] - min[1]);
        if !(extent > 0.0) {
            return None;
        }
        // A power of two, so that points on an exact line stay on it.
        let scale = (SPAN / extent).log2().floor().exp2();
        let pts: Vec<P> = points.iter().map(|p| (((p[0] - min[0]) * scale).round() as i64, ((p[1] - min[1]) * scale).round() as i64)).collect();
        let mut order: Vec<(u64, u32)> =
            pts.iter().enumerate().map(|(i, p)| (hilbert((p.0 >> 13).min(0xffff) as u32, (p.1 >> 13).min(0xffff) as u32), i as u32)).collect();
        order.sort_unstable();

        // The first triangle: two different points and one off their line.
        let a = order[0].1;
        let b = order.iter().map(|o| o.1).find(|&i| pts[i as usize] != pts[a as usize])?;
        let c = order.iter().map(|o| o.1).find(|&i| orient(pts[a as usize], pts[b as usize], pts[i as usize]) != 0)?;
        let (b, c) = if orient(pts[a as usize], pts[b as usize], pts[c as usize]) > 0 { (b, c) } else { (c, b) };
        let same = (0..pts.len() as u32).collect();
        let mut t = Triangulation { same, at: vec![NONE; pts.len()], pts, tris: Vec::with_capacity(points.len() * 2 + 8) };
        let tri = |v, n| Tri { v, n, fixed: 0, alive: true };
        // 0 is the triangle, 1..=3 the ghosts beyond its edges bc, ca, ab.
        t.tris.push(tri([a, b, c], [1, 2, 3]));
        t.tris.push(tri([c, b, GHOST], [3, 2, 0]));
        t.tris.push(tri([a, c, GHOST], [1, 3, 0]));
        t.tris.push(tri([b, a, GHOST], [2, 1, 0]));
        for v in [a, b, c] {
            t.at[v as usize] = 0;
        }

        // For each rim point: the new triangle starting there, and where its
        // rim edge ends.
        let mut fan = vec![(NONE, NONE); t.pts.len() + 1];
        let mut free: Vec<u32> = Vec::new();
        let mut last = 0u32;
        for &(_, i) in &order {
            if i != a && i != b && i != c {
                last = t.insert(i, last, &mut fan, &mut free);
            }
        }
        Some(t)
    }

    fn contains(&self, t: u32, p: P) -> bool {
        let v = self.tris[t as usize].v;
        if v[2] == GHOST {
            let (a, b) = (self.pts[v[0] as usize], self.pts[v[1] as usize]);
            let side = orient(a, b, p);
            // Outside the hull edge, or on it between its ends.
            side > 0 || (side == 0 && (p.0 - a.0) * (p.0 - b.0) <= 0 && (p.1 - a.1) * (p.1 - b.1) <= 0 && p != a && p != b)
        } else {
            in_circle(self.pts[v[0] as usize], self.pts[v[1] as usize], self.pts[v[2] as usize], p)
        }
    }

    /// Walk from triangle `from` towards `p`.
    fn locate(&self, p: P, from: u32) -> u32 {
        let mut t = from;
        if self.tris[t as usize].v[2] == GHOST {
            t = self.tris[t as usize].n[2];
        }
        'walk: loop {
            let tri = &self.tris[t as usize];
            if tri.v[2] == GHOST {
                return t;
            }
            for k in 0..3 {
                let a = self.pts[tri.v[(k + 1) % 3] as usize];
                let b = self.pts[tri.v[(k + 2) % 3] as usize];
                if orient(a, b, p) < 0 {
                    t = tri.n[k];
                    continue 'walk;
                }
            }
            return t;
        }
    }

    fn insert(&mut self, i: u32, from: u32, fan: &mut [(u32, u32)], free: &mut Vec<u32>) -> u32 {
        let p = self.pts[i as usize];
        let start = self.locate(p, from);
        if let Some(&old) = self.tris[start as usize].v.iter().find(|&&v| v != GHOST && self.pts[v as usize] == p) {
            self.same[i as usize] = old;
            return start; // already there
        }
        // Remove every triangle whose circle holds the point, noting the
        // edges around the hole and what lies beyond each.
        let mut hole = vec![start];
        self.tris[start as usize].alive = false;
        let mut rim: Vec<(u32, u32, u32)> = Vec::new(); // from, to, beyond
        let mut k = 0;
        while k < hole.len() {
            let t = hole[k];
            k += 1;
            let tri = self.tris[t as usize];
            for e in 0..3 {
                let next = tri.n[e];
                if !self.tris[next as usize].alive {
                    continue;
                }
                if self.contains(next, p) {
                    self.tris[next as usize].alive = false;
                    hole.push(next);
                }
            }
        }
        for &t in &hole {
            let tri = self.tris[t as usize];
            for e in 0..3 {
                let next = tri.n[e];
                if self.tris[next as usize].alive {
                    let slot = facing(&self.tris[next as usize], t);
                    rim.push((tri.v[(e + 1) % 3], tri.v[(e + 2) % 3], next * 3 + slot as u32));
                }
            }
        }
        free.extend(&hole);
        let slot_of = |v: u32| if v == GHOST { self.pts.len() } else { v as usize };
        let mut made = Vec::with_capacity(rim.len());
        for &(u, v, beyond) in &rim {
            // The new triangle is (u, v, i), turned so a ghost stays last.
            // `corner` is where i ended up.
            let (verts, corner) = if u == GHOST {
                ([v, i, GHOST], 1)
            } else if v == GHOST {
                ([i, u, GHOST], 0)
            } else {
                ([u, v, i], 2)
            };
            let id = free.pop().unwrap_or_else(|| {
                self.tris.push(Tri { v: verts, n: [NONE; 3], fixed: 0, alive: true });
                self.tris.len() as u32 - 1
            });
            let mut n = [NONE; 3];
            n[corner] = beyond / 3;
            self.tris[id as usize] = Tri { v: verts, n, fixed: 0, alive: true };
            self.tris[(beyond / 3) as usize].n[(beyond % 3) as usize] = id;
            fan[slot_of(u)] = (id, v);
            made.push((id, u, v));
        }
        // Join neighbouring triangles of the fan: the one starting at u→v
        // shares the edge v→i with the one starting at v.
        for &(id, u, v) in &made {
            let (next, far) = fan[slot_of(v)];
            let in_id = self.tris[id as usize].v.iter().position(|&x| x == u).unwrap();
            self.tris[id as usize].n[in_id] = next;
            let in_next = self.tris[next as usize].v.iter().position(|&x| x == far).unwrap();
            self.tris[next as usize].n[in_next] = id;
            for x in [u, v, i] {
                if x != GHOST {
                    self.at[x as usize] = id;
                }
            }
        }
        made.iter().map(|m| m.0).find(|&t| self.tris[t as usize].v[2] != GHOST).unwrap_or(made[0].0)
    }

    /// The triangles inside the hull, each as three point numbers
    /// (counter-clockwise), and for each the triangle across the edge facing
    /// each corner, if there is one.
    pub fn faces(&self) -> (Vec<[u32; 3]>, Vec<[Option<u32>; 3]>) {
        let mut number = vec![NONE; self.tris.len()];
        let mut faces = Vec::new();
        for (i, t) in self.tris.iter().enumerate() {
            if t.alive && t.v[2] != GHOST {
                number[i] = faces.len() as u32;
                faces.push(t.v);
            }
        }
        let near = self
            .tris
            .iter()
            .filter(|t| t.alive && t.v[2] != GHOST)
            .map(|t| t.n.map(|n| Some(number[n as usize]).filter(|&x| x != NONE)))
            .collect();
        (faces, near)
    }

    /// Every triangle touching point `v`.
    fn around(&self, v: u32) -> Vec<u32> {
        let start = self.at[v as usize];
        let mut out = vec![start];
        let mut t = start;
        loop {
            let tri = &self.tris[t as usize];
            let k = tri.v.iter().position(|&x| x == v).expect("triangle touches its point");
            t = tri.n[(k + 1) % 3];
            if t == start {
                return out;
            }
            out.push(t);
        }
    }

    /// The triangle and corner facing the edge between `u` and `v`.
    fn edge(&self, u: u32, v: u32) -> Option<(u32, usize)> {
        for t in self.around(u) {
            let tri = &self.tris[t as usize];
            if tri.v.contains(&v) {
                let k = tri.v.iter().position(|&x| x != u && x != v)?;
                return Some((t, k));
            }
        }
        None
    }

    fn fix(&mut self, t: u32, k: usize) {
        self.tris[t as usize].fixed |= 1 << k;
        let next = self.tris[t as usize].n[k];
        let slot = facing(&self.tris[next as usize], t);
        self.tris[next as usize].fixed |= 1 << slot;
    }

    /// Swap the diagonal of the two triangles either side of the edge facing
    /// corner `k` of `t`. Returns the ends of the new diagonal.
    fn flip(&mut self, t: u32, k: usize) -> (u32, u32) {
        let a = self.tris[t as usize];
        let u = a.n[k];
        let j = facing(&self.tris[u as usize], t);
        let b = self.tris[u as usize];
        // t is (p, q, r) from corner k; u is (s, r, q) from corner j.
        let (p, q, r) = (a.v[k], a.v[(k + 1) % 3], a.v[(k + 2) % 3]);
        let s = b.v[j];
        let (rp, pq) = (a.n[(k + 1) % 3], a.n[(k + 2) % 3]);
        let (qs, sr) = (b.n[(j + 1) % 3], b.n[(j + 2) % 3]);
        let bit = |f: u8, i: usize| (f >> i) & 1;
        let (frp, fpq) = (bit(a.fixed, (k + 1) % 3), bit(a.fixed, (k + 2) % 3));
        let (fqs, fsr) = (bit(b.fixed, (j + 1) % 3), bit(b.fixed, (j + 2) % 3));
        // t becomes (p, q, s) and u becomes (s, r, p).
        let qs_slot = facing(&self.tris[qs as usize], u);
        let rp_slot = facing(&self.tris[rp as usize], t);
        self.tris[t as usize] = Tri { v: [p, q, s], n: [qs, u, pq], fixed: fqs | (fpq << 2), alive: true };
        self.tris[u as usize] = Tri { v: [s, r, p], n: [rp, t, sr], fixed: frp | (fsr << 2), alive: true };
        self.tris[qs as usize].n[qs_slot] = t;
        self.tris[rp as usize].n[rp_slot] = u;
        for (v, at) in [(p, t), (q, t), (s, t), (r, u)] {
            self.at[v as usize] = at;
        }
        (p, s)
    }

    /// Does the edge c–d cross the segment a–b in both their interiors?
    fn crosses(&self, a: u32, b: u32, c: u32, d: u32) -> bool {
        let [a, b, c, d] = [a, b, c, d].map(|v| self.pts[v as usize]);
        let (x, y, z, w) = (orient(a, b, c), orient(a, b, d), orient(c, d, a), orient(c, d, b));
        x != 0 && y != 0 && z != 0 && w != 0 && (x > 0) != (y > 0) && (z > 0) != (w > 0)
    }

    /// Make the segment a–b an edge (or several, where it runs through other
    /// points) and fix it. A segment crossing a fixed edge is left out.
    pub fn constrain(&mut self, a: u32, b: u32) {
        let (a, b) = (self.same[a as usize], self.same[b as usize]);
        if a == b || self.at[a as usize] == NONE || self.at[b as usize] == NONE {
            return;
        }
        if let Some((t, k)) = self.edge(a, b) {
            self.fix(t, k);
            return;
        }
        let (pa, pb) = (self.pts[a as usize], self.pts[b as usize]);
        // Is point v on the segment, between its ends?
        let on = |v: u32| {
            let p = self.pts[v as usize];
            orient(pa, pb, p) == 0 && (p.0 - pa.0) * (p.0 - pb.0) <= 0 && (p.1 - pa.1) * (p.1 - pb.1) <= 0
        };
        // Leave `a` through the triangle whose far side the segment crosses.
        let mut first = None;
        for t in self.around(a) {
            let tri = self.tris[t as usize];
            if tri.v[2] == GHOST {
                continue;
            }
            let k = tri.v.iter().position(|&x| x == a).unwrap();
            let (c, d) = (tri.v[(k + 1) % 3], tri.v[(k + 2) % 3]);
            if let Some(mid) = [c, d].into_iter().find(|&v| v != b && on(v)) {
                self.constrain(a, mid);
                self.constrain(mid, b);
                return;
            }
            if self.crosses(a, b, c, d) {
                first = Some((t, k));
                break;
            }
        }
        let Some((mut t, mut k)) = first else { return };
        // Collect the edges the segment passes through.
        let mut crossing = std::collections::VecDeque::new();
        loop {
            let tri = self.tris[t as usize];
            let (c, d) = (tri.v[(k + 1) % 3], tri.v[(k + 2) % 3]);
            if tri.fixed & (1 << k) != 0 {
                return;
            }
            crossing.push_back((c, d));
            let next = tri.n[k];
            let j = facing(&self.tris[next as usize], t);
            let v = self.tris[next as usize].v[j];
            if v == b {
                break;
            }
            if v == GHOST {
                return;
            }
            if on(v) {
                self.constrain(a, v);
                self.constrain(v, b);
                return;
            }
            // Carry on through whichever side of the next triangle it crosses.
            let side = orient(pa, pb, self.pts[v as usize]) > 0;
            let other = if (orient(pa, pb, self.pts[c as usize]) > 0) == side { c } else { d };
            k = self.tris[next as usize].v.iter().position(|&x| x == other).unwrap();
            t = next;
        }
        // Flip them out of the way.
        let mut budget = 64 + crossing.len() * crossing.len() * 4;
        while let Some((c, d)) = crossing.pop_front() {
            if budget == 0 {
                return;
            }
            budget -= 1;
            let Some((t, k)) = self.edge(c, d) else { continue };
            let p = self.tris[t as usize].v[k];
            let next = self.tris[t as usize].n[k];
            let s = self.tris[next as usize].v[facing(&self.tris[next as usize], t)];
            // Only a convex pair of triangles can swap diagonals.
            if !self.crosses(p, s, c, d) {
                crossing.push_back((c, d));
                continue;
            }
            let (p, s) = self.flip(t, k);
            if self.crosses(a, b, p, s) {
                crossing.push_back((p, s));
            }
        }
        if let Some((t, k)) = self.edge(a, b) {
            self.fix(t, k);
        }
    }

    /// The triangles inside the fixed edges: counting inwards from the
    /// outside, each fixed edge crossed swaps between outside and inside.
    pub fn inside(&self) -> Vec<[u32; 3]> {
        let mut state: Vec<Option<bool>> = vec![None; self.tris.len()];
        let mut queue = std::collections::VecDeque::new();
        for (i, t) in self.tris.iter().enumerate() {
            if t.alive && t.v[2] == GHOST {
                state[i] = Some(false);
                queue.push_back(i as u32);
            }
        }
        while let Some(t) = queue.pop_front() {
            let tri = self.tris[t as usize];
            for k in 0..3 {
                let next = tri.n[k] as usize;
                if state[next].is_none() {
                    state[next] = Some(state[t as usize].unwrap() != (tri.fixed & (1 << k) != 0));
                    queue.push_back(next as u32);
                }
            }
        }
        self.tris.iter().zip(&state).filter(|(t, s)| t.alive && t.v[2] != GHOST && **s == Some(true)).map(|(t, _)| t.v).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom;

    fn area(p: &[Point], t: &[u32; 3]) -> f64 {
        let [a, b, c] = t.map(|i| p[i as usize]);
        ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) * 0.5
    }

    #[test]
    fn points_on_one_line_have_no_triangles() {
        assert!(Triangulation::new(&[[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]]).is_none());
        assert!(Triangulation::new(&[[0.0, 0.0], [0.0, 0.0], [0.0, 0.0]]).is_none());
    }

    #[test]
    fn a_square_with_a_hole_is_capped() {
        let p = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [3.0, 3.0], [7.0, 3.0], [7.0, 7.0], [3.0, 7.0]];
        let mut t = Triangulation::new(&p).unwrap();
        for (a, b) in [(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4)] {
            t.constrain(a, b);
        }
        let inside = t.inside();
        assert!(inside.iter().all(|t| area(&p, t) > 0.0));
        let total: f64 = inside.iter().map(|t| area(&p, t)).sum();
        assert!((total - 84.0).abs() < 1e-9, "{total}");
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
        fn f(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
        fn n(&mut self, n: u64) -> u64 { self.next() % n }
    }
    #[test]
    fn delaunay_is_delaunay_and_covers_the_hull() {
        let mut r = Rng(99);
        for round in 0..1000u64 {
            let kind = round % 4;
            let n = 3 + r.n(if round % 50 == 0 { 600 } else { 60 }) as usize;
            let p: Vec<Point> = (0..n).map(|i| match kind {
                0 => [r.f() * 100.0, r.f() * 100.0],
                1 => [r.n(8) as f64, r.n(8) as f64], // grid: collinear, cocircular, repeated
                2 => { let a = i as f64 / n as f64 * std::f64::consts::TAU; [10.0 + 5.0 * a.cos(), 10.0 + 5.0 * a.sin()] }
                _ => [r.n(20) as f64 * 0.5, if i % 2 == 0 { 0.0 } else { 1.0 }], // two lines
            }).collect();
            let Some(t) = Triangulation::new(&p) else { continue };
            let (faces, near) = t.faces();
            let total: f64 = faces.iter().map(|f| area(&p, f)).sum();
            let hull = geom::signed_area(&geom::convex_hull(&p));
            assert!((total - hull).abs() < 1e-5 * hull.max(1.0), "round {round}: area {total} hull {hull}");
            for (i, f) in faces.iter().enumerate() {
                assert!(area(&p, f) > 0.0, "round {round}: flipped face");
                for k in 0..3 {
                    let Some(j) = near[i][k] else { continue };
                    let other = faces[j as usize];
                    assert!(near[j as usize].contains(&Some(i as u32)));
                    let q = *other.iter().find(|v| !f.contains(v)).unwrap();
                    // the far corner is not inside this circle (beyond rounding)
                    let [a, b, c] = f.map(|v| p[v as usize]);
                    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
                    let s = |v: Point| v[0] * v[0] + v[1] * v[1];
                    let o = [(s(a) * (b[1] - c[1]) + s(b) * (c[1] - a[1]) + s(c) * (a[1] - b[1])) / d, (s(a) * (c[0] - b[0]) + s(b) * (a[0] - c[0]) + s(c) * (b[0] - a[0])) / d];
                    let rad = geom::dist(o, a);
                    if rad < 1e3 { assert!(geom::dist(o, p[q as usize]) > rad - 1e-5, "round {round} kind {kind}: not delaunay"); }
                }
            }
            // every distinct point is used
            let used: std::collections::HashSet<(u64, u64)> = faces.iter().flatten().map(|&v| (p[v as usize][0].to_bits(), p[v as usize][1].to_bits())).collect();
            for q in &p { assert!(used.contains(&(q[0].to_bits(), q[1].to_bits())), "round {round}: point left out"); }
        }
    }
    #[test]
    fn constraints_cap_polygons_with_holes() {
        let mut r = Rng(4242);
        for round in 0..1000u64 {
            // a star-shaped outline with star-shaped holes, optionally on a coarse grid
            let grid = round % 3 == 0;
            let mut p: Vec<Point> = Vec::new();
            let mut segs = Vec::new();
            let mut cs = Vec::new();
            let mut ring = |p: &mut Vec<Point>, c: Point, lo: f64, hi: f64, n: usize, r: &mut Rng| {
                let pts: Vec<Point> = (0..n).map(|i| { let a = i as f64 / n as f64 * std::f64::consts::TAU; let d = lo + r.f() * (hi - lo);
                    let q = [c[0] + d * a.cos(), c[1] + d * a.sin()]; if grid { [(q[0] * 4.0).round() / 4.0, (q[1] * 4.0).round() / 4.0] } else { q } }).collect();
                let base = p.len() as u32;
                for i in 0..n { segs.push((base + i as u32, base + ((i + 1) % n) as u32)); }
                p.extend(&pts);
                cs.push(pts);
            };
            let n = 5 + r.n(60) as usize;
            ring(&mut p, [0.0, 0.0], 20.0, 40.0, n, &mut r);
            for h in 0..r.n(3) { let c = [if h == 0 { -7.0 } else { 7.0 }, 0.0]; let n = 3 + r.n(12) as usize; ring(&mut p, c, 2.0, 5.0, n, &mut r); }
            // collinear points along straight edges
            if grid { let base = p.len() as u32; let c = [[0.0, 8.0], [1.0, 8.0], [2.0, 8.0], [3.0, 8.0], [3.0, 10.0], [0.0, 10.0]]; for i in 0..6 { segs.push((base + i, base + (i + 1) % 6)); } p.extend(c); cs.push(c.to_vec()); }
            let mut t = Triangulation::new(&p).unwrap();
            for &(a, b) in &segs { t.constrain(a, b); }
            let inside = t.inside();
            // even-odd area of the rings
            let mut want = 0.0;
            for (i, c) in cs.iter().enumerate() { let a = geom::signed_area(c).abs(); want += if i == 0 { a } else { -a }; }
            let got: f64 = inside.iter().map(|t| area(&p, t)).sum();
            // repeated points (grid rounding) make a ring touch itself; skip those
            let distinct: std::collections::HashSet<(u64, u64)> = p.iter().map(|q| (q[0].to_bits(), q[1].to_bits())).collect();
            if distinct.len() != p.len() { continue; }
            assert!((got - want).abs() < 1e-6, "round {round}: {got} vs {want}");
            // watertight: every ring edge is used by exactly one triangle
            for &(a, b) in &segs {
                let n = inside.iter().filter(|t| (0..3).any(|k| t[k] == a && t[(k + 1) % 3] == b || t[k] == b && t[(k + 1) % 3] == a)).count();
                assert_eq!(n, 1, "round {round}: edge {a}-{b}");
            }
        }
    }
}
