//! Belt grip: brims and mouse ears on the belt, and warnings for parts that
//! barely touch it.
//!
//! Everything here works in world coordinates on the belt surface (X across
//! the belt, Y along it). On a belt printer each layer meets the belt along
//! one line across X, at belt position Y = the layer's machine Z, so a brim
//! is printed as one short line per layer, next to the part's own first line.

use crate::geom::{self, Contour, Point, Shapes};
use crate::mesh::Mesh;
use crate::paths::{ExtrusionPath, Role};
use crate::settings::{BrimType, ProcessSettings};
use crate::slice::LayerPlan;
use i_overlay::core::fill_rule::FillRule;

/// What the part touches the belt with: its downward faces lying on the belt.
pub fn footprint(mesh: &Mesh) -> Shapes {
    let mut tris: Vec<Contour> = Vec::new();
    for t in &mesh.triangles {
        let v = [mesh.vertices[t[0] as usize], mesh.vertices[t[1] as usize], mesh.vertices[t[2] as usize]];
        if v.iter().any(|p| p[2] > 0.05) {
            continue;
        }
        let mut c: Contour = v.iter().map(|p| [p[0], p[1]]).collect();
        let a = geom::signed_area(&c);
        if a.abs() < 1e-9 {
            continue;
        }
        if a < 0.0 {
            c.reverse();
        }
        tris.push(c);
    }
    if tris.is_empty() {
        return Vec::new();
    }
    // Close hairline cracks between triangles.
    geom::opening(&geom::offset(&geom::from_contours(&tris, FillRule::NonZero), 0.01), 0.01)
}

/// Brim area on the belt for all footprints together.
pub fn region(footprints: &[Shapes], p: &ProcessSettings) -> Shapes {
    let all = geom::union_all(footprints);
    if all.is_empty() {
        return Vec::new();
    }
    let keep_off = geom::offset(&all, p.brim_gap.max(0.0));
    match p.brim_type {
        BrimType::None => Vec::new(),
        BrimType::Outer => geom::difference(&geom::offset(&all, p.brim_gap.max(0.0) + p.brim_width.max(0.0)), &keep_off),
        BrimType::MouseEars => {
            let r = p.ear_diameter.max(1.0) * 0.5;
            let mut discs: Vec<Contour> = Vec::new();
            for shape in &all {
                let Some(outer) = shape.first() else { continue };
                let c = geom::simplify_closed(outer, 0.3);
                let mut corners = convex_corners(&c, 50f64.to_radians());
                if corners.is_empty() {
                    // Round footprint: ears at its extremes along the belt and across it.
                    let bb = geom::bbox(&vec![vec![c.clone()]]);
                    let (cx, cy) = ((bb.min[0] + bb.max[0]) * 0.5, (bb.min[1] + bb.max[1]) * 0.5);
                    corners = vec![[bb.min[0], cy], [bb.max[0], cy], [cx, bb.min[1]], [cx, bb.max[1]]];
                }
                for q in corners {
                    discs.push(circle(q, r, 32));
                }
            }
            let ears = geom::from_contours(&discs, FillRule::NonZero);
            geom::difference(&ears, &keep_off)
        }
    }
}

/// Corners where the outline turns by more than `min_turn` (convex only).
fn convex_corners(c: &Contour, min_turn: f64) -> Vec<Point> {
    let n = c.len();
    if n < 3 {
        return Vec::new();
    }
    let ccw = geom::signed_area(c) > 0.0;
    let mut out = Vec::new();
    for j in 0..n {
        let a = c[(j + n - 1) % n];
        let b = c[j];
        let d = c[(j + 1) % n];
        let u = [b[0] - a[0], b[1] - a[1]];
        let v = [d[0] - b[0], d[1] - b[1]];
        let cr = u[0] * v[1] - u[1] * v[0];
        let turn = cr.atan2(u[0] * v[0] + u[1] * v[1]);
        let turn = if ccw { turn } else { -turn };
        if turn > min_turn {
            out.push(b);
        }
    }
    out
}

fn circle(c: Point, r: f64, n: usize) -> Contour {
    (0..n)
        .map(|k| {
            let a = k as f64 / n as f64 * std::f64::consts::TAU;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

/// The brim line for one layer: where the brim area crosses the belt line
/// of that layer. `width` is the first-layer line width.
pub fn layer_paths(region: &Shapes, plan: &LayerPlan, width: f64) -> Vec<ExtrusionPath> {
    if region.is_empty() {
        return Vec::new();
    }
    let y = plan.mid();
    let mut out = Vec::new();
    for sg in geom::scanline_fill(region, 0.0, 1e6, y) {
        let (x0, x1) = (sg[0][0].min(sg[1][0]), sg[0][0].max(sg[1][0]));
        if x1 - x0 < width {
            continue;
        }
        // In the layer, the belt is the line Y = 0; the bead sits on it.
        let pts = vec![[x0 + width * 0.5, width * 0.5], [x1 - width * 0.5, width * 0.5]];
        let mut e = ExtrusionPath::new(Role::Brim, pts, false, width);
        e.initial = true;
        out.push(e);
    }
    out
}

/// Belt range (world Y) the brim covers.
pub fn y_range(region: &Shapes) -> Option<(f64, f64)> {
    let bb = geom::bbox(region);
    if bb.is_empty() { None } else { Some((bb.min[1], bb.max[1])) }
}

/// Warn about parts that touch the belt so little they may come loose.
pub fn contact_warning(name: &str, mesh: &Mesh, foot: &Shapes) -> Option<String> {
    let area = geom::shapes_area(foot);
    let h = mesh.bounds().size()[2];
    if area < 1e-3 {
        return Some(format!(
            "{name} does not lie flat on the belt; rotate it so a flat face is down, or add supports."
        ));
    }
    if area < 20.0 {
        return Some(format!(
            "{name} touches the belt over only {area:.0} mm². Add mouse ears or a brim so it stays put."
        ));
    }
    if h > 3.0 * area.sqrt() && area < 400.0 {
        return Some(format!(
            "{name} is tall ({h:.0} mm) on a small footprint ({area:.0} mm²) and may peel off the belt. \
             Mouse ears or a brim will help."
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_of_a_cube() {
        let f = footprint(&Mesh::cube([10.0, 20.0, 5.0]));
        assert!((geom::shapes_area(&f) - 200.0).abs() < 1.0, "{}", geom::shapes_area(&f));
    }

    #[test]
    fn brim_and_ears() {
        let f = footprint(&Mesh::cube([10.0, 20.0, 5.0]));
        let mut p = ProcessSettings::default();
        p.brim_type = BrimType::Outer;
        p.brim_width = 3.0;
        let b = region(&[f.clone()], &p);
        let a = geom::shapes_area(&b);
        // ring of width ~3 around a 10x20 rectangle
        assert!(a > 2.0 * 3.0 * 30.0 && a < 2.0 * 3.3 * 30.0 + 40.0, "{a}");
        p.brim_type = BrimType::MouseEars;
        let e = region(&[f], &p);
        let ea = geom::shapes_area(&e);
        // four discs of radius 5, three quarters outside the part each
        let disc = std::f64::consts::PI * 25.0;
        assert!(ea > 4.0 * disc * 0.7 && ea < 4.0 * disc * 0.8, "{ea}");
        // the layer through the middle of the front ears gets two lines
        let plan = LayerPlan { lo: -0.2, step: 0.4, height: 0.28 };
        let lines = layer_paths(&e, &plan, 0.5);
        assert_eq!(lines.len(), 2);
    }
}
