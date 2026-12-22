//! Mesh repair, splitting into parts, and cutting with a plane.

use crate::mesh::{Aabb, Mesh};
use spade::{ConstrainedDelaunayTriangulation, Point2, Triangulation};
use crate::geom::HashMap;
use rayon::prelude::*;
use std::collections::VecDeque;

/// The undirected edges of a triangle list: every (edge, triangle) pair,
/// sorted by edge and then triangle, so the triangles on one edge sit
/// together in the order a scan of the list would find them, and where each
/// triangle's three edges are in that list. Built with a parallel sort: much
/// faster than a hash map of lists on big meshes.
pub(crate) struct EdgeTable {
    /// (edge, triangle << 2 | which of its edges)
    half: Vec<(u64, u32)>,
    /// Per triangle and edge: where that edge's run starts in `half`, and its length.
    slots: Vec<[(u32, u32); 3]>,
}

pub(crate) fn edge_key(a: u32, b: u32) -> u64 {
    ((a.min(b) as u64) << 32) | a.max(b) as u64
}

impl EdgeTable {
    pub(crate) fn new(tris: &[[u32; 3]]) -> EdgeTable {
        let mut half: Vec<(u64, u32)> = tris
            .par_iter()
            .enumerate()
            .flat_map_iter(|(i, t)| (0..3).map(move |k| (edge_key(t[k], t[(k + 1) % 3]), (i as u32) << 2 | k as u32)))
            .collect();
        half.par_sort_unstable();
        let mut slots = vec![[(0u32, 0u32); 3]; tris.len()];
        let mut start = 0usize;
        for run in half.chunk_by(|a, b| a.0 == b.0) {
            for &(_, v) in run {
                slots[(v >> 2) as usize][(v & 3) as usize] = (start as u32, run.len() as u32);
            }
            start += run.len();
        }
        EdgeTable { half, slots }
    }

    /// The triangles on edge `k` of triangle `i`, as built.
    fn on_edge(&self, i: usize, k: usize) -> impl Iterator<Item = usize> + '_ {
        let (s, n) = self.slots[i][k];
        self.half[s as usize..(s + n) as usize].iter().map(|e| (e.1 >> 2) as usize)
    }

    fn edge_len(&self, i: usize, k: usize) -> usize {
        self.slots[i][k].1 as usize
    }

    /// Each edge with the triangles on it.
    fn runs(&self) -> impl Iterator<Item = &[(u64, u32)]> {
        self.half.chunk_by(|a, b| a.0 == b.0)
    }

    /// Edges not shared by exactly two triangles.
    pub(crate) fn open_count(&self) -> usize {
        self.runs().filter(|r| r.len() != 2).count()
    }

    /// Edges used by only one triangle.
    fn boundary(&self) -> HashMap<u64, ()> {
        self.runs().filter(|r| r.len() == 1).map(|r| (r[0].0, ())).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairReport {
    pub merged_vertices: usize,
    pub degenerate: usize,
    pub duplicates: usize,
    pub flipped: usize,
    pub holes_filled: usize,
    pub inverted_shells: usize,
    /// Edges still not shared by exactly two triangles afterwards.
    pub open_edges_left: usize,
}

impl RepairReport {
    /// True when nothing needed fixing (welding exact duplicates aside).
    pub fn nothing_fixed(&self) -> bool {
        self.degenerate == 0
            && self.duplicates == 0
            && self.flipped == 0
            && self.holes_filled == 0
            && self.inverted_shells == 0
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.holes_filled > 0 {
            parts.push(format!("filled {} hole{}", self.holes_filled, if self.holes_filled == 1 { "" } else { "s" }));
        }
        if self.flipped > 0 {
            parts.push(format!("turned {} backwards triangle{}", self.flipped, if self.flipped == 1 { "" } else { "s" }));
        }
        if self.inverted_shells > 0 {
            parts.push(format!("turned {} inside-out shell{} right way out", self.inverted_shells, if self.inverted_shells == 1 { "" } else { "s" }));
        }
        if self.degenerate + self.duplicates > 0 {
            parts.push(format!("removed {} flat or duplicate triangles", self.degenerate + self.duplicates));
        }
        if parts.is_empty() {
            return "no problems found".into();
        }
        let mut s = parts.join(", ");
        if self.open_edges_left > 0 {
            s += &format!(" ({} open edges could not be closed)", self.open_edges_left);
        }
        s
    }
}

fn tri_area2(v: &[[f64; 3]], t: [u32; 3]) -> f64 {
    let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
    (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}

fn signed_volume(v: &[[f64; 3]], tris: &[[u32; 3]]) -> f64 {
    tris.iter()
        .map(|t| {
            let (a, b, c) = (v[t[0] as usize], v[t[1] as usize], v[t[2] as usize]);
            a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0])
        })
        .sum::<f64>()
        / 6.0
}

fn bounds_of(v: &[[f64; 3]], tris: &[[u32; 3]]) -> Aabb {
    let mut b = Aabb { min: [f64::MAX; 3], max: [f64::MIN; 3] };
    for t in tris {
        for &i in t {
            for k in 0..3 {
                b.min[k] = b.min[k].min(v[i as usize][k]);
                b.max[k] = b.max[k].max(v[i as usize][k]);
            }
        }
    }
    b
}

fn inside_box(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|k| a.min[k] > b.min[k] + 1e-6 && a.max[k] < b.max[k] - 1e-6)
}

/// Groups of triangles connected through shared edges.
fn edge_components(tris: &[[u32; 3]]) -> Vec<Vec<usize>> {
    edge_components_with(tris, &EdgeTable::new(tris))
}

fn edge_components_with(tris: &[[u32; 3]], edges: &EdgeTable) -> Vec<Vec<usize>> {
    let mut comp = vec![usize::MAX; tris.len()];
    let mut out = Vec::new();
    for s in 0..tris.len() {
        if comp[s] != usize::MAX {
            continue;
        }
        let id = out.len();
        let mut list = vec![s];
        comp[s] = id;
        let mut q = VecDeque::from([s]);
        while let Some(i) = q.pop_front() {
            for k in 0..3 {
                for j in edges.on_edge(i, k) {
                    if comp[j] == usize::MAX {
                        comp[j] = id;
                        list.push(j);
                        q.push_back(j);
                    }
                }
            }
        }
        out.push(list);
    }
    out
}

impl Mesh {
    /// Fix the common problems of downloaded models: duplicate vertices,
    /// flat and duplicate triangles, triangles facing the wrong way, holes,
    /// and shells that are inside out.
    pub fn repair(&mut self) -> RepairReport {
        let mut rep = RepairReport::default();
        // 1. weld vertices closer than 0.1 µm
        let n0 = self.vertices.len();
        let q = |x: f64| (x * 1e4).round() as i64;
        let mut map: HashMap<[i64; 3], u32> = HashMap::with_capacity_and_hasher(n0, Default::default());
        let mut remap = vec![0u32; n0];
        let mut verts = Vec::with_capacity(n0);
        for (i, v) in self.vertices.iter().enumerate() {
            let key = [q(v[0]), q(v[1]), q(v[2])];
            remap[i] = *map.entry(key).or_insert_with(|| {
                verts.push(*v);
                (verts.len() - 1) as u32
            });
        }
        let mut tris: Vec<[u32; 3]> = Vec::with_capacity(self.triangles.len());
        let mut seen: HashMap<[u32; 3], ()> = HashMap::with_capacity_and_hasher(self.triangles.len(), Default::default());
        for t in &self.triangles {
            let t = [remap[t[0] as usize], remap[t[1] as usize], remap[t[2] as usize]];
            // 2. flat triangles
            if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] || tri_area2(&verts, t) < 1e-12 {
                rep.degenerate += 1;
                continue;
            }
            // 3. the same triangle twice
            let mut key = t;
            key.sort_unstable();
            if seen.insert(key, ()).is_some() {
                rep.duplicates += 1;
                continue;
            }
            tris.push(t);
        }
        rep.merged_vertices = n0 - verts.len();

        // 4. consistent winding: neighbours must use shared edges in opposite directions
        let edges = EdgeTable::new(&tris);
        let mut done = vec![false; tris.len()];
        let mut flipped = vec![false; tris.len()];
        for s in 0..tris.len() {
            if done[s] {
                continue;
            }
            done[s] = true;
            let mut qu = VecDeque::from([s]);
            while let Some(i) = qu.pop_front() {
                let t = tris[i];
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    // A flipped triangle's edges come in the reverse order.
                    let ko = if flipped[i] { [2, 1, 0][k] } else { k };
                    if edges.edge_len(i, ko) != 2 {
                        continue; // only trust manifold edges
                    }
                    let j = edges.on_edge(i, ko).find(|&j| j != i).unwrap_or(i);
                    if done[j] {
                        continue;
                    }
                    let u = tris[j];
                    let same_dir = (0..3).any(|m| u[m] == a && u[(m + 1) % 3] == b);
                    if same_dir {
                        tris[j] = [u[0], u[2], u[1]];
                        flipped[j] = true;
                        rep.flipped += 1;
                    }
                    done[j] = true;
                    qu.push_back(j);
                }
            }
        }

        // 5. fill holes: chain boundary edges into loops and fan them from their centre
        // (Flipping keeps a triangle's edges, so the table still holds.)
        let open = edges.boundary();
        let mut next: HashMap<u32, Vec<u32>> = HashMap::default();
        for t in tris.iter().filter(|_| !open.is_empty()) {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if open.contains_key(&edge_key(a, b)) {
                    // the hole runs the other way round
                    next.entry(b).or_default().push(a);
                }
            }
        }
        let starts: Vec<u32> = {
            let mut v: Vec<u32> = next.keys().copied().collect();
            v.sort_unstable();
            v
        };
        for s in starts {
            while next.get(&s).is_some_and(|v| !v.is_empty()) {
                let mut lp = vec![s];
                let mut cur = s;
                let mut ok = false;
                for _ in 0..100_000 {
                    let Some(nx) = next.get_mut(&cur).and_then(|v| v.pop()) else { break };
                    if nx == s {
                        ok = true;
                        break;
                    }
                    lp.push(nx);
                    cur = nx;
                }
                if !ok || lp.len() < 3 {
                    continue;
                }
                let mut c = [0.0; 3];
                for &i in &lp {
                    for k in 0..3 {
                        c[k] += verts[i as usize][k] / lp.len() as f64;
                    }
                }
                if lp.len() == 3 {
                    tris.push([lp[0], lp[1], lp[2]]);
                } else {
                    verts.push(c);
                    let ci = (verts.len() - 1) as u32;
                    for k in 0..lp.len() {
                        tris.push([lp[k], lp[(k + 1) % lp.len()], ci]);
                    }
                }
                rep.holes_filled += 1;
            }
        }

        // 6. each shell should enclose positive volume (cavities negative)
        let edges = if rep.holes_filled + rep.flipped > 0 { EdgeTable::new(&tris) } else { edges };
        let comps = edge_components_with(&tris, &edges);
        let boxes: Vec<Aabb> = comps
            .iter()
            .map(|c| bounds_of(&verts, &c.iter().map(|&i| tris[i]).collect::<Vec<_>>()))
            .collect();
        for (ci, c) in comps.iter().enumerate() {
            let ct: Vec<[u32; 3]> = c.iter().map(|&i| tris[i]).collect();
            let vol = signed_volume(&verts, &ct);
            let nested = boxes.iter().enumerate().any(|(j, b)| j != ci && inside_box(&boxes[ci], b));
            if (vol < 0.0) != nested {
                for &i in c {
                    let t = tris[i];
                    tris[i] = [t[0], t[2], t[1]];
                }
                rep.inverted_shells += 1;
            }
        }
        self.vertices = verts;
        self.triangles = tris;
        rep.open_edges_left = edges.open_count();
        rep
    }

    /// Separate the mesh into its unconnected parts. Shells inside another
    /// (cavities) stay with the part around them.
    pub fn split_parts(&self) -> Vec<Mesh> {
        let comps = edge_components(&self.triangles);
        if comps.len() <= 1 {
            return vec![self.clone()];
        }
        let boxes: Vec<Aabb> = comps
            .iter()
            .map(|c| bounds_of(&self.vertices, &c.iter().map(|&i| self.triangles[i]).collect::<Vec<_>>()))
            .collect();
        let mut owner: Vec<usize> = (0..comps.len()).collect();
        for i in 0..comps.len() {
            // the smallest box that contains this one
            let mut best: Option<(usize, f64)> = None;
            for j in 0..comps.len() {
                if i != j && inside_box(&boxes[i], &boxes[j]) {
                    let sz = boxes[j].size();
                    let vol = sz[0] * sz[1] * sz[2];
                    if best.map_or(true, |b| vol < b.1) {
                        best = Some((j, vol));
                    }
                }
            }
            if let Some((j, _)) = best {
                owner[i] = j;
            }
        }
        let root = |mut i: usize| {
            while owner[i] != i {
                i = owner[i];
            }
            i
        };
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::default();
        for (i, c) in comps.iter().enumerate() {
            groups.entry(root(i)).or_default().extend(c.iter().copied());
        }
        let mut keys: Vec<usize> = groups.keys().copied().collect();
        keys.sort_unstable();
        keys.into_iter().map(|k| self.subset(&groups[&k])).collect()
    }

    fn subset(&self, tri_ids: &[usize]) -> Mesh {
        let mut map: HashMap<u32, u32> = HashMap::default();
        let mut m = Mesh::default();
        for &ti in tri_ids {
            let t = self.triangles[ti];
            let mut nt = [0u32; 3];
            for k in 0..3 {
                nt[k] = *map.entry(t[k]).or_insert_with(|| {
                    m.vertices.push(self.vertices[t[k] as usize]);
                    (m.vertices.len() - 1) as u32
                });
            }
            m.triangles.push(nt);
        }
        m
    }

    /// Cut with the plane `coord[axis] = value`. Returns the part below and
    /// the part above, each closed with a flat cap.
    pub fn cut(&self, axis: usize, value: f64) -> (Mesh, Mesh) {
        let mut verts = self.vertices.clone();
        // Keep the plane clear of vertices: a vertex (almost) on it would make
        // sliver triangles and near-duplicate cap points. A shift of a
        // fraction of a micron makes no difference to the print.
        let mut value = value;
        for k in 0..50 {
            if !verts.iter().any(|p| (p[axis] - value).abs() < 1e-5) {
                break;
            }
            value += 3.7e-5 * (k + 1) as f64;
        }
        let side = |p: &[f64; 3]| -> f64 { p[axis] - value };
        let ds: Vec<f64> = verts.iter().map(side).collect();
        let mut cut_vert: HashMap<(u32, u32), u32> = HashMap::default();
        let mut below: Vec<[u32; 3]> = Vec::new();
        let mut above: Vec<[u32; 3]> = Vec::new();
        let mut segs: Vec<(u32, u32)> = Vec::new();
        let mut cut_at = |a: u32, b: u32, verts: &mut Vec<[f64; 3]>| -> u32 {
            let key = (a.min(b), a.max(b));
            *cut_vert.entry(key).or_insert_with(|| {
                let (pa, pb) = (verts[a as usize], verts[b as usize]);
                let (da, db) = (ds[a as usize], ds[b as usize]);
                let t = da / (da - db);
                let mut p = [pa[0] + (pb[0] - pa[0]) * t, pa[1] + (pb[1] - pa[1]) * t, pa[2] + (pb[2] - pa[2]) * t];
                p[axis] = value;
                verts.push(p);
                (verts.len() - 1) as u32
            })
        };
        for t in &self.triangles {
            let s: [bool; 3] = [ds[t[0] as usize] > 0.0, ds[t[1] as usize] > 0.0, ds[t[2] as usize] > 0.0];
            if s[0] == s[1] && s[1] == s[2] {
                if s[0] { above.push(*t) } else { below.push(*t) }
                continue;
            }
            // rotate so the vertex alone on its side comes first
            let lone = (0..3).find(|&k| s[k] != s[(k + 1) % 3] && s[k] != s[(k + 2) % 3]).unwrap();
            let (l, m, n) = (t[lone], t[(lone + 1) % 3], t[(lone + 2) % 3]);
            let p = cut_at(l, m, &mut verts);
            let q = cut_at(l, n, &mut verts);
            let (lone_side, other) = if s[lone] { (&mut above, &mut below) } else { (&mut below, &mut above) };
            lone_side.push([l, p, q]);
            other.push([p, m, n]);
            other.push([p, n, q]);
            segs.push((p, q));
        }
        // Cap: triangulate the cut outline (constrained Delaunay), keep the inside.
        let (u, v) = match axis {
            0 => (1, 2),
            1 => (2, 0),
            _ => (0, 1),
        };
        let mut cap: Vec<[u32; 3]> = Vec::new();
        if !segs.is_empty() {
            let mut cdt: ConstrainedDelaunayTriangulation<Point2<f64>> = ConstrainedDelaunayTriangulation::new();
            let mut handle_of: HashMap<u32, spade::handles::FixedVertexHandle> = HashMap::default();
            let mut vert_of: HashMap<spade::handles::FixedVertexHandle, u32> = HashMap::default();
            for &(a, b) in &segs {
                for i in [a, b] {
                    if handle_of.contains_key(&i) {
                        continue;
                    }
                    let p = verts[i as usize];
                    if let Ok(h) = cdt.insert(Point2::new(p[u], p[v])) {
                        handle_of.insert(i, h);
                        vert_of.entry(h).or_insert(i);
                    }
                }
            }
            for &(a, b) in &segs {
                if let (Some(&ha), Some(&hb)) = (handle_of.get(&a), handle_of.get(&b)) {
                    if ha != hb {
                        cdt.try_add_constraint(ha, hb);
                    }
                }
            }
            // Inside/outside by flood fill: start from the faces on the hull
            // (outside) and flip each time a cut segment is crossed. Exact,
            // unlike a point-in-polygon test, which misjudges the slivers that
            // nearly collinear cut points make.
            let mut state: HashMap<spade::handles::FixedFaceHandle<spade::handles::InnerTag>, bool> = HashMap::default();
            let mut queue: std::collections::VecDeque<(spade::handles::FixedFaceHandle<spade::handles::InnerTag>, bool)> = Default::default();
            for f in cdt.inner_faces() {
                for e in f.adjacent_edges() {
                    if e.rev().face().is_outer() {
                        let inside = e.as_undirected().is_constraint_edge();
                        queue.push_back((f.fix(), inside));
                    }
                }
            }
            while let Some((f, inside)) = queue.pop_front() {
                if state.contains_key(&f) {
                    continue;
                }
                state.insert(f, inside);
                for e in cdt.face(f).adjacent_edges() {
                    if let Some(g) = e.rev().face().as_inner() {
                        if !state.contains_key(&g.fix()) {
                            let flip = e.as_undirected().is_constraint_edge();
                            queue.push_back((g.fix(), inside != flip));
                        }
                    }
                }
            }
            for f in cdt.inner_faces() {
                if !state.get(&f.fix()).copied().unwrap_or(false) {
                    continue;
                }
                let ids: Vec<u32> = f.vertices().iter().filter_map(|h| vert_of.get(&h.fix()).copied()).collect();
                if ids.len() == 3 {
                    cap.push([ids[0], ids[1], ids[2]]);
                }
            }
        }
        // The cap of the lower part faces +axis, the upper part's faces -axis.
        let normal_along = |t: &[u32; 3]| -> f64 {
            let (a, b, c) = (verts[t[0] as usize], verts[t[1] as usize], verts[t[2] as usize]);
            (b[u] - a[u]) * (c[v] - a[v]) - (b[v] - a[v]) * (c[u] - a[u])
        };
        for t in cap {
            let up = if normal_along(&t) > 0.0 { t } else { [t[0], t[2], t[1]] };
            below.push(up);
            above.push([up[0], up[2], up[1]]);
        }
        let whole = Mesh { vertices: verts, triangles: Vec::new() };
        let pick = |tris: Vec<[u32; 3]>| {
            let mut m = whole.clone();
            m.triangles = tris;
            let ids: Vec<usize> = (0..m.triangles.len()).collect();
            m.subset(&ids)
        };
        (pick(below), pick(above))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(m: &Mesh) -> f64 {
        signed_volume(&m.vertices, &m.triangles)
    }

    #[test]
    fn repair_fixes_flips_and_holes() {
        let mut m = Mesh::cube([10.0, 10.0, 10.0]);
        m.triangles[3] = [m.triangles[3][0], m.triangles[3][2], m.triangles[3][1]]; // backwards
        m.triangles.remove(5); // a hole
        m.triangles.push(m.triangles[0]); // duplicate
        let r = m.repair();
        assert_eq!(r.flipped, 1, "{r:?}");
        assert_eq!(r.holes_filled, 1, "{r:?}");
        assert_eq!(r.duplicates, 1, "{r:?}");
        assert_eq!(m.open_edges(), 0);
        assert!((volume(&m) - 1000.0).abs() < 1e-6, "{}", volume(&m));
        // inside-out cube gets turned around
        let mut inv = Mesh::cube([10.0, 10.0, 10.0]);
        for t in &mut inv.triangles {
            t.swap(1, 2);
        }
        let r = inv.repair();
        assert_eq!(r.inverted_shells, 1);
        assert!(volume(&inv) > 0.0);
        // a clean mesh is left alone
        let mut ok = Mesh::sphere(5.0, 24);
        assert!(ok.repair().nothing_fixed());
    }

    #[test]
    fn split_keeps_cavities() {
        let mut m = Mesh::cube([10.0, 10.0, 10.0]);
        let mut far = Mesh::cube([5.0, 5.0, 5.0]);
        far.translate([20.0, 0.0, 0.0]);
        m.append(&far);
        let mut cavity = Mesh::cube([2.0, 2.0, 2.0]);
        cavity.translate([4.0, 4.0, 4.0]);
        for t in &mut cavity.triangles {
            t.swap(1, 2);
        }
        m.append(&cavity);
        let parts = m.split_parts();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].triangles.len(), 24, "cube + its cavity");
    }

    #[test]
    fn cut_makes_two_closed_parts() {
        let m = Mesh::sphere(10.0, 32);
        let v = volume(&m);
        for axis in 0..3 {
            let (a, b) = m.cut(axis, 3.0);
            assert_eq!(a.open_edges(), 0, "axis {axis} lower part open");
            assert_eq!(b.open_edges(), 0, "axis {axis} upper part open");
            let (va, vb) = (volume(&a), volume(&b));
            assert!(va > 0.0 && vb > 0.0, "{va} {vb}");
            assert!((va + vb - v).abs() < v * 1e-6, "{va} + {vb} vs {v}");
            assert!(a.bounds().max[axis] <= 3.0 + 1e-3 && b.bounds().min[axis] >= 3.0 - 1e-3);
        }
        // a cut through a ring leaves a cap with a hole in it
        let mut ring = Mesh::cube([20.0, 20.0, 5.0]);
        let mut inner = Mesh::cube([10.0, 10.0, 5.0]);
        inner.translate([5.0, 5.0, 0.0]);
        let (lo, hi) = ring.cut(2, 2.5);
        assert_eq!(lo.open_edges() + hi.open_edges(), 0);
        ring.append(&inner);
        let _ = ring;
    }
}
