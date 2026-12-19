//! Main window: the plate of objects, settings, slicing and preview.

use crate::monitor::Monitor;
use crate::upload;
use crate::viewer::{self, Camera, DrawParams, SharedGpu};
use cr30_core::belt::BeltTransform;
use cr30_core::gcode::fmt_time;
use cr30_core::paths::Role;
use cr30_core::calibration::{self, CalibrationKind};
use cr30_core::pipeline::{
    BeltChange, PAINT_BLOCK, PAINT_ENFORCE, PAINT_FINE, PAINT_NONE, PAINT_NO_SEAM, PAINT_SEAM, PAINT_SEAM_MASK,
    PAINT_SUPPORT_MASK,
};
use cr30_core::settings::{
    BrimType, Firmware, InfillPattern, MaterialSettings, ObjectOverrides, ProcessSettings, SeamMode, Settings,
    SupportStyle, WallOrder, DEFAULT_START_KLIPPER, DEFAULT_START_MARLIN,
};
use cr30_core::{project, Mesh, Plate, PlateObject, SliceResult};
use eframe::egui::{self, Color32, RichText};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

#[derive(PartialEq, Clone, Copy)]
enum View {
    Prepare,
    Preview,
}

#[derive(Clone, Copy)]
enum Op {
    Rotate(usize, f64),
}

#[derive(PartialEq, Clone, Copy)]
enum PaintTool {
    Off,
    Enforce,
    Block,
    Seam,
    NoSeam,
    Fine,
    Erase,
}

impl PaintTool {
    fn color(self) -> Color32 {
        let c = match self {
            PaintTool::Enforce => ENFORCE_COL,
            PaintTool::Block => BLOCK_COL,
            PaintTool::Seam => SEAM_COL,
            PaintTool::NoSeam => NO_SEAM_COL,
            PaintTool::Fine => FINE_COL,
            _ => [1.0, 1.0, 1.0],
        };
        Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
    }

    /// New paint value for a triangle that had `old`.
    fn apply(self, old: u8) -> u8 {
        match self {
            PaintTool::Enforce => (old & !PAINT_SUPPORT_MASK) | PAINT_ENFORCE,
            PaintTool::Block => (old & !PAINT_SUPPORT_MASK) | PAINT_BLOCK,
            PaintTool::Seam => (old & !PAINT_SEAM_MASK) | PAINT_SEAM,
            PaintTool::NoSeam => (old & !PAINT_SEAM_MASK) | PAINT_NO_SEAM,
            PaintTool::Fine => old | PAINT_FINE,
            PaintTool::Erase => PAINT_NONE,
            PaintTool::Off => old,
        }
    }
}

/// Which cut, and where (world mm along the axis).
#[derive(Clone, Copy)]
struct CutState {
    axis: usize,
    at: f64,
}

/// Inputs of the calibration panel.
struct CalState {
    kind: CalibrationKind,
    instructions: String,
    open: bool,
    best: f64,
    d1: f64,
    d2: f64,
    measured_len: f64,
}

struct SliceJob {
    rx: Receiver<Result<(SliceResult, Vec<f32>), String>>,
    progress: Arc<Mutex<(f32, String)>>,
    ribbons: bool,
}

/// One object on the belt: the mesh as loaded plus how it is placed.
#[derive(Clone)]
struct Obj {
    name: String,
    base: Mesh,
    ops: Vec<Op>,
    scale_pct: f64,
    /// Lowest X and Y corner on the belt.
    pos: [f64; 2],
    overrides: ObjectOverrides,
    paint: Vec<u8>,
    /// World-space mesh (base + transform), rebuilt on change.
    mesh: Mesh,
}

impl Obj {
    fn new(name: String, base: Mesh) -> Self {
        let b = base.bounds();
        let mut o = Obj {
            name,
            mesh: base.clone(),
            base,
            ops: Vec::new(),
            scale_pct: 100.0,
            pos: [b.min[0], b.min[1]],
            overrides: Default::default(),
            paint: Vec::new(),
        };
        o.rebuild();
        o
    }

    fn rebuild(&mut self) {
        let mut m = self.base.clone();
        let s = self.scale_pct / 100.0;
        if (s - 1.0).abs() > 1e-9 {
            m.scale([s; 3]);
        }
        for op in &self.ops {
            match *op {
                Op::Rotate(axis, deg) => m.rotate(axis, deg),
            }
        }
        let b = m.bounds();
        m.translate([self.pos[0] - b.min[0], self.pos[1] - b.min[1], -b.min[2]]);
        self.mesh = m;
    }

    fn plate_object(&self) -> PlateObject {
        PlateObject {
            name: self.name.clone(),
            mesh: self.mesh.clone(),
            overrides: self.overrides.clone(),
            paint: self.paint.clone(),
        }
    }
}

pub struct App {
    settings: Settings,
    objects: Vec<Obj>,
    selected: Option<usize>,
    project_path: Option<PathBuf>,
    gpu: SharedGpu,
    camera: Camera,
    view: View,
    job: Option<SliceJob>,
    result: Option<SliceResult>,
    result_stale: bool,
    layer_lo: usize,
    layer_hi: usize,
    role_visible: Vec<(Role, bool)>,
    show_mesh_in_preview: bool,
    solid_preview: bool,
    status: String,
    error: Option<String>,
    upload_status: Arc<Mutex<Option<String>>>,
    start_after_upload: bool,
    belt_dirty: bool,
    mesh_dirty: bool,
    paint_tool: PaintTool,
    brush_mm: f64,
    /// Settings that change at belt positions (calibration prints).
    changes: Vec<BeltChange>,
    cal: CalState,
    cut: CutState,
    /// Name of an opened G-code file shown in the preview.
    opened_gcode: Option<String>,
    monitor: Option<Monitor>,
    monitor_open: bool,
    monitor_webcam: bool,
    webcam_tex: Option<egui::TextureHandle>,
    confirm_cancel: bool,
}

const SELECTED: [f32; 3] = [0.95, 0.55, 0.2];
const OTHER: [f32; 3] = [0.72, 0.62, 0.52];
const ENFORCE_COL: [f32; 3] = [0.2, 0.85, 0.35];
const BLOCK_COL: [f32; 3] = [0.9, 0.2, 0.65];
const SEAM_COL: [f32; 3] = [0.25, 0.55, 1.0];
const NO_SEAM_COL: [f32; 3] = [0.95, 0.85, 0.2];
const FINE_COL: [f32; 3] = [0.3, 0.9, 0.9];

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = cc
            .storage
            .and_then(|s| s.get_string("settings"))
            .and_then(|t| Settings::from_toml(&t).ok())
            .unwrap_or_default();
        let solid_preview = cc.storage.and_then(|s| s.get_string("solid_preview")).map(|v| v != "0").unwrap_or(true);
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        cc.egui_ctx.set_global_style(style);
        let mut app = App {
            settings,
            objects: Vec::new(),
            selected: None,
            project_path: None,
            gpu: Arc::new(Mutex::new(viewer::Gpu::default())),
            camera: Camera::default(),
            view: View::Prepare,
            job: None,
            result: None,
            result_stale: false,
            layer_lo: 0,
            layer_hi: 0,
            role_visible: Role::all().iter().map(|r| (*r, true)).collect(),
            show_mesh_in_preview: false,
            solid_preview,
            status: "Open an STL or 3MF to start (or drop files on the window).".into(),
            error: None,
            upload_status: Arc::new(Mutex::new(None)),
            start_after_upload: true,
            belt_dirty: true,
            mesh_dirty: true,
            paint_tool: PaintTool::Off,
            brush_mm: 3.0,
            changes: Vec::new(),
            cal: CalState {
                kind: CalibrationKind::Flow,
                instructions: String::new(),
                open: false,
                best: 0.0,
                d1: 56.57,
                d2: 56.57,
                measured_len: 40.0,
            },
            cut: CutState { axis: 2, at: 10.0 },
            opened_gcode: None,
            monitor: None,
            monitor_open: false,
            monitor_webcam: true,
            webcam_tex: None,
            confirm_cancel: false,
        };
        // "Open with" / command line: load the models passed as arguments.
        let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect();
        if !args.is_empty() {
            app.open_files(args, true);
        }
        app
    }

    fn plate(&self) -> Plate {
        Plate { objects: self.objects.iter().map(|o| o.plate_object()).collect(), changes: self.changes.clone() }
    }

    fn plate_bounds(&self) -> Option<cr30_core::mesh::Aabb> {
        self.plate().bounds()
    }

    fn frame_camera(&mut self) {
        if let Some(b) = self.plate_bounds() {
            self.camera.frame(
                [b.min[0] as f32, b.min[1] as f32, 0.0],
                [b.max[0] as f32, b.max[1] as f32, b.max[2] as f32],
            );
        }
    }

    /// Load models / projects. `replace` clears the plate first.
    fn open_files(&mut self, paths: Vec<PathBuf>, replace: bool) {
        // A G-code file opens in the preview on its own.
        let (gcode, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| {
            p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gcode") || e.eq_ignore_ascii_case("gco") || e.eq_ignore_ascii_case("g"))
        });
        if let Some(g) = gcode.into_iter().next() {
            self.open_gcode(g);
        }
        if paths.is_empty() {
            return;
        }
        if replace {
            self.objects.clear();
            self.selected = None;
            self.project_path = None;
            self.result = None;
            self.opened_gcode = None;
            self.changes.clear();
            self.view = View::Prepare;
        }
        let mut loaded = 0;
        let mut repaired: Vec<String> = Vec::new();
        for p in paths {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Object".into());
            if ext == "3mf" {
                let r = std::fs::read(&p)
                    .map_err(|e| e.to_string())
                    .and_then(|d| project::load_3mf(&d).map_err(|e| e.to_string()));
                match r {
                    Ok(proj) => {
                        let placed = proj.settings.is_some() && self.objects.is_empty();
                        if let Some(s) = proj.settings {
                            if self.objects.is_empty() {
                                let host = self.settings.printer.moonraker_host.clone();
                                self.settings = s;
                                if self.settings.printer.moonraker_host.is_empty() {
                                    self.settings.printer.moonraker_host = host;
                                }
                                self.project_path = Some(p.clone());
                            }
                        }
                        if placed {
                            self.changes = proj.plate.changes.clone();
                        }
                        let single = proj.plate.objects.len() == 1;
                        for o in proj.plate.objects {
                            let name = if single && o.name.starts_with("Object") { stem.clone() } else { o.name };
                            let (mut mesh, mut paint) = (o.mesh, o.paint);
                            if let Some(msg) = repair_mesh(&mut mesh, &mut paint) {
                                repaired.push(format!("{name}: {msg}"));
                            }
                            let mut ob = Obj::new(name, mesh);
                            ob.overrides = o.overrides;
                            ob.paint = paint;
                            if !placed {
                                self.place_new(&mut ob);
                            }
                            self.objects.push(ob);
                            loaded += 1;
                        }
                    }
                    Err(e) => self.error = Some(format!("Could not load {}: {e}", p.display())),
                }
            } else {
                match Mesh::load(&p) {
                    Ok(mut m) => {
                        if let Some(msg) = repair_mesh(&mut m, &mut Vec::new()) {
                            repaired.push(format!("{stem}: {msg}"));
                        }
                        let mut ob = Obj::new(stem, m);
                        self.place_new(&mut ob);
                        self.objects.push(ob);
                        loaded += 1;
                    }
                    Err(e) => self.error = Some(format!("Could not load {}: {e}", p.display())),
                }
            }
        }
        if loaded > 0 {
            self.selected = Some(self.objects.len() - 1);
            self.after_plate_change();
            self.frame_camera();
            self.view = View::Prepare;
            if !repaired.is_empty() {
                self.status = format!("Repaired {}", repaired.join("; "));
            }
        }
    }

    /// Show a G-code file in the preview (ours or another slicer's).
    fn open_gcode(&mut self, p: PathBuf) {
        match std::fs::read(&p) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let r = cr30_core::gcode_import::import_gcode(&text, self.settings.printer.filament_diameter);
                if r.layers.is_empty() {
                    self.error = Some(format!("{}: no toolpaths found", p.display()));
                    return;
                }
                let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "file.gcode".into());
                self.status = format!("Opened {name}: {} layers", r.layers.len());
                self.opened_gcode = Some(name);
                self.layer_lo = 0;
                self.layer_hi = r.layers.len().saturating_sub(1);
                let ribbons = self.ribbons();
                self.gpu.lock().unwrap().pending_paths = Some((path_vertices(&r, &self.role_visible, ribbons), ribbons));
                // Frame the toolpaths.
                let t = BeltTransform::new(r.gantry_angle);
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for l in r.layers.iter().step_by((r.layers.len() / 50).max(1)) {
                    for path in &l.paths {
                        for q in path.points.iter().step_by(8) {
                            let w = world_point(&r, &t, q, l.z);
                            for k in 0..3 {
                                lo[k] = lo[k].min(w[k] as f32);
                                hi[k] = hi[k].max(w[k] as f32);
                            }
                        }
                    }
                }
                if lo[0] < hi[0] {
                    self.camera.frame(lo, hi);
                }
                self.result = Some(r);
                self.result_stale = false;
                self.view = View::Preview;
                self.belt_dirty = true;
            }
            Err(e) => self.error = Some(format!("Could not open {}: {e}", p.display())),
        }
    }

    /// Replace the plate with a calibration print.
    fn load_calibration(&mut self, kind: CalibrationKind) {
        let cal = calibration::build(kind, &self.settings);
        self.objects = cal
            .plate
            .objects
            .into_iter()
            .map(|o| {
                let mut ob = Obj::new(o.name, o.mesh);
                ob.overrides = o.overrides;
                ob
            })
            .collect();
        self.changes = cal.plate.changes;
        self.selected = None;
        self.project_path = None;
        self.result = None;
        self.opened_gcode = None;
        self.cal.kind = kind;
        self.cal.instructions = cal.instructions;
        self.cal.open = true;
        self.cal.best = match kind {
            CalibrationKind::Flow => self.settings.material.flow_ratio,
            CalibrationKind::PressureAdvance => self.settings.material.pressure_advance,
            CalibrationKind::Temperature => self.settings.material.nozzle_temp,
            CalibrationKind::Retraction => self.settings.material.retract_length.unwrap_or(self.settings.printer.retract_length),
            CalibrationKind::BeltAngle => 0.0,
        };
        self.view = View::Prepare;
        self.after_plate_change();
        self.frame_camera();
        self.status = format!("Calibration: {}. Slice it, print it, then enter what you found.", kind.label());
    }

    /// Put a new object on the belt behind everything already there.
    fn place_new(&self, o: &mut Obj) {
        o.ops.clear();
        o.pos = [0.0, 0.0];
        o.rebuild();
        let sz = o.mesh.bounds().size();
        let y = self.plate_bounds().map(|b| b.max[1] + 10.0).unwrap_or(0.0);
        o.pos = [((self.settings.printer.bed_width - sz[0]) * 0.5).max(0.0), y];
        o.rebuild();
    }

    fn arrange(&mut self) {
        let mut plate = self.plate();
        plate.arrange(self.settings.printer.bed_width, 10.0);
        for (o, p) in self.objects.iter_mut().zip(plate.objects) {
            let b = p.mesh.bounds();
            o.pos = [b.min[0], b.min[1]];
            o.rebuild();
        }
        self.after_plate_change();
        self.frame_camera();
    }

    fn after_plate_change(&mut self) {
        self.mesh_dirty = true;
        self.belt_dirty = true;
        self.mark_stale();
        let n: usize = self.objects.iter().map(|o| o.mesh.triangles.len()).sum();
        self.status = match self.objects.len() {
            0 => "Plate is empty.".into(),
            1 => {
                let sz = self.objects[0].mesh.bounds().size();
                format!("{}: {} triangles, {:.1} × {:.1} × {:.1} mm", self.objects[0].name, n, sz[0], sz[1], sz[2])
            }
            k => format!("{k} objects, {n} triangles"),
        };
    }

    fn mark_stale(&mut self) {
        if self.result.is_some() {
            self.result_stale = true;
        }
    }

    fn upload_mesh(&mut self) {
        let mut v = Vec::new();
        for (k, o) in self.objects.iter().enumerate() {
            let base = if Some(k) == self.selected { SELECTED } else { OTHER };
            let paint = &o.paint;
            viewer::mesh_vertices(
                &o.mesh,
                |ti| {
                    let p = paint.get(ti).copied().unwrap_or(PAINT_NONE);
                    let c = if p & PAINT_SUPPORT_MASK == PAINT_ENFORCE {
                        ENFORCE_COL
                    } else if p & PAINT_SUPPORT_MASK == PAINT_BLOCK {
                        BLOCK_COL
                    } else if p & PAINT_SEAM_MASK == PAINT_SEAM {
                        SEAM_COL
                    } else if p & PAINT_SEAM_MASK == PAINT_NO_SEAM {
                        NO_SEAM_COL
                    } else if p & PAINT_FINE != 0 {
                        FINE_COL
                    } else {
                        return [base[0], base[1], base[2], 1.0];
                    };
                    [c[0], c[1], c[2], 0.0]
                },
                &mut v,
            );
        }
        self.gpu.lock().unwrap().pending_mesh = Some(v);
        self.mesh_dirty = false;
    }

    fn ribbons(&self) -> bool {
        self.solid_preview && self.gpu.lock().unwrap().ribbon_error.is_none()
    }

    fn start_slice(&mut self, ctx: &egui::Context) {
        if self.objects.is_empty() {
            return;
        }
        let plate = self.plate();
        let settings = self.settings.clone();
        let progress = Arc::new(Mutex::new((0.0f32, "Starting".to_string())));
        let (tx, rx) = channel();
        let p2 = progress.clone();
        let ctx2 = ctx.clone();
        let visible = self.role_visible.clone();
        let ribbons = self.ribbons();
        std::thread::spawn(move || {
            let cb = |f: f32, msg: &str| {
                *p2.lock().unwrap() = (f, msg.to_string());
                ctx2.request_repaint();
            };
            let r = cr30_core::slice_plate(&plate, &settings, &cb).map(|res| {
                let v = path_vertices(&res, &visible, ribbons);
                (res, v)
            });
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.job = Some(SliceJob { rx, progress, ribbons });
        self.error = None;
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        if let Ok(r) = job.rx.try_recv() {
            let ribbons = job.ribbons;
            self.job = None;
            match r {
                Ok((res, verts)) => {
                    self.layer_lo = 0;
                    self.layer_hi = res.layers.len().saturating_sub(1);
                    self.gpu.lock().unwrap().pending_paths = Some((verts, ribbons));
                    self.status = format!("{} layers ready", res.layers.len());
                    self.result = Some(res);
                    self.opened_gcode = None;
                    self.result_stale = false;
                    self.view = View::Preview;
                    self.belt_dirty = true;
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn rebuild_paths(&mut self) {
        let ribbons = self.ribbons();
        if let Some(r) = &self.result {
            self.gpu.lock().unwrap().pending_paths = Some((path_vertices(r, &self.role_visible, ribbons), ribbons));
        }
    }

    fn base_name(&self) -> String {
        if let Some(p) = &self.project_path {
            if let Some(s) = p.file_stem() {
                return s.to_string_lossy().to_string();
            }
        }
        match self.objects.len() {
            0 => "print".into(),
            1 => self.objects[0].name.clone(),
            _ => format!("{}_and_{}_more", self.objects[0].name, self.objects.len() - 1),
        }
    }

    fn gcode_filename(&self) -> String {
        if let Some(n) = &self.opened_gcode {
            return n.clone();
        }
        format!("{}_CR30_{}.gcode", self.base_name(), self.settings.process.name.replace(' ', "_"))
    }

    fn save_gcode(&mut self) {
        let Some(r) = &self.result else { return };
        let dlg = rfd::FileDialog::new().add_filter("G-code", &["gcode"]).set_file_name(self.gcode_filename());
        if let Some(path) = dlg.save_file() {
            match std::fs::write(&path, &r.gcode) {
                Ok(_) => self.status = format!("Saved {}", path.display()),
                Err(e) => self.error = Some(format!("Could not save: {e}")),
            }
        }
    }

    fn save_project(&mut self) {
        if self.objects.is_empty() {
            return;
        }
        let dlg = rfd::FileDialog::new()
            .add_filter("3MF project", &["3mf"])
            .set_file_name(format!("{}.3mf", self.base_name()));
        if let Some(path) = dlg.save_file() {
            let r = project::save_3mf(&self.plate(), &self.settings)
                .map_err(|e| e.to_string())
                .and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string()));
            match r {
                Ok(()) => {
                    self.status = format!("Saved project {}", path.display());
                    self.project_path = Some(path);
                }
                Err(e) => self.error = Some(format!("Could not save project: {e}")),
            }
        }
    }

    /// Nearest object triangle under a view ray: (object, triangle, distance).
    fn pick(&self, o: [f32; 3], d: [f32; 3], only: Option<usize>) -> Option<(usize, usize, f64)> {
        let o = [o[0] as f64, o[1] as f64, o[2] as f64];
        let d = [d[0] as f64, d[1] as f64, d[2] as f64];
        let mut best: Option<(usize, usize, f64)> = None;
        for (k, ob) in self.objects.iter().enumerate() {
            if only.is_some_and(|s| s != k) {
                continue;
            }
            let b = ob.mesh.bounds();
            if !ray_box(o, d, b.min, b.max) {
                continue;
            }
            let m = &ob.mesh;
            for (ti, t) in m.triangles.iter().enumerate() {
                let (a, b2, c) = (m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]);
                if let Some(dist) = viewer::ray_triangle(o, d, a, b2, c) {
                    if best.is_none_or(|bb| dist < bb.2) {
                        best = Some((k, ti, dist));
                    }
                }
            }
        }
        best
    }

    fn paint_at(&mut self, obj: usize, p: [f64; 3], mut hit_tri: usize) {
        let tool = self.paint_tool;
        if tool == PaintTool::Off {
            return;
        }
        // Big triangles would paint far beyond the brush: split them first.
        let brush = self.brush_mm;
        let longest = {
            let m = &self.objects[obj].mesh;
            let t = m.triangles[hit_tri];
            (0..3)
                .map(|k| {
                    let (a, b) = (m.vertices[t[k] as usize], m.vertices[t[(k + 1) % 3] as usize]);
                    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
                })
                .fold(0.0, f64::max)
        };
        if longest > brush * 1.2 {
            let o = &mut self.objects[obj];
            let scale = (o.scale_pct / 100.0).max(1e-6);
            let target = (brush * 0.6).max(0.4) / scale;
            let (m, parent) = o.base.subdivide(target, 3_000_000);
            if !o.paint.is_empty() {
                o.paint = parent.iter().map(|&p| o.paint.get(p).copied().unwrap_or(PAINT_NONE)).collect();
            }
            o.base = m;
            o.rebuild();
            // re-find the hit triangle on the finer mesh
            let hit = self.objects[obj]
                .mesh
                .triangles
                .iter()
                .enumerate()
                .map(|(ti, t)| {
                    let m = &self.objects[obj].mesh;
                    let c = (0..3).fold([0.0; 3], |acc, k| {
                        let v = m.vertices[t[k] as usize];
                        [acc[0] + v[0] / 3.0, acc[1] + v[1] / 3.0, acc[2] + v[2] / 3.0]
                    });
                    (ti, (c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2))
                })
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .map(|x| x.0)
                .unwrap_or(0);
            self.status = format!("Refined {} for painting: {} triangles", self.objects[obj].name, self.objects[obj].mesh.triangles.len());
            hit_tri = hit;
        }
        let r2 = self.brush_mm * self.brush_mm;
        let o = &mut self.objects[obj];
        let n = o.mesh.triangles.len();
        if o.paint.len() != n {
            o.paint = vec![PAINT_NONE; n];
        }
        let mut changed = false;
        for (ti, t) in o.mesh.triangles.iter().enumerate() {
            let c = (0..3).fold([0.0; 3], |acc, k| {
                let v = o.mesh.vertices[t[k] as usize];
                [acc[0] + v[0] / 3.0, acc[1] + v[1] / 3.0, acc[2] + v[2] / 3.0]
            });
            let d2 = (c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2);
            if ti == hit_tri || d2 <= r2 {
                let v = tool.apply(o.paint[ti]);
                if v != o.paint[ti] {
                    o.paint[ti] = v;
                    changed = true;
                }
            }
        }
        if o.paint.iter().all(|&t| t == PAINT_NONE) {
            o.paint.clear();
        }
        if changed {
            self.mesh_dirty = true;
            self.mark_stale();
        }
    }

    fn send_to_printer(&mut self, ctx: &egui::Context) {
        let Some(r) = &self.result else { return };
        let host = self.settings.printer.moonraker_host.clone();
        if host.trim().is_empty() {
            self.error = Some("Enter your Sonic Pad's IP address under Settings > Sonic Pad connection.".into());
            return;
        }
        let gcode = r.gcode.clone().into_bytes();
        let name = self.gcode_filename();
        let status = self.upload_status.clone();
        let start = self.start_after_upload;
        *status.lock().unwrap() = Some(format!("Uploading {name}…"));
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let msg = match upload::upload(&host, &name, &gcode, start) {
                Ok(()) if start => format!("Uploaded {name}: printing started"),
                Ok(()) => format!("Uploaded {name}"),
                Err(e) => format!("Upload failed: {e}"),
            };
            *status.lock().unwrap() = Some(msg);
            ctx2.request_repaint();
        });
    }

    fn test_connection(&mut self, ctx: &egui::Context) {
        let host = self.settings.printer.moonraker_host.clone();
        let status = self.upload_status.clone();
        *status.lock().unwrap() = Some("Connecting…".into());
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let msg = match upload::test_connection(&host) {
                Ok(state) => format!("Connected. Klipper state: {state}"),
                Err(e) => format!("No connection: {e}"),
            };
            *status.lock().unwrap() = Some(msg);
            ctx2.request_repaint();
        });
    }

    fn cut_selected(&mut self, k: usize) {
        let (axis, at) = (self.cut.axis, self.cut.at);
        let o = &self.objects[k];
        let (a, b) = o.mesh.cut(axis, at);
        if a.triangles.is_empty() || b.triangles.is_empty() {
            self.error = Some("The cut doesn't go through the object.".into());
            return;
        }
        let had_paint = !o.paint.is_empty();
        let (name, overrides) = (o.name.clone(), o.overrides.clone());
        let mut first = Obj::new(format!("{name} A"), a);
        first.overrides = overrides.clone();
        let mut second = Obj::new(format!("{name} B"), b);
        second.overrides = overrides;
        if axis == 2 {
            // The top part drops onto the belt: put it behind everything.
            self.objects[k] = first;
            self.place_new(&mut second);
        } else {
            second.pos[axis] += 5.0;
            second.rebuild();
            self.objects[k] = first;
        }
        self.objects.insert(k + 1, second);
        self.selected = Some(k);
        self.after_plate_change();
        self.status = format!(
            "Cut {name} in two along {}{}",
            ["X", "Y", "Z"][axis],
            if had_paint { " (paint was cleared)" } else { "" }
        );
    }

    fn split_selected(&mut self, k: usize) {
        let parts = self.objects[k].mesh.split_parts();
        if parts.len() < 2 {
            self.status = format!("{} is already one piece", self.objects[k].name);
            return;
        }
        let (name, overrides) = (self.objects[k].name.clone(), self.objects[k].overrides.clone());
        let n = parts.len();
        let new: Vec<Obj> = parts
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let mut o = Obj::new(format!("{name} part {}", i + 1), m);
                o.overrides = overrides.clone();
                o
            })
            .collect();
        self.objects.splice(k..=k, new);
        self.selected = Some(k);
        self.after_plate_change();
        self.status = format!("Split {name} into {n} parts");
    }

    /// The calibration results panel: what to look for, and calculators that
    /// put the answer straight into the settings.
    fn calibration_window(&mut self, ctx: &egui::Context) {
        if !self.cal.open {
            return;
        }
        let mut open = true;
        let mut applied: Option<String> = None;
        egui::Window::new(format!("Calibration: {}", self.cal.kind.label()))
            .open(&mut open)
            .default_width(420.0)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if self.cal.instructions.is_empty() {
                        ui.label("Pick a test from the Calibrate menu.");
                    } else {
                        ui.label(&self.cal.instructions);
                    }
                });
                ui.separator();
                let s = &mut self.settings;
                let cal = &mut self.cal;
                match cal.kind {
                    CalibrationKind::BeltAngle => {
                        ui.label(RichText::new("Measure the printed square frame with calipers").strong());
                        ui.horizontal(|ui| {
                            ui.label("d1: front-bottom to back-top corner");
                            ui.add(egui::DragValue::new(&mut cal.d1).speed(0.01).suffix(" mm"));
                        });
                        ui.horizontal(|ui| {
                            ui.label("d2: back-bottom to front-top corner");
                            ui.add(egui::DragValue::new(&mut cal.d2).speed(0.01).suffix(" mm"));
                        });
                        let angle = calibration::gantry_angle_from_diagonals(s.printer.gantry_angle, 40.0, 40.0, cal.d1, cal.d2);
                        ui.label(format!("Gantry angle: {:.2}° (now {:.2}°)", angle, s.printer.gantry_angle));
                        if ui.button("Use this angle").clicked() {
                            s.printer.gantry_angle = (angle * 100.0).round() / 100.0;
                            applied = Some(format!("Gantry angle set to {:.2}°", s.printer.gantry_angle));
                        }
                        ui.horizontal(|ui| {
                            ui.label("L: bottom edge along the belt");
                            ui.add(egui::DragValue::new(&mut cal.measured_len).speed(0.01).suffix(" mm"));
                        });
                        let scale = calibration::belt_scale_from_length(s.printer.belt_scale, 40.0, cal.measured_len);
                        ui.label(format!("Belt scale: {:.4} (now {:.4})", scale, s.printer.belt_scale));
                        if ui.button("Use this belt scale").clicked() {
                            s.printer.belt_scale = (scale * 10000.0).round() / 10000.0;
                            applied = Some(format!("Belt scale set to {:.4}", s.printer.belt_scale));
                        }
                    }
                    kind => {
                        let (label, speed, suffix) = match kind {
                            CalibrationKind::Flow => ("Flow ratio of the best slab", 0.005, ""),
                            CalibrationKind::PressureAdvance => ("Value of the best box", 0.001, ""),
                            CalibrationKind::Temperature => ("Temperature of the best arch", 1.0, " °C"),
                            _ => ("Shortest retraction with no strings", 0.05, " mm"),
                        };
                        ui.horizontal(|ui| {
                            ui.label(label);
                            ui.add(egui::DragValue::new(&mut cal.best).speed(speed).max_decimals(3).suffix(suffix));
                        });
                        if ui.button("Save to material profile").clicked() {
                            let m = &mut s.material;
                            applied = Some(match kind {
                                CalibrationKind::Flow => {
                                    m.flow_ratio = cal.best;
                                    format!("Flow ratio set to {:.3}", cal.best)
                                }
                                CalibrationKind::PressureAdvance => {
                                    m.pressure_advance = cal.best;
                                    format!("Pressure advance set to {:.3}", cal.best)
                                }
                                CalibrationKind::Temperature => {
                                    m.nozzle_temp = cal.best;
                                    format!("Nozzle temperature set to {:.0} °C", cal.best)
                                }
                                _ => {
                                    m.retract_length = Some(cal.best);
                                    if m.retract_speed.is_none() {
                                        m.retract_speed = Some(s.printer.retract_speed);
                                    }
                                    format!("Retraction set to {:.2} mm", cal.best)
                                }
                            });
                        }
                    }
                }
                ui.label(RichText::new("Load your real model afterwards: the calibration plate replaces it.").small().color(Color32::GRAY));
            });
        if let Some(a) = applied {
            self.status = a;
            self.mark_stale();
        }
        self.cal.open &= open;
    }

    /// Live view of the printer: state, progress, temperatures, webcam.
    fn printer_window(&mut self, ctx: &egui::Context) {
        if !self.monitor_open {
            // Stop polling when the window is closed.
            self.monitor = None;
            return;
        }
        let host = self.settings.printer.moonraker_host.trim().to_string();
        if self.monitor.as_ref().is_some_and(|m| m.host != host) {
            self.monitor = None;
        }
        if self.monitor.is_none() && !host.is_empty() {
            self.monitor = Some(Monitor::start(&host, self.monitor_webcam, ctx.clone()));
            self.webcam_tex = None;
        }
        let mut open = true;
        let mut action: Option<&'static str> = None;
        let mut restart = false;
        egui::Window::new("Printer").open(&mut open).default_width(380.0).show(ctx, |ui| {
            let Some(m) = &self.monitor else {
                ui.label("Enter your Sonic Pad's IP address under Settings > Sonic Pad connection.");
                return;
            };
            let mut g = m.shared.lock().unwrap();
            if let Some(e) = &g.error {
                ui.colored_label(Color32::from_rgb(255, 120, 90), format!("No connection: {e}"));
            }
            if let Some(st) = g.status.clone() {
                let state_col = match st.state.as_str() {
                    "printing" => Color32::from_rgb(90, 220, 110),
                    "paused" => Color32::from_rgb(255, 200, 80),
                    "error" | "cancelled" => Color32::from_rgb(255, 90, 90),
                    _ => Color32::GRAY,
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(st.state.to_uppercase()).strong().color(state_col));
                    if !st.filename.is_empty() {
                        ui.label(&st.filename);
                    }
                });
                if st.state == "printing" || st.state == "paused" {
                    let remaining = if st.progress > 0.01 { st.print_duration * (1.0 - st.progress) / st.progress } else { 0.0 };
                    ui.add(egui::ProgressBar::new(st.progress as f32).text(format!(
                        "{:.1}% · {} printed{}",
                        st.progress * 100.0,
                        fmt_time(st.print_duration),
                        if remaining > 0.0 { format!(" · ~{} left", fmt_time(remaining)) } else { String::new() }
                    )));
                }
                ui.label(format!("Hotend {:.0} / {:.0} °C    Belt {:.0} / {:.0} °C", st.hotend.0, st.hotend.1, st.bed.0, st.bed.1));
                if !st.message.is_empty() {
                    ui.label(RichText::new(&st.message).small());
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(st.state == "printing", egui::Button::new("Pause")).clicked() {
                        action = Some("pause");
                    }
                    if ui.add_enabled(st.state == "paused", egui::Button::new("Resume")).clicked() {
                        action = Some("resume");
                    }
                    let can_cancel = st.state == "printing" || st.state == "paused";
                    if !self.confirm_cancel {
                        if ui.add_enabled(can_cancel, egui::Button::new("Cancel print")).clicked() {
                            self.confirm_cancel = true;
                        }
                    } else {
                        ui.label("Cancel the print?");
                        if ui.button(RichText::new("Yes, cancel").color(Color32::from_rgb(255, 90, 90))).clicked() {
                            action = Some("cancel");
                            self.confirm_cancel = false;
                        }
                        if ui.button("No").clicked() {
                            self.confirm_cancel = false;
                        }
                    }
                });
            } else if g.error.is_none() {
                ui.label(format!("Connecting to {host}…"));
            }
            if let Some(r) = &g.action_result {
                ui.label(RichText::new(r).small());
            }
            ui.separator();
            if ui.checkbox(&mut self.monitor_webcam, "Webcam").changed() {
                restart = true;
            }
            if self.monitor_webcam {
                if let Some((w, h, rgba)) = g.snapshot.as_ref().filter(|_| g.snapshot_new) {
                    let img = egui::ColorImage::from_rgba_unmultiplied([*w, *h], rgba);
                    match &mut self.webcam_tex {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => self.webcam_tex = Some(ui.ctx().load_texture("webcam", img, egui::TextureOptions::LINEAR)),
                    }
                    g.snapshot_new = false;
                }
                if let Some(t) = &self.webcam_tex {
                    let size = t.resolution_vec2();
                    let w = ui.available_width().min(size.x.max(1.0));
                    ui.image((t.id(), egui::vec2(w, w * size.y / size.x.max(1.0))));
                } else if let Some(e) = &g.webcam_error {
                    ui.label(RichText::new(format!("Webcam: {e}")).small().color(Color32::GRAY));
                }
            }
        });
        if let (Some(a), Some(m)) = (action, &self.monitor) {
            m.action(a);
        }
        if restart {
            self.monitor = None;
            self.webcam_tex = None;
        }
        self.monitor_open &= open;
    }

    // ------------------------------------------------------------------ UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("CR30 Slicer").strong().color(Color32::from_rgb(255, 160, 60)));
            ui.separator();
            let filter = ["stl", "STL", "3mf", "3MF"];
            if ui.button("Open...").on_hover_text("Open models, a 3MF project (replaces the plate) or a G-code file to preview").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("3D model / project / G-code", &["stl", "STL", "3mf", "3MF", "gcode", "GCODE", "gco"])
                    .pick_files()
                {
                    self.open_files(p, true);
                }
            }
            if ui.button("Add model...").on_hover_text("Add models to the plate").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("3D model", &filter).pick_files() {
                    self.open_files(p, false);
                }
            }
            if ui.add_enabled(!self.objects.is_empty(), egui::Button::new("Save project...")).clicked() {
                self.save_project();
            }
            let mut cal_pick = None;
            ui.menu_button("Calibrate", |ui| {
                ui.label(RichText::new("Replaces the plate with a test print").small().color(Color32::GRAY));
                for k in CalibrationKind::all() {
                    if ui.button(k.label()).clicked() {
                        cal_pick = Some(k);
                        ui.close();
                    }
                }
                ui.separator();
                if ui.button("Show results panel").clicked() {
                    self.cal.open = true;
                    ui.close();
                }
            });
            if let Some(k) = cal_pick {
                self.load_calibration(k);
            }
            if ui.selectable_label(self.monitor_open, "Printer").on_hover_text("Watch the print on the Sonic Pad").clicked() {
                self.monitor_open = !self.monitor_open;
            }
            ui.separator();
            ui.selectable_value(&mut self.view, View::Prepare, "Prepare");
            ui.add_enabled_ui(self.result.is_some(), |ui| {
                ui.selectable_value(&mut self.view, View::Preview, "Preview");
            });
            ui.separator();
            let can_slice = !self.objects.is_empty() && self.job.is_none();
            let label = if self.result_stale { "Slice again" } else { "  Slice  " };
            if ui
                .add_enabled(can_slice, egui::Button::new(RichText::new(label).strong()).fill(Color32::from_rgb(200, 100, 30)))
                .clicked()
            {
                let ctx = ui.ctx().clone();
                self.start_slice(&ctx);
            }
            let has = self.result.is_some() && self.job.is_none();
            if ui.add_enabled(has, egui::Button::new("Save G-code...")).clicked() {
                self.save_gcode();
            }
            if ui.add_enabled(has, egui::Button::new("Send to Sonic Pad")).clicked() {
                let ctx = ui.ctx().clone();
                self.send_to_printer(&ctx);
            }
            ui.checkbox(&mut self.start_after_upload, "start print");
        });
    }

    fn object_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Plate");
        if self.objects.is_empty() {
            ui.label("No models yet. Use Open or Add model, or drop files here.");
        }
        let mut select = None;
        for (k, o) in self.objects.iter().enumerate() {
            let mut label = o.name.clone();
            if !o.overrides.is_empty() {
                label.push_str("  [custom]");
            }
            if !o.paint.is_empty() {
                label.push_str("  [painted]");
            }
            if ui.selectable_label(self.selected == Some(k), label).clicked() {
                select = Some(k);
            }
        }
        if let Some(k) = select {
            self.selected = Some(k);
            self.mesh_dirty = true;
        }
        let mut plate_changed = false;
        ui.horizontal(|ui| {
            let sel = self.selected.filter(|&k| k < self.objects.len());
            if ui.add_enabled(sel.is_some(), egui::Button::new("Duplicate")).clicked() {
                let mut c = self.objects[sel.unwrap()].clone();
                c.name = format!("{} copy", c.name);
                self.place_new(&mut c);
                self.objects.push(c);
                self.selected = Some(self.objects.len() - 1);
                plate_changed = true;
            }
            if ui.add_enabled(sel.is_some(), egui::Button::new("Remove")).clicked() {
                self.objects.remove(sel.unwrap());
                self.selected = if self.objects.is_empty() { None } else { Some(sel.unwrap().min(self.objects.len() - 1)) };
                plate_changed = true;
            }
            if ui.add_enabled(self.objects.len() > 1, egui::Button::new("Arrange")).on_hover_text("Pack objects across and along the belt").clicked() {
                self.arrange();
            }
        });
        if plate_changed {
            self.after_plate_change();
        }

        let Some(k) = self.selected.filter(|&k| k < self.objects.len()) else { return };
        ui.separator();
        let mut changed = false;
        let mut paint_changed = false;
        {
            let o = &mut self.objects[k];
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut o.name);
            });
            let sz = o.mesh.bounds().size();
            ui.label(format!("{:.1} × {:.1} × {:.1} mm", sz[0], sz[1], sz[2]));
            ui.label(RichText::new("X across belt · Y along belt · Z up").small().color(Color32::GRAY));
            ui.horizontal(|ui| {
                ui.label("Position X");
                changed |= ui.add(egui::DragValue::new(&mut o.pos[0]).speed(0.5).suffix(" mm")).changed();
                ui.label("Y");
                changed |= ui.add(egui::DragValue::new(&mut o.pos[1]).speed(0.5).range(0.0..=100000.0).suffix(" mm")).changed();
            });
            ui.label("Rotate");
            for (axis, name) in [(0usize, "X"), (1, "Y"), (2, "Z")] {
                ui.horizontal(|ui| {
                    ui.label(format!("{name}:"));
                    for deg in [-90.0, 90.0, 45.0] {
                        if ui.button(format!("{deg:+}°")).clicked() {
                            o.ops.push(Op::Rotate(axis, deg));
                            changed = true;
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label("Scale");
                changed |= ui.add(egui::DragValue::new(&mut o.scale_pct).range(1.0..=2000.0).speed(0.5).suffix(" %")).changed();
                if ui.button("Reset").clicked() {
                    o.ops.clear();
                    o.scale_pct = 100.0;
                    changed = true;
                }
            });
            if changed {
                o.rebuild();
            }

            egui::CollapsingHeader::new(RichText::new("Settings for this object").strong()).default_open(!o.overrides.is_empty()).show(ui, |ui| {
                let p = &self.settings.process;
                let ov = &mut o.overrides;
                let mut c = false;
                c |= ov_u32(ui, "Wall loops", &mut ov.wall_count, p.wall_count, 1..=20);
                c |= ov_u32(ui, "Top layers", &mut ov.top_layers, p.top_layers, 0..=50);
                c |= ov_u32(ui, "Bottom layers", &mut ov.bottom_layers, p.bottom_layers, 0..=50);
                c |= ov_pct(ui, "Infill", &mut ov.infill_density, p.infill_density);
                c |= ov_combo(ui, "Pattern", &mut ov.infill_pattern, p.infill_pattern, INFILL_OPTS);
                c |= ov_bool(ui, "Supports", &mut ov.support_enabled, p.support_enabled);
                c |= ov_combo(ui, "Seam", &mut ov.seam, p.seam, SEAM_OPTS);
                c |= ov_bool(ui, "Ironing", &mut ov.ironing, p.ironing);
                c |= ov_bool(ui, "Fuzzy skin", &mut ov.fuzzy_skin, p.fuzzy_skin);
                c |= ov_bool(ui, "Scarf seam", &mut ov.scarf_seam, p.scarf_seam);
                let flow = self.settings.material.flow_ratio;
                c |= ov_row(ui, "Flow ratio", &mut ov.flow_ratio, flow, |ui, x| {
                    ui.add(egui::DragValue::new(x).range(0.5..=1.5).speed(0.005).max_decimals(3)).changed()
                });
                ui.label(RichText::new("Ticked settings replace the profile for this object only.").small().color(Color32::GRAY));
                if c {
                    paint_changed = true;
                }
            });
        }
        if changed {
            self.after_plate_change();
        }
        if paint_changed {
            self.mark_stale();
        }

        ui.separator();
        ui.label(RichText::new("Painting").strong());
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.paint_tool, PaintTool::Off, "Off");
            for (t, name, tip) in [
                (PaintTool::Enforce, "Support", "Always support here"),
                (PaintTool::Block, "No support", "Never support here"),
                (PaintTool::Seam, "Seam here", "Put the seam in this area"),
                (PaintTool::NoSeam, "No seam", "Keep the seam out of this area"),
                (PaintTool::Fine, "Fine layers", "Print these heights with thin layers"),
            ] {
                ui.selectable_value(&mut self.paint_tool, t, RichText::new(name).color(t.color())).on_hover_text(tip);
            }
            ui.selectable_value(&mut self.paint_tool, PaintTool::Erase, "Erase");
        });
        if self.paint_tool != PaintTool::Off {
            ui.add(egui::Slider::new(&mut self.brush_mm, 0.5..=30.0).text("brush mm").logarithmic(true));
            ui.label(RichText::new("Left drag paints · Right drag orbits · Middle drag pans").small().color(Color32::GRAY));
            if self.view != View::Prepare {
                self.view = View::Prepare;
            }
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.objects[k].paint.is_empty(), egui::Button::new("Clear all paint")).clicked() {
                self.objects[k].paint.clear();
                self.mesh_dirty = true;
                self.mark_stale();
            }
            if ui.button("Enforce all downward faces").on_hover_text("Paints faces steeper than the overhang threshold").clicked() {
                let thr = (90.0 - self.settings.process.support_angle).to_radians().sin();
                let o = &mut self.objects[k];
                let m = &o.mesh;
                let old = std::mem::take(&mut o.paint);
                o.paint = m
                    .triangles
                    .iter()
                    .enumerate()
                    .map(|(ti, t)| {
                        let keep = old.get(ti).copied().unwrap_or(PAINT_NONE) & !PAINT_SUPPORT_MASK;
                        let (a, b, c) = (m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]);
                        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                        let on_belt = a[2].max(b[2]).max(c[2]) < 0.01;
                        if n[2] / l < -thr && !on_belt { keep | PAINT_ENFORCE } else { old.get(ti).copied().unwrap_or(PAINT_NONE) }
                    })
                    .collect();
                self.mesh_dirty = true;
                self.mark_stale();
            }
        });
        ui.label(
            RichText::new(format!(
                "Support paint works even with supports off. Seam paint moves the seam on walls next to it. Fine layers print the painted heights at {:.2} mm.",
                self.settings.process.painted_layer_height
            ))
            .small()
            .color(Color32::GRAY),
        );

        // Cut, split, repair.
        ui.separator();
        ui.label(RichText::new("Cut & repair").strong());
        let mut cut_now = false;
        let mut split_now = false;
        let mut repair_now = false;
        {
            let b = self.objects[k].mesh.bounds();
            let cut = &mut self.cut;
            ui.horizontal(|ui| {
                ui.label("Cut along");
                for (a, name) in [(0usize, "X"), (1, "Y"), (2, "Z")] {
                    if ui.selectable_label(cut.axis == a, name).clicked() {
                        cut.axis = a;
                        cut.at = (b.min[a] + b.max[a]) * 0.5;
                    }
                }
            });
            let (lo, hi) = (b.min[cut.axis], b.max[cut.axis]);
            if cut.at <= lo || cut.at >= hi {
                cut.at = (lo + hi) * 0.5;
            }
            ui.horizontal(|ui| {
                ui.label("at");
                ui.add(egui::Slider::new(&mut cut.at, lo..=hi).suffix(" mm"));
            });
            ui.horizontal(|ui| {
                cut_now = ui.button("Cut").on_hover_text("Split the object in two with a flat cap on each part").clicked();
                split_now = ui.button("Split to parts").on_hover_text("Separate pieces that don't touch into their own objects").clicked();
                repair_now = ui.button("Repair").on_hover_text("Fix flipped faces, holes and duplicate triangles").clicked();
            });
        }
        if cut_now {
            self.cut_selected(k);
        } else if split_now {
            self.split_selected(k);
        } else if repair_now {
            let o = &mut self.objects[k];
            let mut m = o.base.clone();
            let mut paint = o.paint.clone();
            match repair_mesh(&mut m, &mut paint) {
                Some(msg) => {
                    o.base = m;
                    o.paint = paint;
                    o.rebuild();
                    self.status = format!("{}: {msg}", o.name);
                    self.after_plate_change();
                }
                None => self.status = format!("{}: nothing to repair", o.name),
            }
        }

        ui.separator();
        ui.label(RichText::new("Belt production").strong());
        let p = &mut self.settings.process;
        let mut c = false;
        ui.horizontal(|ui| {
            ui.label("Copies of the plate");
            c |= ui.add(egui::DragValue::new(&mut p.copies).range(1..=500)).changed();
        });
        ui.horizontal(|ui| {
            ui.label("Gap");
            c |= ui.add(egui::DragValue::new(&mut p.copy_gap).range(0.0..=200.0).speed(0.5).suffix(" mm")).changed();
        });
        ui.label(
            RichText::new("Copies print one after another down the belt; the belt never runs out.")
                .small()
                .color(Color32::GRAY),
        );
        if c {
            self.mark_stale();
            self.belt_dirty = true;
        }
        for o in &self.objects {
            for msg in cr30_core::pipeline::check_fits(&o.mesh, &self.settings) {
                ui.colored_label(Color32::from_rgb(255, 200, 80), format!("! {}: {msg}", o.name));
            }
        }
        ui.separator();
        ui.label(RichText::new("Tips for the belt").strong());
        ui.label(
            RichText::new(
                "• Long parts: lay them along Y.\n• The front face (towards the nozzle) prints as a 45° overhang, no support needed.\n• Ceilings that run along the belt print without support; only their leading edge needs it.\n• Red-tinted faces point down: check them with supports on.",
            )
            .small(),
        );
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.to_toml();
        ui.horizontal(|ui| {
            ui.heading("Settings");
            if ui.small_button("Import").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Settings", &["toml"]).pick_file() {
                    match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| Settings::from_toml(&t).map_err(|e| e.to_string())) {
                        Ok(s) => self.settings = s,
                        Err(e) => self.error = Some(format!("Could not import: {e}")),
                    }
                }
            }
            if ui.small_button("Export").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("Settings", &["toml"]).set_file_name("cr30-profile.toml").save_file() {
                    if let Err(e) = std::fs::write(&p, self.settings.to_toml()) {
                        self.error = Some(e.to_string());
                    }
                }
            }
            if ui.small_button("Defaults").clicked() {
                let host = self.settings.printer.moonraker_host.clone();
                self.settings = Settings::default();
                self.settings.printer.moonraker_host = host;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Process");
            egui::ComboBox::from_id_salt("preset")
                .selected_text(self.settings.process.name.clone())
                .show_ui(ui, |ui| {
                    for preset in ProcessSettings::presets() {
                        let name = preset.name.clone();
                        if ui.selectable_label(self.settings.process.name == name, &name).clicked() {
                            let p = &self.settings.process;
                            let (copies, gap, sup, style) = (p.copies, p.copy_gap, p.support_enabled, p.support_style);
                            self.settings.process = preset;
                            let p = &mut self.settings.process;
                            p.copies = copies;
                            p.copy_gap = gap;
                            p.support_enabled = sup;
                            p.support_style = style;
                        }
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.label("Material");
            egui::ComboBox::from_id_salt("material")
                .selected_text(self.settings.material.name.clone())
                .show_ui(ui, |ui| {
                    for m in MaterialSettings::presets() {
                        let name = m.name.clone();
                        if ui.selectable_label(self.settings.material.name == name, &name).clicked() {
                            self.settings.material = m;
                        }
                    }
                });
        });
        if self.settings.material.needs_enclosure() {
            ui.colored_label(Color32::from_rgb(255, 200, 80), RichText::new("ABS/ASA need an enclosure to avoid warping.").small());
        }
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let s = &mut self.settings;
            section(ui, "Quality", true, |ui| {
                num(ui, "Layer height", &mut s.process.layer_height, 0.04..=0.4, 0.01, "mm");
                ui.checkbox(&mut s.process.adaptive_layers, "Adaptive layer height")
                    .on_hover_text("Thin layers where curves and slopes would show steps, thick layers elsewhere");
                if s.process.adaptive_layers {
                    num(ui, "  Thinnest", &mut s.process.adaptive_min_height, 0.04..=0.3, 0.01, "mm");
                    num(ui, "  Thickest", &mut s.process.adaptive_max_height, 0.08..=0.4, 0.01, "mm");
                    num(ui, "  Max step on slopes", &mut s.process.adaptive_max_cusp, 0.02..=0.4, 0.005, "mm");
                }
                num(ui, "Line width", &mut s.process.line_width, 0.2..=1.0, 0.01, "mm");
                num(ui, "Outer wall width", &mut s.process.outer_wall_width, 0.2..=1.0, 0.01, "mm");
                num(ui, "First layer width", &mut s.process.first_layer_width, 0.2..=1.0, 0.01, "mm");
                combo(ui, "Seam", &mut s.process.seam, SEAM_OPTS);
                ui.checkbox(&mut s.process.scarf_seam, "Scarf seam")
                    .on_hover_text("The outer wall starts low and thin and ramps up, and its end tapers over the start, so the seam almost disappears");
                if s.process.scarf_seam {
                    num(ui, "  Scarf length", &mut s.process.scarf_length, 1.0..=50.0, 0.5, "mm");
                    let mut sh = s.process.scarf_start_height * 100.0;
                    if num(ui, "  Start height", &mut sh, 0.0..=90.0, 1.0, "% of layer") {
                        s.process.scarf_start_height = sh / 100.0;
                    }
                    int(ui, "  Steps", &mut s.process.scarf_steps, 2..=50);
                }
                ui.checkbox(&mut s.process.ironing, "Ironing (smooth top surfaces)");
                num(ui, "Painted fine layers", &mut s.process.painted_layer_height, 0.04..=0.3, 0.01, "mm");
            });
            section(ui, "Surface", false, |ui| {
                ui.checkbox(&mut s.process.fuzzy_skin, "Fuzzy skin")
                    .on_hover_text("Jitters the outer wall for a textured, grippy finish that hides layer lines");
                if s.process.fuzzy_skin {
                    num(ui, "  Thickness", &mut s.process.fuzzy_thickness, 0.05..=1.5, 0.01, "mm");
                    num(ui, "  Point distance", &mut s.process.fuzzy_point_distance, 0.1..=5.0, 0.05, "mm");
                }
                ui.label(RichText::new("Turn it on for one object only under Plate > Settings for this object.").small().color(Color32::GRAY));
            });
            section(ui, "Belt grip", false, |ui| {
                let p = &mut s.process;
                combo(ui, "Brim", &mut p.brim_type, &[(BrimType::None, "None"), (BrimType::Outer, "Brim around the belt edge"), (BrimType::MouseEars, "Mouse ears at corners")]);
                match p.brim_type {
                    BrimType::Outer => {
                        num(ui, "  Width", &mut p.brim_width, 1.0..=30.0, 0.5, "mm");
                    }
                    BrimType::MouseEars => {
                        num(ui, "  Ear diameter", &mut p.ear_diameter, 3.0..=40.0, 0.5, "mm");
                    }
                    BrimType::None => {}
                }
                if p.brim_type != BrimType::None {
                    num(ui, "  Gap to part", &mut p.brim_gap, 0.0..=1.0, 0.05, "mm");
                }
                ui.label(RichText::new("Helps parts with a small or narrow belt contact stay down. The slicer warns when a part's contact looks too small.").small().color(Color32::GRAY));
            });
            section(ui, "Walls & shells", true, |ui| {
                int(ui, "Wall loops", &mut s.process.wall_count, 1..=20);
                combo(ui, "Wall order", &mut s.process.wall_order, &[(WallOrder::InnerOuterInner, "Inner/Outer/Inner"), (WallOrder::InnerOuter, "Inner > Outer"), (WallOrder::OuterInner, "Outer > Inner (accuracy)")]);
                int(ui, "Top layers", &mut s.process.top_layers, 0..=50);
                int(ui, "Bottom layers", &mut s.process.bottom_layers, 0..=50);
                num(ui, "Belt floor thickness", &mut s.process.belt_floor_thickness, 0.0..=5.0, 0.05, "mm");
                ui.checkbox(&mut s.process.gap_fill, "Gap fill");
                ui.checkbox(&mut s.process.thin_walls, "Thin walls");
                ui.checkbox(&mut s.process.variable_width, "Variable-width walls (Arachne-style)")
                    .on_hover_text(
                        "Where a wall is too thin for walls plus infill, the number of lines follows its \
                         thickness and every line widens or narrows to fill it exactly",
                    );
                if s.process.variable_width {
                    num(ui, "  Narrowest line", &mut s.process.min_line_width, 0.05..=0.6, 0.01, "mm");
                    let mut f = s.process.max_line_width_factor * 100.0;
                    if num(ui, "  Widest line", &mut f, 100.0..=250.0, 1.0, "% of width") {
                        s.process.max_line_width_factor = f / 100.0;
                    }
                }
            });
            section(ui, "Infill", true, |ui| {
                let mut pct = s.process.infill_density * 100.0;
                if num(ui, "Density", &mut pct, 0.0..=100.0, 1.0, "%") {
                    s.process.infill_density = pct / 100.0;
                }
                combo(ui, "Pattern", &mut s.process.infill_pattern, INFILL_OPTS);
                if s.process.infill_pattern == InfillPattern::Lightning {
                    num(ui, "  Branch angle", &mut s.process.lightning_angle, 10.0..=80.0, 1.0, "°");
                    ui.label(RichText::new("Lightning only holds up top surfaces: use it for looks, not strength.").small().color(Color32::GRAY));
                }
                let mut ov = s.process.infill_wall_overlap * 100.0;
                if num(ui, "Wall overlap", &mut ov, 0.0..=50.0, 1.0, "%") {
                    s.process.infill_wall_overlap = ov / 100.0;
                }
            });
            section(ui, "Bridges & overhangs", false, |ui| {
                ui.checkbox(&mut s.process.bridge_detection, "Detect bridges");
                num(ui, "Bridge speed", &mut s.process.bridge_speed, 5.0..=200.0, 1.0, "mm/s");
                let mut bf = s.process.bridge_flow * 100.0;
                if num(ui, "Bridge flow", &mut bf, 50.0..=150.0, 1.0, "%") {
                    s.process.bridge_flow = bf / 100.0;
                }
                num(ui, "Overhang wall speed", &mut s.process.overhang_speed, 5.0..=200.0, 1.0, "mm/s");
            });
            section(ui, "Cooling", false, |ui| {
                let m = &mut s.material;
                num(ui, "Fan min", &mut m.fan_min, 0.0..=100.0, 1.0, "%");
                num(ui, "Fan max", &mut m.fan_max, 0.0..=100.0, 1.0, "%");
                num(ui, "Full fan below layer time", &mut m.full_fan_layer_time, 0.0..=120.0, 1.0, "s");
                num(ui, "Slow down below layer time", &mut m.min_layer_time, 0.0..=60.0, 0.5, "s");
                num(ui, "Overhang walls fan", &mut m.overhang_fan, 0.0..=100.0, 1.0, "%");
                num(ui, "Bridges fan", &mut m.bridge_fan, 0.0..=100.0, 1.0, "%");
                num(ui, "Support interface fan", &mut m.support_interface_fan, 0.0..=100.0, 1.0, "%");
                int(ui, "Fan off for first layers", &mut m.fan_off_first_layers, 0..=20);
                ui.label(RichText::new("Fan runs at min on slow layers and ramps to max as layers get quicker than the 'full fan' time.").small().color(Color32::GRAY));
            });
            section(ui, "Speed", false, |ui| {
                let p = &mut s.process;
                num(ui, "Outer wall", &mut p.outer_wall_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Inner wall", &mut p.inner_wall_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Sparse infill", &mut p.infill_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Solid infill", &mut p.solid_infill_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Top surface", &mut p.top_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Gap fill", &mut p.gap_fill_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Support", &mut p.support_speed, 5.0..=500.0, 1.0, "mm/s");
                num(ui, "Initial layers", &mut p.initial_layer_speed, 5.0..=200.0, 1.0, "mm/s");
                num(ui, "Belt contact", &mut p.belt_contact_speed, 5.0..=200.0, 1.0, "mm/s");
                num(ui, "Small perimeters", &mut p.small_perimeter_speed, 5.0..=200.0, 1.0, "mm/s");
                num(ui, "Travel", &mut s.printer.travel_speed, 10.0..=600.0, 1.0, "mm/s");
                ui.label(RichText::new("Speeds are capped by the material's max volumetric flow.").small().color(Color32::GRAY));
            });
            section(ui, "Acceleration", false, |ui| {
                let p = &mut s.process;
                num(ui, "Outer wall", &mut p.outer_wall_accel, 100.0..=20000.0, 50.0, "mm/s²");
                num(ui, "Inner wall", &mut p.inner_wall_accel, 100.0..=20000.0, 50.0, "mm/s²");
                num(ui, "Infill", &mut p.infill_accel, 100.0..=20000.0, 50.0, "mm/s²");
                num(ui, "Top surface", &mut p.top_accel, 100.0..=20000.0, 50.0, "mm/s²");
                num(ui, "Initial layers", &mut p.initial_layer_accel, 100.0..=20000.0, 50.0, "mm/s²");
                num(ui, "Travel", &mut s.printer.travel_accel, 100.0..=20000.0, 50.0, "mm/s²");
            });
            section(ui, "Supports", false, |ui| {
                let p = &mut s.process;
                ui.checkbox(&mut p.support_enabled, "Enable belt supports");
                combo(ui, "Style", &mut p.support_style, &[(SupportStyle::Grid, "Grid (sturdy)"), (SupportStyle::Tree, "Tree (less plastic, easy removal)")]);
                num(ui, "Overhang threshold", &mut p.support_angle, 10.0..=89.0, 1.0, "°");
                let mut d = p.support_density * 100.0;
                if num(ui, "Density", &mut d, 5.0..=100.0, 1.0, "%") {
                    p.support_density = d / 100.0;
                }
                num(ui, "XY distance", &mut p.support_xy_gap, 0.1..=3.0, 0.05, "mm");
                int(ui, "Interface layers", &mut p.support_interface_layers, 0..=10);
                if p.support_style == SupportStyle::Tree {
                    num(ui, "Branch tip diameter", &mut p.tree_tip_diameter, 0.4..=5.0, 0.1, "mm");
                    num(ui, "Max trunk diameter", &mut p.tree_max_diameter, 1.0..=30.0, 0.5, "mm");
                    num(ui, "Max branch lean", &mut p.tree_branch_angle, 0.0..=70.0, 1.0, "°");
                    num(ui, "Tip spacing", &mut p.tree_tip_spacing, 1.0..=10.0, 0.1, "mm");
                }
                ui.label(RichText::new("Supports drop straight down onto the belt and are printed before the part reaches them. Paint enforcers/blockers in the Plate panel.").small().color(Color32::GRAY));
            });
            section(ui, "Material", false, |ui| {
                let m = &mut s.material;
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut m.name);
                });
                ui.horizontal(|ui| {
                    ui.label("Type");
                    ui.text_edit_singleline(&mut m.filament_type);
                });
                num(ui, "Nozzle temp", &mut m.nozzle_temp, 150.0..=300.0, 1.0, "°C");
                num(ui, "First layers temp", &mut m.first_layer_nozzle_temp, 150.0..=300.0, 1.0, "°C");
                num(ui, "Bed (belt) temp", &mut m.bed_temp, 0.0..=110.0, 1.0, "°C");
                num(ui, "Max volumetric flow", &mut m.max_volumetric_flow, 1.0..=60.0, 0.5, "mm³/s");
                num(ui, "Flow ratio", &mut m.flow_ratio, 0.5..=1.5, 0.005, "");
                num(ui, "Pressure advance", &mut m.pressure_advance, 0.0..=1.0, 0.001, "");
                num(ui, "Density", &mut m.density, 0.5..=3.0, 0.01, "g/cm³");
                num(ui, "Cost", &mut m.cost_per_kg, 0.0..=200.0, 0.5, "/kg");
                let mut own = m.retract_length.is_some();
                if ui.checkbox(&mut own, "Own retraction (else printer's)").changed() {
                    m.retract_length = own.then_some(s.printer.retract_length);
                    m.retract_speed = own.then_some(s.printer.retract_speed);
                }
                if let (Some(l), Some(v)) = (m.retract_length.as_mut(), m.retract_speed.as_mut()) {
                    num(ui, "  Retraction length", l, 0.0..=10.0, 0.05, "mm");
                    num(ui, "  Retraction speed", v, 5.0..=150.0, 1.0, "mm/s");
                }
                ui.label(RichText::new("Hardened or steel nozzles conduct heat less well than brass: keep max flow conservative and temps a little higher.").small().color(Color32::GRAY));
            });
            section(ui, "Printer", false, |ui| {
                let pr = &mut s.printer;
                let fw_before = pr.firmware;
                combo(ui, "Firmware", &mut pr.firmware, &[(Firmware::Klipper, "Klipper (Sonic Pad)"), (Firmware::Marlin, "Marlin (stock)")]);
                if pr.firmware != fw_before {
                    pr.start_gcode = match pr.firmware {
                        Firmware::Klipper => DEFAULT_START_KLIPPER.into(),
                        Firmware::Marlin => DEFAULT_START_MARLIN.into(),
                    };
                }
                num(ui, "Belt width (X)", &mut pr.bed_width, 50.0..=500.0, 1.0, "mm");
                num(ui, "Gantry travel (Y)", &mut pr.gantry_travel, 50.0..=500.0, 1.0, "mm");
                num(ui, "Gantry angle", &mut pr.gantry_angle, 15.0..=75.0, 0.5, "°");
                let mut reversed = pr.belt_direction < 0.0;
                if ui.checkbox(&mut reversed, "Reverse belt direction").changed() {
                    pr.belt_direction = if reversed { -1.0 } else { 1.0 };
                }
                num(ui, "Belt scale", &mut pr.belt_scale, 0.1..=10.0, 0.001, "");
                num(ui, "Nozzle diameter", &mut pr.nozzle_diameter, 0.1..=1.2, 0.05, "mm");
                num(ui, "Max acceleration", &mut pr.max_accel, 100.0..=30000.0, 100.0, "mm/s²");
                num(ui, "Max speed", &mut pr.max_speed, 10.0..=1000.0, 5.0, "mm/s");
                num(ui, "Square corner velocity", &mut pr.square_corner_velocity, 1.0..=30.0, 0.5, "mm/s");
                num(ui, "Retraction length", &mut pr.retract_length, 0.0..=10.0, 0.05, "mm");
                num(ui, "Retraction speed", &mut pr.retract_speed, 5.0..=150.0, 1.0, "mm/s");
                num(ui, "Wipe distance", &mut pr.wipe_distance, 0.0..=5.0, 0.1, "mm");
                ui.checkbox(&mut pr.arc_fitting, "Arc fitting (G2/G3)")
                    .on_hover_text("Smaller files and smoother curves. Klipper needs [gcode_arcs] in printer.cfg");
                if pr.arc_fitting {
                    num(ui, "  Arc tolerance", &mut pr.arc_tolerance, 0.005..=0.2, 0.005, "mm");
                    if pr.firmware == Firmware::Klipper {
                        ui.label(RichText::new("Add [gcode_arcs] resolution: 0.1 to printer.cfg on the Sonic Pad.").small().color(Color32::GRAY));
                    }
                }
                ui.collapsing("Start G-code", |ui| {
                    ui.add(egui::TextEdit::multiline(&mut pr.start_gcode).code_editor().desired_rows(10));
                });
                ui.collapsing("End G-code", |ui| {
                    ui.add(egui::TextEdit::multiline(&mut pr.end_gcode).code_editor().desired_rows(8));
                });
            });
            let mut test = false;
            section(ui, "Sonic Pad connection", false, |ui| {
                ui.horizontal(|ui| {
                    ui.label("IP address");
                    ui.text_edit_singleline(&mut s.printer.moonraker_host);
                });
                ui.label(RichText::new("Find it on the Sonic Pad: Settings > Network. Port 7125 is used unless you add one.").small().color(Color32::GRAY));
                test = ui.button("Test connection").clicked();
            });
            if test {
                let ctx = ui.ctx().clone();
                self.test_connection(&ctx);
            }
        });
        if self.settings.to_toml() != before {
            self.mark_stale();
            self.belt_dirty = true;
        }
    }

    fn bottom_panel(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.job {
            let (f, msg) = job.progress.lock().unwrap().clone();
            ui.add(egui::ProgressBar::new(f).text(format!("{msg} {:.0}%", f * 100.0)).animate(true));
        }
        if self.view == View::Preview {
            if let Some(r) = &self.result {
                let n = r.layers.len().max(1);
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label("Layers");
                    let w = (ui.available_width() - 250.0).max(100.0);
                    ui.spacing_mut().slider_width = w;
                    changed |= ui.add(egui::Slider::new(&mut self.layer_hi, 0..=n - 1).text("top")).changed();
                    if ui.small_button("<").clicked() {
                        self.layer_hi = self.layer_hi.saturating_sub(1);
                    }
                    if ui.small_button(">").clicked() {
                        self.layer_hi = (self.layer_hi + 1).min(n - 1);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("      ");
                    let w = (ui.available_width() - 250.0).max(100.0);
                    ui.spacing_mut().slider_width = w;
                    changed |= ui.add(egui::Slider::new(&mut self.layer_lo, 0..=n - 1).text("bottom")).changed();
                });
                if self.layer_lo > self.layer_hi {
                    self.layer_lo = self.layer_hi;
                }
                let _ = changed;
            }
        }
        ui.horizontal_wrapped(|ui| {
            if let Some(r) = &self.result {
                let st = &r.stats;
                ui.label(RichText::new(format!("Print time {}", fmt_time(st.time_s))).strong());
                ui.separator();
                ui.label(format!("{:.2} m · {:.1} g · {:.2} cost", st.filament_mm / 1000.0, st.filament_g, st.cost));
                ui.separator();
                ui.label(format!("{} layers · belt {:.0} mm", st.layers, st.belt_length_mm));
                ui.separator();
                if let Some(n) = &self.opened_gcode {
                    ui.label(format!("opened {n}"));
                } else {
                    ui.label(format!("sliced in {} ms", r.slice_ms));
                }
                if self.result_stale {
                    ui.colored_label(Color32::from_rgb(255, 200, 80), "settings changed: slice again");
                }
                ui.separator();
            }
            ui.label(&self.status);
            if let Some(u) = self.upload_status.lock().unwrap().as_ref() {
                ui.separator();
                ui.label(u);
            }
        });
        if let Some(e) = self.error.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(Color32::from_rgb(255, 90, 90), format!("Error: {e}"));
                if ui.small_button("dismiss").clicked() {
                    self.error = None;
                }
            });
        }
    }

    fn viewport(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let aspect = rect.width() / rect.height().max(1.0);
        let painting = self.paint_tool != PaintTool::Off && self.view == View::Prepare && self.selected.is_some();
        let to_ndc = |p: egui::Pos2| {
            [
                (p.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0,
                1.0 - (p.y - rect.top()) / rect.height().max(1.0) * 2.0,
            ]
        };
        let orbit_button = if painting { egui::PointerButton::Secondary } else { egui::PointerButton::Primary };
        if resp.dragged_by(orbit_button) {
            let d = resp.drag_delta();
            self.camera.orbit(d.x, d.y);
        }
        if (!painting && resp.dragged_by(egui::PointerButton::Secondary)) || resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            self.camera.pan(d.x, d.y);
        }
        // Painting: brush under the cursor on the selected object.
        let mut brush: Option<(egui::Pos2, f32)> = None;
        if painting {
            if let Some(pos) = resp.hover_pos() {
                let (o, d) = self.camera.ray(to_ndc(pos), aspect);
                if let Some((k, tri, dist)) = self.pick(o, d, self.selected) {
                    let th = (0.75f32 * 0.5).tan();
                    let px = self.brush_mm as f32 / (dist as f32 * th) * rect.height() * 0.5;
                    brush = Some((pos, px.max(2.0)));
                    let down = ui.input(|i| i.pointer.primary_down());
                    if down && resp.is_pointer_button_down_on() {
                        let hit = [
                            o[0] as f64 + d[0] as f64 * dist,
                            o[1] as f64 + d[1] as f64 * dist,
                            o[2] as f64 + d[2] as f64 * dist,
                        ];
                        self.paint_at(k, hit, tri);
                    }
                }
            }
        } else if resp.clicked() && self.view == View::Prepare {
            // Click selects the object under the cursor.
            if let Some(pos) = resp.interact_pointer_pos() {
                let (o, d) = self.camera.ray(to_ndc(pos), aspect);
                let hit = self.pick(o, d, None).map(|h| h.0);
                if hit != self.selected && hit.is_some() {
                    self.selected = hit;
                    self.mesh_dirty = true;
                }
            }
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom(scroll);
            }
            if self.view == View::Preview {
                if let Some(r) = &self.result {
                    let n = r.layers.len().max(1);
                    ui.input(|i| {
                        if i.key_pressed(egui::Key::ArrowUp) {
                            self.layer_hi = (self.layer_hi + 1).min(n - 1);
                        }
                        if i.key_pressed(egui::Key::ArrowDown) {
                            self.layer_hi = self.layer_hi.saturating_sub(1);
                        }
                    });
                }
            }
        }
        if resp.double_clicked() {
            self.frame_camera();
        }
        if self.mesh_dirty {
            self.upload_mesh();
        }
        if self.belt_dirty {
            let len = self.plate_bounds().map(|b| b.max[1]).unwrap_or(0.0);
            let copies = self.settings.process.copies.max(1) as f64;
            let total = len * copies + self.settings.process.copy_gap * (copies - 1.0) + 60.0;
            let pr = &self.settings.printer;
            let t = BeltTransform::new(pr.gantry_angle);
            self.gpu.lock().unwrap().pending_belt =
                Some(viewer::belt_vertices(pr.bed_width, total, pr.gantry_travel * t.sin, pr.gantry_angle));
            self.belt_dirty = false;
        }
        let (mvp, eye) = self.camera.matrices(aspect);
        let preview = self.view == View::Preview && self.result.is_some();
        let t = BeltTransform::new(self.result.as_ref().map(|r| r.gantry_angle).unwrap_or(self.settings.printer.gantry_angle));
        let params = DrawParams {
            mvp,
            eye,
            layer_lo: self.layer_lo as f32,
            layer_hi: self.layer_hi as f32,
            show_mesh: !preview || self.show_mesh_in_preview,
            mesh_alpha: if preview { 0.25 } else { 1.0 },
            show_paths: preview,
            layer_normal: if self.result.as_ref().is_some_and(|r| r.planar) && preview {
                [0.0, 0.0, 1.0]
            } else {
                [0.0, t.sin as f32, t.cos as f32]
            },
        };
        let gpu = self.gpu.clone();
        let cb = egui_glow::CallbackFn::new(move |_info, painter| {
            gpu.lock().unwrap().paint(painter.gl(), &params);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        if let Some(e) = &self.gpu.lock().unwrap().error {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, format!("OpenGL error: {e}"), egui::FontId::proportional(14.0), Color32::RED);
        }
        if let Some((pos, r)) = brush {
            let col = self.paint_tool.color();
            ui.painter().circle_stroke(pos, r, egui::Stroke::new(1.5, col));
        }

        // Overlays
        let legend_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(10.0, 10.0),
            egui::vec2(200.0f32.min(rect.width() - 20.0), (rect.height() - 20.0).max(10.0)),
        );
        let mut overlay = ui.new_child(egui::UiBuilder::new().max_rect(if preview { legend_rect } else { rect.shrink(10.0) }));
        if preview {
            let mut rebuild = false;
            egui::Frame::popup(overlay.style()).show(&mut overlay, |ui| {
                ui.set_max_width(180.0);
                ui.label(RichText::new("Legend").strong());
                for (role, vis) in self.role_visible.iter_mut() {
                    let c = role.color();
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 2.0, Color32::from_rgb(c[0], c[1], c[2]));
                        rebuild |= ui.checkbox(vis, role.label()).changed();
                    });
                }
                ui.checkbox(&mut self.show_mesh_in_preview, "Show model");
                let ribbon_err = self.gpu.lock().unwrap().ribbon_error.is_some();
                ui.add_enabled_ui(!ribbon_err, |ui| {
                    rebuild |= ui.checkbox(&mut self.solid_preview, "Solid toolpaths").changed();
                });
                if ribbon_err {
                    ui.label(RichText::new("Solid view needs OpenGL 3.3").small());
                }
                if let Some(r) = &self.result {
                    if let Some(l) = r.layers.get(self.layer_hi) {
                        ui.label(RichText::new(format!("Layer {} · {:.3} mm thick", l.index + 1, l.height)).small());
                    }
                    if !r.stats.time_by_role.is_empty() {
                        ui.separator();
                        for (role, t) in r.stats.time_by_role.iter().take(6) {
                            ui.label(RichText::new(format!("{}: {}", role.label(), fmt_time(*t))).small());
                        }
                    }
                    for w in &r.warnings {
                        ui.colored_label(Color32::from_rgb(255, 200, 80), RichText::new(format!("! {w}")).small());
                    }
                }
            });
            if rebuild {
                self.rebuild_paths();
            }
        } else if self.objects.is_empty() {
            overlay.centered_and_justified(|ui| {
                ui.label(RichText::new("Drop STL, 3MF or G-code files here").size(22.0).color(Color32::GRAY));
            });
        }
        let help = if painting {
            "Left drag: paint · Right drag: orbit · Middle drag: pan · Scroll: zoom"
        } else {
            "Left drag: orbit · Right drag: pan · Scroll: zoom · Click: select · Double-click: frame · Up/Down keys: layers"
        };
        ui.painter().text(rect.left_bottom() + egui::vec2(10.0, -8.0), egui::Align2::LEFT_BOTTOM, help, egui::FontId::proportional(11.0), Color32::from_gray(140));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_job();
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            // Dropping a CR30 project on an empty plate opens it; models are added.
            self.open_files(dropped, false);
        }
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(4.0);
            self.top_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("bottom").show(ui, |ui| {
            ui.add_space(3.0);
            self.bottom_panel(ui);
            ui.add_space(3.0);
        });
        egui::Panel::left("object").resizable(true).default_size(250.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.object_panel(ui));
        });
        egui::Panel::right("settings").resizable(true).default_size(340.0).show(ui, |ui| {
            self.settings_panel(ui);
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            self.viewport(ui);
        });
        let ctx = ui.ctx().clone();
        self.calibration_window(&ctx);
        self.printer_window(&ctx);
        if self.job.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("settings", self.settings.to_toml());
        storage.set_string("solid_preview", if self.solid_preview { "1" } else { "0" }.into());
    }
}

fn ray_box(o: [f64; 3], d: [f64; 3], min: [f64; 3], max: [f64; 3]) -> bool {
    let (mut t0, mut t1) = (0.0f64, f64::MAX);
    for k in 0..3 {
        if d[k].abs() < 1e-12 {
            if o[k] < min[k] - 1e-6 || o[k] > max[k] + 1e-6 {
                return false;
            }
            continue;
        }
        let a = (min[k] - 1e-3 - o[k]) / d[k];
        let b = (max[k] + 1e-3 - o[k]) / d[k];
        t0 = t0.max(a.min(b));
        t1 = t1.min(a.max(b));
    }
    t0 <= t1
}

/// Toolpaths in world space. Lines: [x y z r g b layer] per vertex.
/// Ribbons: one instance per segment, [a b width height r g b layer].
fn path_vertices(r: &SliceResult, visible: &[(Role, bool)], ribbons: bool) -> Vec<f32> {
    let t = BeltTransform::new(r.gantry_angle);
    let show = |role: Role| visible.iter().find(|(r2, _)| *r2 == role).map(|v| v.1).unwrap_or(true);
    let mut v = Vec::new();
    for l in &r.layers {
        let li = l.index as f32;
        for p in &l.paths {
            if !show(p.role) || p.points.len() < 2 {
                continue;
            }
            let c = p.role.color();
            let col = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
            let w: Vec<[f64; 3]> = p.points.iter().map(|q| world_point(r, &t, q, l.z)).collect();
            let n = w.len();
            let segs = if p.closed { n } else { n - 1 };
            for j in 0..segs {
                let a = w[j];
                let b = w[(j + 1) % n];
                if ribbons {
                    let width = p.segment_width(j) as f32;
                    let h = if p.role == Role::Bridge { width } else { l.height as f32 };
                    let h = if p.role == Role::Ironing { h * 0.3 } else { h };
                    v.extend_from_slice(&[
                        a[0] as f32, a[1] as f32, a[2] as f32, b[0] as f32, b[1] as f32, b[2] as f32,
                        width, h, col[0], col[1], col[2], li,
                    ]);
                } else {
                    for q in [a, b] {
                        v.extend_from_slice(&[q[0] as f32, q[1] as f32, q[2] as f32, col[0], col[1], col[2], li]);
                    }
                }
            }
        }
    }
    v
}

const INFILL_OPTS: &[(InfillPattern, &str)] = &[
    (InfillPattern::Gyroid, "Gyroid"),
    (InfillPattern::Grid, "Grid"),
    (InfillPattern::Rectilinear, "Rectilinear"),
    (InfillPattern::Honeycomb, "Honeycomb"),
    (InfillPattern::Cubic, "Cubic"),
    (InfillPattern::AdaptiveCubic, "Adaptive cubic (less plastic)"),
    (InfillPattern::Lightning, "Lightning (fastest, tops only)"),
];

/// World position of a toolpath point of layer `z` (relative).
fn world_point(r: &SliceResult, t: &BeltTransform, q: &[f64; 2], z: f64) -> [f64; 3] {
    if r.planar {
        [q[0], q[1], z]
    } else {
        t.machine_to_world([q[0], q[1], z + r.z_origin])
    }
}

/// Repair a mesh in place; paint stays lined up where it can. Returns what
/// was fixed, or None if the mesh was already fine.
fn repair_mesh(m: &mut Mesh, paint: &mut Vec<u8>) -> Option<String> {
    let rep = m.repair();
    if rep.nothing_fixed() {
        return None;
    }
    if rep.degenerate + rep.duplicates == 0 && !paint.is_empty() {
        paint.resize(m.triangles.len(), PAINT_NONE);
    } else {
        paint.clear();
    }
    Some(rep.summary())
}

const SEAM_OPTS: &[(SeamMode, &str)] = &[
    (SeamMode::Aligned, "Aligned (hidden corners)"),
    (SeamMode::Nearest, "Nearest (fastest)"),
    (SeamMode::Random, "Random"),
];

/// A per-object override: checkbox to enable, then the value.
fn ov_row<T: Copy>(ui: &mut egui::Ui, label: &str, v: &mut Option<T>, default: T, edit: impl FnOnce(&mut egui::Ui, &mut T) -> bool) -> bool {
    ui.horizontal(|ui| {
        let mut on = v.is_some();
        let mut ch = ui.checkbox(&mut on, label).changed();
        if on {
            let mut x = v.unwrap_or(default);
            ch |= edit(ui, &mut x);
            *v = Some(x);
        } else {
            *v = None;
        }
        ch
    })
    .inner
}

fn ov_u32(ui: &mut egui::Ui, label: &str, v: &mut Option<u32>, default: u32, range: std::ops::RangeInclusive<u32>) -> bool {
    ov_row(ui, label, v, default, |ui, x| ui.add(egui::DragValue::new(x).range(range)).changed())
}

fn ov_pct(ui: &mut egui::Ui, label: &str, v: &mut Option<f64>, default: f64) -> bool {
    ov_row(ui, label, v, default, |ui, x| {
        let mut pct = *x * 100.0;
        let c = ui.add(egui::DragValue::new(&mut pct).range(0.0..=100.0).suffix(" %")).changed();
        *x = pct / 100.0;
        c
    })
}

fn ov_bool(ui: &mut egui::Ui, label: &str, v: &mut Option<bool>, default: bool) -> bool {
    ov_row(ui, label, v, default, |ui, x| {
        let mut c = ui.radio_value(x, true, "on").changed();
        c |= ui.radio_value(x, false, "off").changed();
        c
    })
}

fn ov_combo<T: PartialEq + Copy>(ui: &mut egui::Ui, label: &str, v: &mut Option<T>, default: T, options: &[(T, &str)]) -> bool {
    ov_row(ui, label, v, default, |ui, x| {
        let before = *x;
        let current = options.iter().find(|o| o.0 == *x).map(|o| o.1).unwrap_or("?");
        egui::ComboBox::from_id_salt(format!("ov_{label}")).selected_text(current).show_ui(ui, |ui| {
            for (val, name) in options {
                ui.selectable_value(x, *val, *name);
            }
        });
        *x != before
    })
}

fn section(ui: &mut egui::Ui, title: &str, open: bool, add: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(RichText::new(title).strong()).default_open(open).show(ui, add);
}

fn num(ui: &mut egui::Ui, label: &str, v: &mut f64, range: std::ops::RangeInclusive<f64>, speed: f64, suffix: &str) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut dv = egui::DragValue::new(v).range(range).speed(speed);
            if !suffix.is_empty() {
                dv = dv.suffix(format!(" {suffix}"));
            }
            if speed < 0.01 {
                dv = dv.max_decimals(4);
            }
            ui.add(dv).changed()
        })
        .inner
    })
    .inner
}

fn int(ui: &mut egui::Ui, label: &str, v: &mut u32, range: std::ops::RangeInclusive<u32>) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.add(egui::DragValue::new(v).range(range)).changed()).inner
    })
    .inner
}

fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, label: &str, v: &mut T, options: &[(T, &str)]) {
    ui.horizontal(|ui| {
        ui.label(label);
        let current = options.iter().find(|o| o.0 == *v).map(|o| o.1).unwrap_or("?");
        egui::ComboBox::from_id_salt(label).selected_text(current).show_ui(ui, |ui| {
            for (val, name) in options {
                ui.selectable_value(v, *val, *name);
            }
        });
    });
}
