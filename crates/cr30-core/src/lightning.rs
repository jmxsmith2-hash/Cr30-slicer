//! Lightning infill: thin trees that hold up the undersides of top skins and
//! nothing else.
//!
//! Layers are processed from the last one back to the first. Each layer
//! inherits the trees of the layer printed after it, shrunk a little at the
//! branch tips (a layer can overhang the one below by `height · tan(angle)`),
//! and grows new branches to every point of a skin that would otherwise
//! rest on air. Branches end on the walls.

use crate::belt::BeltTransform;
use crate::geom::{self, dist, EdgeGrid, Point, Shapes};
use crate::layers::{layer_regions, ObjectLayers};
use rayon::prelude::*;

#[derive(Clone, Copy)]
struct Node {
    p: Point,
    parent: Option<usize>,
    alive: bool,
}

struct Forest {
    nodes: Vec<Node>,
}

impl Forest {
    fn children_count(&self) -> Vec<u32> {
        let mut c = vec![0u32; self.nodes.len()];
        for n in &self.nodes {
            if n.alive {
                if let Some(pa) = n.parent {
                    c[pa] += 1;
                }
            }
        }
        c
    }

    /// Shorten every branch tip by `d`.
    fn prune(&mut self, d: f64) {
        let mut kids = self.children_count();
        let leaves: Vec<usize> =
            (0..self.nodes.len()).filter(|&i| self.nodes[i].alive && kids[i] == 0 && self.nodes[i].parent.is_some()).collect();
        for leaf in leaves {
            let mut cur = leaf;
            let mut left = d;
            loop {
                let Some(pa) = self.nodes[cur].parent else { break };
                let (a, b) = (self.nodes[cur].p, self.nodes[pa].p);
                let len = dist(a, b);
                if len > left {
                    let t = left / len;
                    self.nodes[cur].p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                    break;
                }
                left -= len;
                self.nodes[cur].alive = false;
                kids[pa] -= 1;
                if kids[pa] > 0 || self.nodes[pa].parent.is_none() {
                    if kids[pa] == 0 {
                        self.nodes[pa].alive = false; // bare root
                    }
                    break;
                }
                cur = pa;
            }
        }
    }

    fn compact(&mut self) {
        let mut map = vec![usize::MAX; self.nodes.len()];
        let mut out = Vec::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            if n.alive {
                map[i] = out.len();
                out.push(*n);
            }
        }
        for n in &mut out {
            n.parent = n.parent.and_then(|p| if map[p] == usize::MAX { None } else { Some(map[p]) });
        }
        self.nodes = out;
    }

    /// Branches as polylines, tip to root, each edge printed once.
    fn lines(&self) -> Vec<Vec<Point>> {
        let kids = self.children_count();
        let mut used = vec![false; self.nodes.len()];
        let mut out = Vec::new();
        let mut order: Vec<usize> = (0..self.nodes.len()).filter(|&i| self.nodes[i].alive && kids[i] == 0).collect();
        order.extend(0..self.nodes.len());
        for start in order {
            if used[start] || !self.nodes[start].alive || self.nodes[start].parent.is_none() {
                continue;
            }
            let mut line = vec![self.nodes[start].p];
            let mut cur = start;
            while let Some(pa) = self.nodes[cur].parent {
                if used[cur] {
                    break;
                }
                used[cur] = true;
                line.push(self.nodes[pa].p);
                cur = pa;
            }
            if line.len() >= 2 {
                out.push(line);
            }
        }
        out
    }
}

fn nearest_on_boundary(edges: &[(Point, Point)], p: Point) -> Option<(Point, f64)> {
    let mut best: Option<(Point, f64)> = None;
    for &(a, b) in edges {
        let ab = [b[0] - a[0], b[1] - a[1]];
        let l2 = ab[0] * ab[0] + ab[1] * ab[1];
        let t = if l2 < 1e-12 { 0.0 } else { (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0) };
        let q = [a[0] + ab[0] * t, a[1] + ab[1] * t];
        let d = dist(p, q);
        if best.map_or(true, |b| d < b.1) {
            best = Some((q, d));
        }
    }
    best
}

fn edges_of(s: &Shapes) -> Vec<(Point, Point)> {
    let mut e = Vec::new();
    for c in s.iter().flatten() {
        for i in 0..c.len() {
            e.push((c[i], c[(i + 1) % c.len()]));
        }
    }
    e
}

/// Lightning lines for every layer of one object.
pub fn generate(obj: &ObjectLayers, t: &BeltTransform) -> Vec<Vec<Vec<Point>>> {
    let s = &obj.s;
    let p = &s.process;
    let n = obj.slices.len();
    let w = p.line_width;
    let walls = p.outer_wall_width + (p.wall_count.max(1) as f64 - 1.0) * w;
    let spacing = crate::infill::spacing_for(p.infill_density.max(0.02), w);
    // Per layer: where infill goes, and where skins need holding up.
    let regions: Vec<(Shapes, Shapes)> = (0..n)
        .into_par_iter()
        .map(|i| {
            if obj.slices[i].shapes.is_empty() {
                return (Vec::new(), Vec::new());
            }
            let interior = geom::offset(&obj.slices[i].shapes, -walls);
            let r = layer_regions(s, t, &obj.slices, i);
            let solid = geom::opening(&geom::difference(&interior, &r.cover), w * 0.4);
            let sparse = geom::difference(&interior, &geom::offset(&solid, w));
            (sparse, solid)
        })
        .collect();

    let mut out = vec![Vec::new(); n];
    let mut forest = Forest { nodes: Vec::new() };
    for i in (0..n).rev() {
        let sparse = &regions[i].0;
        // Into this layer's frame: layer i+1 rests on layer i shifted along the layer normal.
        let shift = if i + 1 < n { t.normal_shift_dz(obj.slices[i + 1].z - obj.slices[i].z) } else { 0.0 };
        for nd in &mut forest.nodes {
            nd.p[1] -= shift;
        }
        if sparse.is_empty() {
            forest.nodes.clear();
            continue;
        }
        let grid = EdgeGrid::new(sparse, (spacing * 2.0).max(1.0));
        let edges = edges_of(sparse);

        // Nodes that left the part end there: their children hang from the wall.
        for k in 0..forest.nodes.len() {
            if forest.nodes[k].alive && !grid.contains(forest.nodes[k].p) {
                forest.nodes[k].alive = false;
            }
        }
        for k in 0..forest.nodes.len() {
            if let Some(pa) = forest.nodes[k].parent {
                if !forest.nodes[pa].alive {
                    forest.nodes[k].parent = None;
                }
            }
        }
        forest.compact();
        let height = obj.slices[i].height;
        forest.prune(height * p.lightning_angle.clamp(5.0, 75.0).to_radians().tan() + 0.02);
        forest.compact();
        // Roots away from the walls get a branch to the nearest wall.
        let roots: Vec<usize> = (0..forest.nodes.len()).filter(|&k| forest.nodes[k].parent.is_none()).collect();
        for k in roots {
            if let Some((q, d)) = nearest_on_boundary(&edges, forest.nodes[k].p) {
                if d > w {
                    forest.nodes.push(Node { p: q, parent: None, alive: true });
                    let r = forest.nodes.len() - 1;
                    forest.nodes[k].parent = Some(r);
                }
            }
        }

        // New support points: skin in the next layer with sparse infill under it here.
        if i + 1 < n && !regions[i + 1].1.is_empty() {
            let need = geom::translate(&regions[i + 1].1, 0.0, -shift);
            let need = geom::difference(&geom::intersection(&need, sparse), &geom::offset(&regions[i].1, w * 0.5));
            if !need.is_empty() {
                let bb = geom::bbox(&need);
                let ng = EdgeGrid::new(&need, (spacing * 2.0).max(1.0));
                let x0 = (bb.min[0] / spacing).floor() as i64;
                let y0 = (bb.min[1] / spacing).floor() as i64;
                let x1 = (bb.max[0] / spacing).ceil() as i64;
                let y1 = (bb.max[1] / spacing).ceil() as i64;
                for gy in y0..=y1 {
                    for gx in x0..=x1 {
                        let q = [(gx as f64 + 0.5) * spacing, (gy as f64 + 0.5) * spacing];
                        if !ng.contains(q) {
                            continue;
                        }
                        // already held up by a branch close by?
                        let near = forest.nodes.iter().enumerate().map(|(k, nd)| (k, dist(nd.p, q))).min_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
                        if let Some((_, d)) = near {
                            if d < spacing * 0.5 {
                                continue;
                            }
                        }
                        let wall = nearest_on_boundary(&edges, q);
                        let to_tree = near.filter(|&(k, d)| {
                            wall.map_or(true, |wl| d < wl.1) && {
                                let pieces = grid.clip_polyline(&[q, forest.nodes[k].p]);
                                pieces.len() == 1 && (geom::contour_length(&pieces[0], false) - d).abs() < 1e-3
                            }
                        });
                        let parent = match (to_tree, wall) {
                            (Some((k, _)), _) => k,
                            (None, Some((wq, _))) => {
                                forest.nodes.push(Node { p: wq, parent: None, alive: true });
                                forest.nodes.len() - 1
                            }
                            (None, None) => continue,
                        };
                        forest.nodes.push(Node { p: q, parent: Some(parent), alive: true });
                    }
                }
            }
        }
        out[i] = forest.lines();
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::pipeline::{slice, PlateObject};
    use crate::settings::{InfillPattern, Settings};
    use crate::mesh::Mesh;
    use crate::paths::Role;

    #[test]
    fn lightning_uses_less_infill() {
        let mut m = Mesh::cube([30.0, 30.0, 20.0]);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        s.process.infill_pattern = InfillPattern::Grid;
        let grid = slice(&m, &s, &|_, _| {}).unwrap();
        s.process.infill_pattern = InfillPattern::Lightning;
        let light = slice(&m, &s, &|_, _| {}).unwrap();
        let len = |r: &crate::pipeline::SliceResult| -> f64 {
            r.layers.iter().flat_map(|l| &l.paths).filter(|p| p.role == Role::SparseInfill).map(|p| p.length()).sum()
        };
        let (g, l) = (len(&grid), len(&light));
        assert!(l > 0.0, "lightning printed nothing");
        eprintln!("lightning {l:.0} mm vs grid {g:.0} mm");
        assert!(l < g * 0.6, "lightning {l:.0} mm vs grid {g:.0} mm");
        let _ = PlateObject::new("x", Mesh::default());
    }
}
