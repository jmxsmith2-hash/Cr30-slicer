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
