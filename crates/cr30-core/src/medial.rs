//! Medial axis (centre line + local thickness) of thin regions, for
//! variable-width extrusions.
//!
//! The boundary is sampled densely and Delaunay-triangulated. The circumcentre
//! of every triangle whose centre lies inside the region is a point of the
//! (approximate) Voronoi diagram; joining the circumcentres of neighbouring
//! triangles gives the medial axis, and each circumradius is the distance to
//! the nearest boundary, i.e. half the local thickness. Branches created by
//! two neighbouring samples on the same contour (corner spurs) are pruned.

use crate::geom::{dist, EdgeGrid, Point, Shapes};
use crate::delaunay::Triangulation;
use crate::geom::HashMap;

#[derive(Clone, Copy)]
struct Sample {
    p: Point,
    contour: u32,
    arc: f64,
}

/// Centre of the circle through three points, and its radius.
fn circumcircle(a: Point, b: Point, c: Point) -> Option<(Point, f64)> {
    // Worked out from `a`, which keeps the precision.
    let (bx, by, cx, cy) = (b[0] - a[0], b[1] - a[1], c[0] - a[0], c[1] - a[1]);
    let d = 2.0 * (bx * cy - by * cx);
    let (bl, cl) = (bx * bx + by * by, cx * cx + cy * cy);
    let (x, y) = ((cy * bl - by * cl) / d, (bx * cl - cx * bl) / d);
    (x.is_finite() && y.is_finite()).then(|| ([a[0] + x, a[1] + y], x.hypot(y)))
}

/// A centre line with the local thickness (full width) at every point.
#[derive(Clone, Debug)]
pub struct MedialLine {
    pub points: Vec<Point>,
    pub widths: Vec<f64>,
}

/// Medial axis of `region`. `sample` is the boundary sampling distance.
pub fn medial_axis(region: &Shapes, sample: f64) -> Vec<MedialLine> {
    let mut samples = Vec::new();
    let mut contour_len = Vec::new();
    let mut cid = 0u32;
    for c in region.iter().flatten() {
        let n = c.len();
        if n < 3 {
            continue;
        }
        let mut arc = 0.0;
        for i in 0..n {
            let a = c[i];
            let b = c[(i + 1) % n];
            let l = dist(a, b);
            let k = (l / sample).ceil().max(1.0) as usize;
            for j in 0..k {
                let t = j as f64 / k as f64;
                samples.push(Sample {
                    p: [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
                    contour: cid,
                    arc: arc + l * t,
                });
            }
            arc += l;
        }
        contour_len.push(arc);
        cid += 1;
    }
    if samples.len() < 3 {
        return Vec::new();
    }
    let points: Vec<Point> = samples.iter().map(|s| s.p).collect();
    let Some(tri) = Triangulation::new(&points) else {
        return Vec::new();
    };
    let (faces, near) = tri.faces();
    let grid = EdgeGrid::new(region, (sample * 8.0).max(0.5));

    // Circumcentres of interior faces.
    let mut centre: HashMap<usize, (Point, f64)> = HashMap::default();
    for (i, f) in faces.iter().enumerate() {
        let [a, b, c] = f.map(|v| points[v as usize]);
        let Some((c, r)) = circumcircle(a, b, c) else { continue };
        if grid.contains(c) {
            centre.insert(i, (c, r));
        }
    }

    // Keep Voronoi edges between interior faces whose generating samples are
    // far apart along the boundary (true medial axis, not a corner spur).
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::default();
    for (i0, f) in faces.iter().enumerate() {
        for k in 0..3 {
            // Each shared edge once, between two faces with centres inside.
            let Some(i1) = near[i0][k].map(|n| n as usize).filter(|&i1| i1 > i0) else { continue };
            if !centre.contains_key(&i0) || !centre.contains_key(&i1) {
                continue;
            }
            let (a, b) = (samples[f[(k + 1) % 3] as usize], samples[f[(k + 2) % 3] as usize]);
            let chord = dist(a.p, b.p);
            let keep = if a.contour != b.contour {
                true
            } else {
                let l = contour_len[a.contour as usize];
                let d = (a.arc - b.arc).abs();
                let along = d.min(l - d);
                along > 2.2 * chord.max(sample)
            };
            if keep {
                adj.entry(i0).or_default().push(i1);
                adj.entry(i1).or_default().push(i0);
            }
        }
    }

    // Chain the graph into polylines: start from ends/junctions, then loops.
    let mut used: HashMap<(usize, usize), bool> = HashMap::default();
    let key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    let mut lines = Vec::new();
    let mut starts: Vec<usize> = adj.iter().filter(|(_, v)| v.len() != 2).map(|(k, _)| *k).collect();
    starts.sort();
    let mut all: Vec<usize> = adj.keys().copied().collect();
    all.sort();
    starts.extend(all);
    for s in starts {
        for &first in adj.get(&s).map(|v| v.as_slice()).unwrap_or(&[]) {
            if used.contains_key(&key(s, first)) {
                continue;
            }
            let mut pts = vec![s];
            let mut prev = s;
            let mut cur = first;
            used.insert(key(s, first), true);
            loop {
                pts.push(cur);
                let nbrs = &adj[&cur];
                if nbrs.len() != 2 {
                    break;
                }
                let nxt = if nbrs[0] == prev { nbrs[1] } else { nbrs[0] };
                if used.contains_key(&key(cur, nxt)) {
                    if nxt == pts[0] {
                        pts.push(nxt);
                    }
                    break;
                }
                used.insert(key(cur, nxt), true);
                prev = cur;
                cur = nxt;
            }
            let points: Vec<Point> = pts.iter().map(|i| centre[i].0).collect();
            let widths: Vec<f64> = pts.iter().map(|i| centre[i].1 * 2.0).collect();
            lines.push(MedialLine { points, widths });
        }
    }
    lines.into_iter().map(|l| simplify(l, sample * 0.25)).filter(|l| l.points.len() >= 2).collect()
}

fn simplify(l: MedialLine, tol: f64) -> MedialLine {
    let idx = crate::geom::rdp_indices(&l.points, tol);
    MedialLine {
        points: idx.iter().map(|&i| l.points[i]).collect(),
        widths: idx.iter().map(|&i| l.widths[i]).collect(),
    }
}

/// Turn medial lines into extrusion-ready centre lines: drop parts thinner
/// than `min_w`, clamp to `max_w`, extend the ends towards the boundary, and
/// split lines where they become too thin to print.
pub fn printable(lines: Vec<MedialLine>, min_w: f64, max_w: f64, min_len: f64) -> Vec<MedialLine> {
    let mut out = Vec::new();
    for l in lines {
        let mut cur = MedialLine { points: Vec::new(), widths: Vec::new() };
        for (p, w) in l.points.iter().zip(&l.widths) {
            if *w < min_w {
                if cur.points.len() >= 2 {
                    out.push(std::mem::replace(&mut cur, MedialLine { points: Vec::new(), widths: Vec::new() }));
                } else {
                    cur.points.clear();
                    cur.widths.clear();
                }
                continue;
            }
            cur.points.push(*p);
            cur.widths.push(w.min(max_w));
        }
        if cur.points.len() >= 2 {
            out.push(cur);
        }
    }
    for l in &mut out {
        // Extend each open end by half its width so short gaps fill to the end.
        let n = l.points.len();
        if n >= 2 && dist(l.points[0], l.points[n - 1]) > 1e-6 {
            for (end, inner) in [(0usize, 1usize), (n - 1, n - 2)] {
                let a = l.points[inner];
                let b = l.points[end];
                let d = dist(a, b).max(1e-9);
                let ext = l.widths[end] * 0.5;
                l.points[end] = [b[0] + (b[0] - a[0]) / d * ext, b[1] + (b[1] - a[1]) / d * ext];
            }
        }
    }
    out.retain(|l| crate::geom::contour_length(&l.points, false) >= min_len);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_centre_line() {
        // 20 x 0.6 strip: axis along y = 0.3 with width 0.6
        let strip: Shapes = vec![vec![vec![[0.0, 0.0], [20.0, 0.0], [20.0, 0.6], [0.0, 0.6]]]];
        let lines = medial_axis(&strip, 0.1);
        let total: f64 = lines.iter().map(|l| crate::geom::contour_length(&l.points, false)).sum();
        assert!(total > 18.0 && total < 21.0, "axis length {total}");
        for l in &lines {
            for (p, w) in l.points.iter().zip(&l.widths) {
                if p[0] > 1.0 && p[0] < 19.0 {
                    assert!((p[1] - 0.3).abs() < 0.03, "{p:?}");
                    assert!((w - 0.6).abs() < 0.05, "{w}");
                }
            }
        }
    }

    #[test]
    fn wedge_varies_width() {
        // a thin wedge from 0.2 to 0.8 wide
        let wedge: Shapes = vec![vec![vec![[0.0, 0.0], [20.0, -0.3], [20.0, 0.5], [0.0, 0.2]]]];
        let lines = printable(medial_axis(&wedge, 0.08), 0.1, 1.0, 0.5);
        let ws: Vec<f64> = lines.iter().flat_map(|l| l.widths.clone()).collect();
        let mn = ws.iter().cloned().fold(f64::MAX, f64::min);
        let mx = ws.iter().cloned().fold(0.0, f64::max);
        assert!(mn < 0.35 && mx > 0.65, "{mn} {mx}");
    }
}
