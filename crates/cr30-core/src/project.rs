//! 3MF projects: the plate (every object, placed on the belt), each object's
//! setting overrides and support paint, and the full settings, in one file.
//!
//! The meshes are standard 3MF, so other slicers open the file too. CR30
//! Slicer's own data lives in `Metadata/cr30_project.toml`.

use crate::mesh::{Mesh, MeshError};
use crate::pipeline::{BeltChange, Plate, PlateObject};
use crate::settings::{ObjectOverrides, Settings};
use crate::config::{self, record, Field, Value};
use std::fmt::Write as _;
use crate::zip::{Archive, Writer};

const PROJECT_FILE: &str = "Metadata/cr30_project.toml";
const MAX_PROJECT_TEXT: u64 = 256 << 20;

#[derive(Default)]
struct ProjectFile {
    version: u32,
    settings: Settings,
    objects: Vec<ProjectObject>,
    changes: Vec<BeltChange>,
}

impl ProjectFile {
    fn to_text(&self) -> String {
        let ProjectFile { version, settings, objects, changes } = self;
        let mut table = config::Table::default();
        for (key, value) in [("version", version.to_value()), ("settings", settings.to_value()), ("objects", objects.to_value()), ("changes", changes.to_value())] {
            if let Some(value) = value {
                table.insert(key, value);
            }
        }
        config::write(&table)
    }

    /// Unlike a profile, a project must have its version, settings and
    /// objects: without them it isn't one of ours.
    fn from_text(text: &str) -> Result<ProjectFile, config::Error> {
        fn read<T: Field>(table: &config::Table, key: &str) -> Result<T, config::Error> {
            let value: &Value = table.get(key).ok_or_else(|| config::Error { line: 0, what: format!("no {key}") })?;
            T::from_value(value).map_err(|e| e.inside(key))
        }
        let table = config::parse(text)?;
        Ok(ProjectFile {
            version: read(&table, "version")?,
            settings: read(&table, "settings")?,
            objects: read(&table, "objects")?,
            changes: if table.get("changes").is_some() { read(&table, "changes")? } else { Vec::new() },
        })
    }
}

#[derive(Default)]
struct ProjectObject {
    name: String,
    overrides: ObjectOverrides,
    /// Run-length encoded support paint: "count:tag,count:tag,...".
    paint: String,
}
record!(ProjectObject { name, overrides, paint });

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn encode_paint(p: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < p.len() {
        let v = p[i];
        let mut j = i;
        while j < p.len() && p[j] == v {
            j += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        let _ = write!(out, "{}:{}", j - i, v);
        i = j;
    }
    out
}

fn decode_paint(s: &str, n: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(n);
    for run in s.split(',').filter(|r| !r.is_empty()) {
        let mut it = run.split(':');
        let count: usize = it.next().and_then(|c| c.parse().ok()).unwrap_or(0);
        let tag: u8 = it.next().and_then(|c| c.parse().ok()).unwrap_or(0);
        out.extend(std::iter::repeat_n(tag, count.min(n.saturating_sub(out.len()))));
    }
    if out.iter().all(|&t| t == 0) {
        return Vec::new();
    }
    out.resize(n, 0);
    out
}

fn model_xml(plate: &Plate) -> String {
    let mut x = String::with_capacity(1 << 20);
    x.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
 <metadata name="Application">CR30 Slicer</metadata>
 <resources>
"#);
    for (k, o) in plate.objects.iter().enumerate() {
        let _ = writeln!(x, "  <object id=\"{}\" name=\"{}\" type=\"model\">\n   <mesh>\n    <vertices>", k + 1, escape_xml(&o.name));
        for v in &o.mesh.vertices {
            let _ = writeln!(x, "     <vertex x=\"{:.6}\" y=\"{:.6}\" z=\"{:.6}\"/>", v[0], v[1], v[2]);
        }
        x.push_str("    </vertices>\n    <triangles>\n");
        for t in &o.mesh.triangles {
            let _ = writeln!(x, "     <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", t[0], t[1], t[2]);
        }
        x.push_str("    </triangles>\n   </mesh>\n  </object>\n");
    }
    x.push_str(" </resources>\n <build>\n");
    for k in 0..plate.objects.len() {
        let _ = writeln!(x, "  <item objectid=\"{}\"/>", k + 1);
    }
    x.push_str(" </build>\n</model>\n");
    x
}

/// Write the plate and settings as a 3MF project.
pub fn save_3mf(plate: &Plate, settings: &Settings) -> Result<Vec<u8>, MeshError> {
    let io = |e: String| MeshError::Invalid(format!("3MF zip: {e}"));
        let mut zip = Writer::default();
        zip.add("[Content_Types].xml", br#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
 <Default Extension="toml" ContentType="text/plain"/>
</Types>
"#).map_err(io)?;
        zip.add("_rels/.rels", br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>
"#).map_err(io)?;
        zip.add("3D/3dmodel.model", model_xml(plate).as_bytes()).map_err(io)?;
        let proj = ProjectFile {
            version: 1,
            settings: settings.clone(),
            objects: plate
                .objects
                .iter()
                .map(|o| ProjectObject {
                    name: o.name.clone(),
                    overrides: o.overrides.clone(),
                    paint: encode_paint(&o.paint),
                })
                .collect(),
            changes: plate.changes.clone(),
        };
        let text = proj.to_text();
        zip.add(PROJECT_FILE, text.as_bytes()).map_err(io)?;
    zip.finish().map_err(io)
}

/// A loaded 3MF. `settings` and exact placement are present when the file
/// was saved by CR30 Slicer; otherwise objects need placing on the belt.
pub struct LoadedProject {
    pub plate: Plate,
    pub settings: Option<Settings>,
}

pub fn load_3mf(data: &[u8]) -> Result<LoadedProject, MeshError> {
    let objs = Mesh::objects_from_3mf_bytes(data)?;
    let mut proj: Option<ProjectFile> = None;
    if let Ok(zip) = Archive::open(data) {
        if let Some(entry) = zip.find(PROJECT_FILE) {
            if let Ok(text) = crate::mesh::read_text(&zip, entry, &mut { MAX_PROJECT_TEXT }) {
                proj = ProjectFile::from_text(&text).ok();
                if let Some(p) = proj.as_mut() {
                    p.settings.migrate();
                }
            }
        }
    }
    let mut plate = Plate::default();
    for (k, (name, mesh)) in objs.into_iter().enumerate() {
        let mut o = PlateObject::new(name, mesh);
        if let Some(po) = proj.as_ref().and_then(|p| p.objects.get(k)) {
            if !po.name.is_empty() {
                o.name = po.name.clone();
            }
            o.overrides = po.overrides.clone();
            o.paint = decode_paint(&po.paint, o.mesh.triangles.len());
        }
        plate.objects.push(o);
    }
    if let Some(p) = &proj {
        plate.changes = p.changes.clone();
    }
    Ok(LoadedProject { plate, settings: proj.map(|p| p.settings) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::InfillPattern;

    #[test]
    fn project_roundtrip() {
        let mut a = PlateObject::new("Bracket <A>", Mesh::cube([10.0, 10.0, 10.0]));
        a.overrides.wall_count = Some(5);
        a.overrides.infill_pattern = Some(InfillPattern::Honeycomb);
        a.paint = vec![0, 0, 1, 1, 1, 2, 0, 0, 0, 0, 0, 0];
        let mut b = PlateObject::new("Pin", Mesh::cube([5.0, 5.0, 20.0]));
        b.mesh.translate([30.0, 0.0, 0.0]);
        let plate = Plate {
            objects: vec![a, b],
            changes: vec![BeltChange { at: 12.5, nozzle_temp: Some(205.0), label: "205 °C".into(), ..Default::default() }],
        };
        let mut s = Settings::default();
        s.process.wall_count = 4;
        s.material = crate::settings::MaterialSettings::petg();
        let bytes = save_3mf(&plate, &s).unwrap();
        let l = load_3mf(&bytes).unwrap();
        assert_eq!(l.plate.objects.len(), 2);
        assert_eq!(l.plate.objects[0].name, "Bracket <A>");
        assert_eq!(l.plate.objects[0].overrides.wall_count, Some(5));
        assert_eq!(l.plate.objects[0].paint, plate.objects[0].paint);
        assert!(l.plate.objects[1].paint.is_empty());
        assert_eq!(l.plate.objects[1].mesh.bounds().min[0], 30.0);
        assert_eq!(l.plate.changes, plate.changes);
        let ls = l.settings.unwrap();
        assert_eq!(ls.process.wall_count, 4);
        assert_eq!(ls.material.filament_type, "PETG");
        // and it still opens as a plain mesh
        let m = Mesh::from_3mf_bytes(&bytes).unwrap();
        assert_eq!(m.triangles.len(), 24);
    }
}
