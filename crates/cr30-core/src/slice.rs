//! Mesh → per-layer polygons, in belt machine space.

use crate::belt::BeltTransform;
use crate::geom::{self, Contour, Point, Shapes};
use crate::mesh::Mesh;
use i_overlay::core::fill_rule::FillRule;
use rayon::prelude::*;
use crate::geom::HashMap;

/// A mesh transformed into machine space, ready to slice.
pub struct MachineMesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
    pub z_min: f64,
    pub z_max: f64,
}

impl MachineMesh {
    pub fn new(mesh: &Mesh, t: &BeltTransform) -> Self {
        let vertices: Vec<[f64; 3]> = mesh.vertices.iter().map(|v| t.world_to_machine(*v)).collect();
        // The shear has a negative determinant, which flips triangle winding.
        let triangles = mesh.triangles.iter().map(|t| [t[0], t[2], t[1]]).collect();
        let z_min = vertices.iter().map(|v| v[2]).fold(f64::MAX, f64::min);
        let z_max = vertices.iter().map(|v| v[2]).fold(f64::MIN, f64::max);
        MachineMesh { vertices, triangles, z_min, z_max }
    }
}

#[derive(Clone, Debug)]
pub struct LayerSlice {
    /// Belt position of the layer's middle plane, relative to the start of the print.
    pub z: f64,
    /// Thickness perpendicular to the layer, mm.
    pub height: f64,
    /// Belt advance of this layer (height / sin θ).
    pub step: f64,
    pub shapes: Shapes,
}

/// One planned layer, in absolute machine Z.
#[derive(Clone, Copy, Debug)]
pub struct LayerPlan {
    /// Bottom of the layer on the belt.
    pub lo: f64,
    pub step: f64,
    pub height: f64,
}

impl LayerPlan {
    pub fn mid(&self) -> f64 {
        self.lo + self.step * 0.5
    }
}

/// Uniform layers covering `z_min..z_max`, with `lead` extra layers before.
pub fn plan_uniform(z_min: f64, z_max: f64, h: f64, t: &BeltTransform, lead: usize) -> Vec<LayerPlan> {
    let step = t.belt_step(h);
    let n = ((z_max - z_min) / step).ceil().max(1.0) as usize;
    let z0 = z_min - lead as f64 * step;
    (0..n + lead).map(|i| LayerPlan { lo: z0 + i as f64 * step, step, height: h }).collect()
}

/// Adaptive layer heights: thin layers where a sloped surface would show
/// stair-steps, thick ones where walls run along the layers.
///
/// The stair-step (cusp) left by a layer of thickness `h` on a surface with
/// unit normal `n` is about `h · |n · L|`, where `L` is the layer normal. On
/// the belt `L` is tilted at the gantry angle, so world-flat tops and bottoms
/// count as sloped surfaces too.
pub fn plan_adaptive(
    meshes: &[(&crate::mesh::Mesh, &MachineMesh)],
    t: &BeltTransform,
    min_h: f64,
    max_h: f64,
    cusp: f64,
    lead_h: f64,
    lead: usize,
    fine: &[(f64, f64)],
    fine_h: f64,
) -> Vec<LayerPlan> {
    let min_h = if fine.is_empty() { min_h } else { min_h.min(fine_h) };
    let min_h = min_h.max(0.02);
    let max_h = max_h.max(min_h);
    let z_min = meshes.iter().map(|(_, m)| m.z_min).fold(f64::MAX, f64::min);
    let z_max = meshes.iter().map(|(_, m)| m.z_max).fold(f64::MIN, f64::max);
    if !(z_max > z_min) {
        return Vec::new();
    }
    const BIN: f64 = 0.02;
    let nb = ((z_max - z_min) / BIN).ceil() as usize + 1;
    let mut allow = vec![max_h; nb];
    let l = t.layer_normal();
    for (wm, mm) in meshes {
        for tri in &wm.triangles {
            let a = wm.vertices[tri[0] as usize];
            let b = wm.vertices[tri[1] as usize];
            let c = wm.vertices[tri[2] as usize];
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len < 1e-12 {
                continue;
            }
            let n = [n[0] / len, n[1] / len, n[2] / len];
            // The face lying on the belt is flat by definition.
            if n[2] < -0.999 && a[2].max(b[2]).max(c[2]) < 0.01 {
                continue;
            }
            let d = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).abs();
            if d < 1e-3 {
                continue;
            }
            let h = (cusp / d).clamp(min_h, max_h);
            let zs = [
                mm.vertices[tri[0] as usize][2],
                mm.vertices[tri[1] as usize][2],
                mm.vertices[tri[2] as usize][2],
            ];
            let lo = zs[0].min(zs[1]).min(zs[2]);
            let hi = zs[0].max(zs[1]).max(zs[2]);
            let b0 = ((lo - z_min) / BIN).floor().max(0.0) as usize;
            let b1 = (((hi - z_min) / BIN).ceil() as usize).min(nb - 1);
            for slot in &mut allow[b0..=b1] {
                if h < *slot {
                    *slot = h;
                }
            }
        }
    }
    // Painted "fine layers": belt ranges where the layer height is capped.
    for &(lo, hi) in fine {
        let b0 = ((lo - z_min) / BIN).floor().max(0.0) as usize;
        let b1 = (((hi - z_min) / BIN).ceil().max(0.0) as usize).min(nb - 1);
        if b0 > b1 || b0 >= nb {
            continue;
        }
        for slot in &mut allow[b0..=b1] {
            *slot = slot.min(fine_h.max(min_h));
        }
    }
    let min_over = |z0: f64, z1: f64| -> f64 {
        let b0 = ((z0 - z_min) / BIN).floor().max(0.0) as usize;
        let b1 = (((z1 - z_min) / BIN).ceil().max(0.0) as usize).min(nb - 1);
        if b0 > b1 {
            return max_h;
        }
        allow[b0..=b1].iter().cloned().fold(max_h, f64::min)
    };
    let mut out = Vec::new();
    let lead_step = t.belt_step(lead_h);
    for k in 0..lead {
        out.push(LayerPlan {
            lo: z_min - (lead - k) as f64 * lead_step,
            step: lead_step,
            height: lead_h,
        });
    }
    let mut z = z_min;
    let mut prev_h = max_h;
    while z < z_max - 1e-9 {
        // Grow at most 50% per layer so neighbouring layers stay similar.
        let mut h = max_h.min(prev_h * 1.5).max(min_h);
        for _ in 0..6 {
            let a = min_over(z, z + t.belt_step(h)).max(min_h);
            if a + 1e-9 < h {
                h = a;
            } else {
                break;
            }
        }
        let step = t.belt_step(h);
        out.push(LayerPlan { lo: z, step, height: h });
        prev_h = h;
        z += step;
    }
    // Look-ahead smoothing: thin layers ramp down rather than jump.
    let start = lead;
    for i in (start..out.len().saturating_sub(1)).rev() {
        let next = out[i + 1].height;
        if out[i].height > next * 1.5 {
            out[i].height = next * 1.5;
        }
    }
    let mut z = z_min;
    for p in out.iter_mut().skip(start) {
        p.step = t.belt_step(p.height);
        p.lo = z;
        z += p.step;
    }
    out
}

/// Belt ranges (machine Z) covered by triangles carrying paint `tag`.
pub fn painted_ranges(m: &MachineMesh, paint: &[u8], tag: u8) -> Vec<(f64, f64)> {
    let mask = crate::pipeline::paint_mask(tag);
    let mut r: Vec<(f64, f64)> = m
        .triangles
        .iter()
        .enumerate()
        .filter(|(ti, _)| paint.get(*ti).map(|p| p & mask) == Some(tag))
        .map(|(_, t)| {
            let zs = [m.vertices[t[0] as usize][2], m.vertices[t[1] as usize][2], m.vertices[t[2] as usize][2]];
            (zs[0].min(zs[1]).min(zs[2]), zs[0].max(zs[1]).max(zs[2]))
        })
        .collect();
    r.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    // merge overlapping ranges
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (lo, hi) in r {
        match out.last_mut() {
            Some(last) if lo <= last.1 + 0.05 => last.1 = last.1.max(hi),
            _ => out.push((lo, hi)),
        }
    }
    out
}

/// Slice the mesh at planes `z_min + (i + 0.5) * step`.
pub fn slice_mesh(m: &MachineMesh, step: f64) -> Vec<LayerSlice> {
    slice_mesh_from(m, step, 0)
}

/// Like [`slice_mesh`] but adds `lead` empty layers before the part, for
/// supports that must be printed before the part reaches them on the belt.
pub fn slice_mesh_from(m: &MachineMesh, step: f64, lead: usize) -> Vec<LayerSlice> {
    if m.triangles.is_empty() || m.z_max <= m.z_min {
        return Vec::new();
    }
    let n = ((m.z_max - m.z_min) / step).ceil().max(1.0) as usize;
    let z0 = m.z_min - lead as f64 * step;
    let h = step; // callers of this helper only use z/shapes
    let plan: Vec<LayerPlan> =
        (0..n + lead).map(|i| LayerPlan { lo: z0 + i as f64 * step, step, height: h }).collect();
    slice_plan(m, &plan)
}

/// Slice at the middle plane of every planned layer. Returned `z` values are
/// relative to the bottom of the first planned layer.
pub fn slice_plan(m: &MachineMesh, plan: &[LayerPlan]) -> Vec<LayerSlice> {
    let z0 = plan.first().map(|p| p.lo).unwrap_or(0.0);
    let mids: Vec<f64> = plan.iter().map(|p| p.mid()).collect();
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); plan.len()];
    for (ti, t) in m.triangles.iter().enumerate() {
        let zs = [m.vertices[t[0] as usize][2], m.vertices[t[1] as usize][2], m.vertices[t[2] as usize][2]];
        let lo = zs[0].min(zs[1]).min(zs[2]);
        let hi = zs[0].max(zs[1]).max(zs[2]);
        let i0 = mids.partition_point(|&z| z < lo);
        let i1 = mids.partition_point(|&z| z <= hi);
        for b in &mut buckets[i0..i1] {
            b.push(ti as u32);
        }
    }
    buckets
        .par_iter()
        .enumerate()
        .map(|(i, tris)| {
            let z = mids[i];
            let shapes = if tris.is_empty() {
                Vec::new()
            } else {
                let contours = slice_plane(m, tris, z);
                let contours: Vec<Contour> =
                    contours.iter().map(|c| geom::simplify_closed(c, geom::RESOLUTION)).collect();
                drop_sliver_holes(geom::from_contours(&contours, FillRule::NonZero))
            };
            LayerSlice { z: z - z0, height: plan[i].height, step: plan[i].step, shapes }
        })
        .collect()
}

/// Holes narrower on average than this (2·area/perimeter, mm) are closed.
pub const MIN_HOLE_WIDTH: f64 = 0.05;

/// Close holes far too thin to print, like the tip of a cavity that a layer
/// just grazes. No nozzle can leave such a gap open, and the walls around a
/// needle-thin hole come out spread apart at its ends, leaving voids.
fn drop_sliver_holes(mut shapes: Shapes) -> Shapes {
    for sh in &mut shapes {
        let mut k = 0;
        sh.retain(|c| {
            k += 1;
            if k == 1 {
                return true; // the outline
            }
            let per = geom::contour_length(c, true);
            per > 0.0 && 2.0 * geom::signed_area(c).abs() / per >= MIN_HOLE_WIDTH
        });
    }
    shapes
}

/// Project the triangles tagged `tag` into every layer they pass through,
/// thickened to `width`. Used for painted support enforcers / blockers.
pub fn paint_regions(m: &MachineMesh, paint: &[u8], tag: u8, plan: &[LayerPlan], width: f64) -> Vec<Shapes> {
    let mut per_layer: Vec<Vec<Contour>> = vec![Vec::new(); plan.len()];
    let los: Vec<f64> = plan.iter().map(|p| p.lo).collect();
    let mut any = false;
    for (ti, t) in m.triangles.iter().enumerate() {
        let mask = crate::pipeline::paint_mask(tag);
        if paint.get(ti).map(|p| p & mask) != Some(tag) {
            continue;
        }
        any = true;
        let tri = [m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]];
        let lo = tri[0][2].min(tri[1][2]).min(tri[2][2]);
        let hi = tri[0][2].max(tri[1][2]).max(tri[2][2]);
        let i0 = los.partition_point(|&z| z <= lo).saturating_sub(1);
        let i1 = los.partition_point(|&z| z < hi);
        for i in i0..i1.min(plan.len()) {
            let p = &plan[i];
            let poly = clip_slab(&tri, p.lo, p.lo + p.step);
            if poly.len() < 2 {
                continue;
            }
            let pts: Vec<Point> = poly.iter().map(|v| [v[0], v[1]]).collect();
            let mut c = pts.clone();
            if c.len() >= 3 && geom::signed_area(&c).abs() > 1e-6 {
                if geom::signed_area(&c) < 0.0 {
                    c.reverse();
                }
                per_layer[i].push(c);
            }
            // Strokes along the edges keep near-vertical faces (zero area
            // when projected) visible.
            for k in 0..pts.len() {
                let a = pts[k];
                let b = pts[(k + 1) % pts.len()];
                per_layer[i].push(stroke(a, b, width * 0.5));
            }
        }
    }
    if !any {
        return vec![Vec::new(); plan.len()];
    }
    per_layer
        .into_par_iter()
        .map(|cs| if cs.is_empty() { Vec::new() } else { geom::from_contours(&cs, FillRule::NonZero) })
        .collect()
}

fn stroke(a: Point, b: Point, r: f64) -> Contour {
    let d = geom::dist(a, b);
    let (ux, uy) = if d < 1e-9 { (1.0, 0.0) } else { ((b[0] - a[0]) / d, (b[1] - a[1]) / d) };
    let (nx, ny) = (-uy * r, ux * r);
    let (ex, ey) = (ux * r, uy * r);
    vec![
        [a[0] - ex - nx, a[1] - ey - ny],
        [b[0] + ex - nx, b[1] + ey - ny],
        [b[0] + ex + nx, b[1] + ey + ny],
        [a[0] - ex + nx, a[1] - ey + ny],
    ]
}

/// Clip a 3D triangle to `lo <= z <= hi` (Sutherland–Hodgman).
fn clip_slab(tri: &[[f64; 3]; 3], lo: f64, hi: f64) -> Vec<[f64; 3]> {
    let mut poly: Vec<[f64; 3]> = tri.to_vec();
    for (plane, keep_above) in [(lo, true), (hi, false)] {
        let inside = |v: &[f64; 3]| if keep_above { v[2] >= plane } else { v[2] <= plane };
        let mut out = Vec::new();
        for k in 0..poly.len() {
            let a = poly[k];
            let b = poly[(k + 1) % poly.len()];
            let (ia, ib) = (inside(&a), inside(&b));
            if ia {
                out.push(a);
            }
            if ia != ib {
                let t = (plane - a[2]) / (b[2] - a[2]);
                out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, plane]);
            }
        }
        poly = out;
        if poly.is_empty() {
            break;
        }
    }
    poly
}

fn slice_plane(m: &MachineMesh, tris: &[u32], z: f64) -> Vec<Contour> {
    // Segment from the edge where the triangle goes above→below to the edge
    // where it goes below→above. Edges are keyed by their vertex pair so
    // neighbouring triangles chain exactly.
    type Key = (u32, u32);
    let key = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
    let mut next: HashMap<Key, (Key, Point)> = HashMap::with_capacity_and_hasher(tris.len(), Default::default());
    let cut = |a: u32, b: u32| -> Point {
        let pa = m.vertices[a as usize];
        let pb = m.vertices[b as usize];
        let t = (z - pa[2]) / (pb[2] - pa[2]);
        [pa[0] + (pb[0] - pa[0]) * t, pa[1] + (pb[1] - pa[1]) * t]
    };
    for &ti in tris {
        let t = m.triangles[ti as usize];
        let above = [
            m.vertices[t[0] as usize][2] > z,
            m.vertices[t[1] as usize][2] > z,
            m.vertices[t[2] as usize][2] > z,
        ];
        let mut down: Option<(u32, u32)> = None;
        let mut up: Option<(u32, u32)> = None;
        for k in 0..3 {
            let a = t[k];
            let b = t[(k + 1) % 3];
            match (above[k], above[(k + 1) % 3]) {
                (true, false) => down = Some((a, b)),
                (false, true) => up = Some((a, b)),
                _ => {}
            }
        }
        if let (Some(d), Some(u)) = (down, up) {
            let start = cut(d.0, d.1);
            next.insert(key(d.0, d.1), (key(u.0, u.1), start));
        }
    }

    let mut contours = Vec::new();
    let mut open: Vec<Vec<Point>> = Vec::new();
    while let Some(&k0) = next.keys().next() {
        let mut c = Vec::new();
        let mut k = k0;
        let mut closed = false;
        while let Some((nk, p)) = next.remove(&k) {
            c.push(p);
            if nk == k0 {
                closed = true;
                break;
            }
            k = nk;
        }
        if closed {
            if c.len() >= 3 {
                contours.push(c);
            }
        } else if c.len() >= 2 {
            open.push(c);
        }
    }
    // Repair: join open chains greedily by nearest endpoints (non-manifold meshes).
    if !open.is_empty() {
        contours.extend(close_open_chains(open));
    }
    contours
}

fn close_open_chains(mut open: Vec<Vec<Point>>) -> Vec<Contour> {
    let mut out = Vec::new();
    const TOL: f64 = 1.0;
    while let Some(mut c) = open.pop() {
        loop {
            let end = *c.last().unwrap();
            if geom::dist(end, c[0]) < 1e-6 && c.len() > 2 {
                break;
            }
            // find nearest chain start
            let best = open
                .iter()
                .enumerate()
                .map(|(i, o)| (i, geom::dist(end, o[0])))
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
            match best {
                Some((i, d)) if d < TOL && d < geom::dist(end, c[0]).max(1e-9) => {
                    let o = open.swap_remove(i);
                    c.extend(o);
                }
                _ => break,
            }
        }
        if c.len() >= 3 && geom::dist(*c.last().unwrap(), c[0]) < TOL * 2.0 {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {

    #[test]
    fn sliver_holes_are_closed() {
        let outer = vec![[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]];
        let sliver = vec![[9.0, 5.0], [10.0, 5.02], [11.0, 5.0]];
        let real = vec![[3.0, 3.0], [3.0, 4.0], [4.0, 4.0], [4.0, 3.0]];
        let out = drop_sliver_holes(vec![vec![outer.clone(), sliver, real.clone()]]);
        assert_eq!(out, vec![vec![outer, real]]);
    }
    use super::*;

    #[test]
    fn slice_cube_on_belt() {
        let t = BeltTransform::new(45.0);
        let mut cube = Mesh::cube([20.0, 20.0, 20.0]);
        cube.place_on_belt(200.0);
        let mm = MachineMesh::new(&cube, &t);
        let step = t.belt_step(0.2);
        let layers = slice_mesh(&mm, step);
        // Z range = 20 (length) + 20 (height * cot45) = 40 → 40/0.2828 layers
        assert_eq!(layers.len(), (40.0 / step).ceil() as usize);
        // middle layer (belt position 20): spans full height of cube along the gantry
        let mid = &layers[layers.len() / 2];
        let bb = geom::bbox(&mid.shapes);
        assert!((bb.max[0] - bb.min[0] - 20.0).abs() < 1e-6);
        assert!(bb.min[1].abs() < 0.5, "touches the belt");
        assert!((bb.max[1] - 20.0 * 2f64.sqrt()).abs() < 0.5);
        // area of a 45° cut through a cube of side 20 near the middle = 20 * 20*sqrt2
        let a = geom::shapes_area(&mid.shapes);
        assert!((a - 20.0 * 20.0 * 2f64.sqrt()).abs() < 12.0, "area {a}");
    }
}
