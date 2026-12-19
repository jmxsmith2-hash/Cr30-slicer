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
    Ironing,
    Support,
    SupportInterface,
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
            Role::Ironing => "Ironing",
            Role::Support => "Support",
            Role::SupportInterface => "Support interface",
        }
    }
    pub fn all() -> [Role; 9] {
        [
            Role::OuterWall,
            Role::InnerWall,
            Role::GapFill,
            Role::SparseInfill,
            Role::SolidInfill,
            Role::TopSolid,
            Role::Ironing,
            Role::Support,
            Role::SupportInterface,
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
            Role::Ironing => [120, 220, 200],
            Role::Support => [60, 200, 90],
            Role::SupportInterface => [40, 130, 255],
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
}

impl ExtrusionPath {
    pub fn new(role: Role, points: Vec<Point>, closed: bool, width: f64) -> Self {
        ExtrusionPath { role, points, closed, width, flow: 1.0, overhang: None, initial: false }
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
    /// Belt position (machine Z, relative to print start).
    pub z: f64,
    pub paths: Vec<ExtrusionPath>,
}
