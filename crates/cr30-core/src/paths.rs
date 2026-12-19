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
}

impl ExtrusionPath {
    pub fn new(role: Role, points: Vec<Point>, closed: bool, width: f64) -> Self {
        ExtrusionPath { role, points, closed, width, flow: 1.0, overhang: None, initial: false, widths: None }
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
