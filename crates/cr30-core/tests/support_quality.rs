//! How well supports hold things up, measured on the sliced toolpaths.
//!
//! On a belt printer every layer is printed onto the layer before it, offset
//! along the layer normal. For each layer this works out which printed
//! plastic has nothing under it (neither the previous layer nor support):
//!
//! - part on air: area of the part's layer region with nothing beneath it,
//! - support on air: support plastic with nothing beneath it,
//!
//! both as a volume (area × layer height), plus the support plastic used.
//!
//! `cargo test --release -p cr30-core --test support_quality -- --ignored --nocapture`
//! prints the table; the non-ignored test guards the main numbers.

use cr30_core::belt::BeltTransform;
use cr30_core::geom::{self, Shapes};
use cr30_core::paths::{ExtrusionPath, Role};
use cr30_core::settings::{Settings, SupportStyle};
use cr30_core::slice::{slice_plan, LayerPlan, MachineMesh};
use cr30_core::{pipeline, Mesh};
use i_overlay::core::fill_rule::FillRule;

type Tri = [[f64; 3]; 3];

/// Surface of revolution around the world Z axis through `profile`
/// (radius, height) points, closed at both ends if a radius is 0.
fn revolve(profile: &[(f64, f64)], n: usize) -> Vec<Tri> {
    let mut tris = Vec::new();
    let pt = |r: f64, z: f64, k: usize| {
        let a = k as f64 / n as f64 * std::f64::consts::TAU;
        [r * a.cos(), r * a.sin(), z]
    };
    for w in profile.windows(2) {
        let ((r0, z0), (r1, z1)) = (w[0], w[1]);
        for k in 0..n {
            let (a, b, c, d) = (pt(r0, z0, k), pt(r0, z0, k + 1), pt(r1, z1, k + 1), pt(r1, z1, k));
            if r0 > 1e-9 {
                tris.push([a, b, c]);
            }
            if r1 > 1e-9 {
                tris.push([a, c, d]);
            }
        }
    }
    tris
}

fn mesh_of(tris: &[Tri]) -> Mesh {
    Mesh::from_soup(tris)
}

/// The test shapes: (name, mesh in world coordinates).
pub fn shapes() -> Vec<(&'static str, Mesh)> {
    let mut v = Vec::new();
    v.push(("sphere r15", Mesh::sphere(15.0, 64)));
    // Cylinder lying across the belt (axis along X).
    let mut across = Mesh::cylinder(12.0, 40.0, 64);
    across.rotate(1, 90.0);
    v.push(("cylinder across belt", across));
    // Cylinder lying along the belt (axis along Y).
    let mut along = Mesh::cylinder(12.0, 40.0, 64);
    along.rotate(0, 90.0);
    v.push(("cylinder along belt", along));
    // Cone standing on its tip.
    v.push(("cone on its tip", mesh_of(&revolve(&[(0.0, 0.0), (15.0, 25.0), (0.0, 25.0)], 64))));
    // Hollow vase lying on its side: a tube, 3 mm wall, closed bottom.
    let mut vase = mesh_of(&revolve(&[(0.0, 0.0), (14.0, 0.0), (14.0, 50.0), (11.0, 50.0), (11.0, 3.0), (0.0, 3.0)], 64));
    vase.rotate(0, 90.0);
    v.push(("vase on its side", vase));
    // Upright round vase with an inner cone roof (a hollow cylinder whose
    // cavity is capped by a cone, like the round brick vase).
    v.push((
        "vase with cone roof",
        mesh_of(&revolve(
            &[(0.0, 0.0), (15.0, 0.0), (15.0, 40.0), (0.0, 40.0), (0.0, 30.0), (12.0, 20.0), (12.0, 2.0), (0.0, 2.0)],
            64,
        )),
    ));
    // T: a pillar with arms sticking out across the belt.
    let mut t = Mesh::cube([10.0, 10.0, 25.0]);
    let mut arms = Mesh::cube([40.0, 10.0, 5.0]);
    arms.translate([-15.0, 0.0, 20.0]);
    t.append(&arms);
    v.push(("T, arms across", t));
    // Shelf sticking out backwards (towards the part already printed).
    let mut back = Mesh::cube([10.0, 10.0, 25.0]);
    let mut shelf = Mesh::cube([10.0, 20.0, 5.0]);
    shelf.translate([0.0, 10.0, 20.0]);
    back.append(&shelf);
    back.rotate(2, 180.0);
    v.push(("shelf facing back", back));
    // Vase on a narrower foot: a level ledge all the way round.
    v.push((
        "vase on a foot",
        mesh_of(&revolve(&[(0.0, 0.0), (8.0, 0.0), (8.0, 10.0), (18.0, 10.0), (18.0, 30.0), (0.0, 30.0)], 64)),
    ));
    v.push(("plain box", Mesh::cube([20.0, 20.0, 20.0])));
    v
}

/// Offset with round joins (exact growing and shrinking by a disc).
fn off(shapes: &Shapes, d: f64) -> Shapes {
    use i_overlay::mesh::float::outline::offset::OutlineOffset;
    use i_overlay::mesh::float::style::{LineJoin, OutlineStyle};
    if shapes.is_empty() || d.abs() < 1e-9 {
        return shapes.clone();
    }
    shapes.outline(&OutlineStyle::new(d).line_join(LineJoin::Round(0.05)))
}

fn open_(shapes: &Shapes, d: f64) -> Shapes {
    off(&off(shapes, -d), d)
}

fn stroke(p: &ExtrusionPath) -> Vec<Vec<[f64; 2]>> {
    let n = p.points.len();
    let segs = if p.closed { n } else { n.saturating_sub(1) };
    let mut out = Vec::with_capacity(segs);
    for j in 0..segs {
        let a = p.points[j];
        let b = p.points[(j + 1) % n];
        let d = geom::dist(a, b);
        if d < 1e-6 {
            continue;
        }
        let r = p.segment_width(j) * 0.5;
        let (ux, uy) = ((b[0] - a[0]) / d, (b[1] - a[1]) / d);
        let (nx, ny) = (-uy * r, ux * r);
        out.push(vec![[a[0] - nx, a[1] - ny], [b[0] - nx, b[1] - ny], [b[0] + nx, b[1] + ny], [a[0] + nx, a[1] + ny]]);
        // round joints, so the outline has no notches
        out.push((0..12).map(|k| {
            let t = k as f64 / 12.0 * std::f64::consts::TAU;
            [b[0] + r * t.cos(), b[1] + r * t.sin()]
        }).collect());
    }
    out
}

fn material(paths: &[ExtrusionPath], keep: impl Fn(Role) -> bool) -> Shapes {
    let quads: Vec<Vec<[f64; 2]>> = paths.iter().filter(|p| keep(p.role)).flat_map(stroke).collect();
    if quads.is_empty() {
        return Vec::new();
    }
    geom::from_contours(&quads, FillRule::NonZero)
}

fn is_support(r: Role) -> bool {
    matches!(r, Role::Support | Role::SupportInterface)
}

#[derive(Debug, Default, Clone)]
pub struct Quality {
    /// Layers with more than 1 mm² of part on air: (layer, mm², Y range).
    pub worst: Vec<(usize, f64, f64, f64)>,
    /// Part plastic printed on air, mm³.
    pub part_air: f64,
    /// Support plastic printed on air, mm³ (gaps up to 2.8 mm count as bridged).
    pub support_air: f64,
    /// Of that, support body (columns, branches) rather than interface.
    pub body_air: f64,
    /// Support plastic, mm of filament.
    pub support_filament: f64,
    /// Belt covered by supports, mm².
    pub grip: f64,
    pub layers: usize,
    pub time_s: f64,
}

pub fn measure(mesh: &Mesh, s: &Settings) -> Quality {
    let mut m = mesh.clone();
    m.place_on_belt(s.printer.bed_width);
    let r = pipeline::slice(&m, s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let w = s.process.line_width;
    // Overhang a line can take without sagging: half its width.
    let allow = 0.5 * w;
    let belt = vec![vec![vec![[-1e4, -1e4], [1e4, -1e4], [1e4, w], [-1e4, w]]]];
    // Part region: the slicer's own outline of each layer, from the same mesh
    // sliced at the same belt positions.
    let plan: Vec<LayerPlan> =
        r.layers.iter().map(|l| LayerPlan { lo: r.z_origin + l.z - l.step * 0.5, step: l.step, height: l.height }).collect();
    let slices = slice_plan(&MachineMesh::new(&m, &t), &plan);
    let regions: Vec<(Shapes, Shapes)> =
        r.layers.iter().zip(&slices).map(|(l, sl)| (sl.shapes.clone(), material(&l.paths, is_support))).collect();
    let mut q = Quality { layers: r.layers.len(), time_s: r.stats.time_s, ..Default::default() };
    for j in 1..r.layers.len() {
        let (l0, l1) = (&r.layers[j - 1], &r.layers[j]);
        let ns = t.normal_shift_dz(l1.z - l0.z);
        let (part0, sup0) = &regions[j - 1];
        let (part1, sup1) = &regions[j];
        let base = off(&geom::translate(&geom::union(part0, sup0), 0.0, ns), allow);
        let base = geom::union(&base, &belt);
        let h = l1.height;
        let air = open_(&geom::difference(part1, &base), 0.05);
        let a = geom::shapes_area(&air);
        q.part_air += a * h;
        if a > 1.0 {
            let b = geom::bbox(&air);
            q.worst.push((j, a, b.min[1], b.max[1]));
        }
        // Support lines may bridge the gaps between the sparse lines below.
        let close = 1.4;
        let sup0c = off(&off(sup0, close), -close);
        let base_s = geom::union(&off(&geom::translate(&geom::union(part0, &sup0c), 0.0, ns), allow), &belt);
        let sair = open_(&geom::difference(sup1, &base_s), 0.05);
        let a = geom::shapes_area(&sair);
        q.support_air += a * h;
        let body1 = material(&l1.paths, |r| r == Role::Support);
        q.body_air += geom::shapes_area(&open_(&geom::difference(&body1, &base_s), 0.05)) * h;
        if a > 1.0 && std::env::var("WHAT").as_deref() == Ok("sup") {
            let b = geom::bbox(&sair);
            // which roles lie in the floating area
            let roles: std::collections::BTreeSet<String> = l1.paths.iter().filter(|p| is_support(p.role) && p.points.iter().any(|q| geom::point_in_shapes(&off(&sair, 0.3), *q))).map(|p| format!("{:?}", p.role)).collect();
            q.worst.push((j, a, b.min[1], b.max[1]));
            eprintln!("sup layer {j}: {a:.1} mm² Y {:.1}..{:.1} X {:.1}..{:.1} islands {} roles {:?}", b.min[1], b.max[1], b.min[0], b.max[0], sair.len(), roles);
        }
    }
    let fil_area = std::f64::consts::PI * (s.printer.filament_diameter * 0.5).powi(2);
    for l in &r.layers {
        for p in l.paths.iter().filter(|p| is_support(p.role)) {
            q.support_filament += p.length() * p.width * l.height / fil_area;
        }
        let low = geom::intersection(&material(&l.paths, is_support), &vec![vec![vec![[-1e4, 0.0], [1e4, 0.0], [1e4, 0.3], [-1e4, 0.3]]]]);
        q.grip += geom::shapes_area(&low) / 0.3 * l.step;
    }
    q
}

fn settings(style: Option<SupportStyle>) -> Settings {
    let mut s = Settings::default();
    s.process.support_enabled = style.is_some();
    if let Some(st) = style {
        s.process.support_style = st;
    }
    s
}

#[test]
#[ignore]
fn support_quality_table() {
    println!("{:<22} {:>6} | {:>9} | {:>9} {:>9} {:>9} {:>7} {:>6} | {:>9} {:>9} {:>9} {:>7} {:>6}", "shape", "layers", "none:air", "grid:air", "sup air", "body air", "sup mm", "grip", "tree:air", "sup air", "body air", "sup mm", "grip");
    for (name, m) in shapes() {
        let none = measure(&m, &settings(None));
        let g = measure(&m, &settings(Some(SupportStyle::Grid)));
        let tr = measure(&m, &settings(Some(SupportStyle::Tree)));
        println!(
            "{:<22} {:>6} | {:>9.1} | {:>9.1} {:>9.1} {:>9.1} {:>7.0} {:>6.0} | {:>9.1} {:>9.1} {:>9.1} {:>7.0} {:>6.0}",
            name, none.layers, none.part_air, g.part_air, g.support_air, g.body_air, g.support_filament, g.grip, tr.part_air, tr.support_air, tr.body_air, tr.support_filament, tr.grip
        );
    }
}

#[test]
#[ignore]
fn where_is_the_air() {
    let name = std::env::var("SHAPE").unwrap_or("vase on its side".into());
    let style = match std::env::var("STYLE").as_deref() { Ok("grid") => Some(SupportStyle::Grid), Ok("tree") => Some(SupportStyle::Tree), _ => None };
    let (_, m) = shapes().into_iter().find(|s| s.0 == name).unwrap();
    let q = measure(&m, &settings(style));
    println!("{name}: {:.1} mm³ part on air over {} layers", q.part_air, q.worst.len());
    for (j, a, y0, y1) in q.worst.iter().take(30) {
        println!("layer {j:>4}: {a:>7.1} mm²  Y {y0:.1}..{y1:.1}");
    }
}





/// Supports must hold up an underside that starts in mid-air and curves
/// outward every layer, and the support itself must stack.
#[test]
fn supports_hold_up_curved_undersides() {
    let mut across = Mesh::cylinder(8.0, 16.0, 48);
    across.rotate(1, 90.0);
    let cone = mesh_of(&revolve(&[(0.0, 0.0), (9.0, 14.0), (0.0, 14.0)], 48));
    for (name, m) in [("cylinder across belt", across), ("cone on its tip", cone)] {
        let none = measure(&m, &settings(None));
        assert!(none.part_air > 5.0, "{name}: the test shape should need support ({:.1} mm³)", none.part_air);
        for style in [SupportStyle::Grid, SupportStyle::Tree] {
            let q = measure(&m, &settings(Some(style)));
            assert!(q.part_air < 0.5, "{name} {style:?}: {:.1} mm³ of the part prints on air", q.part_air);
            assert!(q.body_air < 3.0, "{name} {style:?}: {:.1} mm³ of support body prints on air", q.body_air);
        }
    }
}

/// How much of the ring `r0..r1` around the part's axis has support within
/// `reach` mm, looking only at supports in the 5 mm under the ledge at `z`.
fn ledge_cover(mesh: &Mesh, s: &Settings, r0: f64, r1: f64, z: f64) -> f64 {
    let mut m = mesh.clone();
    m.place_on_belt(s.printer.bed_width);
    let b = m.vertices.iter().fold([f64::MAX, f64::MIN, f64::MAX, f64::MIN], |b, v| {
        [b[0].min(v[0] as f64), b[1].max(v[0] as f64), b[2].min(v[1] as f64), b[3].max(v[1] as f64)]
    });
    let c = [(b[0] + b[1]) * 0.5, (b[2] + b[3]) * 0.5];
    let r = pipeline::slice(&m, s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let mut pts: Vec<[f64; 2]> = Vec::new();
    for l in &r.layers {
        for p in l.paths.iter().filter(|p| is_support(p.role)) {
            let n = p.points.len();
            for j in 0..if p.closed { n } else { n - 1 } {
                let (a, e) = (p.points[j], p.points[(j + 1) % n]);
                let k = (geom::dist(a, e) / 0.5).ceil().max(1.0) as usize;
                for q in 0..=k {
                    let f = q as f64 / k as f64;
                    let w = t.machine_to_world([a[0] + (e[0] - a[0]) * f, a[1] + (e[1] - a[1]) * f, r.z_origin + l.z]);
                    if w[2] > z - 5.0 && w[2] < z + 0.5 {
                        pts.push([w[0], w[1]]);
                    }
                }
            }
        }
    }
    let (mut hit, mut all) = (0usize, 0usize);
    let n = r1.ceil() as i32;
    for ix in -n..=n {
        for iy in -n..=n {
            let d = ((ix * ix + iy * iy) as f64).sqrt();
            if d < r0 || d > r1 {
                continue;
            }
            all += 1;
            let q = [c[0] + ix as f64, c[1] + iy as f64];
            hit += pts.iter().any(|p| geom::dist(*p, q) < 2.5) as usize;
        }
    }
    hit as f64 / all as f64
}

/// A level underside needs support at the default threshold, on any gantry
/// angle, all the way round: it used to print in mid-air.
#[test]
fn level_undersides_are_supported() {
    let (_, vase) = shapes().into_iter().find(|s| s.0 == "vase on a foot").unwrap();
    for angle in [35.0, 44.2, 45.0] {
        for style in [SupportStyle::Grid, SupportStyle::Tree] {
            let mut s = settings(Some(style));
            s.printer.gantry_angle = angle;
            let c = ledge_cover(&vase, &s, 10.0, 17.0, 10.0);
            assert!(c > 0.95, "{style:?} at {angle}°: only {:.0}% of the ledge is supported", c * 100.0);
        }
    }
}

/// Plain vertical walls hold themselves up, whichever way they face.
#[test]
fn vertical_walls_get_no_support() {
    let boxy = Mesh::cube([20.0, 20.0, 20.0]);
    let mut turned = Mesh::cube([20.0, 20.0, 20.0]);
    turned.rotate(2, 45.0);
    for (name, m) in [("box", boxy), ("turned box", turned), ("cylinder", Mesh::cylinder(10.0, 20.0, 64))] {
        for angle in [35.0, 44.2, 45.0] {
            for style in [SupportStyle::Grid, SupportStyle::Tree] {
                let mut s = settings(Some(style));
                s.printer.gantry_angle = angle;
                let q = measure(&m, &s);
                assert!(q.support_filament < 1.0, "{name} {style:?} at {angle}°: {:.0} mm of support", q.support_filament);
            }
        }
    }
}

/// Supports must stand firmly on the belt and be thick enough not to be
/// knocked over: a real print failed on six bare posts under a 118 mm base.
#[test]
fn supports_stand_firmly() {
    let get = |n: &str| shapes().into_iter().find(|s| s.0 == n).unwrap().1;
    for style in [SupportStyle::Grid, SupportStyle::Tree] {
        // the ledge is about 800 mm²; the old trees gripped 5 mm² of belt here
        let q = measure(&get("vase on a foot"), &settings(Some(style)));
        assert!(q.grip > 600.0, "{style:?}: supports grip only {:.0} mm² of belt", q.grip);
        assert!(q.part_air < 0.5 && q.body_air < 5.0, "{style:?}: {:.1} / {:.1} mm³ on air", q.part_air, q.body_air);
        // inside a cavity supports stand on the model's own floor
        let q = measure(&get("vase with cone roof"), &settings(Some(style)));
        assert!(q.support_filament > 100.0, "{style:?}: nothing holds up the roof inside");
        assert!(q.part_air < 0.5 && q.body_air < 2.0, "{style:?}: {:.1} / {:.1} mm³ on air", q.part_air, q.body_air);
    }
}

/// The posts, not only the sheet on top of them, reach every part of a wide
/// level underside.
#[test]
fn posts_stand_under_the_whole_underside() {
    // a 60 mm table top on one leg
    let mut m = Mesh::cube([8.0, 8.0, 20.0]);
    m.translate([26.0, 26.0, 0.0]);
    let mut top = Mesh::cube([60.0, 60.0, 3.0]);
    top.translate([0.0, 0.0, 20.0]);
    m.append(&top);
    m.place_on_belt(200.0);
    for style in [SupportStyle::Grid, SupportStyle::Tree] {
        let r = pipeline::slice(&m, &settings(Some(style)), &|_, _| {}).unwrap();
        let t = BeltTransform::new(r.gantry_angle);
        // support plastic halfway up, in world coordinates
        let mut pts: Vec<[f64; 2]> = Vec::new();
        for l in &r.layers {
            for p in l.paths.iter().filter(|p| p.role == Role::Support) {
                let n = p.points.len();
                for j in 0..if p.closed { n } else { n - 1 } {
                    let (a, e) = (p.points[j], p.points[(j + 1) % n]);
                    let k = geom::dist(a, e).ceil().max(1.0) as usize;
                    for f in (0..=k).map(|f| f as f64 / k as f64) {
                        let q = t.machine_to_world([a[0] + (e[0] - a[0]) * f, a[1] + (e[1] - a[1]) * f, r.z_origin + l.z]);
                        if (q[2] - 14.0).abs() < 1.5 {
                            pts.push([q[0], q[1]]);
                        }
                    }
                }
            }
        }
        let b = m.bounds();
        let mut worst = 0.0f64;
        for i in 0..=11 {
            for j in 0..=11 {
                let q = [b.min[0] as f64 + 2.5 + i as f64 * 5.0, b.min[1] as f64 + 2.5 + j as f64 * 5.0];
                worst = worst.max(pts.iter().map(|p| geom::dist(*p, q)).fold(f64::MAX, f64::min));
            }
        }
        assert!(worst < 12.0, "{style:?}: a spot under the table is {worst:.1} mm from the nearest post");
    }
}

/// One support structure: support plastic connected from layer to layer.
#[derive(Debug, Default, Clone)]
pub struct Structure {
    /// Belt it stands on, mm².
    pub grip: f64,
    /// Highest point above the belt, mm (world).
    pub height: f64,
    /// Support plastic, mm³.
    pub volume: f64,
    /// Stands on the part (a cavity floor or a lower surface), not the belt.
    pub on_part: bool,
}

/// Support structures, traced through the layers. With `body_only` the
/// interface sheet under the part is left out, so posts that only meet
/// through that sheet count as separate structures: the sheet is printed
/// last, as each post reaches the part, and braces nothing while the post
/// grows.
pub fn structures(mesh: &Mesh, s: &Settings, body_only: bool) -> Vec<Structure> {
    let mut m = mesh.clone();
    m.place_on_belt(s.printer.bed_width);
    let r = pipeline::slice(&m, s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let w = s.process.line_width;
    let plan: Vec<LayerPlan> =
        r.layers.iter().map(|l| LayerPlan { lo: r.z_origin + l.z - l.step * 0.5, step: l.step, height: l.height }).collect();
    let slices = slice_plan(&MachineMesh::new(&m, &t), &plan);
    let keep = |ro: Role| if body_only { ro == Role::Support } else { is_support(ro) };
    let band = vec![vec![vec![[-1e4, -1e4], [1e4, -1e4], [1e4, 0.3], [-1e4, 0.3]]]];
    // islands of every layer, and union-find over all of them
    let mut islands: Vec<Vec<Shapes>> = Vec::new();
    let mut first: Vec<usize> = Vec::new();
    let mut n = 0;
    for l in &r.layers {
        let mat = material(&l.paths, keep);
        first.push(n);
        n += mat.len();
        islands.push(mat.into_iter().map(|sh| vec![sh]).collect());
    }
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(p: &mut Vec<usize>, mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    let mut stat = vec![Structure::default(); n];
    for j in 0..r.layers.len() {
        let l = &r.layers[j];
        let ns = if j > 0 { t.normal_shift_dz(l.z - r.layers[j - 1].z) } else { 0.0 };
        let below: Vec<Shapes> = if j > 0 {
            islands[j - 1].iter().map(|b| off(&geom::translate(b, 0.0, ns), 0.5 * w)).collect()
        } else {
            Vec::new()
        };
        let part_below = if j > 0 { off(&geom::translate(&slices[j - 1].shapes, 0.0, ns), 0.5 * w) } else { Vec::new() };
        for (k, isl) in islands[j].iter().enumerate() {
            let id = first[j] + k;
            let st = &mut stat[id];
            st.grip = geom::shapes_area(&geom::intersection(isl, &band)) / 0.3 * l.step;
            st.volume = geom::shapes_area(isl) * l.height;
            st.height = geom::bbox(isl).max[1] * t.sin;
            st.on_part = !part_below.is_empty() && !geom::intersection(isl, &part_below).is_empty();
            for (kb, b) in below.iter().enumerate() {
                if !geom::intersection(isl, b).is_empty() {
                    let (a, c) = (find(&mut parent, id), find(&mut parent, first[j - 1] + kb));
                    parent[a] = c;
                }
            }
        }
    }
    let mut out: std::collections::BTreeMap<usize, Structure> = Default::default();
    for id in 0..n {
        let root = find(&mut parent, id);
        let e = out.entry(root).or_default();
        e.grip += stat[id].grip;
        e.volume += stat[id].volume;
        e.height = e.height.max(stat[id].height);
        e.on_part |= stat[id].on_part;
    }
    let mut v: Vec<Structure> = out.into_values().filter(|s| s.volume > 0.5).collect();
    v.sort_by(|a, b| b.volume.total_cmp(&a.volume));
    v
}

#[test]
#[ignore]
fn structure_table() {
    let mut list = shapes();
    // the failed print: a 118 mm vase on a 60 mm foot
    list.push(("big vase on a foot", mesh_of(&revolve(&[(0.0, 0.0), (30.0, 0.0), (30.0, 6.0), (59.0, 6.0), (59.0, 40.0), (0.0, 40.0)], 96))));
    let only = std::env::var("SHAPE").ok();
    for (name, m) in list {
        if only.as_ref().is_some_and(|o| o != name) { continue; }
        for style in [SupportStyle::Grid, SupportStyle::Tree] {
            for body_only in [false, true] {
                let v = structures(&m, &settings(Some(style)), body_only);
                if v.is_empty() { continue; }
                let free = v.iter().filter(|s| s.grip < 1.0 && !s.on_part).count();
                // worst stance: least belt per mm of height, among belt-standing ones
                let worst = v.iter().filter(|s| s.grip >= 1.0).map(|s| (s.grip / s.height.max(1.0), s.grip, s.height)).min_by(|a, b| a.0.total_cmp(&b.0));
                println!("{name:<22} {style:?} {} structures {:>3}  floating {free:>2}  on part {:>2}  grip total {:>6.0}  worst grip/height {:?}",
                    if body_only { "posts" } else { "all  " }, v.len(), v.iter().filter(|s| s.on_part).count(), v.iter().map(|s| s.grip).sum::<f64>(), worst.map(|w| format!("{:.1} ({:.0} mm² × {:.0} mm)", w.0, w.1, w.2)));
            }
        }
    }
}

/// Every support structure stands on the belt or on the part by itself, and
/// stands wide enough for its height. Checked on the posts alone, without
/// the interface sheet under the part: a print failed on six thin posts
/// (96 mm² of belt) because a check counted that sheet as holding them up.
#[test]
fn supports_stand_without_their_sheet() {
    let pick = ["vase on a foot", "T, arms across", "shelf facing back", "cone on its tip"];
    for (name, m) in shapes().into_iter().filter(|s| pick.contains(&s.0)) {
        for style in [SupportStyle::Grid, SupportStyle::Tree] {
            let v = structures(&m, &settings(Some(style)), true);
            assert!(!v.is_empty(), "{name} {style:?}: no support");
            for st in &v {
                assert!(st.grip >= 1.0 || st.on_part, "{name} {style:?}: a support structure stands on nothing: {st:?}");
                if !st.on_part {
                    // at least ~4 mm² of belt per mm of height
                    assert!(st.grip >= 4.0 * st.height, "{name} {style:?}: {:.0} mm² of belt under a {:.0} mm support", st.grip, st.height);
                }
            }
        }
    }
}

/// Supports standing on the model get a warning; ones on the belt don't.
#[test]
fn warns_about_supports_on_the_model() {
    let on_model = |name: &str, style: SupportStyle| {
        let mut m = shapes().into_iter().find(|s| s.0 == name).unwrap().1;
        m.place_on_belt(200.0);
        let r = pipeline::slice(&m, &settings(Some(style)), &|_, _| {}).unwrap();
        r.warnings.iter().any(|w| w.contains("stand on the model"))
    };
    for style in [SupportStyle::Grid, SupportStyle::Tree] {
        for name in ["vase with cone roof", "vase on its side"] {
            assert!(on_model(name, style), "{style:?}: no warning for the supports inside {name}");
        }
        for name in ["sphere r15", "cylinder across belt", "vase on a foot", "cone on its tip"] {
            assert!(!on_model(name, style), "{style:?}: {name} warns, but its supports stand on the belt");
        }
    }
    // The limit is per object: a batch of a part whose supports barely touch
    // it (here a cone's tip, 2.7 mm³ with trees) once warned past 2 copies.
    let mut cone = shapes().into_iter().find(|s| s.0 == "cone on its tip").unwrap().1;
    cone.place_on_belt(200.0);
    let mut s = settings(Some(SupportStyle::Tree));
    s.process.copies = 4;
    let r = pipeline::slice(&cone, &s, &|_, _| {}).unwrap();
    assert!(!r.warnings.iter().any(|w| w.contains("stand on the model")), "4 copies warn");
}


/// A `size` mm block with a round hole of diameter `d` through it, along the
/// world axis `axis` (0 across the belt, 1 along it, 2 up).
pub fn holed_block(size: f64, d: f64, axis: usize) -> Mesh {
    let n = 64;
    let h = size * 0.5;
    let ring = |k: usize| -> ([f64; 2], [f64; 2]) {
        let a = k as f64 / n as f64 * std::f64::consts::TAU;
        let (c, s) = (a.cos(), a.sin());
        let m = c.abs().max(s.abs());
        ([h * c / m, h * s / m], [d * 0.5 * c, d * 0.5 * s])
    };
    let p3 = |q: [f64; 2], z: f64| -> [f64; 3] { [q[0] + h, q[1] + h, z] };
    let mut tris: Vec<Tri> = Vec::new();
    for k in 0..n {
        let ((o0, i0), (o1, i1)) = (ring(k), ring((k + 1) % n));
        // outer wall, hole wall, both caps
        tris.push([p3(o0, 0.0), p3(o1, 0.0), p3(o1, size)]);
        tris.push([p3(o0, 0.0), p3(o1, size), p3(o0, size)]);
        tris.push([p3(i0, 0.0), p3(i1, size), p3(i1, 0.0)]);
        tris.push([p3(i0, 0.0), p3(i0, size), p3(i1, size)]);
        tris.push([p3(o0, 0.0), p3(i1, 0.0), p3(o1, 0.0)]);
        tris.push([p3(o0, 0.0), p3(i0, 0.0), p3(i1, 0.0)]);
        tris.push([p3(o0, size), p3(o1, size), p3(i1, size)]);
        tris.push([p3(o0, size), p3(i1, size), p3(i0, size)]);
    }
    let mut m = mesh_of(&tris);
    match axis {
        0 => m.rotate(1, 90.0),
        1 => m.rotate(0, 90.0),
        _ => {}
    }
    m
}

#[test]
#[ignore]
fn hole_table() {
    for axis in [0usize, 1] {
        for d in [3.0, 6.0, 10.0, 16.0] {
            let m = holed_block(24.0, d, axis);
            let none = measure(&m, &settings(None));
            let g = measure(&m, &settings(Some(SupportStyle::Grid)));
            let tr = measure(&m, &settings(Some(SupportStyle::Tree)));
            println!("hole {d:>4} mm {}: open edges {} | no support: part air {:.1} | grid {:.0} mm (air {:.1}) | tree {:.0} mm (air {:.1})",
                if axis == 0 { "across belt" } else { "along belt " }, m.open_edges(), none.part_air, g.support_filament, g.part_air, tr.support_filament, tr.part_air);
        }
    }
}

#[test]
#[ignore]
fn skip_gap_table() {
    let with = |st: SupportStyle, gap: f64| { let mut s = settings(Some(st)); s.process.support_skip_gap = gap; s };
    let mut list: Vec<(String, Mesh)> = Vec::new();
    for d in [3.0, 6.0, 10.0, 16.0] { list.push((format!("hole {d} across"), holed_block(24.0, d, 0))); }
    for (n, m) in shapes() { if ["vase on a foot", "vase with cone roof", "T, arms across", "sphere r15", "vase on its side"].contains(&n) { list.push((n.to_string(), m)); } }
    for (name, m) in list {
        for st in [SupportStyle::Grid, SupportStyle::Tree] {
            let a = measure(&m, &with(st, 0.0));
            let b = measure(&m, &with(st, 7.0));
            println!("{name:<22} {st:?}: support {:>5.0} -> {:>5.0} mm, part air {:.1} -> {:.1}, grip {:.0} -> {:.0}", a.support_filament, b.support_filament, a.part_air, b.part_air, a.grip, b.grip);
        }
    }
}

/// With the gap setting on, small holes get no support inside them, and
/// supports standing on the belt or under a tall cavity roof stay.
#[test]
fn small_holes_can_skip_support() {
    let with = |gap: f64| {
        let mut s = settings(Some(SupportStyle::Grid));
        s.process.support_skip_gap = gap;
        s
    };
    let hole = holed_block(24.0, 4.0, 0);
    assert!(measure(&hole, &with(0.0)).support_filament > 10.0, "the hole should get support by default");
    let q = measure(&hole, &with(6.0));
    assert!(q.support_filament < 1.0, "{:.0} mm of support in a 4 mm hole", q.support_filament);
    let get = |n: &str| shapes().into_iter().find(|s| s.0 == n).unwrap().1;
    for name in ["vase on a foot", "vase with cone roof"] {
        let (a, b) = (measure(&get(name), &with(0.0)), measure(&get(name), &with(6.0)));
        assert!((a.support_filament - b.support_filament).abs() < 1.0, "{name}: {:.0} -> {:.0} mm", a.support_filament, b.support_filament);
    }
}

/// How well the lines fill the part at 100% infill, where every bit of it
/// should be plastic: (gap mm³, plastic outside the part mm³, part mm³,
/// worst layer (index, gap mm², Y range)).
pub fn coverage(mesh: &Mesh, s: &Settings) -> (f64, f64, f64, Option<(usize, f64, f64, f64)>) {
    let mut m = mesh.clone();
    m.place_on_belt(s.printer.bed_width);
    let r = pipeline::slice(&m, s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let plan: Vec<LayerPlan> =
        r.layers.iter().map(|l| LayerPlan { lo: r.z_origin + l.z - l.step * 0.5, step: l.step, height: l.height }).collect();
    let slices = slice_plan(&MachineMesh::new(&m, &t), &plan);
    let per: Vec<(f64, f64, f64, f64, f64)> = r
        .layers
        .iter()
        .zip(&slices)
        .map(|(l, sl)| {
            let part = &sl.shapes;
            let mat = material(&l.paths, |r| !is_support(r));
            // Slivers thinner than 0.1 mm (round line ends in sharp corners)
            // don't count: plastic flows into them.
            let gap = open_(&geom::difference(part, &mat), 0.05);
            let out = open_(&geom::difference(&mat, &off(part, 0.05)), 0.05);
            let b = geom::bbox(&gap);
            (geom::shapes_area(&gap) * l.height, geom::shapes_area(&out) * l.height, geom::shapes_area(part) * l.height, geom::shapes_area(&gap), b.min[1].min(b.max[1]))
        })
        .collect();
    let mut worst: Option<(usize, f64, f64, f64)> = None;
    for (i, p) in per.iter().enumerate() {
        if p.3 > worst.map_or(0.0, |w| w.1) {
            let b = geom::bbox(&open_(&geom::difference(&slices[i].shapes, &material(&r.layers[i].paths, |r| !is_support(r))), 0.05));
            worst = Some((i, p.3, b.min[1], b.max[1]));
        }
    }
    let sum = |k: usize| per.iter().map(|p| [p.0, p.1, p.2][k]).sum::<f64>();
    (sum(0), sum(1), sum(2), worst)
}

#[test]
#[ignore]
fn coverage_table() {
    let mut list: Vec<(String, Mesh)> = shapes().into_iter().map(|(n, m)| (n.to_string(), m)).collect();
    list.push(("hole 6 across".into(), holed_block(24.0, 6.0, 0)));
    list.push(("cube 20".into(), Mesh::cube([20.0, 20.0, 20.0])));
    for (name, m) in list {
        for (label, s) in [("standard", { let mut s = Settings::default(); s.process.infill_density = 1.0; s }), ("detail", { let mut s = Settings::default(); s.process = cr30_core::settings::ProcessSettings::detail(); s.process.infill_density = 1.0; s })] {
            let (gap, out, vol, worst) = coverage(&m, &s);
            println!("{name:<22} {label:<8}: gaps {gap:>6.2} mm³ ({:.2}% of {vol:.0} mm³), outside {out:>5.2} mm³, worst {}", gap / vol * 100.0,
                worst.map_or("-".into(), |w| format!("layer {} {:.2} mm² Y {:.1}..{:.1}", w.0, w.1, w.2, w.3)));
        }
    }
}

#[test]
#[ignore]
fn overlap_table() {
    let get = |n: &str| shapes().into_iter().find(|s| s.0 == n).unwrap().1;
    for (name, m) in [("cube 20", Mesh::cube([20.0, 20.0, 20.0])), ("sphere r15", get("sphere r15")), ("vase on its side", get("vase on its side"))] {
        for ov in [0.15, 0.25, 0.35, 0.45] {
            let mut s = Settings::default();
            s.process.infill_density = 1.0;
            s.process.infill_wall_overlap = ov;
            let (gap, out, vol, _) = coverage(&m, &s);
            println!("{name:<18} overlap {:>3.0}%: gaps {gap:>6.2} mm³ ({:.2}%), outside {out:.2} mm³", ov * 100.0, gap / vol * 100.0);
        }
    }
}

/// Unfilled part area next to solid infill (skins), mm³, at normal settings:
/// the space between skin lines and the walls they meet. Sparse infill's
/// own open space is left out.
pub fn skin_gaps(mesh: &Mesh, s: &Settings) -> (f64, f64) {
    let mut m = mesh.clone();
    m.place_on_belt(s.printer.bed_width);
    let r = pipeline::slice(&m, s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let plan: Vec<LayerPlan> =
        r.layers.iter().map(|l| LayerPlan { lo: r.z_origin + l.z - l.step * 0.5, step: l.step, height: l.height }).collect();
    let slices = slice_plan(&MachineMesh::new(&m, &t), &plan);
    let w = s.process.line_width;
    let mut gap = 0.0;
    let mut skin = 0.0;
    for (l, sl) in r.layers.iter().zip(&slices) {
        let solid = material(&l.paths, |r| matches!(r, Role::SolidInfill | Role::TopSolid));
        if solid.is_empty() {
            continue;
        }
        let zone = geom::intersection(&off(&solid, 0.5 * w), &sl.shapes);
        let mat = material(&l.paths, |r| !is_support(r));
        gap += geom::shapes_area(&open_(&geom::difference(&zone, &mat), 0.05)) * l.height;
        skin += geom::shapes_area(&solid) * l.height;
    }
    (gap, skin)
}

#[test]
#[ignore]
fn skin_gap_table() {
    let mut list: Vec<(String, Mesh)> = shapes().into_iter().map(|(n, m)| (n.to_string(), m)).collect();
    list.push(("hole 6 across".into(), holed_block(24.0, 6.0, 0)));
    list.push(("cube 20".into(), Mesh::cube([20.0, 20.0, 20.0])));
    for (name, m) in list {
        let (g, sk) = skin_gaps(&m, &Settings::default());
        println!("{name:<22}: skin gaps {g:>6.2} mm³ in {sk:>7.0} mm³ of skin ({:.2}%)", g / sk.max(1e-9) * 100.0);
    }
}

/// The skin strips a tilted layer cuts from a box's level faces are filled
/// along their length, not with short zig-zags across, and closely.
#[test]
fn skin_strips_are_filled_along_their_length() {
    let cube = Mesh::cube([20.0, 20.0, 20.0]);
    let s = Settings::default();
    let mut m = cube.clone();
    m.place_on_belt(s.printer.bed_width);
    let r = pipeline::slice(&m, &s, &|_, _| {}).unwrap();
    let (mut len, mut segs) = (0.0, 0usize);
    for l in &r.layers {
        for p in l.paths.iter().filter(|p| p.role == Role::SolidInfill) {
            len += p.length();
            segs += p.points.len() - usize::from(!p.closed);
        }
    }
    let mean = len / segs.max(1) as f64;
    assert!(mean > 2.0, "solid infill segments average {mean:.2} mm: zig-zags across the strips?");
    let (gap, _) = skin_gaps(&cube, &s);
    assert!(gap < 50.0, "{gap:.1} mm³ unfilled next to the skins (was 66 with zig-zags)");
}

/// Solid parts are solid: at 100% infill, the vase lying on its side (thin
/// skin strips and a sliver hole in its slices) and the block with a hole
/// across the belt (walls exactly 1.5 and 3.5 lines thick around the hole)
/// once left hundreds of mm³, or 16 mm² on one layer, unfilled; the sphere
/// left 92 mm³ in slivers where straight lines meet its curved walls.
#[test]
fn solid_parts_have_no_big_gaps() {
    let get = |n: &str| shapes().into_iter().find(|s| s.0 == n).unwrap().1;
    let mut s = Settings::default();
    s.process.infill_density = 1.0;
    for (name, m, max_gap) in [
        ("vase on its side", get("vase on its side"), 40.0),
        ("hole 6 across", holed_block(24.0, 6.0, 0), 90.0),
        ("sphere r15", get("sphere r15"), 60.0),
    ] {
        let (gap, _, vol, worst) = coverage(&m, &s);
        assert!(gap < max_gap, "{name}: {gap:.1} mm³ unfilled of {vol:.0} mm³");
        let worst = worst.map_or(0.0, |w| w.1);
        assert!(worst < 6.0, "{name}: {worst:.2} mm² unfilled on its worst layer");
    }
}

/// Look into the worst-filled layer of a test shape. SHAPE picks one of
/// `shapes()` by name ("hole6" for the holed block), D sets infill density
/// (default 1.0), L forces a layer; SVG=<path> draws the part, plastic,
/// gaps and toolpaths of that layer.
#[test]
#[ignore]
fn dbg_shape_gaps() {
    let name = std::env::var("SHAPE").unwrap_or("vase on its side".into());
    let mut m = if name == "hole6" { holed_block(24.0, 6.0, 0) } else { shapes().into_iter().find(|s| s.0 == name).unwrap().1 };
    m.place_on_belt(200.0);
    let mut s = Settings::default();
    s.process.infill_density = std::env::var("D").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let r = pipeline::slice(&m, &s, &|_, _| {}).unwrap();
    let t = BeltTransform::new(r.gantry_angle);
    let plan: Vec<LayerPlan> = r.layers.iter().map(|l| LayerPlan { lo: r.z_origin + l.z - l.step * 0.5, step: l.step, height: l.height }).collect();
    let slices = slice_plan(&MachineMesh::new(&m, &t), &plan);
    // worst layer
    let mut best = (0usize, 0.0f64);
    for (i, (l, sl)) in r.layers.iter().zip(&slices).enumerate() {
        let a = geom::shapes_area(&open_(&geom::difference(&sl.shapes, &material(&l.paths, |r| !is_support(r))), 0.05));
        if a > best.1 { best = (i, a); }
    }
    let li: usize = std::env::var("L").ok().and_then(|v| v.parse().ok()).unwrap_or(best.0);
    let part = &slices[li].shapes;
    let mat = material(&r.layers[li].paths, |r| !is_support(r));
    let gap = open_(&geom::difference(part, &mat), 0.05);
    let b = geom::bbox(part);
    println!("layer {li}: gap {:.2} mm², part X {:.1}..{:.1} Y {:.1}..{:.1}", geom::shapes_area(&gap), b.min[0], b.max[0], b.min[1], b.max[1]);
    let mut gs: Vec<(f64, geom::Shape)> = gap.iter().map(|g| (geom::shapes_area(&vec![g.clone()]), g.clone())).collect();
    gs.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (a, g) in gs.iter().take(8) {
        let bb = geom::bbox(&vec![g.clone()]);
        println!("  gap {a:.3} mm² X {:.2}..{:.2} Y {:.2}..{:.2}", bb.min[0], bb.max[0], bb.min[1], bb.max[1]);
    }
    let mut roles = std::collections::BTreeMap::new();
    for p in &r.layers[li].paths { *roles.entry(format!("{:?}", p.role)).or_insert(0) += 1; }
    println!("roles {roles:?}");
    for sh in part {
        for (ci, c) in sh.iter().enumerate().skip(1) {
            let one: Shapes = vec![vec![c.clone()]];
            let bb = geom::bbox(&one);
            let a = geom::signed_area(c).abs();
            let per = geom::contour_length(c, true);
            println!("  hole {ci}: area {a:.4} mm², X {:.3}..{:.3} Y {:.3}..{:.3}, mean width {:.4} mm, {} pts", bb.min[0], bb.max[0], bb.min[1], bb.max[1], 2.0 * a / per, c.len());
        }
    }
    let out = std::env::var("SVG").unwrap_or_default();
    if !out.is_empty() {
        let sc = 20.0;
        let mut svg = format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='{} {} {} {}' width='1400' height='1400'>", (b.min[0] - 1.0) * sc, -(b.max[1] + 1.0) * sc, (b.max[0] - b.min[0] + 2.0) * sc, (b.max[1] - b.min[1] + 2.0) * sc);
        let poly = |sh: &Shapes, fill: &str| -> String { sh.iter().map(|s| { let d: String = s.iter().map(|c| { let mut d = String::new(); for (k, p) in c.iter().enumerate() { d += &format!("{}{:.2},{:.2} ", if k == 0 { "M" } else { "L" }, p[0] * sc, -p[1] * sc); } d + "Z " }).collect(); format!("<path d='{d}' fill='{fill}' fill-rule='evenodd'/>") }).collect() };
        svg += &poly(part, "#ddd");
        svg += &poly(&mat, "rgba(0,0,200,0.35)");
        svg += &poly(&gap, "red");
        for pth in &r.layers[li].paths {
            let col = match pth.role { Role::OuterWall => "black", Role::InnerWall => "#444", Role::SolidInfill | Role::TopSolid => "green", Role::Bridge => "cyan", Role::GapFill => "purple", _ => "orange" };
            let d: String = pth.points.iter().enumerate().map(|(k, q)| format!("{}{:.2},{:.2} ", if k == 0 { "M" } else { "L" }, q[0] * sc, -q[1] * sc)).collect();
            svg += &format!("<path d='{d}{}' fill='none' stroke='{col}' stroke-width='1.5'/>", if pth.closed { "Z" } else { "" });
        }
        svg += "</svg>";
        std::fs::write(out, svg).unwrap();
    }
}
