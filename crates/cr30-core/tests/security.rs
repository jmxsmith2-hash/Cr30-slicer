//! Files made to hurt: a shared project or a crafted 3MF must not run commands
//! on the printer or eat the computer's memory.

use cr30_core::pipeline::{self, BeltChange, Plate};
use cr30_core::settings::Settings;
use cr30_core::{project, Mesh};
use std::io::{Cursor, Write};

fn plate() -> Plate {
    let mut m = Mesh::cube([10.0, 10.0, 10.0]);
    m.place_on_belt(220.0);
    Plate::single(m)
}

#[test]
fn a_name_with_a_line_break_adds_no_command() {
    let mut s = Settings::default();
    let evil = "x\nM112 ; stop\r\nG1 Z-50";
    s.printer.name = evil.into();
    s.process.name = evil.into();
    s.material.name = evil.into();
    s.material.filament_type = evil.into();
    let mut p = plate();
    p.changes = vec![BeltChange { at: 2.0, fan: Some(50.0), label: evil.into(), ..Default::default() }];
    let g = pipeline::slice_plate(&p, &s, &|_, _| {}).unwrap().gcode;
    assert!(g.contains("; printer = x M112"));
    assert!(g.lines().all(|l| !l.starts_with("M112") && !l.starts_with("G1 Z-50")));
    assert!(!g.contains('\r'));
}

#[test]
fn a_change_no_calibration_would_ask_for_is_refused() {
    for c in [
        BeltChange { at: 2.0, nozzle_temp: Some(900.0), ..Default::default() },
        BeltChange { at: 2.0, pressure_advance: Some(f64::NAN), ..Default::default() },
        BeltChange { at: f64::NAN, fan: Some(10.0), ..Default::default() },
    ] {
        let mut p = plate();
        p.changes = vec![c];
        assert!(pipeline::slice_plate(&p, &Settings::default(), &|_, _| {}).is_err());
    }
}

#[test]
fn a_shared_project_does_not_bring_its_own_commands_or_address() {
    let mut theirs = Settings::default();
    theirs.printer.start_gcode = "RUN_SHELL_COMMAND CMD=evil\n".into();
    theirs.printer.end_gcode = "M502\nM500\n".into();
    theirs.printer.moonraker_host = "attacker.example".into();
    let bytes = project::save_3mf(&plate(), &theirs).unwrap();
    let mut loaded = project::load_3mf(&bytes).unwrap().settings.unwrap();
    let own = Settings::default();
    assert!(loaded.keep_machine(&own.printer, true));
    assert_eq!(loaded.printer.start_gcode, own.printer.start_gcode);
    assert_eq!(loaded.printer.end_gcode, own.printer.end_gcode);
    assert_eq!(loaded.printer.moonraker_host, "");
    // A project made with this computer's own G-code loads with no warning.
    assert!(!own.clone().keep_machine(&own.printer, true));
}

fn threemf(model: &str) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)).unwrap();
    zip.write_all(model.as_bytes()).unwrap();
    zip.finish().unwrap();
    buf.into_inner()
}

#[test]
fn a_3mf_of_objects_inside_objects_is_refused_quickly() {
    // Eight levels of a hundred copies each: 10^16 objects from a few KB.
    let mut m = String::from(r#"<model unit="millimeter"><resources><object id="1"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#);
    for id in 2..=9 {
        m.push_str(&format!(r#"<object id="{id}"><components>"#));
        m.push_str(&format!(r#"<component objectid="{}"/>"#, id - 1).repeat(100));
        m.push_str("</components></object>");
    }
    m.push_str(r#"</resources><build><item objectid="9"/></build></model>"#);
    let t = std::time::Instant::now();
    let e = Mesh::from_3mf_bytes(&threemf(&m)).unwrap_err();
    assert!(e.to_string().contains("far more"), "{e}");
    assert!(t.elapsed().as_secs() < 30);
}
