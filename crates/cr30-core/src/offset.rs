//! Growing and shrinking shapes, and drawing thick lines. Written for this
//! slicer.
//!
//! Every edge is moved sideways by the distance and the moved edges are
//! joined up again at the corners. Where that leaves a small inside-out
//! loop, it winds backwards, so keeping only the area that winds forwards
//! removes it.

use crate::clip;
use crate::geom::{Contour, Point, Shapes};

/// How to close the gap that opens at a corner.
#[derive(Clone, Copy)]
pub enum Join {
    /// Run the two edges out to a sharp point. At corners with an inside angle
    /// under `min_angle` (radians), run each only as far as it would go for a
    /// corner of exactly that angle, then join them straight across, so a
    /// thin tip cannot spike far out.
    Miter { min_angle: f64 },
    /// An arc with at most `step` radians between points.
    Round { step: f64 },
}

fn add(p: Point, v: Point, k: f64) -> Point {
    [p[0] + v[0] * k, p[1] + v[1] * k]
}

/// The outline of one contour moved `d` to its right (away from the material
/// for counter-clockwise outlines and clockwise holes).
fn raw(c: &[Point], d: f64, join: Join) -> Contour {
    // Edges of zero length have no direction.
    let mut pts: Vec<Point> = Vec::with_capacity(c.len());
    for &p in c {
        if pts.last().map_or(true, |q| (p[0] - q[0]).hypot(p[1] - q[1]) > 1e-9) {
            pts.push(p);
        }
    }
    while pts.len() > 1 && (pts[0][0] - pts[pts.len() - 1][0]).hypot(pts[0][1] - pts[pts.len() - 1][1]) <= 1e-9 {
        pts.pop();
    }
    let n = pts.len();
    if n < 2 {
        return Vec::new();
    }
    // Direction, outward normal and length of the edge starting at each point.
    let edges: Vec<(Point, Point, f64)> = (0..n)
        .map(|i| {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let l = (b[0] - a[0]).hypot(b[1] - a[1]);
            let u = [(b[0] - a[0]) / l, (b[1] - a[1]) / l];
            (u, [u[1], -u[0]], l)
        })
        .collect();
    let mut out = Vec::with_capacity(n + n / 4);
    for i in 0..n {
        let v = pts[i];
        let (u1, n1, l1) = edges[(i + n - 1) % n];
        let (u2, n2, l2) = edges[i];
        let turn = u1[0] * u2[1] - u1[1] * u2[0];
        let along = u1[0] * u2[0] + u1[1] * u2[1];
        let reversal = turn.abs() < 1e-12 && along < 0.0;
        // Where the two moved edges' lines meet.
        let meet = || add(v, [n1[0] + n2[0], n1[1] + n2[1]], d / (1.0 + along));
        if turn.abs() < 1e-12 && !reversal {
            out.push(add(v, n1, d));
        } else if turn * d > 0.0 || reversal {
            // The moved edges pull apart: join them.
            let angle = turn.abs().atan2(along);
            match join {
                Join::Miter { min_angle } => {
                    if std::f64::consts::PI - angle >= min_angle {
                        out.push(meet());
                    } else {
                        let s = d.abs() / (min_angle / 2.0).tan();
                        out.push(add(add(v, n1, d), u1, s));
                        out.push(add(add(v, n2, d), u2, -s));
                    }
                }
                Join::Round { step } => {
                    let sweep = angle * d.signum();
                    let k = (angle / step).ceil().max(1.0) as usize;
                    for j in 0..=k {
                        let (sin, cos) = (sweep * j as f64 / k as f64).sin_cos();
                        out.push(add(v, [n1[0] * cos - n1[1] * sin, n1[0] * sin + n1[1] * cos], d));
                    }
                }
            }
        } else {
            // The moved edges overlap. If they cross within their nearer
            // halves, end both there. Otherwise go back through the corner,
            // which leaves a backwards loop for the clean-up to remove.
            let eaten = d.abs() * turn.abs() / (1.0 + along);
            if 1.0 + along > 1e-6 && eaten <= 0.5 * l1.min(l2) {
                out.push(meet());
            } else {
                out.push(add(v, n1, d));
                out.push(v);
                out.push(add(v, n2, d));
            }
        }
    }
    out
}

/// Grow (`d` > 0) or shrink (`d` < 0) clean shapes.
pub fn offset(shapes: &Shapes, d: f64, join: Join, min_area: f64) -> Shapes {
    let moved: Vec<Contour> = shapes.iter().flatten().filter(|c| c.len() >= 3).map(|c| raw(c, d, join)).collect();
    clip::combine(&moved, [], |w, _| w > 0, min_area)
}

fn dot(p: Point, r: f64, step: f64) -> Contour {
    let k = (std::f64::consts::TAU / step).ceil().max(3.0) as usize;
    (0..k).map(|j| add(p, [(std::f64::consts::TAU * j as f64 / k as f64).cos(), (std::f64::consts::TAU * j as f64 / k as f64).sin()], r)).collect()
}

/// The area within `r` of the open polylines: thick lines with round ends.
pub fn stroke(lines: &[Vec<Point>], r: f64, step: f64, min_area: f64) -> Shapes {
    // There and back again is a contour of no width; growing it by `r`
    // gives the line.
    let moved: Vec<Contour> = lines
        .iter()
        .filter(|l| l.len() >= 2)
        .map(|l| {
            let loop_: Vec<Point> = l.iter().chain(l.iter().rev().skip(1).take(l.len() - 2)).copied().collect();
            let c = raw(&loop_, r, Join::Round { step });
            if c.is_empty() {
                dot(l[0], r, step) // every point the same
            } else {
                c
            }
        })
        .collect();
    clip::combine(&moved, [], |w, _| w > 0, min_area)
}
