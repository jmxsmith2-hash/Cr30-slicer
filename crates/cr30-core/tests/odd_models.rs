//! Valid but odd models, the kind real downloads contain. Each must slice
//! with G-code that passes its own self-check, or be refused with a reason;
//! never crash, hang or quietly print nothing.

use cr30_core::settings::Settings;
use cr30_core::{check, pipeline, Mesh};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn cube_at(size: [f64; 3], at: [f64; 3]) -> Mesh {
    let mut c = Mesh::cube(size);
    c.translate(at);
    c
}

fn flipped(mut m: Mesh) -> Mesh {
    for t in &mut m.triangles {
        t.swap(1, 2);
    }
    m
}

fn models() -> Vec<(&'static str, Mesh)> {
    let mut v = Vec::new();
    v.push(("tiny 0.3 mm cube", Mesh::cube([0.3, 0.3, 0.3])));
    v.push(("hair-thin 0.05 mm wall", Mesh::cube([0.05, 20.0, 10.0])));
    v.push(("zero-thickness sheet", Mesh::cube([20.0, 20.0, 0.0])));
    v.push(("full-width plate", Mesh::cube([199.5, 30.0, 2.0])));
    v.push(("long rail 1 m", Mesh::cube([10.0, 1000.0, 5.0])));
    v.push(("tall spike", Mesh::cube([2.0, 2.0, 160.0])));
    let mut a = Mesh::cube([20.0, 20.0, 10.0]);
    a.append(&cube_at([20.0, 20.0, 10.0], [10.0, 10.0, 5.0]));
    v.push(("two overlapping cubes", a));
    let mut h = Mesh::cube([30.0, 30.0, 30.0]);
    h.append(&flipped(cube_at([20.0, 20.0, 20.0], [5.0, 5.0, 5.0])));
    v.push(("hollow cube (inner shell inward)", h));
    let mut n = Mesh::cube([30.0, 30.0, 30.0]);
    n.append(&cube_at([20.0, 20.0, 20.0], [5.0, 5.0, 5.0]));
    v.push(("cube inside a cube, same winding", n));
    let mut d = Mesh::cube([15.0, 15.0, 15.0]);
    let dup = d.clone();
    d.append(&dup);
    v.push(("every face twice", d));
    v.push(("inside-out cube", flipped(Mesh::cube([15.0, 15.0, 15.0]))));
    let mut many = Mesh::default();
    for i in 0..15 {
        for j in 0..15 {
            many.append(&cube_at([3.0, 3.0, 3.0], [i as f64 * 6.0, j as f64 * 6.0, 0.0]));
        }
    }
    v.push(("225 separate small parts", many));
    let mut t = Mesh::default();
    t.vertices = vec![[0.0, 0.0, 0.0], [20.0, 0.0, 0.0], [0.0, 20.0, 0.0]];
    t.triangles = vec![[0, 1, 2]];
    v.push(("one lone triangle", t));
    let mut f = Mesh::cube([20.0, 20.0, 20.0]);
    f.triangles.truncate(10);
    v.push(("cube missing its lid", f));
    let mut hover = cube_at([10.0, 10.0, 10.0], [0.0, 0.0, 15.0]);
    hover.append(&Mesh::cube([10.0, 10.0, 2.0]));
    v.push(("part floating above another", hover));
    v.push(("fine sphere (8k faces)", Mesh::sphere(15.0, 64)));
    v.push(("needle cylinder", Mesh::cylinder(0.3, 30.0, 12)));
    let mut big = Mesh::cylinder(90.0, 60.0, 256);
    big.translate([0.0, 0.0, 0.0]);
    v.push(("wide disc (180 mm)", big));
    let mut tilt = Mesh::cube([20.0, 20.0, 20.0]);
    tilt.rotate(0, 33.0);
    tilt.rotate(1, 21.0);
    v.push(("cube at odd angles", tilt));
    let mut far = Mesh::cube([10.0, 10.0, 10.0]);
    far.translate([1e6, -1e6, 5e5]);
    v.push(("model a kilometre from the origin", far));
    v
}

#[test]
fn odd_models_slice_or_are_refused() {
    let mut s = Settings::default();
    s.process.support_enabled = true;
    let mut report = Vec::new();
    let mut bad = Vec::new();
    for (name, mut m) in models() {
        let r = catch_unwind(AssertUnwindSafe(|| {
            m.repair();
            m.place_on_belt(s.printer.bed_width);
            if let Some(e) = pipeline::fit_error(&m, &s) {
                return Ok(format!("refused: {e}"));
            }
            match pipeline::slice(&m, &s, &|_, _| {}) {
                Ok(res) => {
                    let rep = check::check_gcode(&res.gcode, &s);
                    if rep.errors() > 0 {
                        Err(rep.headline())
                    } else {
                        Ok(format!("sliced: {} layers, {:.0} mm filament", res.layers.len(), res.stats.filament_mm))
                    }
                }
                Err(e) => Ok(format!("refused: {e}")),
            }
        }));
        match r {
            Ok(Ok(msg)) => report.push(format!("{name:38} {msg}")),
            Ok(Err(e)) => bad.push(format!("{name}: self-check: {e}")),
            Err(_) => bad.push(format!("{name}: crashed")),
        }
    }
    eprintln!("{}", report.join("\n"));
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}
