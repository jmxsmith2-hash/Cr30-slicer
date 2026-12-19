//! End-to-end slicing: mesh + settings → toolpaths + G-code.

use crate::belt::BeltTransform;
use crate::gcode::{self, Stats};
use crate::layers::{build_layer, LayerCtx};
use crate::mesh::Mesh;
use crate::paths::LayerPaths;
use crate::settings::Settings;
use crate::slice::{slice_mesh_from, LayerSlice, MachineMesh};
use crate::support;
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

pub struct SliceResult {
    pub layers: Vec<LayerPaths>,
    pub gcode: String,
    pub stats: Stats,
    pub warnings: Vec<String>,
    pub slice_ms: u128,
    /// Absolute machine Z (belt position) of relative Z = 0, for mapping
    /// toolpaths back into world space.
    pub z_origin: f64,
    /// Gantry angle used, degrees.
    pub gantry_angle: f64,
}

pub type Progress<'a> = &'a (dyn Fn(f32, &str) + Sync);

/// Lay out `copies` of the part one after another along the belt.
pub fn arrange_copies(mesh: &Mesh, copies: u32, gap: f64) -> Mesh {
    let mut out = mesh.clone();
    let len = mesh.bounds().size()[1];
    for k in 1..copies.max(1) {
        let mut m = mesh.clone();
        m.translate([0.0, k as f64 * (len + gap), 0.0]);
        out.append(&m);
    }
    out
}

pub fn check_fits(mesh: &Mesh, s: &Settings) -> Vec<String> {
    let mut w = Vec::new();
    let b = mesh.bounds();
    let t = BeltTransform::new(s.printer.gantry_angle);
    let max_h = s.printer.gantry_travel * t.sin;
    if b.min[0] < -0.01 || b.max[0] > s.printer.bed_width + 0.01 {
        w.push(format!(
            "Model is outside the belt width (X {:.1}..{:.1}, belt is 0..{:.0} mm).",
            b.min[0], b.max[0], s.printer.bed_width
        ));
    }
    if b.max[2] > max_h + 0.01 {
        w.push(format!(
            "Model is {:.1} mm tall; the gantry reaches {:.1} mm above the belt.",
            b.max[2], max_h
        ));
    }
    if b.min[2].abs() > 0.01 {
        w.push("Model is not sitting on the belt.".into());
    }
    let open = mesh.open_edges();
    if open > 0 {
        w.push(format!("Mesh has {open} open edges (not watertight); slicing will try to repair."));
    }
    w
}

pub fn slice(mesh: &Mesh, s: &Settings, progress: Progress) -> Result<SliceResult, String> {
    let t0 = Instant::now();
    if mesh.triangles.is_empty() {
        return Err("No model loaded".into());
    }
    let t = BeltTransform::new(s.printer.gantry_angle);
    let full = arrange_copies(mesh, s.process.copies, s.process.copy_gap);
    let mut warnings = check_fits(&full, s);

    progress(0.02, "Transforming to belt space");
    let mm = MachineMesh::new(&full, &t);
    progress(0.05, "Slicing");
    let step = t.belt_step(s.process.layer_height);
    // On a belt, a support column under a point at height z is printed
    // z·cot θ of belt travel *before* that point, so supports may need layers
    // ahead of the part's first layer.
    let lead = if s.process.support_enabled {
        let max_z = full.bounds().max[2];
        (max_z * t.cos / t.sin / step).ceil() as usize + 1
    } else {
        0
    };
    let mut slices: Vec<LayerSlice> = slice_mesh_from(&mm, step, lead);
    if slices.iter().all(|l| l.shapes.is_empty()) {
        return Err("Slicing produced no layers. Is the model watertight and on the belt?".into());
    }

    let tm = |label: &str| {
        if std::env::var("CR30_TIMING").is_ok() {
            eprintln!("[{:>7.1} ms] {label}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    };
    tm("sliced");
    progress(0.2, "Generating supports");
    let mut supports = support::generate(&slices, s, &t);
    // Drop leading layers that ended up with nothing to print.
    let first = (0..slices.len())
        .find(|&i| {
            !slices[i].shapes.is_empty()
                || !supports[i].body.is_empty()
                || !supports[i].interface.is_empty()
        })
        .unwrap_or(0);
    let z_origin = mm.z_min - lead as f64 * step + first as f64 * step;
    if first > 0 {
        slices.drain(..first);
        supports.drain(..first);
        let z0 = first as f64 * step;
        for l in &mut slices {
            l.z -= z0;
        }
    }

    tm("supports");
    progress(0.3, "Building toolpaths");
    let seam_x = full.bounds().max[0] + 1000.0;
    let ctx = LayerCtx { s, t, slices: &slices, supports: &supports, seam_x };
    let done = AtomicUsize::new(0);
    let n = slices.len();
    let layers: Vec<LayerPaths> = (0..n)
        .into_par_iter()
        .map(|i| {
            let l = build_layer(&ctx, i);
            let d = done.fetch_add(1, Ordering::Relaxed) + 1;
            if d % 16 == 0 {
                progress(0.3 + 0.6 * d as f32 / n as f32, "Building toolpaths");
            }
            l
        })
        .collect();

    tm("toolpaths");
    progress(0.92, "Writing G-code");
    let out = gcode::write_gcode(s, &layers, &slices);
    tm("gcode");
    if s.process.support_enabled && supports.iter().all(|l| l.body.is_empty() && l.interface.is_empty()) {
        warnings.push("Supports are on, but no overhang needed them.".into());
    }
    progress(1.0, "Done");
    Ok(SliceResult {
        layers,
        gcode: out.gcode,
        stats: out.stats,
        warnings,
        slice_ms: t0.elapsed().as_millis(),
        z_origin,
        gantry_angle: s.printer.gantry_angle,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::Role;

    #[test]
    fn slice_cube_end_to_end() {
        let mut m = Mesh::cube([20.0, 20.0, 20.0]);
        let s = Settings::default();
        m.place_on_belt(s.printer.bed_width);
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        assert!(r.layers.len() > 100);
        let mid = &r.layers[r.layers.len() / 2];
        assert!(mid.paths.iter().any(|p| p.role == Role::OuterWall));
        assert!(mid.paths.iter().any(|p| p.role == Role::SparseInfill));
        assert!(r.gcode.contains("G1 Z"));
        assert!(r.stats.time_s > 60.0);
        // a 20 mm cube at 15% infill uses a few grams of PLA
        assert!(r.stats.filament_g > 2.0 && r.stats.filament_g < 9.0, "{} g", r.stats.filament_g);
        // every X/Y stays on the machine
        for l in &r.layers {
            for p in &l.paths {
                for q in &p.points {
                    assert!(q[1] >= -0.01, "below the belt: {q:?}");
                    assert!(q[0] >= 0.0 && q[0] <= s.printer.bed_width);
                }
            }
        }
    }

    #[test]
    fn supports_under_overhang() {
        // A "T": a post with a wide slab on top that overhangs on both sides in X
        // and towards the front of the belt.
        let mut post = Mesh::cube([6.0, 6.0, 15.0]);
        post.translate([7.0, 7.0, 0.0]);
        let mut slab = Mesh::cube([20.0, 20.0, 3.0]);
        slab.translate([0.0, 0.0, 15.0]);
        let mut m = post;
        m.append(&slab);
        let mut s = Settings::default();
        s.process.support_enabled = true;
        m.place_on_belt(s.printer.bed_width);
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let support_len: f64 = r
            .layers
            .iter()
            .flat_map(|l| l.paths.iter())
            .filter(|p| matches!(p.role, Role::Support | Role::SupportInterface))
            .map(|p| p.length())
            .sum();
        assert!(support_len > 100.0, "support length {support_len}");
    }
}
