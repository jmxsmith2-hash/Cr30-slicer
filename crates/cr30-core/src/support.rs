//! Belt-aware supports.
//!
//! On a belt printer gravity is not along the layer stacking direction. An
//! overhang is detected relative to the layer below *along the layer normal*
//! (that is what the new line is printed onto), but the support column under
//! it must drop straight down in the world onto the belt. In machine space a
//! world-vertical line moves down the gantry by `ΔZ / cos θ` every layer, so
//! supports are propagated layer by layer with that shift, clipped against
//! the part (with an XY gap) and against the belt surface (Y >= 0).

use crate::belt::BeltTransform;
use crate::geom::{self, Shapes};
use crate::settings::Settings;
use crate::slice::LayerSlice;
use rayon::prelude::*;

#[derive(Clone, Debug, Default)]
pub struct SupportLayer {
    pub body: Shapes,
    pub interface: Shapes,
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Shapes {
    vec![vec![vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]]]
}

/// Overhanging areas of every layer.
pub fn overhangs(slices: &[LayerSlice], s: &Settings, t: &BeltTransform) -> Vec<Shapes> {
    let p = &s.process;
    let h = p.layer_height;
    let w = p.line_width;
    let allow = h * p.support_angle.clamp(5.0, 89.0).to_radians().tan();
    let shift = t.normal_shift(h);
    let belt = rect(-1e4, -1e4, 1e4, w);
    (0..slices.len())
        .into_par_iter()
        .map(|i| {
            let cur = &slices[i].shapes;
            if cur.is_empty() {
                return Vec::new();
            }
            let supported = if i == 0 {
                Vec::new()
            } else {
                geom::offset(&geom::translate(&slices[i - 1].shapes, 0.0, shift), allow)
            };
            let mut ov = geom::difference(cur, &supported);
            ov = geom::difference(&ov, &belt);
            // Keep thin slivers: a gradual overhang adds a thin ring every layer,
            // and the rings accumulate into a solid support area further down.
            ov = geom::opening(&ov, w * 0.02);
            ov.retain(|sh| geom::shapes_area(&vec![sh.clone()]) >= p.support_min_area * 0.1);
            // Floating starts: an island that touches neither the previous layer
            // nor the belt is printed in mid-air. Later layers build on it (a belt
            // printer can extend a ceiling along the belt indefinitely), so it is
            // this leading edge that must be held up, however thin it is.
            let mut floating: Shapes = Vec::new();
            for sh in cur {
                let island = vec![sh.clone()];
                if geom::intersection(&island, &supported).is_empty()
                    && geom::intersection(&island, &belt).is_empty()
                {
                    floating.extend(geom::offset(&island, w));
                }
            }
            if !floating.is_empty() {
                ov = geom::union(&ov, &floating);
            }
            ov
        })
        .collect()
}

pub fn generate(slices: &[LayerSlice], s: &Settings, t: &BeltTransform) -> Vec<SupportLayer> {
    let n = slices.len();
    if !s.process.support_enabled || n == 0 {
        return vec![SupportLayer::default(); n];
    }
    let p = &s.process;
    let h = p.layer_height;
    let vshift = t.vertical_shift(h);
    let ov = overhangs(slices, s, t);
    let clip = rect(0.0, 0.0, s.printer.bed_width, s.printer.gantry_travel);

    // Propagate downward (towards the start of the print).
    let mut support: Vec<Shapes> = vec![Vec::new(); n];
    let mut carry: Shapes = Vec::new();
    for i in (0..n).rev() {
        let mut here = geom::translate(&carry, 0.0, -vshift);
        let mut printable = Vec::new();
        if !here.is_empty() {
            // The column stops where it runs into the part itself...
            here = geom::difference(&here, &slices[i].shapes);
            here = geom::intersection(&here, &clip);
            // ...but only keeps an XY gap from the part where it is printed.
            let keepout = geom::offset(&slices[i].shapes, p.support_xy_gap);
            printable = geom::difference(&here, &keepout);
        }
        // Print only areas big enough for a line; carry everything downward.
        let printable = geom::opening(&printable, p.line_width * 0.4);
        support[i] = printable
            .into_iter()
            .filter(|sh| geom::shapes_area(&vec![sh.clone()]) >= p.support_min_area)
            .collect();
        carry = geom::union(&here, &ov[i]);
        // Layers are tilted against the vertical support columns, so a curved
        // underside leaves thin stripes ~vshift apart. Close the gaps so the
        // stripes merge into one solid support area, then keep it out of the part.
        if !carry.is_empty() {
            let r = vshift * 0.5 + 0.05;
            carry = geom::offset(&geom::offset(&carry, r), -r);
            carry = geom::union(&geom::difference(&carry, &slices[i].shapes), &ov[i]);
        }
        carry = geom::simplify_shapes(&carry, 0.02);
    }

    // Interface: support directly under an overhang, within N layers.
    let m = p.support_interface_layers as usize;
    (0..n)
        .into_par_iter()
        .map(|i| {
            if support[i].is_empty() || m == 0 {
                return SupportLayer { body: support[i].clone(), interface: Vec::new() };
            }
            let mut near: Vec<Shapes> = Vec::new();
            for k in 1..=m {
                if i + k < n && !ov[i + k].is_empty() {
                    near.push(geom::translate(&ov[i + k], 0.0, -(k as f64) * vshift));
                }
            }
            let near = geom::union_all(&near);
            let interface = geom::intersection(&support[i], &geom::offset(&near, p.line_width));
            let body = geom::difference(&support[i], &interface);
            SupportLayer { body, interface }
        })
        .collect()
}
