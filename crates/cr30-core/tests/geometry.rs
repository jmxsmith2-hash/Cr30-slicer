//! The polygon booleans, offsets and thick lines, checked against brute
//! force on random and awkward shapes (shared points, edges on top of each
//! other, rectangles on a grid, near-copies).

use cr30_core::geom::{self, Contour, Point, Shapes};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn f(&mut self) -> f64 { (self.next() >> 11) as f64 / (1u64 << 53) as f64 }
    fn n(&mut self, n: u64) -> u64 { self.next() % n }
}

fn winding(cs: &[Contour], p: Point) -> i32 {
    let mut wn = 0;
    for c in cs {
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            let x = (b[0] - a[0]) * (p[1] - a[1]) - (p[0] - a[0]) * (b[1] - a[1]);
            if a[1] <= p[1] { if b[1] > p[1] && x > 0.0 { wn += 1; } } else if b[1] <= p[1] && x < 0.0 { wn -= 1; }
        }
    }
    wn
}
fn edge_dist(cs: &[Contour], p: Point) -> f64 {
    let mut d = f64::MAX;
    for c in cs { for i in 0..c.len() { d = d.min(geom::seg_dist(p, c[i], c[(i + 1) % c.len()])); } }
    d
}
fn flat(s: &Shapes) -> Vec<Contour> { s.iter().flatten().cloned().collect() }

/// kind 0: random soup; 1: small integer grid (many shared points, collinear edges);
/// 2: rectangles on a grid; 3: rotated near-copies.
fn contours(r: &mut Rng, kind: u64) -> Vec<Contour> {
    let k = 1 + r.n(4);
    (0..k).map(|_| {
        match kind {
            0 => (0..3 + r.n(9)).map(|_| [r.f() * 20.0, r.f() * 20.0]).collect(),
            1 => (0..3 + r.n(7)).map(|_| [r.n(7) as f64 * 3.0, r.n(7) as f64 * 3.0]).collect(),
            2 => { let x = r.n(8) as f64 * 2.0; let y = r.n(8) as f64 * 2.0; let w = (1 + r.n(5)) as f64 * 2.0; let h = (1 + r.n(5)) as f64 * 2.0;
                   let mut c = vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]]; if r.n(4) == 0 { c.reverse(); } c }
            _ => { let n = 8 + r.n(40); let cx = 10.0 + r.f() * 1e-4; let cy = 10.0; let rad = 5.0 + r.n(2) as f64; let ph = r.n(3) as f64 * 1e-3;
                   (0..n).map(|i| { let a = i as f64 / n as f64 * std::f64::consts::TAU + ph; [cx + rad * a.cos(), cy + rad * a.sin()] }).collect() }
        }
    }).collect()
}

fn valid(s: &Shapes, what: &str) {
    for sh in s {
        assert!(geom::signed_area(&sh[0]) > 0.0, "{what}: outline not ccw");
        for h in &sh[1..] { assert!(geom::signed_area(h) < 0.0, "{what}: hole not cw"); }
    }
    // no two edges cross properly
    let cs = flat(s);
    let e: Vec<(Point, Point)> = cs.iter().flat_map(|c| (0..c.len()).map(move |i| (c[i], c[(i + 1) % c.len()]))).collect();
    if e.len() > 400 { return; }
    let o = |a: Point, b: Point, p: Point| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    for i in 0..e.len() { for j in i + 1..e.len() {
        let ((a, b), (c, d)) = (e[i], e[j]);
        let (x, y, z, w) = (o(a, b, c), o(a, b, d), o(c, d, a), o(c, d, b));
        let t = 1e-3;
        assert!(!(x * y < 0.0 && z * w < 0.0 && x.abs() > t && y.abs() > t && z.abs() > t && w.abs() > t), "{what}: edges cross {a:?}{b:?} {c:?}{d:?}");
    }}
}

#[test]
fn booleans_match_brute_force() {
    let mut r = Rng(0x9e3779b97f4a7c15);
    let mut checked = 0u64;
    for round in 0..1500 {
        let kind = round % 4;
        let (a, b) = (contours(&mut r, kind), contours(&mut r, kind));
        let (ca, cb) = (geom::from_contours(&a), geom::from_contours(&b));
        valid(&ca, "clean");
        let u = geom::union(&ca, &cb);
        let d = geom::difference(&ca, &cb);
        let i = geom::intersection(&ca, &cb);
        let all = geom::union_all(&[ca.clone(), cb.clone()]);
        for (s, n) in [(&u, "u"), (&d, "d"), (&i, "i"), (&all, "all")] { valid(s, &format!("{n} round {round}")); }
        let both: Vec<Contour> = a.iter().chain(&b).cloned().collect();
        for _ in 0..200 {
            let p = [r.f() * 24.0 - 2.0, r.f() * 24.0 - 2.0];
            if edge_dist(&both, p) < 0.02 { continue; }
            let (x, y) = (winding(&a, p) != 0, winding(&b, p) != 0);
            for (s, want, n) in [(&ca, x, "clean"), (&u, x || y, "union"), (&d, x && !y, "diff"), (&i, x && y, "inter"), (&all, x || y, "all")] {
                let got = winding(&flat(s), p);
                assert!(got == if want { 1 } else { 0 }, "round {round} kind {kind} {n} at {p:?}: winding {got}, want {want}\na={a:?}\nb={b:?}");
                assert_eq!(s.iter().any(|sh| winding(&sh.to_vec(), p) != 0), want, "round {round} {n}: grouping");
            }
            checked += 1;
        }
    }
    assert!(checked > 100_000, "{checked}");
}

#[test]
fn offsets_match_distance() {
    let mut r = Rng(12345);
    for round in 0..800 {
        let kind = [0, 1, 2, 3][round % 4];
        let a = contours(&mut r, kind);
        let s = geom::from_contours(&a);
        let cs = flat(&s);
        if cs.is_empty() { continue; }
        let mag = [0.05, 0.2, 0.45, 1.3, 4.0][(r.n(5)) as usize];
        for d in [mag, -mag] {
            let exact = geom::offset_round(&s, d, 0.05);
            let mitred = geom::offset(&s, d);
            valid(&exact, &format!("round {round} d {d}"));
            valid(&mitred, &format!("mitre {round} d {d}"));
            for _ in 0..300 {
                let p = [r.f() * 30.0 - 5.0, r.f() * 30.0 - 5.0];
                let dist = edge_dist(&cs, p);
                let inside = winding(&cs, p) != 0;
                let signed = if inside { -dist } else { dist };
                let tol = 0.02 + mag * 0.002;
                if (signed - d).abs() < tol { continue; }
                let want = signed < d;
                let got = winding(&flat(&exact), p) != 0;
                assert_eq!(got, want, "round offset: round {round} kind {kind} d {d} p {p:?} signed {signed}\n{a:?}");
                // mitred joins only differ near corners, within 1.5*|d|
                let got = winding(&flat(&mitred), p) != 0;
                let far = (signed - d).abs() > mag * 0.5 + 0.03;
                if far { assert_eq!(got, want, "mitre offset: round {round} kind {kind} d {d} p {p:?} signed {signed}\n{a:?}"); }
            }
        }
    }
}

/// A sliver too thin to see still grows into a band.
#[test]
fn a_sliver_grows_into_a_band() {
    let s = geom::from_contours(&[vec![[0.0, 0.0], [8.0, 0.0], [8.0, 0.002], [0.0, 0.002]]]);
    for r in [geom::offset(&s, 0.45), geom::offset_round(&s, 0.45, 0.05)] {
        assert!(geom::shapes_area(&r) > 7.0, "{}", geom::shapes_area(&r));
    }
}

#[test]
fn strokes_match_distance() {
    let mut r = Rng(777);
    for round in 0..400 {
        let lines: Vec<Vec<Point>> = (0..1 + r.n(5)).map(|_| {
            let grid = r.n(2) == 0;
            (0..2 + r.n(8)).map(|_| if grid { [r.n(6) as f64 * 3.0, r.n(6) as f64 * 3.0] } else { [r.f() * 20.0, r.f() * 20.0] }).collect()
        }).collect();
        let w = [0.1, 0.45, 2.0, 6.0][r.n(4) as usize];
        let s = geom::stroke(&lines, w);
        valid(&s, &format!("stroke {round}"));
        for _ in 0..300 {
            let p = [r.f() * 30.0 - 5.0, r.f() * 30.0 - 5.0];
            let d = lines.iter().flat_map(|l| l.windows(2).map(|s| geom::seg_dist(p, s[0], s[1]))).fold(f64::MAX, f64::min);
            if (d - w * 0.5).abs() < 0.03 { continue; }
            assert_eq!(winding(&flat(&s), p) != 0, d < w * 0.5, "stroke {round} w {w} p {p:?} d {d}\n{lines:?}");
        }
    }
}
