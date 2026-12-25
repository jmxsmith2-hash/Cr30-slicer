//! 2D polygon geometry: boolean operations, offsets and helpers.
//!
//! Polygons are stored as `Shapes` (a list of shapes, each shape is an outer
//! contour followed by its holes). Outer contours are counter-clockwise and
//! holes are clockwise. Booleans are in `clip`, offsets in `offset`.

use crate::clip;
use crate::offset::{self, Join};

pub type Point = [f64; 2];
pub type Contour = Vec<Point>;
pub type Shape = Vec<Contour>;
pub type Shapes = Vec<Shape>;

/// Minimum area kept after a boolean operation, in mm².
const MIN_AREA: f64 = 1e-4;

/// Width, mm (twice over), left of a stretch that shrinking would otherwise
/// close up exactly.
const KEEP_HAIRLINE: f64 = 2e-5;

/// Offsets run corners out to a point down to this inside angle (about 86°).
const MITER_MIN_ANGLE: f64 = 1.5;

/// Build clean shapes from a soup of closed contours (non-zero fill).
pub fn from_contours(contours: &[Contour]) -> Shapes {
    clip::combine(contours, [], |w, _| w != 0, MIN_AREA)
}

fn flat(s: &Shapes) -> impl Iterator<Item = &Contour> {
    s.iter().flatten()
}

pub fn union(a: &Shapes, b: &Shapes) -> Shapes {
    if a.is_empty() {
        return b.clone();
    }
    if b.is_empty() {
        return a.clone();
    }
    clip::combine(flat(a), flat(b), |x, y| x != 0 || y != 0, MIN_AREA)
}

pub fn union_all(list: &[Shapes]) -> Shapes {
    // Holes are clockwise, so non-zero winding unions them correctly only if
    // each shape is self-consistent, which our shapes are.
    clip::combine(list.iter().flatten().flatten(), [], |w, _| w != 0, MIN_AREA)
}

/// The contours of `b` whose box touches the box of `a`. The others cannot
/// change anything inside `a`.
fn near<'a>(b: &'a Shapes, a: &Shapes) -> Vec<&'a Contour> {
    let box_a = bbox(a);
    flat(b)
        .filter(|c| {
            let mut x = BBox::empty();
            c.iter().for_each(|&p| x.add(p));
            x.min[0] <= box_a.max[0] && x.max[0] >= box_a.min[0] && x.min[1] <= box_a.max[1] && x.max[1] >= box_a.min[1]
        })
        .collect()
}

pub fn difference(a: &Shapes, b: &Shapes) -> Shapes {
    if a.is_empty() {
        return Vec::new();
    }
    if b.is_empty() {
        return a.clone();
    }
    clip::combine(flat(a), near(b, a), |x, y| x != 0 && y == 0, MIN_AREA)
}

pub fn intersection(a: &Shapes, b: &Shapes) -> Shapes {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let other = near(b, a);
    if other.is_empty() {
        return Vec::new();
    }
    clip::combine(flat(a), other, |x, y| x != 0 && y != 0, MIN_AREA)
}

/// Offset shapes by `delta` (positive grows, negative shrinks).
pub fn offset(shapes: &Shapes, delta: f64) -> Shapes {
    if shapes.is_empty() {
        return Vec::new();
    }
    if delta.abs() < 1e-9 {
        return shapes.clone();
    }
    // Corners sharper than ~86° are cut off about 1.5·`delta` from the corner,
    // near where a true (round) offset reaches. A looser limit let thin
    // tips spike out ~3·delta: outer walls poked past sharp corners of the
    // part, and a sliver hole's spikes carved the infill region away beside
    // it. Square and blunter corners stay exactly sharp.
    // Jitter too small to survive the clean-up below would still make the
    // offset do a lot of work untangling it, so it is taken out first.
    let shapes = calm(shapes, RESOLUTION * 0.5);
    // Shrinking stops a hair short, so a stretch exactly as wide as the line
    // about to be drawn in it (a support foot, say) keeps that line.
    let reach = if delta < 0.0 { delta + KEEP_HAIRLINE } else { delta };
    let r = offset::offset(&shapes, reach, Join::Miter { min_angle: MITER_MIN_ANGLE }, MIN_AREA);
    simplify_shapes(&r, RESOLUTION)
}

/// Simplify contours before an offset, but never a sliver away: however thin,
/// it grows into a band (or, as a hole, opens one), so a contour that would
/// lose half its area stays as it was.
fn calm(shapes: &Shapes, tol: f64) -> Shapes {
    shapes
        .iter()
        .map(|sh| {
            sh.iter()
                .map(|c| {
                    let s = simplify_closed(c, tol);
                    let (before, after) = (signed_area(c), signed_area(&s));
                    if s.len() >= 3 && after * before > 0.0 && (after - before).abs() < 0.5 * before.abs() {
                        s
                    } else {
                        c.clone()
                    }
                })
                .collect()
        })
        .collect()
}

/// Offset with rounded corners: exactly growing or shrinking by a disc, to
/// within `step` radians of arc per point.
pub fn offset_round(shapes: &Shapes, delta: f64, step: f64) -> Shapes {
    if shapes.is_empty() || delta.abs() < 1e-9 {
        return shapes.clone();
    }
    offset::offset(&calm(shapes, RESOLUTION * 0.25), delta, Join::Round { step }, MIN_AREA)
}

/// The area covered by open polylines drawn `width` wide with round ends.
pub fn stroke(lines: &[Vec<Point>], width: f64) -> Shapes {
    if width <= 0.0 {
        return Vec::new();
    }
    let r = width * 0.5;
    let step = (2.0 * (1.0 - RESOLUTION / r).clamp(-1.0, 1.0).acos()).max(0.1);
    offset::stroke(lines, r, step, MIN_AREA)
}

/// Contour resolution, mm. Same order as other slicers use; far below what a
/// 0.4 mm nozzle can reproduce.
pub const RESOLUTION: f64 = 0.0125;

/// Remove vertices that deviate less than `tol` from a straight line.
pub fn simplify_shapes(s: &Shapes, tol: f64) -> Shapes {
    s.iter()
        .map(|sh| {
            sh.iter()
                .map(|c| simplify_closed(c, tol))
                .filter(|c| c.len() >= 3)
                .collect::<Shape>()
        })
        .filter(|sh: &Shape| !sh.is_empty())
        .collect()
}

/// Convex hull of points (counter-clockwise, no repeated end point).
pub fn convex_hull(pts: &[Point]) -> Vec<Point> {
    let mut p: Vec<Point> = pts.to_vec();
    p.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    p.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-12 && (a[1] - b[1]).abs() < 1e-12);
    if p.len() < 3 {
        return p;
    }
    let cross = |o: Point, a: Point, b: Point| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut h: Vec<Point> = Vec::with_capacity(p.len() * 2);
    for pass in 0..2 {
        let start = h.len();
        let it: Box<dyn Iterator<Item = &Point>> = if pass == 0 { Box::new(p.iter()) } else { Box::new(p.iter().rev()) };
        for &q in it {
            while h.len() >= start + 2 && cross(h[h.len() - 2], h[h.len() - 1], q) <= 0.0 {
                h.pop();
            }
            h.push(q);
        }
        h.pop();
    }
    // Room for twice the input stays reserved otherwise: tree supports keep
    // close to a million hulls of ~17 points made from ~200 (1.4 GB once).
    h.shrink_to_fit();
    h
}

/// Morphological opening: shrink then grow. Removes features thinner than 2*d.
pub fn opening(shapes: &Shapes, d: f64) -> Shapes {
    offset(&offset(shapes, -d), d)
}

pub fn translate(shapes: &Shapes, dx: f64, dy: f64) -> Shapes {
    shapes
        .iter()
        .map(|s| {
            s.iter()
                .map(|c| c.iter().map(|p| [p[0] + dx, p[1] + dy]).collect())
                .collect()
        })
        .collect()
}

pub fn signed_area(c: &Contour) -> f64 {
    let n = c.len();
    if n < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..n {
        let p = c[i];
        let q = c[(i + 1) % n];
        a += p[0] * q[1] - q[0] * p[1];
    }
    a * 0.5
}

pub fn shapes_area(s: &Shapes) -> f64 {
    s.iter().flatten().map(signed_area).sum::<f64>().abs()
}

pub fn contour_length(c: &Contour, closed: bool) -> f64 {
    let mut l = 0.0;
    for w in c.windows(2) {
        l += dist(w[0], w[1]);
    }
    if closed && c.len() > 1 {
        l += dist(c[c.len() - 1], c[0]);
    }
    l
}

#[inline]
pub fn dist(a: Point, b: Point) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

#[derive(Clone, Copy, Debug)]
pub struct BBox {
    pub min: Point,
    pub max: Point,
}

impl BBox {
    pub fn empty() -> Self {
        BBox { min: [f64::MAX, f64::MAX], max: [f64::MIN, f64::MIN] }
    }
    pub fn add(&mut self, p: Point) {
        self.min[0] = self.min[0].min(p[0]);
        self.min[1] = self.min[1].min(p[1]);
        self.max[0] = self.max[0].max(p[0]);
        self.max[1] = self.max[1].max(p[1]);
    }
    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }
}

pub fn bbox(s: &Shapes) -> BBox {
    let mut b = BBox::empty();
    for p in s.iter().flatten().flatten() {
        b.add(*p);
    }
    b
}

/// Ramer–Douglas–Peucker simplification of a closed contour.
pub fn simplify_closed(c: &Contour, tol: f64) -> Contour {
    if c.len() < 4 {
        return c.clone();
    }
    // Split at the vertex farthest from vertex 0 and simplify each half.
    let far = (1..c.len())
        .max_by(|&a, &b| dist(c[0], c[a]).partial_cmp(&dist(c[0], c[b])).unwrap())
        .unwrap();
    let mut first: Vec<Point> = c[..=far].to_vec();
    let mut second: Vec<Point> = c[far..].to_vec();
    second.push(c[0]);
    first = rdp(&first, tol);
    second = rdp(&second, tol);
    first.pop();
    second.pop();
    first.extend(second);
    first
}

pub fn rdp(pts: &[Point], tol: f64) -> Vec<Point> {
    rdp_indices(pts, tol).into_iter().map(|i| pts[i]).collect()
}

/// Indices of the points kept by Ramer–Douglas–Peucker.
pub fn rdp_indices(pts: &[Point], tol: f64) -> Vec<usize> {
    if pts.len() < 3 {
        return (0..pts.len()).collect();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((s, e)) = stack.pop() {
        let mut maxd = 0.0;
        let mut idx = s;
        for i in s + 1..e {
            let d = seg_dist(pts[i], pts[s], pts[e]);
            if d > maxd {
                maxd = d;
                idx = i;
            }
        }
        if maxd > tol {
            keep[idx] = true;
            stack.push((s, idx));
            stack.push((idx, e));
        }
    }
    keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect()
}

pub fn seg_dist(p: Point, a: Point, b: Point) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let l2 = dx * dx + dy * dy;
    if l2 < 1e-18 {
        return dist(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
    dist(p, [a[0] + t * dx, a[1] + t * dy])
}

/// Point-in-shapes test using non-zero winding over all contours.
pub fn point_in_shapes(s: &Shapes, p: Point) -> bool {
    let mut wn = 0i32;
    for c in s.iter().flatten() {
        let n = c.len();
        for i in 0..n {
            let a = c[i];
            let b = c[(i + 1) % n];
            if a[1] <= p[1] {
                if b[1] > p[1] && cross(a, b, p) > 0.0 {
                    wn += 1;
                }
            } else if b[1] <= p[1] && cross(a, b, p) < 0.0 {
                wn -= 1;
            }
        }
    }
    wn != 0
}

#[inline]
fn cross(a: Point, b: Point, p: Point) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (p[0] - a[0]) * (b[1] - a[1])
}

/// Uniform grid of polygon edges for fast segment clipping.
pub struct EdgeGrid {
    edges: Vec<(Point, Point)>,
    cell: f64,
    origin: Point,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
    shapes: Shapes,
}

impl EdgeGrid {
    pub fn new(shapes: &Shapes, cell: f64) -> Self {
        let mut edges = Vec::new();
        for c in shapes.iter().flatten() {
            let n = c.len();
            for i in 0..n {
                edges.push((c[i], c[(i + 1) % n]));
            }
        }
        let bb = bbox(shapes);
        let (origin, nx, ny) = if bb.is_empty() {
            ([0.0, 0.0], 1, 1)
        } else {
            let nx = (((bb.max[0] - bb.min[0]) / cell).ceil() as usize).max(1) + 1;
            let ny = (((bb.max[1] - bb.min[1]) / cell).ceil() as usize).max(1) + 1;
            (bb.min, nx, ny)
        };
        let mut cells = vec![Vec::new(); nx * ny];
        for (i, (a, b)) in edges.iter().enumerate() {
            let x0 = ((a[0].min(b[0]) - origin[0]) / cell).floor().max(0.0) as usize;
            let x1 = (((a[0].max(b[0]) - origin[0]) / cell).floor().max(0.0) as usize).min(nx - 1);
            let y0 = ((a[1].min(b[1]) - origin[1]) / cell).floor().max(0.0) as usize;
            let y1 = (((a[1].max(b[1]) - origin[1]) / cell).floor().max(0.0) as usize).min(ny - 1);
            for y in y0.min(ny - 1)..=y1 {
                for x in x0.min(nx - 1)..=x1 {
                    cells[y * nx + x].push(i as u32);
                }
            }
        }
        EdgeGrid { edges, cell, origin, nx, ny, cells, shapes: shapes.clone() }
    }

    fn cell_range(&self, a: Point, b: Point) -> (usize, usize, usize, usize) {
        let f = |v: f64, o: f64, n: usize| -> usize {
            (((v - o) / self.cell).floor().max(0.0) as usize).min(n - 1)
        };
        (
            f(a[0].min(b[0]), self.origin[0], self.nx),
            f(a[0].max(b[0]), self.origin[0], self.nx),
            f(a[1].min(b[1]), self.origin[1], self.ny),
            f(a[1].max(b[1]), self.origin[1], self.ny),
        )
    }

    /// Even-odd point test using a ray to +X, visiting only the grid row of `p`.
    /// Each edge is counted only in the cell where the ray crosses it.
    pub fn contains(&self, p: Point) -> bool {
        if self.edges.is_empty() {
            return false;
        }
        let cy = (p[1] - self.origin[1]) / self.cell;
        if cy < 0.0 || cy >= self.ny as f64 {
            return false;
        }
        let row = cy as usize;
        let cx0 = ((p[0] - self.origin[0]) / self.cell).floor();
        if cx0 >= self.nx as f64 {
            return false;
        }
        let cx0 = cx0.max(0.0) as usize;
        let mut inside = false;
        for cx in cx0..self.nx {
            for &ei in &self.cells[row * self.nx + cx] {
                let (a, b) = self.edges[ei as usize];
                if (a[1] <= p[1]) != (b[1] <= p[1]) {
                    let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                    if x > p[0] {
                        let xc = (((x - self.origin[0]) / self.cell).floor().max(0.0) as usize)
                            .min(self.nx - 1);
                        if xc == cx {
                            inside = !inside;
                        }
                    }
                }
            }
        }
        inside
    }

    pub fn shapes(&self) -> &Shapes {
        &self.shapes
    }

    /// Distance from `p` to the nearest boundary edge, or `max` if none is
    /// that close.
    pub fn nearest_edge(&self, p: Point, max: f64) -> f64 {
        if self.edges.is_empty() {
            return max;
        }
        let r = (max / self.cell).ceil() as i64;
        let cx = ((p[0] - self.origin[0]) / self.cell).floor() as i64;
        let cy = ((p[1] - self.origin[1]) / self.cell).floor() as i64;
        let mut best = max;
        for y in (cy - r).max(0)..=(cy + r).min(self.ny as i64 - 1) {
            for x in (cx - r).max(0)..=(cx + r).min(self.nx as i64 - 1) {
                for &ei in &self.cells[y as usize * self.nx + x as usize] {
                    let (a, b) = self.edges[ei as usize];
                    best = best.min(seg_dist(p, a, b));
                }
            }
        }
        best
    }

    /// Distance from `p` along the unit vector `dir` to the first boundary
    /// edge, if there is one within `max`.
    pub fn ray_hit(&self, p: Point, dir: Point, max: f64) -> Option<f64> {
        if self.edges.is_empty() {
            return None;
        }
        let b = [p[0] + dir[0] * max, p[1] + dir[1] * max];
        let (x0, x1, y0, y1) = self.cell_range(p, b);
        let mut best: Option<f64> = None;
        for y in y0..=y1 {
            for x in x0..=x1 {
                for &ei in &self.cells[y * self.nx + x] {
                    let (c, d) = self.edges[ei as usize];
                    if let Some(t) = seg_intersect_t(p, b, c, d) {
                        let t = t * max;
                        if t > 1e-9 && best.map_or(true, |bb| t < bb) {
                            best = Some(t);
                        }
                    }
                }
            }
        }
        best
    }

    /// Clip a polyline against the shapes, returning the inside pieces.
    pub fn clip_polyline(&self, line: &[Point]) -> Vec<Vec<Point>> {
        let mut out: Vec<Vec<Point>> = Vec::new();
        let mut cur: Vec<Point> = Vec::new();
        let mut seen: Vec<u32> = Vec::new();
        for w in line.windows(2) {
            let (a, b) = (w[0], w[1]);
            // Collect intersection parameters along a->b.
            let mut ts: Vec<f64> = Vec::new();
            let (x0, x1, y0, y1) = self.cell_range(a, b);
            seen.clear();
            for y in y0..=y1 {
                for x in x0..=x1 {
                    for &ei in &self.cells[y * self.nx + x] {
                        if seen.contains(&ei) {
                            continue;
                        }
                        seen.push(ei);
                        let (c, d) = self.edges[ei as usize];
                        if let Some(t) = seg_intersect_t(a, b, c, d) {
                            ts.push(t);
                        }
                    }
                }
            }
            ts.push(0.0);
            ts.push(1.0);
            ts.sort_by(|p, q| p.partial_cmp(q).unwrap());
            ts.dedup_by(|p, q| (*p - *q).abs() < 1e-9);
            for tw in ts.windows(2) {
                let (t0, t1) = (tw[0], tw[1]);
                let lerp = |t: f64| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                let mid = lerp((t0 + t1) * 0.5);
                if self.contains(mid) {
                    let p0 = lerp(t0);
                    let p1 = lerp(t1);
                    if cur.is_empty() {
                        cur.push(p0);
                    } else if dist(*cur.last().unwrap(), p0) > 1e-7 {
                        out.push(std::mem::take(&mut cur));
                        cur.push(p0);
                    }
                    cur.push(p1);
                } else if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
        }
        if cur.len() >= 2 {
            out.push(cur);
        }
        out.retain(|l| l.len() >= 2);
        out
    }
}

fn seg_intersect_t(a: Point, b: Point, c: Point, d: Point) -> Option<f64> {
    let r = [b[0] - a[0], b[1] - a[1]];
    let s = [d[0] - c[0], d[1] - c[1]];
    let denom = r[0] * s[1] - r[1] * s[0];
    if denom.abs() < 1e-14 {
        return None;
    }
    let qp = [c[0] - a[0], c[1] - a[1]];
    let t = (qp[0] * s[1] - qp[1] * s[0]) / denom;
    let u = (qp[0] * r[1] - qp[1] * r[0]) / denom;
    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
        Some(t)
    } else {
        None
    }
}

/// Clip horizontal scan lines (in a rotated frame) against shapes. Fast path for
/// rectilinear infill. Returns segments in the original frame.
pub fn scanline_fill(shapes: &Shapes, angle: f64, spacing: f64, phase: f64) -> Vec<[Point; 2]> {
    if shapes.is_empty() || spacing <= 0.0 {
        return Vec::new();
    }
    let (s, c) = angle.sin_cos();
    // rotate by -angle so scan lines become horizontal
    let rot = |p: Point| [p[0] * c + p[1] * s, -p[0] * s + p[1] * c];
    let unrot = |p: Point| [p[0] * c - p[1] * s, p[0] * s + p[1] * c];
    let mut edges: Vec<(Point, Point)> = Vec::new();
    let mut ymin = f64::MAX;
    let mut ymax = f64::MIN;
    for ct in shapes.iter().flatten() {
        let n = ct.len();
        for i in 0..n {
            let a = rot(ct[i]);
            let b = rot(ct[(i + 1) % n]);
            ymin = ymin.min(a[1]);
            ymax = ymax.max(a[1]);
            edges.push((a, b));
        }
    }
    let start = ((ymin - phase) / spacing).ceil() as i64;
    let end = ((ymax - phase) / spacing).floor() as i64;
    // Sort edges by min y for a simple active edge sweep.
    edges.sort_by(|p, q| p.0[1].min(p.1[1]).partial_cmp(&q.0[1].min(q.1[1])).unwrap());
    let mut out = Vec::new();
    let mut xs: Vec<f64> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0usize;
    for k in start..=end {
        let y = phase + k as f64 * spacing;
        while next < edges.len() && edges[next].0[1].min(edges[next].1[1]) <= y {
            active.push(next);
            next += 1;
        }
        active.retain(|&i| edges[i].0[1].max(edges[i].1[1]) >= y);
        xs.clear();
        for &i in &active {
            let (a, b) = edges[i];
            // half-open rule avoids double counting vertices
            if (a[1] <= y && b[1] > y) || (b[1] <= y && a[1] > y) {
                let t = (y - a[1]) / (b[1] - a[1]);
                xs.push(a[0] + t * (b[0] - a[0]));
            }
        }
        xs.sort_by(|p, q| p.partial_cmp(q).unwrap());
        for pair in xs.chunks(2) {
            if pair.len() == 2 && pair[1] - pair[0] > 1e-6 {
                out.push([unrot([pair[0], y]), unrot([pair[1], y])]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, s: f64) -> Shapes {
        vec![vec![vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]]]]
    }

    #[test]
    fn offset_shrinks() {
        let sq = square(0.0, 0.0, 10.0);
        let r = offset(&sq, -1.0);
        assert!((shapes_area(&r) - 64.0).abs() < 1e-3, "{}", shapes_area(&r));
    }

    #[test]
    fn difference_hole() {
        let r = difference(&square(0.0, 0.0, 10.0), &square(2.0, 2.0, 2.0));
        assert!((shapes_area(&r) - 96.0).abs() < 1e-6);
        assert_eq!(r[0].len(), 2);
    }

    #[test]
    fn scanlines() {
        let segs = scanline_fill(&square(0.0, 0.0, 10.0), 0.0, 1.0, 0.5);
        assert_eq!(segs.len(), 10);
        let segs = scanline_fill(&square(0.0, 0.0, 10.0), std::f64::consts::FRAC_PI_4, 1.0, 0.0);
        assert!(segs.len() > 10);
    }

    #[test]
    fn clip_poly() {
        let sq = square(0.0, 0.0, 10.0);
        let g = EdgeGrid::new(&sq, 2.0);
        let r = g.clip_polyline(&[[-5.0, 5.0], [15.0, 5.0]]);
        assert_eq!(r.len(), 1);
        assert!((dist(r[0][0], r[0][1]) - 10.0).abs() < 1e-9);
    }

    #[test]
    fn convex_hull_of_a_square_with_inner_points() {
        let pts = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0], [1.0, 1.0], [1.0, 0.0], [0.5, 1.5]];
        let h = convex_hull(&pts);
        assert_eq!(h.len(), 4);
        assert!((signed_area(&h) - 4.0).abs() < 1e-12);
    }
}

/// A hash map with a fixed seed, so iteration order (and so the G-code) is
/// the same on every run.
pub type HashMap<K, V> =
    std::collections::HashMap<K, V, std::hash::BuildHasherDefault<std::collections::hash_map::DefaultHasher>>;
