//! The same model and settings must always give the same G-code.

use cr30_core::{mesh::Mesh, pipeline, settings::Settings};

/// Binary STL of a 40-sided cylinder, radius 10, height 30, with a hole.
fn tube() -> Vec<u8> {
    let n = 40;
    let ring = |r: f64, z: f64, i: usize| {
        let a = i as f64 / n as f64 * std::f64::consts::TAU;
        [r * a.cos(), r * a.sin(), z]
    };
    let mut tris: Vec<[[f64; 3]; 3]> = Vec::new();
    for i in 0..n {
        let j = (i + 1) % n;
        for (r, out) in [(10.0, true), (4.0, false)] {
            let (a, b, c, d) = (ring(r, 0.0, i), ring(r, 0.0, j), ring(r, 30.0, j), ring(r, 30.0, i));
            if out {
                tris.push([a, b, c]);
                tris.push([a, c, d]);
            } else {
                tris.push([a, c, b]);
                tris.push([a, d, c]);
            }
        }
        for z in [0.0, 30.0] {
            let (oa, ob, ia, ib) = (ring(10.0, z, i), ring(10.0, z, j), ring(4.0, z, i), ring(4.0, z, j));
            if z == 0.0 {
                tris.push([oa, ia, ib]);
                tris.push([oa, ib, ob]);
            } else {
                tris.push([oa, ib, ia]);
                tris.push([oa, ob, ib]);
            }
        }
    }
    let mut out = vec![0u8; 80];
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in &tris {
        out.extend_from_slice(&[0u8; 12]);
        for v in t {
            for c in v {
                out.extend_from_slice(&(*c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&[0u8; 2]);
    }
    out
}

#[test]
fn same_input_same_gcode() {
    let mut mesh = Mesh::from_stl_bytes(&tube()).unwrap();
    mesh.place_on_belt(200.0);
    let mut s = Settings::default();
    s.process.support_enabled = true;
    let a = pipeline::slice(&mesh, &s, &|_, _| {}).unwrap();
    for _ in 0..3 {
        let b = pipeline::slice(&mesh, &s, &|_, _| {}).unwrap();
        assert!(a.gcode == b.gcode, "G-code changed between runs");
    }
}

