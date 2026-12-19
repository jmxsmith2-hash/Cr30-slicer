//! Mesh → per-layer polygons, in belt machine space.

use crate::belt::BeltTransform;
use crate::geom::{self, Contour, Point, Shapes};
use crate::mesh::Mesh;
use i_overlay::core::fill_rule::FillRule;
use rayon::prelude::*;
use std::collections::HashMap;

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

pub struct LayerSlice {
    /// Belt position of this layer, relative to the start of the print.
    pub z: f64,
    pub shapes: Shapes,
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
    let n_layers = ((m.z_max - m.z_min) / step).ceil().max(1.0) as usize;
    let plane = |i: usize| m.z_min + (i as f64 + 0.5) * step;
    let z0 = m.z_min - lead as f64 * step;

    // Bucket triangles by the layers they span.
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); n_layers];
    for (ti, t) in m.triangles.iter().enumerate() {
        let zs = [m.vertices[t[0] as usize][2], m.vertices[t[1] as usize][2], m.vertices[t[2] as usize][2]];
        let lo = zs[0].min(zs[1]).min(zs[2]);
        let hi = zs[0].max(zs[1]).max(zs[2]);
        let i0 = (((lo - m.z_min) / step - 0.5).ceil().max(0.0)) as usize;
        let i1 = (((hi - m.z_min) / step - 0.5).floor()) as i64;
        if i1 < 0 {
            continue;
        }
        for i in i0..=(i1 as usize).min(n_layers - 1) {
            buckets[i].push(ti as u32);
        }
    }

    let leading = (0..lead).map(|i| LayerSlice { z: (i as f64 + 0.5) * step, shapes: Vec::new() });
    let part: Vec<LayerSlice> = buckets
        .par_iter()
        .enumerate()
        .map(|(i, tris)| {
            let z = plane(i);
            let contours = slice_plane(m, tris, z);
            let contours: Vec<Contour> =
                contours.iter().map(|c| geom::simplify_closed(c, geom::RESOLUTION)).collect();
            let shapes = geom::from_contours(&contours, FillRule::NonZero);
            LayerSlice { z: z - z0, shapes }
        })
        .collect();
    leading.chain(part).collect()
}

fn slice_plane(m: &MachineMesh, tris: &[u32], z: f64) -> Vec<Contour> {
    // Segment from the edge where the triangle goes above→below to the edge
    // where it goes below→above. Edges are keyed by their vertex pair so
    // neighbouring triangles chain exactly.
    type Key = (u32, u32);
    let key = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
    let mut next: HashMap<Key, (Key, Point)> = HashMap::with_capacity(tris.len());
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
