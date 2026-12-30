//! Broken files from the wild must give an error, never a crash. Each loader
//! gets thousands of mangled versions of a good file (bytes flipped, cut
//! short, chunks repeated or dropped) and random garbage.

use cr30_core::config::{Field, Value};
use cr30_core::settings::Settings;
use cr30_core::{check, gcode_import, project, Mesh};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Small deterministic PRNG (xorshift), so a failure can be reproduced.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mangle(good: &[u8], r: &mut Rng) -> Vec<u8> {
    let mut b = good.to_vec();
    match r.below(6) {
        0 => {
            for _ in 0..1 + r.below(8) {
                if !b.is_empty() {
                    let i = r.below(b.len());
                    b[i] = r.next() as u8;
                }
            }
        }
        1 => b.truncate(r.below(b.len() + 1)),
        2 => {
            let (i, n) = (r.below(b.len()), 1 + r.below(64));
            let end = (i + n).min(b.len());
            b.drain(i..end);
        }
        3 => {
            let (i, n) = (r.below(b.len()), 1 + r.below(64));
            let chunk: Vec<u8> = b[i..(i + n).min(b.len())].to_vec();
            let at = r.below(b.len());
            b.splice(at..at, chunk);
        }
        4 => {
            // Swap in a number that breaks things.
            let evil: &[&[u8]] = &[b"nan", b"inf", b"-1e308", b"1e308", b"0", b"-0", b"99999999999", b"-5", b"1.#IND", b""];
            let at = r.below(b.len());
            let e = evil[r.below(evil.len())];
            b.splice(at..at, e.iter().copied());
        }
        _ => b = (0..r.below(4096)).map(|_| r.next() as u8).collect(),
    }
    b
}

/// Run `f` on `n` mangled versions of `good`; report the first panic.
fn fuzz(name: &str, good: &[u8], n: usize, seed: u64, f: impl Fn(&[u8])) {
    let mut r = Rng(seed);
    for k in 0..n {
        let b = mangle(good, &mut r);
        if catch_unwind(AssertUnwindSafe(|| f(&b))).is_err() {
            let path = std::env::temp_dir().join(format!("cr30-fuzz-{name}-{k}.bin"));
            std::fs::write(&path, &b).unwrap();
            panic!("{name}: input {k} crashed the loader (saved to {})", path.display());
        }
    }
}

fn stl_bytes(m: &Mesh) -> Vec<u8> {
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
    b
}

fn ascii_stl(m: &Mesh) -> Vec<u8> {
    let mut s = String::from("solid cube\n");
    for t in &m.triangles {
        s += "facet normal 0 0 0\nouter loop\n";
        for &i in t {
            let v = m.vertices[i as usize];
            s += &format!("vertex {} {} {}\n", v[0], v[1], v[2]);
        }
        s += "endloop\nendfacet\n";
    }
    s += "endsolid cube\n";
    s.into_bytes()
}

fn obj(m: &Mesh) -> Vec<u8> {
    let mut s = String::from("# cube\no cube\n");
    for v in &m.vertices {
        s += &format!("v {} {} {}\n", v[0], v[1], v[2]);
    }
    for t in &m.triangles {
        s += &format!("f {}/1/1 {}//2 {}\n", t[0] + 1, t[1] + 1, t[2] + 1);
    }
    s.into_bytes()
}

/// After loading, the rest of the way in must cope too: repair and bounds.
fn load_and_use(m: Result<Mesh, cr30_core::mesh::MeshError>) {
    if let Ok(mut m) = m {
        m.repair();
        let _ = m.bounds();
        let _ = m.open_edges();
    }
}

#[test]
fn mangled_stl_files_never_crash() {
    let c = Mesh::cube([20.0, 20.0, 20.0]);
    fuzz("stl", &stl_bytes(&c), 3000, 1, |b| load_and_use(Mesh::from_stl_bytes(b)));
    fuzz("ascii-stl", &ascii_stl(&c), 3000, 2, |b| load_and_use(Mesh::from_stl_bytes(b)));
}

#[test]
fn mangled_obj_files_never_crash() {
    let c = Mesh::cube([20.0, 20.0, 20.0]);
    fuzz("obj", &obj(&c), 4000, 3, |b| load_and_use(Mesh::from_obj_bytes(b)));
}

#[test]
fn mangled_3mf_files_never_crash() {
    let mut plate = cr30_core::Plate::default();
    plate.objects.push(cr30_core::PlateObject::new("cube", Mesh::cube([20.0, 20.0, 20.0])));
    let good = project::save_3mf(&plate, &Settings::default()).unwrap();
    fuzz("3mf", &good, 1500, 4, |b| {
        if let Ok(p) = project::load_3mf(b) {
            for o in p.plate.objects {
                load_and_use(Ok(o.mesh));
            }
        }
        load_and_use(Mesh::from_3mf_bytes(b));
    });
}

#[test]
fn mangled_gcode_never_crashes_preview_or_check() {
    let mut m = Mesh::cube([10.0, 10.0, 6.0]);
    let s = Settings::default();
    m.place_on_belt(s.printer.bed_width);
    let r = cr30_core::pipeline::slice(&m, &s, &|_, _| {}).unwrap();
    let good = r.gcode.as_bytes().to_vec();
    // Whole files are big: mangle a slice of them, and keep the count modest.
    let head: Vec<u8> = good[..good.len().min(40_000)].to_vec();
    fuzz("gcode", &head, 400, 5, |b| {
        let text = String::from_utf8_lossy(b);
        let _ = gcode_import::import_gcode(&text, 1.75);
        let _ = check::check_gcode(&text, &s);
    });
}

/// The odd but loadable meshes mangling makes (stray far-off vertices,
/// slivers, missing faces, flipped faces) go all the way through slicing:
/// refused or sliced, never a crash.
#[test]
fn mangled_meshes_slice_or_are_refused() {
    let c = Mesh::cube([12.0, 12.0, 8.0]);
    let mut s = Settings::default();
    s.process.layer_height = 0.3;
    s.process.support_enabled = true;
    let (stl, objf) = (stl_bytes(&c), obj(&c));
    let (mut sliced, mut refused) = (0, 0);
    // FUZZ_N=5000 for a long run.
    let n: usize = std::env::var("FUZZ_N").ok().and_then(|v| v.parse().ok()).unwrap_or(240);
    let seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
    let mut r = Rng(seed);
    for k in 0..n {
        let b = if k % 2 == 0 { mangle(&stl, &mut r) } else { mangle(&objf, &mut r) };
        let loaded = if k % 2 == 0 { Mesh::from_stl_bytes(&b) } else { Mesh::from_obj_bytes(&b) };
        let Ok(mut m) = loaded else { continue };
        if std::env::var("FUZZ_TRACE").is_ok() {
            let path = std::env::temp_dir().join("cr30-fuzz-current.bin");
            std::fs::write(&path, &b).unwrap();
            eprintln!("k {k}");
        }
        let done = catch_unwind(AssertUnwindSafe(|| {
            m.repair();
            m.place_on_belt(s.printer.bed_width);
            if cr30_core::pipeline::fit_error(&m, &s).is_some() {
                return false;
            }
            match cr30_core::pipeline::slice(&m, &s, &|_, _| {}) {
                Ok(res) => {
                    let rep = check::check_gcode(&res.gcode, &s);
                    assert!(rep.errors() == 0, "{}", rep.headline());
                    true
                }
                Err(_) => false,
            }
        }));
        match done {
            Ok(true) => sliced += 1,
            Ok(false) => refused += 1,
            Err(_) => {
                let path = std::env::temp_dir().join(format!("cr30-fuzz-slice-{k}.bin"));
                std::fs::write(&path, &b).unwrap();
                panic!("mesh {k} crashed slicing or failed its self-check (saved to {})", path.display());
            }
        }
    }
    eprintln!("{sliced} sliced, {refused} refused");
    assert!(sliced > 50, "only {sliced} sliced");
}

/// Every number in the settings, as a path into the TOML tree.
fn numeric_paths(v: &Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    match v {
        Value::Table(t) => {
            for (k, x) in t.iter() {
                at.push(k.to_string());
                numeric_paths(x, at, out);
                at.pop();
            }
        }
        Value::Integer(_) | Value::Float(_) => out.push(at.clone()),
        _ => {}
    }
}

fn set_path(v: &mut Value, path: &[String], x: Value) {
    let mut cur = v;
    for k in path {
        let Value::Table(t) = cur else { panic!("{k} isn't in a table") };
        cur = t.get_mut(k).unwrap();
    }
    *cur = x;
}

/// Slice in a thread so a hang is caught: Ok(Some(errors)) if sliced,
/// Ok(None) if refused, Err(what) if it crashed or hung.
fn slice_guarded(m: &Mesh, s: &Settings, secs: u64) -> Result<Option<usize>, String> {
    let (m, s) = (m.clone(), s.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = catch_unwind(AssertUnwindSafe(|| match cr30_core::pipeline::slice(&m, &s, &|_, _| {}) {
            Ok(res) => Some(check::check_gcode(&res.gcode, &s).errors()),
            Err(_) => None,
        }));
        let _ = tx.send(r);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(secs)) {
        Ok(Ok(r)) => Ok(r),
        Ok(Err(_)) => Err("crashed".into()),
        Err(_) => Err(format!("still running after {secs} s")),
    }
}

/// One setting at a time pushed to an extreme (0, negative, tiny, huge,
/// NaN): the slicer must refuse, or slice G-code that passes its
/// self-check; never crash or hang. SETTINGS_FUZZ_N for a longer run.
#[test]
fn extreme_settings_never_crash_or_hang() {
    let base = Settings::default().to_value().unwrap();
    let mut paths = Vec::new();
    numeric_paths(&base, &mut Vec::new(), &mut paths);
    let mut m = Mesh::cube([12.0, 12.0, 6.0]);
    m.place_on_belt(200.0);
    let n: usize = std::env::var("SETTINGS_FUZZ_N").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let mut r = Rng(std::env::var("FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(9));
    let mut bad = Vec::new();
    let mut accepted = 0;
    for _ in 0..n {
        let mut v = base.clone();
        let mut what = Vec::new();
        for _ in 0..1 + r.below(2) {
            let p = &paths[r.below(paths.len())];
            // Half the time a value no profile should have; otherwise one
            // across the usual range, so settings the validator accepts get
            // pushed to their edges together.
            let x = match (&base_value(&base, p), r.below(2)) {
                (Value::Integer(_), 0) => {
                    Value::Integer([0, -1, 1, 1_000_000, i32::MAX as i64][r.below(5)])
                }
                (Value::Integer(_), _) => Value::Integer([0, 1, 2, 3, 5, 10, 20, 50, 100][r.below(9)]),
                (_, 0) => Value::Float([0.0, -1.0, 1e-6, 1e6, 1e12, f64::NAN, f64::INFINITY, -1e6][r.below(8)]),
                _ => Value::Float(
                    [0.0, 0.02, 0.05, 0.1, 0.2, 0.3, 0.4, 0.5, 0.8, 1.0, 1.5, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 250.0, 1000.0][r.below(19)],
                ),
            };
            what.push(format!("{} = {x:?}", p.join(".")));
            set_path(&mut v, p, x);
        }
        let Ok(mut s) = Settings::from_value(&v) else { continue };
        s.migrate();
        if s.problems().is_empty() {
            accepted += 1;
        }
        match slice_guarded(&m, &s, 30) {
            Ok(Some(errors)) if errors > 0 => bad.push(format!("{}: {errors} self-check errors", what.join(", "))),
            Ok(_) => {}
            Err(e) => bad.push(format!("{}: {e}", what.join(", "))),
        }
    }
    eprintln!("{accepted} of {n} accepted by the validator");
    assert!(bad.is_empty(), "{} bad settings:\n{}", bad.len(), bad.join("\n"));
}

fn base_value(v: &Value, path: &[String]) -> Value {
    let mut cur = v;
    for k in path {
        let Value::Table(t) = cur else { panic!("{k} isn't in a table") };
        cur = t.get(k).unwrap();
    }
    cur.clone()
}
