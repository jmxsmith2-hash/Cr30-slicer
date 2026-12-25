//! End-to-end slicing: mesh + settings → toolpaths + G-code.

use crate::belt::BeltTransform;
use crate::gcode::{self, Stats};
use crate::geom::{self, Shapes};
use crate::layers::{build_layer, LayerCtx, ObjectLayers};
use crate::mesh::Mesh;
use crate::paths::LayerPaths;
use crate::settings::{ObjectOverrides, Settings};
use crate::paths::{ExtrusionPath, Role};
use crate::settings::BrimType;
use crate::slice::{
    paint_regions, painted_ranges, plan_adaptive, plan_uniform, slice_plan, LayerPlan, LayerSlice, MachineMesh,
};
use crate::support::{self, SupportLayer};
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
    /// A flat-bed file opened for viewing (not a belt print): layer points
    /// are plain X/Y and `z` is height above the bed.
    pub planar: bool,
}

pub type Progress<'a> = &'a (dyn Fn(f32, &str) + Sync);

/// Paint, one byte per triangle. The low two bits are support paint
/// (enforce / block), the next two seam paint, then fine layers.
pub const PAINT_NONE: u8 = 0;
pub const PAINT_ENFORCE: u8 = 1;
pub const PAINT_BLOCK: u8 = 2;
pub const PAINT_SUPPORT_MASK: u8 = 3;
pub const PAINT_SEAM: u8 = 4;
pub const PAINT_NO_SEAM: u8 = 8;
pub const PAINT_SEAM_MASK: u8 = 12;
pub const PAINT_FINE: u8 = 16;

/// The paint group (mask) a paint value belongs to.

/// Support standing on the model beyond this, mm³, gets a warning.
const ON_MODEL_WARN_MM3: f64 = 5.0;
pub fn paint_mask(tag: u8) -> u8 {
    match tag {
        PAINT_ENFORCE | PAINT_BLOCK => PAINT_SUPPORT_MASK,
        PAINT_SEAM | PAINT_NO_SEAM => PAINT_SEAM_MASK,
        _ => tag,
    }
}

/// A change that takes effect from a belt position on (calibration prints).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BeltChange {
    /// Absolute belt position (machine Z, mm) from which this applies.
    pub at: f64,
    pub nozzle_temp: Option<f64>,
    pub pressure_advance: Option<f64>,
    pub retract_length: Option<f64>,
    pub fan: Option<f64>,
    /// Shown in the G-code next to the change.
    pub label: String,
}

/// Changes along the belt come from calibration prints, but a project file can
/// carry them too: each value must be one a calibration could ask for.
fn check_changes(changes: &[BeltChange], s: &Settings) -> Result<(), String> {
    // A temperature tower goes 15 °C above the material's temperature.
    let hot = if s.printer.firmware == crate::settings::Firmware::Marlin { 260.0 } else { 250.0 } + 15.0;
    let within = |v: Option<f64>, lo: f64, hi: f64| v.is_none_or(|v| v >= lo && v <= hi);
    let ok = changes.iter().all(|c| {
        c.at.is_finite()
            && within(c.nozzle_temp, 0.0, hot)
            && within(c.pressure_advance, 0.0, 2.0)
            && within(c.retract_length, 0.0, 20.0)
            && within(c.fan, 0.0, 100.0)
    });
    if ok {
        Ok(())
    } else {
        Err("A change along the belt (from the project file) asks for a value this printer can't use.".into())
    }
}

/// One object on the belt, already placed in world coordinates.
#[derive(Clone, Debug, Default)]
pub struct PlateObject {
    pub name: String,
    pub mesh: Mesh,
    pub overrides: ObjectOverrides,
    /// Support paint per triangle ([`PAINT_ENFORCE`] / [`PAINT_BLOCK`]); may be empty.
    pub paint: Vec<u8>,
}

impl PlateObject {
    pub fn new(name: impl Into<String>, mesh: Mesh) -> Self {
        PlateObject { name: name.into(), mesh, overrides: Default::default(), paint: Vec::new() }
    }

    pub fn has_paint(&self, tag: u8) -> bool {
        let m = paint_mask(tag);
        self.paint.iter().any(|&p| p & m == tag)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plate {
    pub objects: Vec<PlateObject>,
    /// Settings that change along the belt (calibration prints).
    pub changes: Vec<BeltChange>,
}

impl Plate {
    pub fn single(mesh: Mesh) -> Self {
        Plate { objects: vec![PlateObject::new("Object", mesh)], changes: Vec::new() }
    }

    pub fn bounds(&self) -> Option<crate::mesh::Aabb> {
        let mut it = self.objects.iter().filter(|o| !o.mesh.triangles.is_empty());
        let mut b = it.next()?.mesh.bounds();
        for o in it {
            let c = o.mesh.bounds();
            for k in 0..3 {
                b.min[k] = b.min[k].min(c.min[k]);
                b.max[k] = b.max[k].max(c.max[k]);
            }
        }
        Some(b)
    }

    /// Pack objects in rows across the belt; rows follow each other along it.
    pub fn arrange(&mut self, bed_width: f64, gap: f64) {
        let sizes: Vec<[f64; 3]> = self.objects.iter().map(|o| o.mesh.bounds().size()).collect();
        let mut rows: Vec<Vec<usize>> = Vec::new();
        let mut x = 0.0;
        for (k, sz) in sizes.iter().enumerate() {
            if rows.is_empty() || (x + sz[0] > bed_width && !rows.last().unwrap().is_empty()) {
                rows.push(Vec::new());
                x = 0.0;
            }
            rows.last_mut().unwrap().push(k);
            x += sz[0] + gap;
        }
        let mut y = 0.0;
        for row in rows {
            let width: f64 = row.iter().map(|&k| sizes[k][0]).sum::<f64>() + gap * (row.len() as f64 - 1.0);
            let mut x = ((bed_width - width) * 0.5).max(0.0);
            let mut len: f64 = 0.0;
            for &k in &row {
                let b = self.objects[k].mesh.bounds();
                self.objects[k].mesh.translate([x - b.min[0], y - b.min[1], -b.min[2]]);
                x += sizes[k][0] + gap;
                len = len.max(sizes[k][1]);
            }
            y += len + gap;
        }
    }

    /// The plate repeated `copies` times along the belt.
    pub fn with_copies(&self, copies: u32, gap: f64) -> Plate {
        if copies <= 1 {
            return self.clone();
        }
        let Some(b) = self.bounds() else { return self.clone() };
        let len = b.size()[1];
        let mut out = Plate { objects: Vec::new(), changes: self.changes.clone() };
        for k in 0..copies {
            for o in &self.objects {
                let mut c = o.clone();
                c.mesh.translate([0.0, k as f64 * (len + gap), 0.0]);
                if copies > 1 {
                    c.name = format!("{} #{}", o.name, k + 1);
                }
                out.objects.push(c);
            }
        }
        out
    }
}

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

/// The longest single part, mm along the belt. The belt never ends, but
/// nothing real is this long: a model that is usually has the wrong units
/// (micrometres) or a stray point far away, and slicing it would mean
/// millions of layers.
pub const MAX_PART_LENGTH: f64 = 5_000.0;
/// The longest whole print, copies included, mm along the belt.
pub const MAX_RUN_LENGTH: f64 = 30_000.0;

/// Why a model can't be printed at all, if it can't: wider than the belt,
/// taller than the gantry reaches, or absurdly long. Slicing refuses these
/// instead of writing G-code that would run off the belt or into the
/// gantry.
pub fn fit_error(mesh: &Mesh, s: &Settings) -> Option<String> {
    let b = mesh.bounds();
    if b.max[1] - b.min[1] > MAX_PART_LENGTH {
        return Some(format!(
            "is {:.1} m long along the belt; nothing that long is printable. Check the file's units \
             (micrometres?) or look for a stray point far from the rest.",
            (b.max[1] - b.min[1]) / 1000.0
        ));
    }
    let t = BeltTransform::new(s.printer.gantry_angle);
    let max_h = s.printer.gantry_travel * t.sin;
    if b.min[0] < -0.01 || b.max[0] > s.printer.bed_width + 0.01 {
        return Some(if b.max[0] - b.min[0] > s.printer.bed_width {
            format!(
                "is {:.1} mm wide, but the belt is {:.0} mm. Scale it down or rotate it.",
                b.max[0] - b.min[0],
                s.printer.bed_width
            )
        } else {
            format!("hangs off the side of the belt (X {:.1}..{:.1}). Move it or press Arrange.", b.min[0], b.max[0])
        });
    }
    if b.max[2] > max_h + 0.01 {
        return Some(format!(
            "is {:.1} mm tall, but the gantry reaches {:.1} mm above the belt. Scale it down or lay it flat.",
            b.max[2], max_h
        ));
    }
    let size = (0..3).map(|k| b.max[k] - b.min[k]).fold(0.0, f64::max);
    if size < s.process.line_width {
        return Some(format!(
            "is only {size:.2} mm across, smaller than one {:.2} mm line: too small to print. Scale it up.",
            s.process.line_width
        ));
    }
    None
}

pub fn check_fits(mesh: &Mesh, s: &Settings) -> Vec<String> {
    let mut w = Vec::new();
    let b = mesh.bounds();
    let t = BeltTransform::new(s.printer.gantry_angle);
    let max_h = s.printer.gantry_travel * t.sin;
    if b.max[1] - b.min[1] > MAX_PART_LENGTH {
        w.push(format!(
            "Model is {:.1} m long along the belt: check the file's units (micrometres?) or for a stray point far away.",
            (b.max[1] - b.min[1]) / 1000.0
        ));
    }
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
    let thin = (b.max[0] - b.min[0]).min(b.max[1] - b.min[1]);
    if thin < s.process.line_width && b.max[2] - b.min[2] > s.process.line_width {
        w.push(format!(
            "Model is only {thin:.2} mm thick: parts thinner than a {:.2} mm line don't print.",
            s.process.line_width
        ));
    }
    let open = mesh.open_edges();
    if open > 0 {
        w.push(format!("Mesh has {open} open edges (not watertight); slicing will try to repair."));
    }
    w
}

/// Copies are named "part #1", "part #2"…: say a warning once for all of
/// them instead of once per copy.
fn fold_copies(warnings: Vec<String>) -> Vec<String> {
    fn strip(w: &str) -> String {
        let mut out = String::with_capacity(w.len());
        let mut rest = w;
        while let Some(i) = rest.find(" #") {
            let digits = rest[i + 2..].bytes().take_while(u8::is_ascii_digit).count();
            out.push_str(&rest[..i]);
            if digits == 0 {
                out.push_str(" #");
            }
            rest = &rest[i + 2 + digits..];
        }
        out.push_str(rest);
        out
    }
    let mut out: Vec<(String, usize)> = Vec::new();
    for w in warnings {
        let key = strip(&w);
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 += 1,
            None => out.push((key, 1)),
        }
    }
    out.into_iter().map(|(w, n)| if n > 1 { format!("{w} (all {n} copies)") } else { w }).collect()
}

/// One message for a list of bad settings: all of them if a few, else the
/// first few and a count.
pub fn settings_error(bad: &[String]) -> String {
    let shown = bad.len().min(4);
    let mut e = format!("Fix {} before slicing: ", if bad.len() == 1 { "this setting" } else { "these settings" });
    e += &bad[..shown].join("; ");
    if bad.len() > shown {
        e += &format!("; and {} more", bad.len() - shown);
    }
    e
}

/// Slice a single mesh (with the profile's copies along the belt).
pub fn slice(mesh: &Mesh, s: &Settings, progress: Progress) -> Result<SliceResult, String> {
    slice_plate(&Plate::single(mesh.clone()), s, progress)
}

pub fn slice_plate(plate: &Plate, s: &Settings, progress: Progress) -> Result<SliceResult, String> {
    let t0 = Instant::now();
    let tm = |label: &str| {
        if std::env::var("CR30_TIMING").is_ok() {
            eprintln!("[{:>7.1} ms] {label}", t0.elapsed().as_secs_f64() * 1000.0);
        }
    };
    let bad = s.problems();
    if !bad.is_empty() {
        return Err(settings_error(&bad));
    }
    check_changes(&plate.changes, s)?;
    for o in &plate.objects {
        let bad = s.with_overrides(&o.overrides).problems();
        if !bad.is_empty() {
            let name = if o.name.is_empty() { "an object" } else { o.name.as_str() };
            return Err(format!("In the settings for {name}: {}", settings_error(&bad)));
        }
    }
    // Check the run's length before making the copies (thousands of copies
    // of a big model would fill memory first).
    if let Some(b) = plate.bounds() {
        let n = s.process.copies.max(1) as f64;
        let run = b.size()[1] * n + s.process.copy_gap * (n - 1.0);
        if run > MAX_RUN_LENGTH && b.size()[1] <= MAX_PART_LENGTH {
            return Err(format!(
                "The plate runs {:.1} m along the belt (copies included); the limit is {:.0} m. Use fewer copies.",
                run / 1000.0,
                MAX_RUN_LENGTH / 1000.0
            ));
        }
    }
    let plate = plate.with_copies(s.process.copies, s.process.copy_gap);
    let objects: Vec<&PlateObject> = plate.objects.iter().filter(|o| !o.mesh.triangles.is_empty()).collect();
    if objects.is_empty() {
        return Err("No model loaded".into());
    }
    for o in &objects {
        if let Some(e) = fit_error(&o.mesh, s) {
            let name = if o.name.is_empty() { "The model" } else { o.name.as_str() };
            return Err(format!("{name} {e}"));
        }
    }
    let (lo, hi) = objects.iter().fold((f64::MAX, f64::MIN), |(lo, hi), o| {
        let b = o.mesh.bounds();
        (lo.min(b.min[1]), hi.max(b.max[1]))
    });
    if hi - lo > MAX_RUN_LENGTH {
        return Err(format!(
            "The plate runs {:.1} m along the belt; the limit is {:.0} m. Move the objects closer together.",
            (hi - lo) / 1000.0,
            MAX_RUN_LENGTH / 1000.0
        ));
    }
    let t = BeltTransform::new(s.printer.gantry_angle);
    let mut warnings = Vec::new();
    for o in &objects {
        for w in check_fits(&o.mesh, s) {
            warnings.push(if objects.len() > 1 { format!("{}: {w}", o.name) } else { w });
        }
    }
    if s.material.needs_enclosure() {
        warnings.push(format!(
            "{} warps and cracks in open air; print it inside an enclosure.",
            s.material.filament_type
        ));
    }
    // Overlapping objects would print on top of each other. Boxes are
    // checked in the world and in belt (machine) space: parts that lean with
    // the gantry, like the calibration blocks, have overlapping world boxes
    // but are clearly apart along the belt.
    let machine_bounds: Vec<([f64; 3], [f64; 3])> = objects
        .iter()
        .map(|o| {
            let mut lo = [f64::MAX; 3];
            let mut hi = [f64::MIN; 3];
            for v in &o.mesh.vertices {
                let m = t.world_to_machine(*v);
                for k in 0..3 {
                    lo[k] = lo[k].min(m[k]);
                    hi[k] = hi[k].max(m[k]);
                }
            }
            (lo, hi)
        })
        .collect();
    let apart = |a: usize, b: usize| {
        let ((plo, phi), (qlo, qhi)) = (machine_bounds[a], machine_bounds[b]);
        (0..3).any(|k| plo[k] >= qhi[k] - 0.01 || qlo[k] >= phi[k] - 0.01)
    };
    for a in 0..objects.len() {
        for b in a + 1..objects.len() {
            let (p, q) = (objects[a].mesh.bounds(), objects[b].mesh.bounds());
            if (0..3).all(|k| p.min[k] < q.max[k] - 0.01 && q.min[k] < p.max[k] - 0.01) && !apart(a, b) {
                warnings.push(format!("{} and {} overlap. Use Arrange to space them out.", objects[a].name, objects[b].name));
            }
        }
    }

    tm("checks");
    progress(0.02, "Transforming to belt space");
    let obj_settings: Vec<Settings> = objects.iter().map(|o| s.with_overrides(&o.overrides)).collect();
    let machine: Vec<MachineMesh> = objects.par_iter().map(|o| MachineMesh::new(&o.mesh, &t)).collect();
    let wants_support: Vec<bool> = objects
        .iter()
        .zip(&obj_settings)
        .map(|(o, os)| os.process.support_enabled || o.has_paint(PAINT_ENFORCE))
        .collect();
    let any_support = wants_support.iter().any(|w| *w);
    tm("belt space");

    // Belt grip: footprints, brim area, and parts that barely touch the belt.
    let footprints: Vec<Shapes> = objects.iter().map(|o| crate::brim::footprint(&o.mesh)).collect();
    let brim_region = if s.process.brim_type != BrimType::None {
        // Keep the brim on the belt: a model near the edge gets a narrower brim there.
        let m = s.process.first_layer_width.max(0.2);
        let belt: Shapes = vec![vec![vec![[m, -1e5], [s.printer.bed_width - m, -1e5], [s.printer.bed_width - m, 1e5], [m, 1e5]]]];
        crate::geom::intersection(&crate::brim::region(&footprints, &s.process), &belt)
    } else {
        for (o, f) in objects.iter().zip(&footprints) {
            if let Some(w) = crate::brim::contact_warning(&o.name, &o.mesh, f) {
                warnings.push(w);
            }
        }
        Vec::new()
    };
    let brim_y = crate::brim::y_range(&brim_region);

    tm("footprints");
    progress(0.05, "Planning layers");
    let p = &s.process;
    // On a belt, a support column under a point at height z is printed
    // z·cot θ of belt travel *before* that point, so supports may need layers
    // ahead of the part's first layer.
    let max_z = plate.bounds().map(|b| b.max[2]).unwrap_or(0.0);
    let z_min = machine.iter().map(|m| m.z_min).fold(f64::MAX, f64::min);
    let z_max = machine.iter().map(|m| m.z_max).fold(f64::MIN, f64::max);
    let lead_step = t.belt_step(p.layer_height);
    let mut lead = if any_support { (max_z * t.cos / t.sin / lead_step).ceil() as usize + 1 } else { 0 };
    if any_support {
        // ...and their feet start a little earlier still.
        lead += ((support::FOOT_REACH + p.tree_max_diameter) / lead_step).ceil() as usize;
    }
    if let Some((y0, _)) = brim_y {
        // The brim reaches the belt ahead of the part.
        lead = lead.max(((z_min - y0) / lead_step).ceil().max(0.0) as usize);
    }
    // Painted "fine layers".
    let fine: Vec<(f64, f64)> = objects
        .iter()
        .zip(&machine)
        .filter(|(o, _)| o.has_paint(PAINT_FINE))
        .flat_map(|(o, m)| painted_ranges(m, &o.paint, PAINT_FINE))
        .collect();
    let mut plan: Vec<LayerPlan> = if p.adaptive_layers || !fine.is_empty() {
        let pairs: Vec<(&Mesh, &MachineMesh)> = objects.iter().map(|o| &o.mesh).zip(machine.iter()).collect();
        let (lo, hi, cusp) = if p.adaptive_layers {
            (p.adaptive_min_height, p.adaptive_max_height, p.adaptive_max_cusp)
        } else {
            (p.painted_layer_height.min(p.layer_height), p.layer_height, f64::INFINITY)
        };
        plan_adaptive(&pairs, &t, lo, hi, cusp, p.layer_height, lead, &fine, p.painted_layer_height)
    } else {
        plan_uniform(z_min, z_max, p.layer_height, &t, lead)
    };
    if let (Some((_, y1)), Some(last)) = (brim_y, plan.last().copied()) {
        // ...and past its end.
        let mut lo = last.lo + last.step;
        while lo < y1 {
            plan.push(LayerPlan { lo, step: lead_step, height: p.layer_height });
            lo += lead_step;
        }
    }
    if plan.is_empty() {
        return Err("Slicing produced no layers. Is the model watertight and on the belt?".into());
    }

    tm("layer plan");
    progress(0.08, "Slicing");
    let mut obj_slices: Vec<Vec<LayerSlice>> = machine.iter().map(|m| slice_plan(m, &plan)).collect();
    let n = plan.len();
    let mut all: Vec<LayerSlice> = (0..n)
        .into_par_iter()
        .map(|i| {
            let base = &obj_slices[0][i];
            let shapes = if obj_slices.len() == 1 {
                base.shapes.clone()
            } else {
                let parts: Vec<Shapes> = obj_slices.iter().map(|o| o[i].shapes.clone()).collect();
                geom::union_all(&parts)
            };
            LayerSlice { z: base.z, height: base.height, step: base.step, shapes }
        })
        .collect();
    if all.iter().all(|l| l.shapes.is_empty()) {
        return Err("Slicing produced no layers. Is the model watertight and on the belt?".into());
    }
    tm("sliced");

    progress(0.2, "Generating supports");
    let mut supports = if any_support {
        let w = p.line_width;
        let mut ov_all: Vec<Shapes> = vec![Vec::new(); n];
        for (k, o) in objects.iter().enumerate() {
            if !wants_support[k] {
                continue;
            }
            let os = &obj_settings[k];
            let auto = support::overhangs(&obj_slices[k], os, &t);
            let auto = support::skip_short_gaps(&obj_slices[k], auto, &t, os.process.support_skip_gap);
            let enforce = if o.has_paint(PAINT_ENFORCE) {
                paint_regions(&machine[k], &o.paint, PAINT_ENFORCE, &plan, w)
            } else {
                Vec::new()
            };
            let block = if o.has_paint(PAINT_BLOCK) {
                paint_regions(&machine[k], &o.paint, PAINT_BLOCK, &plan, w)
            } else {
                Vec::new()
            };
            let ov = support::apply_paint(&obj_slices[k], auto, &enforce, &block, os.process.support_enabled, w);
            ov_all = ov_all
                .into_par_iter()
                .zip(ov)
                .map(|(a, b)| if a.is_empty() { b } else if b.is_empty() { a } else { geom::union(&a, &b) })
                .collect();
        }
        let sup = support::generate(&all, &ov_all, s, &t);
        // Per object: ten copies of a part whose supports barely touch it
        // are no more of a problem than one.
        if support::volume_on_model(&all, &sup, &t, w) > ON_MODEL_WARN_MM3 * objects.len() as f64 {
            warnings.push(
                "Some supports stand on the model itself (inside a cavity or on a lower surface). They leave marks \
                 there and can be hard to get out of a narrow opening: paint a support blocker there if you don't \
                 need them, or turn the part."
                    .into(),
            );
        }
        sup
    } else {
        vec![SupportLayer::default(); n]
    };

    // Painted seams.
    let seam_paint = |k: usize, tag: u8| -> Vec<Shapes> {
        if objects[k].has_paint(tag) {
            paint_regions(&machine[k], &objects[k].paint, tag, &plan, p.line_width * 2.0)
        } else {
            Vec::new()
        }
    };
    let mut seam_enforce: Vec<Vec<Shapes>> = (0..objects.len()).map(|k| seam_paint(k, PAINT_SEAM)).collect();
    let mut seam_block: Vec<Vec<Shapes>> = (0..objects.len()).map(|k| seam_paint(k, PAINT_NO_SEAM)).collect();
    let mut brims: Vec<Vec<ExtrusionPath>> = if brim_region.is_empty() {
        Vec::new()
    } else {
        plan.par_iter().map(|pl| crate::brim::layer_paths(&brim_region, pl, p.first_layer_width)).collect()
    };

    // Where a brim already covers the belt, supports need no foot of their own.
    for (l, b) in supports.iter_mut().zip(&brims) {
        if l.foot.is_empty() || b.is_empty() {
            continue;
        }
        let w = p.line_width;
        let taken: Shapes = b
            .iter()
            .map(|q| {
                let (a, c) = q.points.iter().fold((f64::MAX, f64::MIN), |m, v| (m.0.min(v[0]), m.1.max(v[0])));
                vec![vec![[a - w, -1.0], [c + w, -1.0], [c + w, 10.0], [a - w, 10.0]]]
            })
            .collect();
        l.foot = crate::geom::difference(&l.foot, &crate::geom::union_all(&[taken]));
    }

    // Drop leading layers that ended up with nothing to print.
    let first = (0..n)
        .find(|&i| {
            !all[i].shapes.is_empty()
                || !supports[i].is_empty()
                || brims.get(i).is_some_and(|b| !b.is_empty())
        })
        .unwrap_or(0);
    let z_origin = plan[first].lo;
    if first > 0 {
        let z0 = all[first].z - all[first].step * 0.5;
        let fix = |v: &mut Vec<LayerSlice>| {
            v.drain(..first);
            for l in v.iter_mut() {
                l.z -= z0;
            }
        };
        fix(&mut all);
        for o in &mut obj_slices {
            fix(o);
        }
        supports.drain(..first);
        for v in seam_enforce.iter_mut().chain(seam_block.iter_mut()) {
            if !v.is_empty() {
                v.drain(..first);
            }
        }
        if !brims.is_empty() {
            brims.drain(..first);
        }
    }
    tm("supports");

    progress(0.3, "Building toolpaths");
    let seam_x = plate.bounds().map(|b| b.max[0]).unwrap_or(0.0) + 1000.0;
    let mut obj_layers: Vec<ObjectLayers> = obj_settings
        .into_iter()
        .zip(obj_slices)
        .zip(seam_enforce.into_iter().zip(seam_block))
        .map(|((s, slices), (se, sb))| {
            let mut o = ObjectLayers::new(s, slices);
            o.seam_enforce = se;
            o.seam_block = sb;
            o
        })
        .collect();
    for o in &mut obj_layers {
        if o.s.process.infill_pattern == crate::settings::InfillPattern::Lightning && o.s.process.infill_density > 0.001 {
            o.lightning = crate::lightning::generate(o, &t);
        }
    }
    tm("lightning");
    let ctx = LayerCtx { s, t, objects: &obj_layers, supports: &supports, seam_x, brims: &brims };
    let done = AtomicUsize::new(0);
    let n = all.len();
    let mut layers: Vec<LayerPaths> = (0..n)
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
    // Slivers at the far end can be too thin to print: drop trailing empty layers.
    while layers.len() > 1 && layers.last().is_some_and(|l| l.paths.is_empty()) {
        layers.pop();
        all.truncate(layers.len());
    }
    let model = |r: Role| !matches!(r, Role::Support | Role::SupportInterface | Role::Brim);
    if !layers.iter().any(|l| l.paths.iter().any(|p| model(p.role))) {
        return Err(format!(
            "Nothing to print: the model is thinner than the thinnest line the nozzle can lay ({} mm) \
             everywhere. Scale it up or make it thicker.",
            p.min_line_width.max(0.05)
        ));
    }
    progress(0.92, "Writing G-code");
    let out = gcode::write_gcode(s, &layers, &all, &plate.changes, z_origin);
    tm("gcode");
    progress(1.0, "Done");
    Ok(SliceResult {
        layers,
        gcode: out.gcode,
        stats: out.stats,
        warnings: fold_copies(warnings),
        slice_ms: t0.elapsed().as_millis(),
        z_origin,
        gantry_angle: s.printer.gantry_angle,
        planar: false,
    })
}

#[cfg(test)]
mod tests {
    /// Settings that can't work are refused with the setting named, before
    /// any slicing (zero layer height once crashed; NaN widths panicked in
    /// the geometry library; zero speeds wrote F0 moves).
    #[test]
    fn impossible_settings_are_refused() {
        use super::*;
        let mut m = Mesh::cube([10.0, 10.0, 5.0]);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        s.process.layer_height = 0.0;
        s.process.line_width = f64::NAN;
        let e = slice(&m, &s, &|_, _| {}).err().expect("must refuse");
        assert!(e.contains("Layer height (layer_height) is 0; it must be 0.04 to 0.4 mm"), "{e}");
        assert!(e.contains("Line width (line_width) is NaN"), "{e}");
        // A bad per-object override is caught too, with the object named.
        let mut plate = Plate::single(m.clone());
        plate.objects[0].name = "bracket".into();
        plate.objects[0].overrides.infill_density = Some(7.0);
        let e = slice_plate(&plate, &Settings::default(), &|_, _| {}).err().expect("must refuse");
        assert!(e.starts_with("In the settings for bracket") && e.contains("infill_density"), "{e}");
        // Every built-in preset and shipped profile passes.
        for p in crate::settings::ProcessSettings::presets() {
            for mat in crate::settings::MaterialSettings::presets() {
                let s = Settings { process: p.clone(), material: mat, ..Settings::default() };
                assert!(s.problems().is_empty(), "{}: {:?}", s.process.name, s.problems());
            }
        }
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../profiles");
        for f in std::fs::read_dir(dir).unwrap() {
            let f = f.unwrap().path();
            let s = Settings::from_toml(&std::fs::read_to_string(&f).unwrap()).unwrap();
            assert!(s.problems().is_empty(), "{}: {:?}", f.display(), s.problems());
        }
    }

    /// A pin thinner than two lines but wider than one (detail on
    /// miniatures) is cut by each tilted layer into a blob too round for a
    /// centre line and too small for a loop. Pins of 0.5 and 0.6 mm once
    /// printed nothing at all; now each layer gets one short line and the
    /// plastic matches the pin, as it does for pins thick enough for walls.
    /// Something thinner than the thinnest line is refused, not sliced to
    /// an empty file.
    #[test]
    fn thin_pins_print_and_hairlines_are_refused() {
        use super::*;
        let s = Settings::default();
        let fil_area = std::f64::consts::PI * (s.printer.filament_diameter / 2.0).powi(2);
        for d in [0.5, 0.6, 0.8] {
            let mut m = Mesh::cylinder(d / 2.0, 30.0, 24);
            m.place_on_belt(200.0);
            let r = slice(&m, &s, &|_, _| {}).ok().expect("slices");
            let printed = r.layers.iter().filter(|l| l.paths.iter().any(|p| p.role == Role::OuterWall)).count();
            assert!(printed as f64 > 0.9 * r.layers.len() as f64, "d {d}: {printed} of {} layers print", r.layers.len());
            let vol = r.stats.filament_mm * fil_area;
            let solid = std::f64::consts::PI * (d / 2.0).powi(2) * 30.0;
            assert!(vol > 0.7 * solid && vol < 1.2 * solid, "d {d}: {vol:.2} mm³ for a {solid:.2} mm³ pin");
        }
        let mut hair = Mesh::cube([0.05, 20.0, 10.0]);
        hair.place_on_belt(200.0);
        let e = slice(&hair, &s, &|_, _| {}).err().expect("must refuse");
        assert!(e.starts_with("Nothing to print"), "{e}");
    }

    /// A belt wired to run the other way (belt_direction = -1): every belt
    /// move, the start and end G-code's included, must still carry the
    /// print away from the nozzle. The stock start G-code once rolled the
    /// belt 3 mm back into the purge line and 20 mm back at the end.
    #[test]
    fn a_reversed_belt_passes_the_self_check() {
        use super::*;
        let mut m = Mesh::cube([10.0, 10.0, 5.0]);
        m.place_on_belt(200.0);
        for fw in [crate::settings::Firmware::Klipper, crate::settings::Firmware::Marlin] {
            let mut s = Settings::default();
            s.printer.firmware = fw;
            s.printer.start_gcode = match fw {
                crate::settings::Firmware::Klipper => crate::settings::DEFAULT_START_KLIPPER.into(),
                crate::settings::Firmware::Marlin => crate::settings::DEFAULT_START_MARLIN.into(),
            };
            s.printer.belt_direction = -1.0;
            let r = slice(&m, &s, &|_, _| {}).ok().expect("slices");
            let rep = crate::check::check_gcode(&r.gcode, &s);
            assert!(rep.errors() == 0, "{fw:?}: {}", rep.headline());
            assert!(r.gcode.contains("G1 Z-3 F300") && r.gcode.contains("G1 Z-20 F300"), "{fw:?}");
        }
    }

    /// A stray point 668 m down the belt (a real mangled STL) once made the
    /// slicer plan millions of layers and abort on a 28 GB allocation. Too
    /// long a part, or too many copies, is now refused up front.
    #[test]
    fn absurd_lengths_are_refused() {
        use super::*;
        let s = Settings::default();
        let mut m = Mesh::cube([12.0, 12.0, 8.0]);
        m.vertices.push([12.0, 668_387.0, 0.0]);
        let n = m.vertices.len() as u32 - 1;
        m.triangles.push([1, 2, n]);
        m.place_on_belt(s.printer.bed_width);
        let e = slice(&m, &s, &|_, _| {}).err().expect("must refuse");
        assert!(e.contains("668.4 m long") && e.contains("units"), "{e}");
        let mut many = s.clone();
        many.process.copies = 800;
        let mut c = Mesh::cube([20.0, 40.0, 10.0]);
        c.place_on_belt(s.printer.bed_width);
        let e = slice(&c, &many, &|_, _| {}).err().expect("must refuse");
        assert!(e.contains("fewer copies"), "{e}");
    }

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

    fn t_shape() -> Mesh {
        let mut post = Mesh::cube([6.0, 6.0, 15.0]);
        post.translate([7.0, 7.0, 0.0]);
        let mut slab = Mesh::cube([20.0, 20.0, 3.0]);
        slab.translate([0.0, 0.0, 15.0]);
        let mut m = post;
        m.append(&slab);
        m.place_on_belt(200.0);
        m
    }

    fn role_len(r: &SliceResult, roles: &[Role]) -> f64 {
        r.layers
            .iter()
            .flat_map(|l| l.paths.iter())
            .filter(|p| roles.contains(&p.role))
            .map(|p| p.length())
            .sum()
    }

    #[test]
    fn tree_supports() {
        let mut s = Settings::default();
        s.process.support_enabled = true;
        s.process.support_style = crate::settings::SupportStyle::Tree;
        let tree = slice(&t_shape(), &s, &|_, _| {}).unwrap();
        let tree_len = role_len(&tree, &[Role::Support, Role::SupportInterface]);
        s.process.support_style = crate::settings::SupportStyle::Grid;
        let grid = slice(&t_shape(), &s, &|_, _| {}).unwrap();
        let grid_len = role_len(&grid, &[Role::Support, Role::SupportInterface]);
        assert!(tree_len > 100.0, "tree support length {tree_len}");
        assert!(tree_len < grid_len, "tree {tree_len} vs grid {grid_len}");
        // every support line stays on the machine
        for l in &tree.layers {
            for p in l.paths.iter().filter(|p| p.role == Role::Support) {
                assert!(p.points.iter().all(|q| q[1] >= -0.01));
            }
        }
    }

    #[test]
    fn painted_enforcers_and_blockers() {
        let m = t_shape();
        let slab: Vec<u8> = (0..m.triangles.len()).map(|k| if k >= 12 { PAINT_ENFORCE } else { 0 }).collect();
        let mut s = Settings::default();
        s.process.support_enabled = false;
        let mut plate = Plate::single(m.clone());
        plate.objects[0].paint = slab;
        let r = slice_plate(&plate, &s, &|_, _| {}).unwrap();
        assert!(role_len(&r, &[Role::Support, Role::SupportInterface]) > 50.0, "enforced support");

        s.process.support_enabled = true;
        plate.objects[0].paint = vec![PAINT_BLOCK; m.triangles.len()];
        let r = slice_plate(&plate, &s, &|_, _| {}).unwrap();
        assert!(role_len(&r, &[Role::Support, Role::SupportInterface]) < 5.0, "blocked support");
    }

    #[test]
    fn bridge_between_posts() {
        // Built in machine space so the slab's underside lies exactly in a
        // layer plane: its first layer spans the gap with nothing beneath.
        let s = Settings::default();
        let t = BeltTransform::new(45.0);
        let boxm = |x0: f64, y0: f64, z0: f64, sz: [f64; 3]| {
            let mut c = Mesh::cube(sz);
            c.translate([x0, y0, z0]);
            for v in &mut c.vertices {
                *v = t.machine_to_world(*v);
            }
            c
        };
        let mut m = boxm(60.0, 0.0, 20.0, [5.0, 20.0, 13.0]);
        m.append(&boxm(85.0, 0.0, 20.0, [5.0, 20.0, 13.0]));
        m.append(&boxm(60.0, 8.0, 30.0, [30.0, 12.0, 3.0]));
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let bridges: Vec<&crate::paths::ExtrusionPath> =
            r.layers.iter().flat_map(|l| l.paths.iter()).filter(|p| p.role == Role::Bridge).collect();
        let total: f64 = bridges.iter().map(|p| p.length()).sum();
        assert!(total > 100.0, "bridge length {total}");
        // lines run across the gap (along X), from post to post
        let along_x: f64 = bridges
            .iter()
            .flat_map(|p| p.points.windows(2))
            .filter(|w| (w[1][0] - w[0][0]).abs() > 5.0 * (w[1][1] - w[0][1]).abs())
            .map(|w| crate::geom::dist(w[0], w[1]))
            .sum();
        assert!(along_x > total * 0.8, "{along_x} of {total} along X");
    }

    #[test]
    fn thin_wall_is_variable_width() {
        let mut m = Mesh::cube([0.7, 20.0, 10.0]);
        m.place_on_belt(200.0);
        let s = Settings::default();
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let mid = &r.layers[r.layers.len() / 2];
        let var: Vec<_> = mid.paths.iter().filter(|p| p.widths.is_some()).collect();
        assert!(!var.is_empty(), "no variable-width paths in a 0.7 mm wall");
        for p in var {
            for w in p.widths.as_ref().unwrap() {
                assert!(*w > 0.15 && *w < 0.8, "width {w}");
            }
        }
    }

    #[test]
    fn thin_sections_are_filled_by_walls() {
        // Walls too thin for infill: the variable-width lines alone should
        // fill the section, with no infill squeezed in and no gaps.
        for t in [1.0, 1.7, 2.3, 3.0] {
            let mut m = Mesh::cube([t, 20.0, 10.0]);
            m.place_on_belt(200.0);
            let s = Settings::default();
            let r = slice(&m, &s, &|_, _| {}).unwrap();
            let mid = &r.layers[r.layers.len() / 2];
            assert!(
                !mid.paths.iter().any(|p| matches!(p.role, Role::SparseInfill | Role::SolidInfill | Role::TopSolid)),
                "{t} mm wall should be all walls"
            );
            let mut bb = geom::BBox::empty();
            let (mut vol, mut len) = (0.0, 0.0);
            for p in &mid.paths {
                let n = p.points.len();
                let segs = if p.closed { n } else { n - 1 };
                for j in 0..segs {
                    let d = geom::dist(p.points[j], p.points[(j + 1) % n]);
                    vol += d * p.segment_width(j);
                    len += d;
                }
                for q in &p.points {
                    bb.add(*q);
                }
            }
            let wavg = vol / len;
            let area = (bb.max[0] - bb.min[0] + wavg) * (bb.max[1] - bb.min[1] + wavg);
            assert!((vol / area - 1.0).abs() < 0.1, "{t} mm wall: lines cover {vol:.2} of {area:.2} mm²");
        }
    }

    fn gcode_for(plate: &Plate, s: &Settings) -> SliceResult {
        slice_plate(plate, s, &|_, _| {}).unwrap()
    }

    #[test]
    fn scarf_seams_taper_without_moving_the_belt() {
        let mut m = Mesh::cylinder(10.0, 10.0, 64);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        s.process.scarf_seam = true;
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        // One scarf loop per layer (bar the first ones).
        let scarfs = r.gcode.lines().filter(|l| *l == ";SCARF").count();
        assert!(scarfs > r.layers.len() / 2, "only {scarfs} scarf loops");
        // The belt never moves while extruding: lowering the nozzle for the
        // ramp would mean running the belt backwards.
        assert!(!r.gcode.lines().any(|l| l.starts_with("G1 X") && l.contains(" Z") && l.contains(" E")));
        let rep = crate::check::check_gcode(&r.gcode, &s);
        assert!(rep.passed(), "{rep}");
        s.process.scarf_seam = false;
        let plain = slice(&m, &s, &|_, _| {}).unwrap();
        // the same plastic either way (within 1%)
        let f = (r.stats.filament_mm / plain.stats.filament_mm - 1.0).abs();
        assert!(f < 0.01, "filament differs by {:.2}%", f * 100.0);
    }

    #[test]
    fn wavy_infill_passes_the_self_check() {
        // Rounding once let the deepest dip read as running the belt back.
        let mut m = Mesh::cylinder(14.0, 24.0, 48);
        m.place_on_belt(200.0);
        for (layer, marlin) in [(0.2, false), (0.16, true), (0.28, false), (0.12, false)] {
            let mut s = Settings::default();
            s.process.wavy_infill = true;
            s.process.layer_height = layer;
            if marlin {
                s.printer.firmware = crate::settings::Firmware::Marlin;
                s.printer.belt_scale = 1.0137;
            }
            let r = slice(&m, &s, &|_, _| {}).unwrap();
            assert!(r.gcode.contains(";WAVY A="));
            let rep = crate::check::check_gcode(&r.gcode, &s);
            assert!(rep.passed(), "layer {layer}, marlin {marlin}: {rep}");
            // The stated wave height is never less than the real one (it once
            // rounded down, and the deepest dip read as running the belt back).
            let step = r.layers[r.layers.len() / 2].step;
            let real = s.process.wavy_infill_amplitude * step * s.printer.belt_scale;
            for a in r.gcode.lines().filter_map(|l| l.strip_prefix(";WAVY A=")) {
                let a: f64 = a.parse().unwrap();
                assert!(a >= real, "stated wave {a} under the real {real:.6}");
            }
        }
    }

    #[test]
    fn specks_are_refused_and_needles_warned() {
        let s = Settings::default();
        let mut speck = Mesh::cube([0.05, 0.05, 0.05]);
        speck.place_on_belt(200.0);
        let e = slice(&speck, &s, &|_, _| {}).err().expect("a speck must be refused");
        assert!(e.contains("too small to print"), "{e}");
        let mut needle = Mesh::cube([0.3, 0.3, 20.0]);
        needle.place_on_belt(200.0);
        assert!(check_fits(&needle, &s).iter().any(|w| w.contains("thinner than")));
        let mut wall = Mesh::cube([0.8, 30.0, 20.0]);
        wall.place_on_belt(200.0);
        assert!(!check_fits(&wall, &s).iter().any(|w| w.contains("thinner than")));
    }

    #[test]
    fn models_off_the_belt_are_refused() {
        let s = Settings::default();
        let mut wide = Mesh::cube([230.0, 10.0, 10.0]);
        wide.place_on_belt(200.0);
        let e = slice(&wide, &s, &|_, _| {}).err().unwrap();
        assert!(e.contains("wide"), "{e}");
        let mut tall = Mesh::cube([10.0, 10.0, 250.0]);
        tall.place_on_belt(200.0);
        assert!(slice(&tall, &s, &|_, _| {}).err().unwrap().contains("tall"));
    }

    #[test]
    fn fuzzy_skin_roughens_outer_walls() {
        let mut m = Mesh::cube([20.0, 20.0, 10.0]);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        let outer_pts = |r: &SliceResult| -> usize {
            r.layers[r.layers.len() / 2].paths.iter().filter(|p| p.role == Role::OuterWall).map(|p| p.points.len()).sum()
        };
        let plain = slice(&m, &s, &|_, _| {}).unwrap();
        s.process.fuzzy_skin = true;
        let fuzzy = slice(&m, &s, &|_, _| {}).unwrap();
        assert!(outer_pts(&fuzzy) > 10 * outer_pts(&plain), "{} vs {}", outer_pts(&fuzzy), outer_pts(&plain));
    }

    #[test]
    fn painted_seam_is_used() {
        let mut m = Mesh::cube([20.0, 20.0, 10.0]);
        m.place_on_belt(200.0);
        let b = m.bounds();
        let mut o = PlateObject::new("A", m.clone());
        // paint the faces on the low-X side ("left")
        o.paint = m
            .triangles
            .iter()
            .map(|t| {
                let xs: Vec<f64> = t.iter().map(|&v| m.vertices[v as usize][0]).collect();
                if xs.iter().all(|x| (x - b.min[0]).abs() < 1e-6) { PAINT_SEAM } else { 0 }
            })
            .collect();
        let plate = Plate { objects: vec![o], changes: Vec::new() };
        let r = gcode_for(&plate, &Settings::default());
        let mid = &r.layers[r.layers.len() / 2];
        let outer = mid.paths.iter().find(|p| p.role == Role::OuterWall && p.closed).unwrap();
        assert!(outer.points[0][0] < b.min[0] + 1.5, "seam at x = {}", outer.points[0][0]);
    }

    #[test]
    fn brim_and_ears_on_the_belt() {
        let mut m = Mesh::cube([20.0, 20.0, 10.0]);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        let plain = slice(&m, &s, &|_, _| {}).unwrap();
        s.process.brim_type = crate::settings::BrimType::MouseEars;
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let brim: Vec<_> = r.layers.iter().flat_map(|l| &l.paths).filter(|p| p.role == Role::Brim).collect();
        assert!(brim.len() > 20, "{} brim lines", brim.len());
        // ears reach ahead of the part, so the print starts earlier on the belt
        assert!(r.z_origin < plain.z_origin - 3.0, "{} vs {}", r.z_origin, plain.z_origin);
        assert!(brim.iter().all(|p| p.points.iter().all(|q| q[1] < 0.6)));
        // a tiny footprint triggers a warning when there is no brim
        let mut pin = Mesh::cylinder(1.5, 30.0, 24);
        pin.place_on_belt(200.0);
        let w = slice(&pin, &Settings::default(), &|_, _| {}).unwrap().warnings;
        assert!(w.iter().any(|x| x.contains("belt")), "{w:?}");
    }

    #[test]
    fn painted_fine_layers() {
        let mut m = Mesh::cube([20.0, 40.0, 10.0]);
        m.place_on_belt(200.0);
        let (m, parent) = m.subdivide(2.0, 100_000);
        let _ = parent;
        let b = m.bounds();
        let mut o = PlateObject::new("A", m.clone());
        // paint the back half of the part (along the belt)
        let mid_y = (b.min[1] + b.max[1]) * 0.5;
        o.paint = m
            .triangles
            .iter()
            .map(|t| if t.iter().all(|&v| m.vertices[v as usize][1] > mid_y + 5.0) { PAINT_FINE } else { 0 })
            .collect();
        let plate = Plate { objects: vec![o], changes: Vec::new() };
        let s = Settings::default();
        let r = gcode_for(&plate, &s);
        let thin = r.layers.iter().filter(|l| (l.height - s.process.painted_layer_height).abs() < 1e-6).count();
        let normal = r.layers.iter().filter(|l| (l.height - s.process.layer_height).abs() < 1e-6).count();
        assert!(thin > 50 && normal > 30, "{thin} fine layers, {normal} normal");
    }

    #[test]
    fn cubic_infill_patterns() {
        let mut m = Mesh::cube([40.0, 40.0, 40.0]);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        let len = |r: &SliceResult| -> f64 {
            r.layers.iter().flat_map(|l| &l.paths).filter(|p| p.role == Role::SparseInfill).map(|p| p.length()).sum()
        };
        s.process.infill_pattern = crate::settings::InfillPattern::Cubic;
        let c = len(&slice(&m, &s, &|_, _| {}).unwrap());
        s.process.infill_pattern = crate::settings::InfillPattern::AdaptiveCubic;
        let a = len(&slice(&m, &s, &|_, _| {}).unwrap());
        s.process.infill_pattern = crate::settings::InfillPattern::Grid;
        let g = len(&slice(&m, &s, &|_, _| {}).unwrap());
        // cubic uses about as much as grid at the same density; adaptive less
        assert!((c / g - 1.0).abs() < 0.25, "cubic {c:.0} vs grid {g:.0}");
        assert!(a < c * 0.95 && a > c * 0.2, "adaptive {a:.0} vs cubic {c:.0}");
    }

    #[test]
    fn belt_changes_in_gcode() {
        let mut m = Mesh::cube([20.0, 40.0, 5.0]);
        m.place_on_belt(200.0);
        let mut plate = Plate::single(m);
        plate.changes = vec![
            BeltChange { at: 10.0, nozzle_temp: Some(205.0), retract_length: Some(1.5), label: "A".into(), ..Default::default() },
            BeltChange { at: 20.0, pressure_advance: Some(0.08), fan: Some(50.0), label: "B".into(), ..Default::default() },
        ];
        let r = gcode_for(&plate, &Settings::default());
        let g = &r.gcode;
        let a = g.find("; calibration: A").expect("change A");
        let b = g.find("; calibration: B").expect("change B");
        assert!(a < b);
        assert!(g[a..b].contains("M104 S205"));
        assert!(g[b..].contains("SET_PRESSURE_ADVANCE ADVANCE=0.0800"));
        assert!(g[a..].contains("G1 E-1.50000") || g[a..].contains("E-0.45000"), "retraction not changed");
        assert!(g[b..].contains("M106 S127") || g[b..].contains("M106 S128"));
    }

    #[test]
    fn objects_with_their_own_settings() {
        let mut plate = Plate::default();
        plate.objects.push(PlateObject::new("A", Mesh::cube([15.0, 15.0, 10.0])));
        let mut b = PlateObject::new("B", Mesh::cube([15.0, 15.0, 10.0]));
        b.overrides.wall_count = Some(6);
        b.overrides.infill_density = Some(0.0);
        plate.objects.push(b);
        plate.arrange(200.0, 10.0);
        let ba = plate.objects[0].mesh.bounds();
        let bb = plate.objects[1].mesh.bounds();
        assert!(bb.min[0] >= ba.max[0] + 9.9, "side by side across the belt");
        let s = Settings::default();
        let r = slice_plate(&plate, &s, &|_, _| {}).unwrap();
        let mid = &r.layers[r.layers.len() / 2];
        let split = (ba.max[0] + bb.min[0]) * 0.5;
        let walls = |left: bool| {
            mid.paths
                .iter()
                .filter(|p| matches!(p.role, Role::InnerWall | Role::OuterWall) && p.closed)
                .filter(|p| (p.points[0][0] < split) == left)
                .count()
        };
        assert_eq!(walls(true), 3);
        assert_eq!(walls(false), 6);
        assert!(!mid.paths.iter().any(|p| p.role == Role::SparseInfill && p.points[0][0] > split));
    }

    #[test]
    fn adaptive_layers_follow_the_shape() {
        let mut m = Mesh::sphere(10.0, 48);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        s.process.adaptive_layers = true;
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let hs: Vec<f64> = r.layers.iter().map(|l| l.height).collect();
        let mn = hs.iter().cloned().fold(f64::MAX, f64::min);
        let mx = hs.iter().cloned().fold(0.0, f64::max);
        assert!(mn >= s.process.adaptive_min_height - 1e-9 && mx <= s.process.adaptive_max_height + 1e-9);
        assert!(mx - mn > 0.08, "heights {mn}..{mx}");
        // layer positions add up: each layer starts where the previous ended
        for w in r.layers.windows(2) {
            let gap = (w[1].z - w[1].step * 0.5) - (w[0].z + w[0].step * 0.5);
            assert!(gap.abs() < 1e-6, "gap {gap}");
        }
        assert!(r.gcode.contains(";HEIGHT:0.0") || r.gcode.contains(";HEIGHT:0.1"));
    }

    #[test]
    fn arcs_on_round_parts() {
        let mut m = Mesh::cylinder(15.0, 8.0, 180);
        m.place_on_belt(200.0);
        let mut s = Settings::default();
        s.printer.arc_fitting = true;
        let r = slice(&m, &s, &|_, _| {}).unwrap();
        let arcs = r.gcode.lines().filter(|l| l.starts_with("G2 ") || l.starts_with("G3 ")).count();
        assert!(arcs > 100, "{arcs} arcs");
        s.printer.arc_fitting = false;
        let plain = slice(&m, &s, &|_, _| {}).unwrap();
        assert!(r.gcode.len() < plain.gcode.len());
        // same plastic either way
        assert!((r.stats.filament_mm - plain.stats.filament_mm).abs() < plain.stats.filament_mm * 0.01);
    }
}
