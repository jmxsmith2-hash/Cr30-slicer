//! The shipped profiles load, and name every setting, so a new setting can't
//! silently fall back to its default in a profile someone tuned.

use cr30_core::config::{self, Table, Value};
use cr30_core::settings::Settings;

fn keys(t: &Table, prefix: &str, out: &mut Vec<String>) {
    for (k, v) in t.iter() {
        let name = format!("{prefix}{k}");
        match v {
            Value::Table(inner) => keys(inner, &format!("{name}."), out),
            _ => out.push(name),
        }
    }
}

#[test]
fn profiles_load_and_are_complete() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles");
    let mut want = Vec::new();
    keys(&config::parse(&Settings::default().to_toml()).unwrap(), "", &mut want);
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let path = e.unwrap().path();
        if path.extension().is_none_or(|x| x != "toml") {
            continue;
        }
        n += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        let s = Settings::from_toml(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(s.process.line_width > 0.0);
        let mut have = Vec::new();
        keys(&config::parse(&text).unwrap(), "", &mut have);
        let missing: Vec<&String> = want.iter().filter(|k| !have.contains(k)).collect();
        assert!(missing.is_empty(), "{} is missing {missing:?}", path.display());
    }
    assert!(n >= 8, "found only {n} profiles");
}
