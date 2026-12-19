//! Extrusion path types shared by toolpath generation, G-code and preview.

use crate::geom::{dist, Point};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    OuterWall,
    InnerWall,
    GapFill,
    SparseInfill,
    SolidInfill,
    TopSolid,
    Bridge,
    Ironing,
    Support,
    SupportInterface,
    Brim,
}

impl Role {
    pub fn label(&self) -> &'static str {
        match self {
            Role::OuterWall => "Outer wall",
            Role::InnerWall => "Inner wall",
            Role::GapFill => "Gap fill",
            Role::SparseInfill => "Sparse infill",
            Role::SolidInfill => "Solid infill",
            Role::TopSolid => "Top surface",
            Role::Bridge => "Bridge",
            Role::Ironing => "Ironing",
            Role::Support => "Support",
            Role::SupportInterface => "Support interface",
            Role::Brim => "Brim",
        }
    }
    pub fn all() -> [Role; 11] {
        [
            Role::OuterWall,
            Role::InnerWall,
            Role::GapFill,
            Role::SparseInfill,
            Role::SolidInfill,
            Role::TopSolid,
            Role::Bridge,
            Role::Ironing,
            Role::Support,
            Role::SupportInterface,
            Role::Brim,
        ]
    }
    /// Preview colour (sRGB).
    pub fn color(&self) -> [u8; 3] {
        match self {
            Role::OuterWall => [255, 140, 40],
            Role::InnerWall => [255, 215, 70],
            Role::GapFill => [255, 255, 255],
            Role::SparseInfill => [180, 60, 60],
            Role::SolidInfill => [170, 70, 200],
            Role::TopSolid => [230, 70, 90],
            Role::Bridge => [80, 160, 255],
            Role::Ironing => [120, 220, 200],
            Role::Support => [60, 200, 90],
            Role::SupportInterface => [40, 130, 255],
            Role::Brim => [150, 150, 150],
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExtrusionPath {
    pub role: Role,
    pub points: Vec<Point>,
    pub closed: bool,
    pub width: f64,
    /// Flow multiplier on top of the material flow ratio.
    pub flow: f64,
    /// Per-segment overhang flags (len = segments) for walls.
    pub overhang: Option<Vec<bool>>,
    /// Part of the first layers of an island (slow, wide).
    pub initial: bool,
    /// Per-point line width for variable-width paths (len = points).
    pub widths: Option<Vec<f64>>,
    /// Wavy infill: (amplitude as a fraction of the layer's belt step,
    /// wavelength in mm). The G-code writer moves the belt along the wave.
    pub wave: Option<[f64; 2]>,
}

impl ExtrusionPath {
    pub fn new(role: Role, points: Vec<Point>, closed: bool, width: f64) -> Self {
        ExtrusionPath { role, points, closed, width, flow: 1.0, overhang: None, initial: false, widths: None, wave: None }
    }

    /// Open path whose width changes along its length.
    pub fn variable(role: Role, points: Vec<Point>, widths: Vec<f64>) -> Self {
        let avg = if widths.is_empty() { 0.0 } else { widths.iter().sum::<f64>() / widths.len() as f64 };
        ExtrusionPath { widths: Some(widths), ..Self::new(role, points, false, avg) }
    }

    /// Width of segment `j` (points j → j+1).
    pub fn segment_width(&self, j: usize) -> f64 {
        match &self.widths {
            Some(w) if j + 1 < w.len() => 0.5 * (w[j] + w[j + 1]),
            Some(w) if self.closed && j + 1 == w.len() && w.len() > 1 => 0.5 * (w[j] + w[0]),
            Some(w) if !w.is_empty() => w[w.len() - 1],
            _ => self.width,
        }
    }

    pub fn first(&self) -> Point {
        self.points[0]
    }

    pub fn last(&self) -> Point {
        if self.closed {
            self.points[0]
        } else {
            *self.points.last().unwrap()
        }
    }

    pub fn length(&self) -> f64 {
        crate::geom::contour_length(&self.points, self.closed)
    }

    pub fn reverse(&mut self) {
        self.points.reverse();
        if let Some(o) = self.overhang.as_mut() {
            o.reverse();
        }
        if let Some(w) = self.widths.as_mut() {
            w.reverse();
        }
    }
}

/// Join runs of points that lie on one straight line with the same width
/// (or a width that changes evenly), and the same overhang flag.
///
/// Variable-width walls are cut every ~0.1 mm so their width *can* change;
/// where it does not, that leaves thousands of 0.1 mm moves at full speed,
/// more than a Sonic Pad can feed the printer: the motors stutter and grind.
pub fn merge_straight(paths: Vec<ExtrusionPath>) -> Vec<ExtrusionPath> {
    const TOL: f64 = 0.005; // mm off the straight line
    const WTOL: f64 = 0.003; // mm of width off an even taper
    paths
        .into_iter()
        .map(|mut p| {
            let n = p.points.len();
            if n < 3 {
                return p;
            }
            let flag = |j: usize| p.overhang.as_ref().and_then(|o| o.get(j).copied()).unwrap_or(false);
            let width = |j: usize| p.widths.as_ref().map(|w| w[j]).unwrap_or(p.width);
            let fits = |a: usize, b: usize, pts: &[Point]| -> bool {
                // every point strictly between a and b (indices mod n) on the line a→b
                let (pa, pb) = (pts[a], pts[b % n]);
                let d = [pb[0] - pa[0], pb[1] - pa[1]];
                let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
                if len < 1e-9 {
                    return false;
                }
                let mut along_prev = 0.0;
                for k in a + 1..b {
                    let q = pts[k];
                    let v = [q[0] - pa[0], q[1] - pa[1]];
                    let along = (v[0] * d[0] + v[1] * d[1]) / len;
                    let off = (v[0] * d[1] - v[1] * d[0]).abs() / len;
                    if off > TOL || along < along_prev - 1e-9 || along > len + 1e-9 {
                        return false;
                    }
                    along_prev = along;
                    let t = along / len;
                    let wi = width(a) + (width(b % n) - width(a)) * t;
                    if (width(k) - wi).abs() > WTOL || flag(k - 1) != flag(a) || flag(k) != flag(a) {
                        return false;
                    }
                }
                true
            };
            let pts = p.points.clone();
            let last = if p.closed { n } else { n - 1 }; // index of the end point (n means point 0 again)
            let mut keep = vec![0usize];
            let mut a = 0usize;
            let mut i = 1usize;
            while i < last {
                // try to skip point i: does a → i+1 still fit?
                if fits(a, i + 1, &pts) {
                    i += 1;
                    continue;
                }
                keep.push(i);
                a = i;
                i += 1;
            }
            if keep.len() == n {
                return p;
            }
            let new_flags = p.overhang.as_ref().map(|_| keep.iter().map(|&j| flag(j)).collect::<Vec<bool>>());
            let new_widths = p.widths.as_ref().map(|w| {
                let mut v: Vec<f64> = keep.iter().map(|&j| w[j]).collect();
                if !p.closed {
                    v.push(w[n - 1]);
                }
                v
            });
            let mut new_pts: Vec<Point> = keep.iter().map(|&j| pts[j]).collect();
            if !p.closed {
                new_pts.push(pts[n - 1]);
            }
            // open paths: one flag per segment
            p.overhang = new_flags.map(|mut f| {
                f.truncate(if p.closed { new_pts.len() } else { new_pts.len() - 1 });
                f
            });
            p.points = new_pts;
            p.widths = new_widths;
            p
        })
        .collect()
}

/// Lowest nozzle height above the belt (machine Y) that any extrusion may
/// reach, mm. Below this the nozzle drags on the belt; the G-code self-check
/// flags anything under 0.05.
pub const MIN_NOZZLE_Y: f64 = 0.06;

/// Cut every path where it dips below `y_min` (too close to the belt).
/// Where a model meets the belt at a sharp angle, a thin wall's tapered end
/// can reach into the corner almost down to the belt surface; those few
/// hundredths of a millimetre are dropped. Paths that stay above are untouched.
pub fn clip_above(paths: Vec<ExtrusionPath>, y_min: f64) -> Vec<ExtrusionPath> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let n = p.points.len();
        if n < 2 || p.points.iter().all(|q| q[1] >= y_min) {
            out.push(p);
            continue;
        }
        let width_at = |j: usize| p.widths.as_ref().map_or(p.width, |w| w[j.min(w.len() - 1)]);
        let over_at = |j: usize| p.overhang.as_ref().and_then(|o| o.get(j).copied()).unwrap_or(false);
        // Lay the path out as an open polyline. A closed loop starts at a
        // point below the limit, so no kept run is split across its seam.
        let order: Vec<usize> = if p.closed {
            let k = p.points.iter().position(|q| q[1] < y_min).unwrap_or(0);
            (0..=n).map(|i| (k + i) % n).collect()
        } else {
            (0..n).collect()
        };
        let mut pieces: Vec<(Vec<Point>, Vec<f64>, Vec<bool>)> = Vec::new();
        let mut cur: (Vec<Point>, Vec<f64>, Vec<bool>) = (Vec::new(), Vec::new(), Vec::new());
        for s in 0..order.len() - 1 {
            let (ia, ib) = (order[s], order[s + 1]);
            let (a, b) = (p.points[ia], p.points[ib]);
            let (wa, wb) = (width_at(ia), width_at(ib));
            let (a_in, b_in) = (a[1] >= y_min, b[1] >= y_min);
            let cut = |t: f64| ([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t], wa + (wb - wa) * t);
            let t = if a_in != b_in { (y_min - a[1]) / (b[1] - a[1]) } else { 0.0 };
            let ov = over_at(ia);
            match (a_in, b_in) {
                (false, false) => {}
                (true, true) => {
                    if cur.0.is_empty() {
                        cur.0.push(a);
                        cur.1.push(wa);
                    }
                    cur.0.push(b);
                    cur.1.push(wb);
                    cur.2.push(ov);
                }
                (true, false) => {
                    if cur.0.is_empty() {
                        cur.0.push(a);
                        cur.1.push(wa);
                    }
                    let (c, wc) = cut(t);
                    cur.0.push(c);
                    cur.1.push(wc);
                    cur.2.push(ov);
                    pieces.push(std::mem::take(&mut cur));
                }
                (false, true) => {
                    let (c, wc) = cut(t);
                    cur = (vec![c, b], vec![wc, wb], vec![ov]);
                }
            }
        }
        if cur.0.len() >= 2 {
            pieces.push(cur);
        }
        for (pts, ws, os) in pieces {
            if pts.len() < 2 || crate::geom::contour_length(&pts, false) < 0.05 {
                continue;
            }
            out.push(ExtrusionPath {
                points: pts,
                closed: false,
                widths: p.widths.as_ref().map(|_| ws),
                overhang: p.overhang.as_ref().map(|_| os),
                ..p.clone()
            });
        }
    }
    out
}

/// Order open paths greedily by nearest endpoint, reversing where useful.
/// Closed paths keep their seam (start) point.
pub fn order_nearest(mut paths: Vec<ExtrusionPath>, start: &mut Point) -> Vec<ExtrusionPath> {
    let mut out = Vec::with_capacity(paths.len());
    while !paths.is_empty() {
        let mut best = 0;
        let mut best_d = f64::MAX;
        let mut best_rev = false;
        for (i, p) in paths.iter().enumerate() {
            let d0 = dist(*start, p.first());
            if d0 < best_d {
                best_d = d0;
                best = i;
                best_rev = false;
            }
            if !p.closed {
                let d1 = dist(*start, *p.points.last().unwrap());
                if d1 < best_d {
                    best_d = d1;
                    best = i;
                    best_rev = true;
                }
            }
        }
        let mut p = paths.swap_remove(best);
        if best_rev {
            p.reverse();
        }
        *start = p.last();
        out.push(p);
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct LayerPaths {
    pub index: usize,
    /// Belt position of the layer's middle plane (machine Z, relative to the
    /// start of the print). The nozzle prints at `z + step / 2`.
    pub z: f64,
    /// Layer thickness perpendicular to the layer, mm.
    pub height: f64,
    /// Belt advance for this layer (height / sin θ).
    pub step: f64,
    pub paths: Vec<ExtrusionPath>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn merge_straight_joins_only_what_is_straight_and_even() {
        // 200 pieces of 0.11 mm along X, all the same width: one move.
        let pts: Vec<Point> = (0..=200).map(|k| [k as f64 * 0.11, 1.0]).collect();
        let p = ExtrusionPath::variable(Role::InnerWall, pts.clone(), vec![0.45; 201]);
        let out = merge_straight(vec![p]);
        assert_eq!(out[0].points, vec![[0.0, 1.0], [22.0, 1.0]]);
        assert_eq!(out[0].widths.as_ref().unwrap().len(), 2);
        // An even taper is kept as one move; a bump in width is kept.
        let taper: Vec<f64> = (0..=200).map(|k| 0.3 + 0.2 * k as f64 / 200.0).collect();
        let out = merge_straight(vec![ExtrusionPath::variable(Role::InnerWall, pts.clone(), taper)]);
        assert_eq!(out[0].points.len(), 2);
        let mut bump = vec![0.45; 201];
        bump[100] = 0.5;
        let out = merge_straight(vec![ExtrusionPath::variable(Role::InnerWall, pts.clone(), bump)]);
        assert!(out[0].points.len() >= 3 && out[0].points.contains(&[11.0, 1.0]));
        // Corners stay; a closed square keeps its four corners.
        let mut sq: Vec<Point> = Vec::new();
        for k in 0..10 { sq.push([k as f64, 0.0]); }
        for k in 0..10 { sq.push([10.0, k as f64]); }
        for k in 0..10 { sq.push([10.0 - k as f64, 10.0]); }
        for k in 0..10 { sq.push([0.0, 10.0 - k as f64]); }
        let mut c = ExtrusionPath::new(Role::OuterWall, sq, true, 0.45);
        c.overhang = Some(vec![false; 40]);
        let out = merge_straight(vec![c]);
        assert_eq!(out[0].points, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]]);
        assert_eq!(out[0].overhang.as_ref().unwrap().len(), 4);
        // A change of overhang flag splits the run.
        let mut o = ExtrusionPath::new(Role::OuterWall, pts, false, 0.45);
        let mut f = vec![false; 200];
        for x in f.iter_mut().skip(50) { *x = true; }
        o.overhang = Some(f);
        let out = merge_straight(vec![o]);
        assert_eq!(out[0].points.len(), 3);
        assert_eq!(out[0].overhang.as_ref().unwrap(), &vec![false, true]);
        assert!((out[0].length() - 22.0).abs() < 1e-9);
    }

    use super::*;

    #[test]
    fn clip_above_cuts_only_what_dips_below() {
        // A closed square whose bottom edge sits on the belt (y = 0).
        let sq = ExtrusionPath::new(Role::OuterWall, vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]], true, 0.4);
        let high = ExtrusionPath::new(Role::InnerWall, vec![[0.0, 1.0], [4.0, 1.0]], false, 0.4);
        let out = clip_above(vec![sq, high.clone()], MIN_NOZZLE_Y);
        assert_eq!(out.len(), 2);
        // The square becomes one open path: right side, top, left side.
        let cut = &out[0];
        assert!(!cut.closed);
        assert!(cut.points.iter().all(|p| p[1] >= MIN_NOZZLE_Y - 1e-12), "{:?}", cut.points);
        assert!((cut.length() - (4.0 - MIN_NOZZLE_Y) * 2.0 - 4.0).abs() < 1e-9, "{}", cut.length());
        // A path that stays above is untouched.
        assert_eq!(out[1].points, high.points);
        // A tapering variable-width end that reaches down to the belt.
        let tip = ExtrusionPath::variable(Role::OuterWall, vec![[0.0, 1.0], [0.0, 0.0]], vec![0.4, 0.1]);
        let out = clip_above(vec![tip], MIN_NOZZLE_Y);
        assert_eq!(out.len(), 1);
        let w = out[0].widths.as_ref().unwrap();
        assert_eq!(w.len(), out[0].points.len());
        assert!((out[0].points[1][1] - MIN_NOZZLE_Y).abs() < 1e-12 && w[1] < 0.4 && w[1] > 0.1);
    }
}
