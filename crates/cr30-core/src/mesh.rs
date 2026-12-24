//! Triangle meshes: loading STL / 3MF / OBJ, welding and transforms.
//!
//! World coordinates: X across the belt, Y along the belt (direction parts
//! travel away from the nozzle), Z up from the belt surface.

use crate::geom::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;

/// A 3MF is a zip, so a small file can unpack to far more than memory holds:
/// these are well past any real model.
const MAX_3MF_XML: u64 = 1 << 30;
/// Objects placed, counting every component of every component.
const MAX_3MF_OBJECTS: usize = 100_000;
const MAX_3MF_TRIANGLES: usize = 20_000_000;

/// Why a model or project couldn't be read or written.
#[derive(Debug)]
pub enum MeshError {
    Io(std::io::Error),
    Invalid(String),
    Unsupported(String),
}

impl std::fmt::Display for MeshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MeshError::Io(e) => write!(f, "io error: {e}"),
            MeshError::Invalid(why) => write!(f, "invalid file: {why}"),
            MeshError::Unsupported(what) => write!(f, "unsupported file type: {what}"),
        }
    }
}

impl std::error::Error for MeshError {
    /// The operating system's error stays reachable behind an [`MeshError::Io`].
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MeshError::Io(e) => Some(e),
            MeshError::Invalid(_) | MeshError::Unsupported(_) => None,
        }
    }
}

/// Lets `?` turn a failed read or write into a [`MeshError`].
impl From<std::io::Error> for MeshError {
    fn from(e: std::io::Error) -> Self {
        MeshError::Io(e)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub vertices: Vec<[f64; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    pub fn size(&self) -> [f64; 3] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1], self.max[2] - self.min[2]]
    }
}

impl Mesh {
    /// Build an indexed mesh from a triangle soup, merging coincident vertices.
    pub fn from_soup(tris: &[[[f64; 3]; 3]]) -> Mesh {
        let mut map: HashMap<[i64; 3], u32> = HashMap::with_capacity_and_hasher(tris.len() * 2, Default::default());
        let mut vertices = Vec::with_capacity(tris.len() / 2 + 3);
        let mut triangles = Vec::with_capacity(tris.len());
        let q = |v: f64| (v * 1e5).round() as i64; // 10 nm weld tolerance
        for t in tris {
            // Broken exporters write NaN or infinite coordinates: such a
            // triangle has no place in the model, so it is left out.
            if t.iter().flatten().any(|v| !v.is_finite() || v.abs() > 1e7) {
                continue;
            }
            let mut idx = [0u32; 3];
            for k in 0..3 {
                let key = [q(t[k][0]), q(t[k][1]), q(t[k][2])];
                idx[k] = *map.entry(key).or_insert_with(|| {
                    vertices.push(t[k]);
                    (vertices.len() - 1) as u32
                });
            }
            if idx[0] != idx[1] && idx[1] != idx[2] && idx[0] != idx[2] {
                triangles.push(idx);
            }
        }
        Mesh { vertices, triangles }
    }

    pub fn load(path: &Path) -> Result<Mesh, MeshError> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let data = std::fs::read(path)?;
        match ext.as_str() {
            "stl" => Self::from_stl_bytes(&data),
            "3mf" => Self::from_3mf_bytes(&data),
            "obj" => Self::from_obj_bytes(&data),
            other => Err(MeshError::Unsupported(format!(
                "\"{other}\" (open an STL, 3MF or OBJ file)"
            ))),
        }
    }

    /// Wavefront OBJ: `v` vertices and `f` faces (indices may carry texture
    /// and normal parts, `7/1/3`, and may count back from the end, `-1`).
    /// Faces with more than three corners are split into a fan. Units are
    /// taken as millimetres; everything else (normals, materials, groups)
    /// is ignored.
    pub fn from_obj_bytes(data: &[u8]) -> Result<Mesh, MeshError> {
        let text = String::from_utf8_lossy(data);
        let mut verts: Vec<[f64; 3]> = Vec::new();
        let mut tris: Vec<[[f64; 3]; 3]> = Vec::new();
        let mut faces: Vec<(usize, Vec<i64>)> = Vec::new();
        let mut pending = String::new();
        for (n, raw) in text.lines().enumerate() {
            // A trailing backslash continues the statement on the next line.
            if let Some(head) = raw.strip_suffix('\\') {
                pending.push_str(head);
                pending.push(' ');
                continue;
            }
            pending.push_str(raw);
            let line = std::mem::take(&mut pending);
            let line = line.split('#').next().unwrap_or("");
            let mut it = line.split_whitespace();
            match it.next() {
                Some("v") => {
                    let c: Vec<f64> = it.take(3).map(|t| t.parse().unwrap_or(f64::NAN)).collect();
                    if c.len() < 3 || c.iter().any(|v| v.is_nan()) {
                        return Err(MeshError::Invalid(format!("OBJ line {}: a vertex needs three numbers", n + 1)));
                    }
                    verts.push([c[0], c[1], c[2]]);
                }
                Some("f") | Some("fo") => {
                    let mut idx = Vec::new();
                    for t in it {
                        let first = t.split('/').next().unwrap_or("");
                        let i: i64 = first.parse().map_err(|_| {
                            MeshError::Invalid(format!("OBJ line {}: \"{t}\" is not a vertex number", n + 1))
                        })?;
                        // Negative numbers count back from the vertices read so far.
                        let i = if i < 0 { verts.len() as i64 + i } else { i - 1 };
                        idx.push(i);
                    }
                    if idx.len() >= 3 {
                        faces.push((n + 1, idx));
                    }
                }
                _ => {}
            }
        }
        for (line, idx) in &faces {
            let get = |i: i64| {
                usize::try_from(i).ok().and_then(|i| verts.get(i).copied()).ok_or_else(|| {
                    MeshError::Invalid(format!(
                        "OBJ line {line}: a face uses vertex {} but the file has {}",
                        i + 1,
                        verts.len()
                    ))
                })
            };
            let a = get(idx[0])?;
            for k in 1..idx.len() - 1 {
                tris.push([a, get(idx[k])?, get(idx[k + 1])?]);
            }
        }
        if tris.is_empty() {
            return Err(MeshError::Invalid("the OBJ file has no faces (only points or lines?)".into()));
        }
        Ok(Mesh::from_soup(&tris))
    }

    pub fn from_stl_bytes(data: &[u8]) -> Result<Mesh, MeshError> {
        // Binary STL: 80 byte header + u32 count + 50 bytes per triangle.
        let binary = |n: usize| {
            let mut tris = Vec::with_capacity(n);
            for i in 0..n {
                let o = 84 + i * 50 + 12;
                let f = |k: usize| {
                    let b = &data[o + k * 4..o + k * 4 + 4];
                    f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64
                };
                tris.push([[f(0), f(1), f(2)], [f(3), f(4), f(5)], [f(6), f(7), f(8)]]);
            }
            Mesh::from_soup(&tris)
        };
        let ascii = {
            let head = &data[..data.len().min(1024)];
            let t = String::from_utf8_lossy(head).to_ascii_lowercase();
            t.trim_start().starts_with("solid") && (t.contains("facet") || t.contains("endsolid"))
        };
        if data.len() >= 84 {
            let n = u32::from_le_bytes([data[80], data[81], data[82], data[83]]) as usize;
            if 84 + n * 50 == data.len() {
                return Ok(binary(n));
            }
            if !ascii {
                // Some exporters write a wrong triangle count (often 0): the
                // file size says how many there are.
                if (data.len() - 84) % 50 == 0 && data.len() > 84 {
                    return Ok(binary((data.len() - 84) / 50));
                }
                // Extra bytes after the triangles are ignored.
                if n > 0 && 84 + n * 50 < data.len() {
                    return Ok(binary(n));
                }
                let have = (data.len() - 84) / 50;
                if n > 0 && have * 2 >= n {
                    return Err(MeshError::Invalid(format!(
                        "the STL file is cut short: it should hold {n} triangles but holds only {have}"
                    )));
                }
            }
        }
        // ASCII STL
        let text = String::from_utf8_lossy(data);
        let mut verts = Vec::new();
        for line in text.lines() {
            let l = line.trim_start();
            if let Some(rest) = l.strip_prefix("vertex") {
                let v: Vec<f64> = rest.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                if v.len() == 3 {
                    verts.push([v[0], v[1], v[2]]);
                }
            }
        }
        if verts.is_empty() || verts.len() % 3 != 0 {
            return Err(MeshError::Invalid("not a readable STL file".into()));
        }
        let tris: Vec<[[f64; 3]; 3]> = verts.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
        Ok(Mesh::from_soup(&tris))
    }

    /// Load all build items of a 3MF file into one mesh.
    pub fn from_3mf_bytes(data: &[u8]) -> Result<Mesh, MeshError> {
        let objs = Self::objects_from_3mf_bytes(data)?;
        let mut m = Mesh::default();
        for (_, o) in objs {
            m.append(&o);
        }
        Ok(m)
    }

    /// Load every build item of a 3MF file as its own named mesh.
    pub fn objects_from_3mf_bytes(data: &[u8]) -> Result<Vec<(String, Mesh)>, MeshError> {
        let mut zip = zip::ZipArchive::new(Cursor::new(data))
            .map_err(|e| MeshError::Invalid(format!("3MF zip: {e}")))?;
        let mut models: HashMap<String, String> = HashMap::default();
        let mut left = MAX_3MF_XML;
        for i in 0..zip.len() {
            let mut f = zip.by_index(i).map_err(|e| MeshError::Invalid(e.to_string()))?;
            let name = f.name().map(|n| n.to_string()).unwrap_or_default();
            if name.to_ascii_lowercase().ends_with(".model") {
                let mut s = String::new();
                read_capped(&mut f, &mut left, &mut s)?;
                models.insert(format!("/{}", name.trim_start_matches('/')), s);
            }
        }
        let main_key = models
            .keys()
            .find(|k| k.to_ascii_lowercase() == "/3d/3dmodel.model")
            .cloned()
            .or_else(|| models.keys().next().cloned())
            .ok_or_else(|| MeshError::Invalid("3MF has no model".into()))?;
        let mut parsed: HashMap<String, ThreeMfModel> = HashMap::default();
        for (k, v) in &models {
            parsed.insert(k.clone(), parse_3mf_model(v)?);
        }
        let main = &parsed[&main_key];
        let mut out = Vec::new();
        let mut budget = (MAX_3MF_OBJECTS, MAX_3MF_TRIANGLES);
        for (k, (id, tf)) in main.build.iter().enumerate() {
            let mut tris = Vec::new();
            emit_object(&parsed, &main_key, *id, tf, &mut tris, 0, &mut budget)?;
            if tris.is_empty() {
                continue;
            }
            let name = main
                .objects
                .get(id)
                .and_then(|o| o.name.clone())
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| format!("Object {}", k + 1));
            out.push((name, Mesh::from_soup(&tris)));
        }
        if out.is_empty() {
            return Err(MeshError::Invalid("3MF contained no triangles".into()));
        }
        Ok(out)
    }

    pub fn bounds(&self) -> Aabb {
        let mut min = [f64::MAX; 3];
        let mut max = [f64::MIN; 3];
        for v in &self.vertices {
            for k in 0..3 {
                min[k] = min[k].min(v[k]);
                max[k] = max[k].max(v[k]);
            }
        }
        if self.vertices.is_empty() {
            min = [0.0; 3];
            max = [0.0; 3];
        }
        Aabb { min, max }
    }

    pub fn transform(&mut self, m: &[[f64; 4]; 3]) {
        for v in &mut self.vertices {
            *v = apply(m, *v);
        }
        // Mirroring transforms flip winding; restore outward normals.
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        if det < 0.0 {
            for t in &mut self.triangles {
                t.swap(1, 2);
            }
        }
    }

    pub fn translate(&mut self, d: [f64; 3]) {
        for v in &mut self.vertices {
            v[0] += d[0];
            v[1] += d[1];
            v[2] += d[2];
        }
    }

    pub fn scale(&mut self, s: [f64; 3]) {
        let m = [[s[0], 0.0, 0.0, 0.0], [0.0, s[1], 0.0, 0.0], [0.0, 0.0, s[2], 0.0]];
        self.transform(&m);
    }

    /// Rotate about a world axis (0=X,1=Y,2=Z) by `deg` degrees around the mesh centre.
    pub fn rotate(&mut self, axis: usize, deg: f64) {
        let b = self.bounds();
        let c = [(b.min[0] + b.max[0]) / 2.0, (b.min[1] + b.max[1]) / 2.0, (b.min[2] + b.max[2]) / 2.0];
        self.translate([-c[0], -c[1], -c[2]]);
        let (s, co) = deg.to_radians().sin_cos();
        let m = match axis {
            0 => [[1.0, 0.0, 0.0, 0.0], [0.0, co, -s, 0.0], [0.0, s, co, 0.0]],
            1 => [[co, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, co, 0.0]],
            _ => [[co, -s, 0.0, 0.0], [s, co, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        };
        self.transform(&m);
        self.translate(c);
    }

    /// Rotation that puts the mesh's largest flat face down on the belt
    /// (faces within ~2° of each other count as one face). None if the mesh
    /// is already resting on it.
    pub fn lay_flat_rotation(&self) -> Option<[[f64; 4]; 3]> {
        let mut groups: Vec<([f64; 3], f64)> = Vec::new();
        for t in &self.triangles {
            let (a, b, c) = (self.vertices[t[0] as usize], self.vertices[t[1] as usize], self.vertices[t[2] as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if l < 1e-12 {
                continue;
            }
            let n = [n[0] / l, n[1] / l, n[2] / l];
            match groups.iter_mut().find(|g| g.0[0] * n[0] + g.0[1] * n[1] + g.0[2] * n[2] > 0.9994) {
                Some(g) => g.1 += l * 0.5,
                None => {
                    if groups.len() < 4096 {
                        groups.push((n, l * 0.5))
                    }
                }
            }
        }
        // Of the largest faces (within 1%), keep the one already facing most
        // downwards, so a part that already sits right is left alone.
        let best = groups.iter().map(|g| g.1).fold(0.0, f64::max);
        let (n, _) = groups
            .into_iter()
            .filter(|g| g.1 >= best * 0.99)
            .min_by(|a, b| a.0[2].partial_cmp(&b.0[2]).unwrap())?;
        // Rotate n onto -Z (Rodrigues).
        let target = [0.0, 0.0, -1.0];
        let cos = n[0] * target[0] + n[1] * target[1] + n[2] * target[2];
        if cos > 0.9994 {
            return None;
        }
        let axis = [n[1] * target[2] - n[2] * target[1], n[2] * target[0] - n[0] * target[2], n[0] * target[1] - n[1] * target[0]];
        let sl = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        let k = if sl < 1e-9 { [1.0, 0.0, 0.0] } else { [axis[0] / sl, axis[1] / sl, axis[2] / sl] };
        let (s, c) = (sl.min(1.0), cos);
        let t = 1.0 - c;
        Some([
            [t * k[0] * k[0] + c, t * k[0] * k[1] - s * k[2], t * k[0] * k[2] + s * k[1], 0.0],
            [t * k[0] * k[1] + s * k[2], t * k[1] * k[1] + c, t * k[1] * k[2] - s * k[0], 0.0],
            [t * k[0] * k[2] - s * k[1], t * k[1] * k[2] + s * k[0], t * k[2] * k[2] + c, 0.0],
        ])
    }

    /// Put the mesh on the belt: lowest point at Z=0, front at Y=0, centred in X.
    pub fn place_on_belt(&mut self, bed_width: f64) {
        let b = self.bounds();
        let cx = (b.min[0] + b.max[0]) / 2.0;
        self.translate([bed_width / 2.0 - cx, -b.min[1], -b.min[2]]);
    }

    pub fn append(&mut self, other: &Mesh) {
        let off = self.vertices.len() as u32;
        self.vertices.extend_from_slice(&other.vertices);
        self.triangles
            .extend(other.triangles.iter().map(|t| [t[0] + off, t[1] + off, t[2] + off]));
    }

    /// Count edges not shared by exactly two triangles (0 for a watertight mesh).
    pub fn open_edges(&self) -> usize {
        crate::repair::EdgeTable::new(&self.triangles).open_count()
    }

    /// Simple cube, handy for tests and calibration.
    pub fn cube(size: [f64; 3]) -> Mesh {
        let [x, y, z] = size;
        let v = [
            [0.0, 0.0, 0.0], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0],
            [0.0, 0.0, z], [x, 0.0, z], [x, y, z], [0.0, y, z],
        ];
        let t: [[u32; 3]; 12] = [
            [0, 2, 1], [0, 3, 2], [4, 5, 6], [4, 6, 7], [0, 1, 5], [0, 5, 4],
            [1, 2, 6], [1, 6, 5], [2, 3, 7], [2, 7, 6], [3, 0, 4], [3, 4, 7],
        ];
        Mesh { vertices: v.to_vec(), triangles: t.to_vec() }
    }

    /// Split every edge longer than `max_edge` until none is left (or the
    /// mesh would pass `max_triangles`). Edges are split the same way in both
    /// triangles that share them, so a watertight mesh stays watertight.
    /// Returns the new mesh and, for each new triangle, the old one it came from.
    pub fn subdivide(&self, max_edge: f64, max_triangles: usize) -> (Mesh, Vec<usize>) {
        let mut verts = self.vertices.clone();
        let mut tris = self.triangles.clone();
        let mut parent: Vec<usize> = (0..tris.len()).collect();
        let l2 = max_edge * max_edge;
        let len2 = |v: &Vec<[f64; 3]>, a: u32, b: u32| {
            let (p, q) = (v[a as usize], v[b as usize]);
            (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)
        };
        for _ in 0..24 {
            let mut mids: HashMap<(u32, u32), u32> = HashMap::default();
            for t in &tris {
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    let key = (a.min(b), a.max(b));
                    if !mids.contains_key(&key) && len2(&verts, a, b) > l2 {
                        let (p, q) = (verts[a as usize], verts[b as usize]);
                        verts.push([(p[0] + q[0]) * 0.5, (p[1] + q[1]) * 0.5, (p[2] + q[2]) * 0.5]);
                        mids.insert(key, (verts.len() - 1) as u32);
                    }
                }
            }
            if mids.is_empty() {
                break;
            }
            let mut nt = Vec::with_capacity(tris.len() * 2);
            let mut np = Vec::with_capacity(tris.len() * 2);
            for (ti, t) in tris.iter().enumerate() {
                let m = |k: usize| {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    mids.get(&(a.min(b), a.max(b))).copied()
                };
                let ms = [m(0), m(1), m(2)];
                let n = ms.iter().filter(|x| x.is_some()).count();
                let [a, b, c] = *t;
                let mut push = |x: [u32; 3]| {
                    nt.push(x);
                    np.push(parent[ti]);
                };
                match n {
                    0 => push(*t),
                    3 => {
                        let (ab, bc, ca) = (ms[0].unwrap(), ms[1].unwrap(), ms[2].unwrap());
                        push([a, ab, ca]);
                        push([ab, b, bc]);
                        push([ca, bc, c]);
                        push([ab, bc, ca]);
                    }
                    _ => {
                        // rotate so the first split edge starts at index r
                        let r = (0..3).find(|&k| ms[k].is_some() && (n == 1 || ms[(k + 1) % 3].is_some())).unwrap();
                        let v = [t[r], t[(r + 1) % 3], t[(r + 2) % 3]];
                        let m0 = ms[r].unwrap();
                        if n == 1 {
                            push([v[0], m0, v[2]]);
                            push([m0, v[1], v[2]]);
                        } else {
                            let m1 = ms[(r + 1) % 3].unwrap();
                            push([m0, v[1], m1]);
                            push([v[0], m0, m1]);
                            push([v[0], m1, v[2]]);
                        }
                    }
                }
            }
            tris = nt;
            parent = np;
            if tris.len() > max_triangles {
                break;
            }
        }
        (Mesh { vertices: verts, triangles: tris }, parent)
    }

    /// Upright cylinder with its base centred on the origin.
    pub fn cylinder(r: f64, h: f64, segments: usize) -> Mesh {
        let n = segments.max(3);
        let mut tris = Vec::with_capacity(n * 4);
        for k in 0..n {
            let a0 = k as f64 / n as f64 * std::f64::consts::TAU;
            let a1 = (k + 1) as f64 / n as f64 * std::f64::consts::TAU;
            let p0 = [r * a0.cos(), r * a0.sin()];
            let p1 = [r * a1.cos(), r * a1.sin()];
            tris.push([[0.0, 0.0, 0.0], [p1[0], p1[1], 0.0], [p0[0], p0[1], 0.0]]);
            tris.push([[0.0, 0.0, h], [p0[0], p0[1], h], [p1[0], p1[1], h]]);
            tris.push([[p0[0], p0[1], 0.0], [p1[0], p1[1], 0.0], [p1[0], p1[1], h]]);
            tris.push([[p0[0], p0[1], 0.0], [p1[0], p1[1], h], [p0[0], p0[1], h]]);
        }
        Mesh::from_soup(&tris)
    }

    /// UV sphere centred on the origin.
    pub fn sphere(r: f64, segments: usize) -> Mesh {
        let n = segments.max(4);
        let m = n / 2;
        let pt = |i: usize, j: usize| {
            let th = i as f64 / m as f64 * std::f64::consts::PI;
            let ph = j as f64 / n as f64 * std::f64::consts::TAU;
            [r * th.sin() * ph.cos(), r * th.sin() * ph.sin(), -r * th.cos()]
        };
        let mut tris = Vec::new();
        for i in 0..m {
            for j in 0..n {
                let (a, b, c, d) = (pt(i, j), pt(i, j + 1), pt(i + 1, j + 1), pt(i + 1, j));
                if i > 0 {
                    tris.push([a, b, d]);
                }
                if i + 1 < m {
                    tris.push([b, c, d]);
                }
            }
        }
        Mesh::from_soup(&tris)
    }
}

pub fn apply(m: &[[f64; 4]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2] + m[0][3],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2] + m[1][3],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2] + m[2][3],
    ]
}

fn compose(a: &[[f64; 4]; 3], b: &[[f64; 4]; 3]) -> [[f64; 4]; 3] {
    // a ∘ b (apply b first)
    let mut r = [[0.0; 4]; 3];
    for i in 0..3 {
        for j in 0..4 {
            let mut s = if j == 3 { a[i][3] } else { 0.0 };
            for k in 0..3 {
                s += a[i][k] * b[k][j];
            }
            r[i][j] = s;
        }
    }
    r
}

const IDENTITY: [[f64; 4]; 3] = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

#[derive(Default)]
struct ThreeMfObject {
    name: Option<String>,
    vertices: Vec<[f64; 3]>,
    triangles: Vec<[u32; 3]>,
    components: Vec<(Option<String>, u32, [[f64; 4]; 3])>,
}

#[derive(Default)]
struct ThreeMfModel {
    objects: HashMap<u32, ThreeMfObject>,
    build: Vec<(u32, [[f64; 4]; 3])>,
    unit_scale: f64,
}

fn parse_transform(s: &str) -> [[f64; 4]; 3] {
    let v: Vec<f64> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    if v.len() != 12 {
        return IDENTITY;
    }
    // 3MF: row-major 4x3, points are row vectors: p' = p * M
    [
        [v[0], v[3], v[6], v[9]],
        [v[1], v[4], v[7], v[10]],
        [v[2], v[5], v[8], v[11]],
    ]
}

fn parse_3mf_model(xml: &str) -> Result<ThreeMfModel, MeshError> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut model = ThreeMfModel { unit_scale: 1.0, ..Default::default() };
    let mut cur: Option<(u32, ThreeMfObject)> = None;
    loop {
        let ev = reader.read_event().map_err(|e| MeshError::Invalid(format!("3MF xml: {e}")))?;
        let (e, is_end_tag) = match &ev {
            Event::Start(e) => (Some(e.clone()), false),
            Event::Empty(e) => (Some(e.clone()), false),
            Event::End(e) => {
                if e.local_name().as_ref() == "object" {
                    if let Some((id, o)) = cur.take() {
                        model.objects.insert(id, o);
                    }
                }
                (None, true)
            }
            Event::Eof => break,
            _ => (None, false),
        };
        let _ = is_end_tag;
        let Some(e) = e else { continue };
        let mut attrs: HashMap<String, String> = HashMap::default();
        for a in e.attributes().flatten() {
            let key = a.key.local_name().as_ref().to_string();
            let val = a.value.as_ref().to_string();
            attrs.insert(key, val);
        }
        let num = |k: &str| attrs.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        match e.local_name().as_ref() {
            "model" => {
                model.unit_scale = match attrs.get("unit").map(|s| s.as_str()) {
                    Some("micron") => 0.001,
                    Some("centimeter") => 10.0,
                    Some("inch") => 25.4,
                    Some("foot") => 304.8,
                    Some("meter") => 1000.0,
                    _ => 1.0,
                }
            }
            "object" => {
                let id = num("id") as u32;
                let name = attrs.get("name").map(|n| unescape_xml(n));
                cur = Some((id, ThreeMfObject { name, ..Default::default() }));
            }
            "vertex" => {
                if let Some((_, o)) = cur.as_mut() {
                    o.vertices.push([num("x"), num("y"), num("z")]);
                }
            }
            "triangle" => {
                if let Some((_, o)) = cur.as_mut() {
                    o.triangles.push([num("v1") as u32, num("v2") as u32, num("v3") as u32]);
                }
            }
            "component" => {
                if let Some((_, o)) = cur.as_mut() {
                    let tf = attrs.get("transform").map(|s| parse_transform(s)).unwrap_or(IDENTITY);
                    o.components.push((attrs.get("path").cloned(), num("objectid") as u32, tf));
                }
            }
            "item" => {
                let tf = attrs.get("transform").map(|s| parse_transform(s)).unwrap_or(IDENTITY);
                model.build.push((num("objectid") as u32, tf));
            }
            _ => {}
        }
    }
    Ok(model)
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn emit_object(
    models: &HashMap<String, ThreeMfModel>,
    key: &str,
    id: u32,
    tf: &[[f64; 4]; 3],
    out: &mut Vec<[[f64; 3]; 3]>,
    depth: usize,
    budget: &mut (usize, usize),
) -> Result<(), MeshError> {
    if depth > 16 {
        return Ok(());
    }
    let Some(model) = models.get(key) else { return Ok(()) };
    let Some(obj) = model.objects.get(&id) else { return Ok(()) };
    let too_big = || MeshError::Invalid("the 3MF places far more objects or triangles than a real model".into());
    budget.0 = budget.0.checked_sub(1).ok_or_else(too_big)?;
    budget.1 = budget.1.checked_sub(obj.triangles.len()).ok_or_else(too_big)?;
    let s = model.unit_scale;
    for t in &obj.triangles {
        let get = |i: u32| obj.vertices.get(i as usize).copied();
        if let (Some(a), Some(b), Some(c)) = (get(t[0]), get(t[1]), get(t[2])) {
            let sc = |v: [f64; 3]| apply(tf, [v[0] * s, v[1] * s, v[2] * s]);
            out.push([sc(a), sc(b), sc(c)]);
        }
    }
    for (path, cid, ctf) in &obj.components {
        let k = path.clone().unwrap_or_else(|| key.to_string());
        let combined = compose(tf, ctf);
        emit_object(models, &k, *cid, &combined, out, depth + 1, budget)?;
    }
    Ok(())
}

/// Read a zip entry as text, taking it from what is `left` to unpack.
pub(crate) fn read_capped(f: &mut impl Read, left: &mut u64, out: &mut String) -> Result<(), MeshError> {
    let n = f.take(*left + 1).read_to_string(out)? as u64;
    *left = left.checked_sub(n).ok_or_else(|| MeshError::Invalid("the 3MF unpacks to far more than a real model".into()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn errors_say_what_went_wrong() {
        use std::error::Error;
        let read = || -> Result<(), MeshError> {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such file"))?;
            Ok(())
        };
        let io = read().unwrap_err();
        assert_eq!(io.to_string(), "io error: no such file");
        assert_eq!(io.source().map(|e| e.to_string()).as_deref(), Some("no such file"));
        let bad = MeshError::Invalid("no faces".into());
        assert_eq!(bad.to_string(), "invalid file: no faces");
        assert!(bad.source().is_none());
        let kind = MeshError::Unsupported("step".into());
        assert_eq!(kind.to_string(), "unsupported file type: step");
        assert!(kind.source().is_none());
    }

    use super::*;

    /// A binary STL of `m`, with `count` written in the header.
    fn stl_bytes(m: &Mesh, count: u32) -> Vec<u8> {
        let mut b = vec![b' '; 80];
        b.extend(count.to_le_bytes());
        for t in &m.triangles {
            b.extend([0u8; 12]);
            for &i in t {
                for k in 0..3 {
                    b.extend((m.vertices[i as usize][k] as f32).to_le_bytes());
                }
            }
            b.extend([0u8; 2]);
        }
        b
    }

    #[test]
    fn obj_files_load() {
        // A 10 mm cube as quads, with texture/normal indices, a comment, a
        // continued line and the last face written with negative indices.
        let obj = "# cube\nv 0 0 0\nv 10 0 0\nv 10 10 0\nv 0 10 0\nv 0 0 10\nv 10 0 10\nv 10 10 10\nv 0 10 10\n\
                   vt 0 0\nvn 0 0 1\ng box\nusemtl red\n\
                   f 1/1/1 4/1/1 3/1/1 2/1/1\nf 5//1 6//1 7//1 8//1\nf 1 2 6 5\nf 2 3 \\\n 7 6\nf 3 4 8 7\nf -4 -8 -5 -1\n";
        let m = Mesh::from_obj_bytes(obj.as_bytes()).unwrap();
        assert_eq!(m.triangles.len(), 12);
        assert_eq!(m.vertices.len(), 8);
        assert_eq!(m.open_edges(), 0);
        let b = m.bounds();
        assert_eq!(b.size(), [10.0, 10.0, 10.0]);
        // Faces that point past the vertices, or no faces at all, are errors.
        let bad = Mesh::from_obj_bytes(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 9\n").unwrap_err().to_string();
        assert!(bad.contains("line 4") && bad.contains("vertex 9"), "{bad}");
        assert!(Mesh::from_obj_bytes(b"v 0 0 0\nl 1 1\n").is_err());
        assert!(Mesh::from_obj_bytes(b"v 0 0 0\nf a b c\n").is_err());
    }

    #[test]
    fn stl_with_a_wrong_count_loads_by_its_size() {
        let c = Mesh::cube([10.0, 10.0, 10.0]);
        for count in [0, 3, 1000] {
            let m = Mesh::from_stl_bytes(&stl_bytes(&c, count)).unwrap();
            assert_eq!(m.triangles.len(), 12, "count {count}");
            assert_eq!(m.open_edges(), 0);
        }
        // a few stray bytes after the triangles are ignored
        let mut b = stl_bytes(&c, 12);
        b.extend([0u8; 7]);
        assert_eq!(Mesh::from_stl_bytes(&b).unwrap().triangles.len(), 12);
    }

    #[test]
    fn cut_short_and_garbage_stl_files_say_so() {
        let mut b = stl_bytes(&Mesh::cube([10.0, 10.0, 10.0]), 12);
        b.truncate(b.len() - 30);
        let e = Mesh::from_stl_bytes(&b).unwrap_err().to_string();
        assert!(e.contains("cut short"), "{e}");
        let junk: Vec<u8> = (0..5000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let e = Mesh::from_stl_bytes(&junk).unwrap_err().to_string();
        assert!(e.contains("not a readable STL"), "{e}");
        assert!(Mesh::from_stl_bytes(&[]).is_err());
    }

    #[test]
    fn non_finite_triangles_are_left_out() {
        let mut t = vec![[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        t.push([[f64::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        t.push([[f64::INFINITY, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
        let m = Mesh::from_soup(&t);
        assert_eq!(m.triangles.len(), 1);
        assert!(m.vertices.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn lay_flat_puts_the_big_face_down() {
        // A slab standing on its thin edge.
        let mut m = Mesh::cube([40.0, 20.0, 2.0]);
        m.rotate(0, 90.0);
        assert!(m.bounds().size()[2] > 19.0);
        let r = m.lay_flat_rotation().expect("needs turning");
        m.transform(&r);
        let s = m.bounds().size();
        assert!(s[2] < 2.5, "height {s:?}");
        let flat = Mesh::cube([40.0, 20.0, 2.0]);
        assert!(flat.lay_flat_rotation().is_none());
    }

    #[test]
    fn cube_is_watertight() {
        let c = Mesh::cube([10.0, 20.0, 30.0]);
        assert_eq!(c.open_edges(), 0);
        let b = c.bounds();
        assert_eq!(b.size(), [10.0, 20.0, 30.0]);
    }

    #[test]
    fn primitives_are_watertight() {
        assert_eq!(Mesh::cylinder(5.0, 10.0, 32).open_edges(), 0);
        assert_eq!(Mesh::sphere(5.0, 24).open_edges(), 0);
        // outward winding: positive signed volume
        let vol = |m: &Mesh| -> f64 {
            m.triangles
                .iter()
                .map(|t| {
                    let (a, b, c) = (m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]);
                    (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                        + a[2] * (b[0] * c[1] - b[1] * c[0]))
                        / 6.0
                })
                .sum()
        };
        assert!(vol(&Mesh::cylinder(5.0, 10.0, 64)) > 700.0);
        assert!(vol(&Mesh::sphere(5.0, 32)) > 450.0);
        assert!(vol(&Mesh::cube([1.0, 1.0, 1.0])) > 0.99);
    }

    #[test]
    fn subdivide_stays_watertight() {
        let c = Mesh::cube([10.0, 10.0, 10.0]);
        let (m, parent) = c.subdivide(1.0, 1_000_000);
        assert_eq!(m.open_edges(), 0);
        assert_eq!(parent.len(), m.triangles.len());
        assert!(m.triangles.len() > 1000);
        for t in &m.triangles {
            for k in 0..3 {
                let (p, q) = (m.vertices[t[k] as usize], m.vertices[t[(k + 1) % 3] as usize]);
                let d = ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
                assert!(d <= 1.0 + 1e-9, "edge {d}");
            }
        }
        // same shape: slicing area unchanged
        let b = m.bounds();
        assert_eq!(b.size(), [10.0, 10.0, 10.0]);
    }

    #[test]
    fn ascii_stl() {
        let s = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid";
        let m = Mesh::from_stl_bytes(s.as_bytes()).unwrap();
        assert_eq!(m.triangles.len(), 1);
    }

    #[test]
    fn threemf_parse() {
        let xml = r#"<?xml version="1.0"?><model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
        <resources><object id="1" type="model"><mesh><vertices>
        <vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/>
        </vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources>
        <build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 5 0 0"/></build></model>"#;
        let m = parse_3mf_model(xml).unwrap();
        assert_eq!(m.objects[&1].triangles.len(), 1);
        assert_eq!(m.build[0].1[0][3], 5.0);
    }
}
