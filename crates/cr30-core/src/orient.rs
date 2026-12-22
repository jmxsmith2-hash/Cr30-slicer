//! Automatic orientation for the belt.
//!
//! On the CR-30 every layer is tilted at the gantry angle, so "which way is
//! up" works differently from a flat bed. Layers stack along the build
//! direction `b = (0, sin θ, cos θ)` (forward along the belt and up). A face
//! needs support when it points back against `b` more steeply than the
//! support angle allows: `-n·b > sin(support angle)`. With a 45° gantry a
//! flat ceiling (normal straight down) is only 45° from the layers and
//! prints without support, while a face pointing down *and* back towards
//! the nozzle does not.
//!
//! [`best_orientation`] tries the part with each axis and each of its
//! largest flat faces turned down, in eight turns about the vertical, and
//! picks the one that needs the least support while keeping a good footing
//! on the belt and fitting under the gantry and across the belt.

use crate::belt::BeltTransform;
use crate::mesh::Mesh;
use crate::settings::Settings;

/// A rotation (no translation) in the layout [`Mesh::transform`] takes.
pub type Rotation = [[f64; 4]; 3];

/// What one orientation of a part costs and gains.
#[derive(Clone, Copy, Debug)]
pub struct Score {
    /// Area of faces that need support, mm².
    pub support_area: f64,
    /// Area of faces lying on the belt, mm².
    pub contact_area: f64,
    /// Height above the belt, mm.
    pub height: f64,
    cost: f64,
}

/// What [`best_orientation`] advises.
#[derive(Clone, Copy, Debug)]
pub enum Advice {
    /// Turn the part like this.
    Turn(Orientation),
    /// It already stands about as well as it can.
    Keep,
    /// No way round fits across the belt and under the gantry.
    FitsNoWay,
}

#[derive(Clone, Copy, Debug)]
pub struct Orientation {
    /// Turn the part by this to orient it (it still needs placing on the belt).
    pub rotation: Rotation,
    pub before: Score,
    pub after: Score,
}

/// Faces within ~2° of each other count as one flat face.
const SAME_FACE: f64 = 0.9994;
/// Up to this much belt contact earns credit, mm²: beyond that a part
/// holds on well and support matters more.
const CONTACT_GOAL: f64 = 150.0;

struct Tri {
    n: [f64; 3],
    area: f64,
    v: [u32; 3],
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mul(a: &Rotation, b: &Rotation) -> Rotation {
    let mut r = [[0.0; 4]; 3];
    for i in 0..3 {
        for j in 0..3 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

fn turn(m: &Rotation, v: [f64; 3]) -> [f64; 3] {
    [dot([m[0][0], m[0][1], m[0][2]], v), dot([m[1][0], m[1][1], m[1][2]], v), dot([m[2][0], m[2][1], m[2][2]], v)]
}

const IDENTITY: Rotation = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn about_z(deg: f64) -> Rotation {
    let (s, c) = deg.to_radians().sin_cos();
    [[c, -s, 0.0, 0.0], [s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]]
}

/// The rotation turning unit vector `n` onto straight down (-Z).
pub fn face_down(n: [f64; 3]) -> Rotation {
    let cos = -n[2];
    if cos > 1.0 - 1e-12 {
        return IDENTITY;
    }
    if cos < -1.0 + 1e-12 {
        // Pointing straight up: half a turn about X.
        return [[1.0, 0.0, 0.0, 0.0], [0.0, -1.0, 0.0, 0.0], [0.0, 0.0, -1.0, 0.0]];
    }
    // Axis n × (0,0,-1), then Rodrigues.
    let axis = [-n[1], n[0], 0.0];
    let s = (axis[0] * axis[0] + axis[1] * axis[1]).sqrt();
    let k = [axis[0] / s, axis[1] / s, 0.0];
    let t = 1.0 - cos;
    [
        [t * k[0] * k[0] + cos, t * k[0] * k[1] - s * k[2], t * k[0] * k[2] + s * k[1], 0.0],
        [t * k[0] * k[1] + s * k[2], t * k[1] * k[1] + cos, t * k[1] * k[2] - s * k[0], 0.0],
        [t * k[0] * k[2] - s * k[1], t * k[1] * k[2] + s * k[0], t * k[2] * k[2] + cos, 0.0],
    ]
}

fn triangles(mesh: &Mesh) -> Vec<Tri> {
    mesh.triangles
        .iter()
        .filter_map(|t| {
            let (a, b, c) = (mesh.vertices[t[0] as usize], mesh.vertices[t[1] as usize], mesh.vertices[t[2] as usize]);
            let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
            let n = [u[1] * w[2] - u[2] * w[1], u[2] * w[0] - u[0] * w[2], u[0] * w[1] - u[1] * w[0]];
            let l = dot(n, n).sqrt();
            (l > 1e-12).then(|| Tri { n: [n[0] / l, n[1] / l, n[2] / l], area: l * 0.5, v: *t })
        })
        .collect()
}

/// The largest flat faces' normals, biggest first.
fn flat_faces(tris: &[Tri], max: usize) -> Vec<[f64; 3]> {
    let mut groups: Vec<([f64; 3], f64)> = Vec::new();
    for t in tris {
        if let Some(g) = groups.iter_mut().find(|g| dot(g.0, t.n) > SAME_FACE) {
            g.1 += t.area;
        } else if groups.len() < 4096 {
            groups.push((t.n, t.area));
        }
    }
    groups.sort_by(|a, b| b.1.total_cmp(&a.1));
    groups.into_iter().take(max).map(|g| g.0).collect()
}

/// Score the part turned by `r`, or None if it would not fit on the printer.
fn score(mesh: &Mesh, tris: &[Tri], r: &Rotation, s: &Settings, check_fit: bool) -> Option<Score> {
    let t = BeltTransform::new(s.printer.gantry_angle);
    let build = [0.0, t.sin, t.cos];
    let limit = s.process.support_angle.clamp(5.0, 89.0).to_radians().sin();
    let row = |i: usize| [r[i][0], r[i][1], r[i][2]];
    let (rx, rz) = (row(0), row(2));
    let (mut x0, mut x1, mut z0, mut z1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    let zs: Vec<f64> = mesh
        .vertices
        .iter()
        .map(|v| {
            let (x, z) = (dot(rx, *v), dot(rz, *v));
            x0 = x0.min(x);
            x1 = x1.max(x);
            z0 = z0.min(z);
            z1 = z1.max(z);
            z
        })
        .collect();
    if zs.is_empty() {
        return None;
    }
    let height = z1 - z0;
    if check_fit && (x1 - x0 > s.printer.bed_width || height > s.printer.gantry_travel * t.sin) {
        return None;
    }
    let (mut support, mut contact, mut reach) = (0.0, 0.0, 0.0);
    // Faces this close to the belt are held by it (or by the first layers).
    let on_belt = 0.05;
    for tri in tris {
        let n = turn(r, tri.n);
        let mid = tri.v.iter().map(|&i| zs[i as usize]).sum::<f64>() / 3.0 - z0;
        let high = tri.v.iter().map(|&i| zs[i as usize]).fold(f64::MIN, f64::max) - z0;
        if high < on_belt {
            if n[2] < -0.99 {
                contact += tri.area;
            }
            continue;
        }
        // (A face reaching down to the belt still hangs over it above.)
        if -dot(n, build) > limit && mid > s.process.layer_height {
            support += tri.area;
            // Support under a face high above the belt is a tall column:
            // weigh each face by how far up it is (every 10 mm counts as
            // much again as the face itself).
            reach += tri.area * (1.0 + mid / 10.0);
        }
    }
    let footing = CONTACT_GOAL - contact.min(CONTACT_GOAL);
    // Support (by how much of it there'd be), then footing; height only
    // breaks ties.
    let cost = reach + footing + 0.001 * height;
    Some(Score { support_area: support, contact_area: contact, height, cost })
}

/// How the part scores as it is now.
pub fn current_score(mesh: &Mesh, s: &Settings) -> Score {
    let tris = triangles(mesh);
    score(mesh, &tris, &IDENTITY, s, false).unwrap_or(Score { support_area: 0.0, contact_area: 0.0, height: 0.0, cost: 0.0 })
}

/// The best way to stand `mesh` on the belt.
pub fn best_orientation(mesh: &Mesh, s: &Settings) -> Advice {
    let tris = triangles(mesh);
    let Some(before) = score(mesh, &tris, &IDENTITY, s, false) else { return Advice::Keep };
    let mut downs: Vec<[f64; 3]> =
        vec![[0.0, 0.0, -1.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]];
    for n in flat_faces(&tris, 12) {
        if !downs.iter().any(|d| dot(*d, n) > SAME_FACE) {
            downs.push(n);
        }
    }
    let mut best: Option<(Rotation, Score)> = None;
    for d in downs {
        let base = face_down(d);
        for k in 0..8 {
            let r = mul(&about_z(k as f64 * 45.0), &base);
            if let Some(sc) = score(mesh, &tris, &r, s, true) {
                if best.as_ref().is_none_or(|b| sc.cost < b.1.cost - 1e-9) {
                    best = Some((r, sc));
                }
            }
        }
    }
    let fits_now = crate::pipeline::fit_error(&placed(mesh, &IDENTITY, s), s).is_none();
    let Some((rotation, after)) = best else {
        return if fits_now { Advice::Keep } else { Advice::FitsNoWay };
    };
    // Keep the part as it is unless turning it is clearly better.
    if fits_now && before.cost <= after.cost + (0.02 * after.cost).max(1.0) {
        return Advice::Keep;
    }
    Advice::Turn(Orientation { rotation, before, after })
}

/// `mesh` turned by `r` and set on the belt, for checks.
fn placed(mesh: &Mesh, r: &Rotation, s: &Settings) -> Mesh {
    let mut m = mesh.clone();
    m.transform(r);
    m.place_on_belt(s.printer.bed_width);
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An L-shaped bracket: a 40×20 mm base plate with a 20×5 mm upright.
    fn bracket() -> Mesh {
        let mut base = Mesh::cube([40.0, 20.0, 5.0]);
        let mut up = Mesh::cube([5.0, 20.0, 30.0]);
        up.translate([0.0, 0.0, 5.0]);
        let n = base.vertices.len() as u32;
        base.vertices.extend(up.vertices);
        base.triangles.extend(up.triangles.iter().map(|t| [t[0] + n, t[1] + n, t[2] + n]));
        base
    }

    #[test]
    fn face_down_turns_the_normal_onto_minus_z() {
        for n in [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [0.6, 0.0, 0.8], [0.36, -0.48, 0.8]] {
            let r = face_down(n);
            let d = turn(&r, n);
            assert!((d[2] + 1.0).abs() < 1e-9 && d[0].abs() < 1e-9 && d[1].abs() < 1e-9, "{n:?} -> {d:?}");
        }
    }

    #[test]
    fn a_cube_on_the_belt_stays_put() {
        let mut m = Mesh::cube([20.0, 20.0, 20.0]);
        m.place_on_belt(200.0);
        assert!(matches!(best_orientation(&m, &Settings::default()), Advice::Keep));
    }

    /// Upside down, a bracket stands on its 5 × 20 mm upright with the base
    /// plate on top. On a belt that plate needs no support (it grows forward
    /// along the gantry at 45°, layer on layer), but 100 mm² is a poor footing:
    /// it is laid on a big flat face instead.
    #[test]
    fn an_upside_down_bracket_gets_a_better_footing() {
        let s = Settings::default();
        let mut m = bracket();
        m.rotate(0, 180.0);
        m.place_on_belt(s.printer.bed_width);
        let Advice::Turn(o) = best_orientation(&m, &s) else { panic!("should turn it") };
        assert!(o.before.support_area < 1.0 && (o.before.contact_area - 100.0).abs() < 1.0, "{:?}", o.before);
        assert!(o.after.support_area < 1.0, "{:?}", o.after);
        assert!(o.after.contact_area >= CONTACT_GOAL, "{:?}", o.after);
        let turned = placed(&m, &o.rotation, &s);
        assert!(crate::pipeline::fit_error(&turned, &s).is_none());
        let again = best_orientation(&turned, &s);
        assert!(matches!(again, Advice::Keep), "{again:?}");
    }

    /// A ramp standing on its edge with its 28 × 30 mm slope facing down
    /// and back towards the nozzle: that slope needs support on a belt.
    /// Turned, it rests on a flat face and needs none.
    #[test]
    fn an_overhanging_ramp_is_turned() {
        let s = Settings::default();
        // Cross-section in (y, z): a = (0, 20), b = (20, 20), c = (20, 0);
        // the slope c-a faces (0, -1, -1).
        let (x0, x1) = (0.0, 30.0);
        let p = |x: f64, y: f64, z: f64| [x, y, z];
        let (a0, b0, c0) = (p(x0, 0.0, 20.0), p(x0, 20.0, 20.0), p(x0, 20.0, 0.0));
        let (a1, b1, c1) = (p(x1, 0.0, 20.0), p(x1, 20.0, 20.0), p(x1, 20.0, 0.0));
        let soup = [
            [a0, c0, b0], [a1, b1, c1],            // ends
            [a0, b0, b1], [a0, b1, a1],            // top
            [b0, c0, c1], [b0, c1, b1],            // back
            [c0, a0, a1], [c0, a1, c1],            // slope
        ];
        let soup: Vec<[[f64; 3]; 3]> = soup.iter().map(|t| [t[0], t[2], t[1]]).collect(); // outward normals
        let mut m = Mesh::from_soup(&soup);
        assert_eq!(m.open_edges(), 0);
        m.place_on_belt(s.printer.bed_width);
        let Advice::Turn(o) = best_orientation(&m, &s) else { panic!("should turn it") };
        assert!(o.before.support_area > 500.0, "{:?}", o.before);
        assert!(o.after.support_area < 1.0, "{:?}", o.after);
        assert!(o.after.contact_area >= CONTACT_GOAL, "{:?}", o.after);
    }

    /// A face pointing down and back towards the nozzle needs support on
    /// the belt; one pointing straight down (a flat ceiling) does not.
    #[test]
    fn belt_overhang_rule() {
        let s = Settings::default();
        let tri = |n: [f64; 3]| Tri { n, area: 1.0, v: [0, 1, 2] };
        let m = Mesh { vertices: vec![[0.0, 0.0, 5.0], [1.0, 0.0, 5.0], [0.0, 1.0, 5.0], [0.0, 0.0, 0.0]], triangles: vec![] };
        let h = std::f64::consts::FRAC_1_SQRT_2;
        let ceiling = score(&m, &[tri([0.0, 0.0, -1.0])], &IDENTITY, &s, false).unwrap();
        let back = score(&m, &[tri([0.0, -h, -h])], &IDENTITY, &s, false).unwrap();
        assert_eq!(ceiling.support_area, 0.0);
        assert_eq!(back.support_area, 1.0);
    }

    /// A part too big every way round is reported, not called fine.
    #[test]
    fn a_part_too_big_every_way_is_reported() {
        let s = Settings::default();
        let mut m = Mesh::cube([220.0, 110.0, 220.0]);
        m.place_on_belt(s.printer.bed_width);
        assert!(matches!(best_orientation(&m, &s), Advice::FitsNoWay));
    }

    /// Parts too tall for the gantry are laid down.
    #[test]
    fn a_too_tall_part_is_laid_down() {
        let s = Settings::default();
        let mut m = Mesh::cube([10.0, 10.0, 220.0]);
        m.place_on_belt(s.printer.bed_width);
        assert!(crate::pipeline::fit_error(&m, &s).is_some());
        let Advice::Turn(o) = best_orientation(&m, &s) else { panic!("must lie down") };
        let turned = placed(&m, &o.rotation, &s);
        assert!(crate::pipeline::fit_error(&turned, &s).is_none(), "{:?}", turned.bounds());
    }
}
