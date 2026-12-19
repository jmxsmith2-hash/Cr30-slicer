//! Infill pattern generators. All work on a region already shrunk to the
//! centre-line boundary of the fill.

use crate::geom::{dist, scanline_fill, EdgeGrid, Point, Shapes};
use crate::geom::HashMap;

/// Parallel lines at `angle`, joined into zig-zags where the connection
/// stays inside the region (fewer travels and retractions).
pub fn rectilinear(region: &Shapes, angle: f64, spacing: f64, connect: bool) -> Vec<Vec<Point>> {
    rectilinear_phase(region, angle, spacing, 0.0, connect)
}

/// Cubic infill: three line sets 60° apart. Each set slides sideways with
/// height (z / √2), so stacked layers build tilted cube faces: equally strong
/// in every direction. `spacing` is the spacing within each set.
pub fn cubic(region: &Shapes, z: f64, spacing: f64) -> Vec<Vec<Point>> {
    let mut out = Vec::new();
    for k in 0..3 {
        let angle = k as f64 * std::f64::consts::PI / 3.0 + std::f64::consts::FRAC_PI_6;
        let phase = (z * std::f64::consts::FRAC_1_SQRT_2).rem_euclid(spacing);
        out.extend(rectilinear_phase(region, angle, spacing, phase, false));
    }
    out
}

/// [`rectilinear`] with the lines shifted by `phase` (mm) across their direction.
pub fn rectilinear_phase(region: &Shapes, angle: f64, spacing: f64, phase: f64, connect: bool) -> Vec<Vec<Point>> {
    let segs = scanline_fill(region, angle, spacing, phase);
    if segs.is_empty() {
        return Vec::new();
    }
    if !connect {
        return segs.into_iter().map(|s| s.to_vec()).collect();
    }
    // Group by scanline (segments come out in scan order already).
    let (s, c) = angle.sin_cos();
    let key = |p: Point| ((-p[0] * s + p[1] * c - phase) / spacing).round() as i64;
    let mut lines: Vec<(i64, [Point; 2])> = segs.iter().map(|sg| (key(sg[0]), *sg)).collect();
    lines.sort_by(|a, b| a.0.cmp(&b.0));
    let grid = EdgeGrid::new(region, (spacing * 4.0).max(1.0));
    let mut by_key: HashMap<i64, Vec<usize>> = HashMap::default();
    for (j, (k, _)) in lines.iter().enumerate() {
        by_key.entry(*k).or_default().push(j);
    }
    let mut used = vec![false; lines.len()];
    let mut out = Vec::new();
    for i in 0..lines.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut poly = vec![lines[i].1[0], lines[i].1[1]];
        let mut cur_key = lines[i].0;
        loop {
            let end = *poly.last().unwrap();
            // candidate on the next scanline whose nearest endpoint is close
            let mut best: Option<(usize, bool, f64)> = None;
            let cands = by_key.get(&(cur_key + 1)).map(|v| v.as_slice()).unwrap_or(&[]);
            for &j in cands {
                if used[j] {
                    continue;
                }
                let sg = &lines[j].1;
                for (rev, p) in [(false, sg[0]), (true, sg[1])] {
                    let d = dist(end, p);
                    if d < spacing * 2.5 && best.map_or(true, |b| d < b.2) {
                        best = Some((j, rev, d));
                    }
                }
            }
            let Some((j, rev, _)) = best else { break };
            let sg = lines[j].1;
            let (a, b) = if rev { (sg[1], sg[0]) } else { (sg[0], sg[1]) };
            // Test a point just inside the connector (it usually runs along the boundary).
            let mid = [(end[0] + a[0]) * 0.5, (end[1] + a[1]) * 0.5];
            let c = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
            let d = dist(mid, c).max(1e-9);
            let probe = [
                mid[0] + (c[0] - mid[0]) * (0.02 * spacing / d),
                mid[1] + (c[1] - mid[1]) * (0.02 * spacing / d),
            ];
            if !grid.contains(probe) {
                break;
            }
            used[j] = true;
            poly.push(a);
            poly.push(b);
            cur_key += 1;
        }
        out.push(poly);
    }
    out
}

/// Gyroid infill: zero set of sin(x)cos(y)+sin(y)cos(z)+sin(z)cos(x),
/// extracted with marching squares and chained into polylines.
pub fn gyroid(region: &Shapes, z: f64, spacing: f64) -> Vec<Vec<Point>> {
    let bb = crate::geom::bbox(region);
    if bb.is_empty() {
        return Vec::new();
    }
    // Period chosen so line length per area roughly matches rectilinear at
    // the same spacing.
    let period = spacing * 2.6;
    let k = std::f64::consts::TAU / period;
    let res = period / 12.0;
    let (sz, cz) = (z * k).sin_cos();
    let nx = ((bb.max[0] - bb.min[0]) / res).ceil() as usize + 2;
    let ny = ((bb.max[1] - bb.min[1]) / res).ceil() as usize + 2;
    if nx * ny > 4_000_000 {
        return rectilinear(region, std::f64::consts::FRAC_PI_4, spacing, true);
    }
    let x0 = bb.min[0] - res * 0.5;
    let y0 = bb.min[1] - res * 0.5;
    let mut f = vec![0.0f64; nx * ny];
    let xs: Vec<(f64, f64)> = (0..nx).map(|i| ((x0 + i as f64 * res) * k).sin_cos()).collect();
    for j in 0..ny {
        let (sy, cy) = ((y0 + j as f64 * res) * k).sin_cos();
        for i in 0..nx {
            let (sx, cx) = xs[i];
            let v = sx * cy + sy * cz + sz * cx;
            f[j * nx + i] = if v == 0.0 { 1e-12 } else { v };
        }
    }
    // Edge ids: horizontal edge (i,j)-(i+1,j) = 2*(j*nx+i), vertical = +1.
    let pt = |e: usize| -> Point {
        let base = e / 2;
        let (i, j) = (base % nx, base / nx);
        let (a, b, dx, dy) = if e % 2 == 0 {
            (f[base], f[base + 1], 1.0, 0.0)
        } else {
            (f[base], f[base + nx], 0.0, 1.0)
        };
        let t = a / (a - b);
        [x0 + (i as f64 + t * dx) * res, y0 + (j as f64 + t * dy) * res]
    };
    let mut adj: HashMap<usize, Vec<usize>> = HashMap::default();
    for j in 0..ny - 1 {
        for i in 0..nx - 1 {
            let v = [f[j * nx + i], f[j * nx + i + 1], f[(j + 1) * nx + i + 1], f[(j + 1) * nx + i]];
            let e = [
                2 * (j * nx + i),           // bottom
                2 * (j * nx + i + 1) + 1,   // right
                2 * ((j + 1) * nx + i),     // top
                2 * (j * nx + i) + 1,       // left
            ];
            let mut crossings = [0usize; 4];
            let mut n = 0;
            for s in 0..4 {
                if (v[s] > 0.0) != (v[(s + 1) % 4] > 0.0) {
                    crossings[n] = e[s];
                    n += 1;
                }
            }
            let mut link = |a: usize, b: usize| {
                adj.entry(a).or_default().push(b);
                adj.entry(b).or_default().push(a);
            };
            if n == 2 {
                link(crossings[0], crossings[1]);
            } else if n == 4 {
                // saddle: decide by centre value
                let centre = v.iter().sum::<f64>();
                if (centre > 0.0) == (v[0] > 0.0) {
                    link(crossings[0], crossings[3]);
                    link(crossings[1], crossings[2]);
                } else {
                    link(crossings[0], crossings[1]);
                    link(crossings[2], crossings[3]);
                }
            }
        }
    }
    // Chain edges into polylines.
    let mut polylines = Vec::new();
    let mut visited: HashMap<usize, bool> = HashMap::default();
    let ends: Vec<usize> = adj.iter().filter(|(_, v)| v.len() == 1).map(|(k, _)| *k).collect();
    let all: Vec<usize> = adj.keys().copied().collect();
    for start in ends.into_iter().chain(all) {
        if visited.contains_key(&start) {
            continue;
        }
        let mut line = vec![pt(start)];
        visited.insert(start, true);
        let mut cur = start;
        loop {
            let nxt = adj[&cur].iter().find(|n| !visited.contains_key(n)).copied();
            match nxt {
                Some(n) => {
                    visited.insert(n, true);
                    line.push(pt(n));
                    cur = n;
                }
                None => {
                    // close loops
                    if adj[&cur].contains(&start) && line.len() > 2 {
                        line.push(line[0]);
                    }
                    break;
                }
            }
        }
        if line.len() >= 2 {
            polylines.push(crate::geom::rdp(&line, res * 0.05));
        }
    }
    let grid = EdgeGrid::new(region, (spacing * 2.0).max(1.0));
    let mut out = Vec::new();
    for pl in polylines {
        out.extend(grid.clip_polyline(&pl));
    }
    out.retain(|l| crate::geom::contour_length(l, false) > spacing * 0.3);
    out
}

/// Infill line spacing for a target density.
pub fn spacing_for(density: f64, width: f64) -> f64 {
    width / density.clamp(0.01, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(s: f64) -> Shapes {
        vec![vec![vec![[0.0, 0.0], [s, 0.0], [s, s], [0.0, s]]]]
    }

    #[test]
    fn zigzag_connects() {
        let r = rectilinear(&square(20.0), 0.0, 1.0, true);
        assert_eq!(r.len(), 1, "a square fills with one continuous zig-zag");
    }

    #[test]
    fn gyroid_density() {
        let sq = square(40.0);
        let sp = 3.0;
        let g = gyroid(&sq, 1.3, sp);
        let len: f64 = g.iter().map(|l| crate::geom::contour_length(l, false)).sum();
        let target = 40.0 * 40.0 / sp;
        assert!(len > target * 0.75 && len < target * 1.35, "len {len} target {target}");
    }
}
