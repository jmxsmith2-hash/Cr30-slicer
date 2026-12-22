//! The command line, run as a user would.

use std::path::PathBuf;
use std::process::Command;

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("cr30-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A binary STL of an L-shaped part that needs support under its arm.
fn write_part(path: &PathBuf) {
    let mut m = cr30_core::Mesh::cube([10.0, 10.0, 20.0]);
    let mut arm = cr30_core::Mesh::cube([20.0, 10.0, 4.0]);
    arm.translate([0.0, 0.0, 16.0]);
    m.append(&arm);
    let mut b = vec![b' '; 80];
    b.extend((m.triangles.len() as u32).to_le_bytes());
    for t in &m.triangles {
        b.extend([0u8; 12]);
        for &i in t {
            for k in 0..3 {
                b.extend((m.vertices[i as usize][k] as f32).to_le_bytes());
            }
        }
        b.extend([0u8; 2]);
    }
    std::fs::write(path, b).unwrap();
}

fn slice(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_cr30-slice")).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn count(gcode: &PathBuf, what: &str) -> usize {
    std::fs::read_to_string(gcode).unwrap().lines().filter(|l| l.starts_with(what)).count()
}

#[test]
fn option_order_does_not_matter() {
    let d = dir();
    let stl = d.join("part.stl");
    write_part(&stl);
    let (a, b) = (d.join("a.gcode"), d.join("b.gcode"));
    let s = stl.to_str().unwrap();
    slice(&[s, "--supports", "--preset", "speed", "-o", a.to_str().unwrap()]);
    slice(&[s, "--preset", "speed", "--supports", "-o", b.to_str().unwrap()]);
    assert!(count(&a, ";TYPE:Support") > 0, "--supports before --preset was lost");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), std::fs::read_to_string(&b).unwrap());
}

#[test]
fn options_apply_on_top_of_a_project() {
    let d = dir();
    let stl = d.join("part2.stl");
    write_part(&stl);
    let proj = d.join("part.3mf");
    let g = d.join("p.gcode");
    slice(&[stl.to_str().unwrap(), "--preset", "detail", "--save-project", proj.to_str().unwrap(), "-o", g.to_str().unwrap()]);
    // the project keeps its profile...
    slice(&[proj.to_str().unwrap(), "-o", g.to_str().unwrap()]);
    let text = std::fs::read_to_string(&g).unwrap();
    assert!(text.contains(";HEIGHT:0.12"), "the project's detail profile was lost");
    assert_eq!(count(&g, ";TYPE:Support"), 0);
    // ...and options still apply on top of it
    slice(&[proj.to_str().unwrap(), "--supports", "-o", g.to_str().unwrap()]);
    assert!(std::fs::read_to_string(&g).unwrap().contains(";HEIGHT:0.12"));
    assert!(count(&g, ";TYPE:Support") > 0, "--supports on a project was ignored");
}

#[test]
fn unknown_preset_is_an_error() {
    let out = Command::new(env!("CARGO_BIN_EXE_cr30-slice")).args(["x.stl", "--preset", "fast"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown preset"));
}

/// `--orient` turns a part that is too tall for the gantry so it fits, and
/// leaves one that already stands well alone.
#[test]
fn orient_lays_down_a_too_tall_part() {
    let d = dir();
    let stl = d.join("part.stl");
    write_part(&stl);
    let out = d.join("tall.gcode");
    // Scaled 9x it is 180 x 90 x 180 mm: too tall for the gantry as it stands.
    let tall = Command::new(env!("CARGO_BIN_EXE_cr30-slice"))
        .args([stl.to_str().unwrap(), "--scale", "9", "-o", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!tall.status.success(), "a 180 mm tall part must be refused");
    let log = slice(&[stl.to_str().unwrap(), "--scale", "9", "--orient", "-o", out.to_str().unwrap()]);
    assert!(log.contains("turned for the belt"), "{log}");
    assert!(count(&out, "G1") > 100);
    // Too big every way round: said so (and then refused).
    let big = Command::new(env!("CARGO_BIN_EXE_cr30-slice"))
        .args([stl.to_str().unwrap(), "--scale", "11", "--orient", "-o", out.to_str().unwrap()])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&big.stderr);
    assert!(!big.status.success() && log.contains("too big to fit any way round"), "{log}");
}
