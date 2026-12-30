//! The app's state and everything that changes it: the plate, files,
//! slicing, undo, painting and the printer. The screens are drawn in
//! `prepare`, `scene`, `device` and `calview`.

use crate::dialog::FileDialog;
use crate::monitor::Monitor;
use crate::theme::{self, Toast, Tone};
use crate::upload;
use crate::viewer::{self, Camera, SharedGpu};
use cr30_core::belt::BeltTransform;
use cr30_core::check::CheckReport;
use cr30_core::calibration::{self, CalibrationKind};
use cr30_core::paths::Role;
use cr30_core::pipeline::{
    BeltChange, PAINT_BLOCK, PAINT_ENFORCE, PAINT_FINE, PAINT_NONE, PAINT_NO_SEAM, PAINT_SEAM, PAINT_SEAM_MASK,
    PAINT_SUPPORT_MASK,
};
use cr30_core::settings::{ObjectOverrides, Settings};
use cr30_core::{project, Mesh, Plate, PlateObject, SliceResult};
use eframe::egui::{self, Color32};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum View {
    Prepare,
    Preview,
    Device,
    Calibrate,
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum Tool {
    Select,
    Paint,
    Measure,
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum ColorMode {
    Feature,
    Width,
    Height,
}

#[derive(Clone, Copy)]
pub(crate) enum Op {
    Rotate(usize, f64),
    Matrix([[f64; 4]; 3]),
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum PaintTool {
    Enforce,
    Block,
    Seam,
    NoSeam,
    Fine,
    Erase,
}

impl PaintTool {
    pub(crate) fn color(self) -> Color32 {
        let c = match self {
            PaintTool::Enforce => ENFORCE_COL,
            PaintTool::Block => BLOCK_COL,
            PaintTool::Seam => SEAM_COL,
            PaintTool::NoSeam => NO_SEAM_COL,
            PaintTool::Fine => FINE_COL,
            PaintTool::Erase => [0.85, 0.87, 0.9],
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
        }
    }
}

pub(crate) struct SliceJob {
    pub rx: Receiver<Result<(SliceResult, Vec<f32>, CheckReport), String>>,
    pub progress: Arc<Mutex<(f32, String)>>,
    pub ribbons: bool,
}

/// One object on the belt: the mesh as loaded plus how it is placed.
#[derive(Clone)]
pub(crate) struct Obj {
    pub name: String,
    pub base: Mesh,
    pub ops: Vec<Op>,
    pub scale_pct: f64,
    /// Lowest X and Y corner on the belt.
    pub pos: [f64; 2],
    pub overrides: ObjectOverrides,
    pub paint: Vec<u8>,
    /// What was repaired when it was loaded, if anything.
    pub repaired: Option<String>,
    /// World-space mesh (base + transform), rebuilt on change.
    pub mesh: Mesh,
}

impl Obj {
    pub fn new(name: String, base: Mesh) -> Self {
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
            repaired: None,
        };
        o.rebuild();
        o
    }

    pub fn rebuild(&mut self) {
        let mut m = self.base.clone();
        let s = self.scale_pct / 100.0;
        if (s - 1.0).abs() > 1e-9 {
            m.scale([s; 3]);
        }
        for op in &self.ops {
            match op {
                Op::Rotate(axis, deg) => m.rotate(*axis, *deg),
                Op::Matrix(r) => m.transform(r),
            }
        }
        let b = m.bounds();
        m.translate([self.pos[0] - b.min[0], self.pos[1] - b.min[1], -b.min[2]]);
        self.mesh = m;
    }

    fn plate_object(&self) -> PlateObject {
        PlateObject { name: self.name.clone(), mesh: self.mesh.clone(), overrides: self.overrides.clone(), paint: self.paint.clone() }
    }
}

#[derive(Clone)]
struct Snapshot {
    objects: Vec<Obj>,
    changes: Vec<BeltChange>,
    selected: Option<usize>,
}

/// Inputs of the calibration screen.
pub(crate) struct CalState {
    pub kind: CalibrationKind,
    pub instructions: String,
    pub values: Vec<f64>,
    /// The plate currently holds this test.
    pub loaded: bool,
    pub best: f64,
    pub d1: f64,
    pub d2: f64,
    pub measured_len: f64,
    /// Results saved per test, for the step list.
    pub done: Vec<(CalibrationKind, String)>,
}

/// Which cut, and where (world mm along the axis).
#[derive(Clone, Copy)]
pub(crate) struct CutState {
    pub axis: usize,
    pub at: f64,
}

pub struct App {
    pub(crate) settings: Settings,
    pub(crate) objects: Vec<Obj>,
    pub(crate) selected: Option<usize>,
    pub(crate) project_path: Option<PathBuf>,
    pub(crate) gpu: SharedGpu,
    pub(crate) camera: Camera,
    pub(crate) view: View,
    pub(crate) job: Option<SliceJob>,
    pub(crate) result: Option<SliceResult>,
    /// Self-check of the sliced G-code (none for opened files).
    pub(crate) check: Option<CheckReport>,
    /// The user chose to print even though the self-check found problems.
    pub(crate) check_override: bool,
    pub(crate) result_stale: bool,
    pub(crate) layer_lo: usize,
    pub(crate) layer_hi: usize,
    pub(crate) role_visible: Vec<(Role, bool)>,
    pub(crate) show_mesh_in_preview: bool,
    pub(crate) solid_preview: bool,
    pub(crate) color_mode: ColorMode,
    pub(crate) playing: bool,
    pub(crate) play_t: f64,
    pub(crate) status: String,
    pub(crate) toasts: Vec<Toast>,
    pub(crate) upload_status: Arc<Mutex<Option<(String, Tone)>>>,
    pub(crate) belt_dirty: bool,
    pub(crate) mesh_dirty: bool,
    pub(crate) tool: Tool,
    pub(crate) paint_tool: PaintTool,
    pub(crate) brush_mm: f64,
    pub(crate) painting_stroke: bool,
    pub(crate) measure: Vec<[f64; 3]>,
    pub(crate) changes: Vec<BeltChange>,
    pub(crate) cal: CalState,
    pub(crate) cut: CutState,
    /// The user's plate, put aside while a calibration test is loaded.
    stash: Option<(Snapshot, Option<PathBuf>)>,
    pub(crate) opened_gcode: Option<String>,
    pub(crate) monitor: Option<Monitor>,
    pub(crate) webcam_tex: Option<egui::TextureHandle>,
    pub(crate) confirm_cancel: bool,
    pub(crate) speed_pct: u32,
    pub(crate) send_after_slice: bool,
    pub(crate) recent: Vec<PathBuf>,
    pub(crate) search: String,
    pub(crate) advanced: bool,
    pub(crate) setup_open: bool,
    pub(crate) shortcuts_open: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_checkpoint: Option<Instant>,
}

pub(crate) const SELECTED: [f32; 3] = [0.98, 0.56, 0.26];
pub(crate) const OTHER: [f32; 3] = [0.66, 0.69, 0.74];
pub(crate) const ENFORCE_COL: [f32; 3] = [0.24, 0.84, 0.55];
pub(crate) const BLOCK_COL: [f32; 3] = [0.92, 0.3, 0.6];
pub(crate) const SEAM_COL: [f32; 3] = [0.3, 0.61, 1.0];
pub(crate) const NO_SEAM_COL: [f32; 3] = [0.98, 0.82, 0.3];
pub(crate) const FINE_COL: [f32; 3] = [0.35, 0.88, 0.92];

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let get = |k: &str| cc.storage.and_then(|s| s.get_string(k));
        let settings = get("settings").and_then(|t| Settings::from_toml(&t).ok()).unwrap_or_default();
        let solid_preview = get("solid_preview").map(|v| v != "0").unwrap_or(true);
        let advanced = get("advanced").map(|v| v == "1").unwrap_or(false);
        let recent: Vec<PathBuf> = get("recent").map(|s| s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect()).unwrap_or_default();
        let done: Vec<(CalibrationKind, String)> = get("cal_done")
            .map(|s| {
                s.lines()
                    .filter_map(|l| {
                        let (k, v) = l.split_once('=')?;
                        Some((CalibrationKind::from_name(k)?, v.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let first_run = get("setup_done").is_none() && settings.printer.moonraker_host.is_empty();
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
            check: None,
            check_override: false,
            result_stale: false,
            layer_lo: 0,
            layer_hi: 0,
            role_visible: Role::all().iter().map(|r| (*r, true)).collect(),
            show_mesh_in_preview: false,
            solid_preview,
            color_mode: ColorMode::Feature,
            playing: false,
            play_t: 0.0,
            status: String::new(),
            toasts: Vec::new(),
            upload_status: Arc::new(Mutex::new(None)),
            belt_dirty: true,
            mesh_dirty: true,
            tool: Tool::Select,
            paint_tool: PaintTool::Enforce,
            brush_mm: 3.0,
            painting_stroke: false,
            measure: Vec::new(),
            changes: Vec::new(),
            cal: CalState {
                kind: CalibrationKind::BeltAngle,
                instructions: String::new(),
                values: Vec::new(),
                loaded: false,
                best: 0.0,
                d1: 56.57,
                d2: 56.57,
                measured_len: 40.0,
                done,
            },
            cut: CutState { axis: 2, at: 10.0 },
            stash: None,
            opened_gcode: None,
            monitor: None,
            webcam_tex: None,
            confirm_cancel: false,
            speed_pct: 100,
            send_after_slice: false,
            recent,
            search: String::new(),
            advanced,
            setup_open: first_run,
            shortcuts_open: false,
            undo: Vec::new(),
            redo: Vec::new(),
            last_checkpoint: None,
        };
        // "Open with" / command line: load the files passed as arguments.
        let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect();
        if !args.is_empty() {
            app.setup_open = false;
            app.open_files(args, true);
        }
        app
    }

    // ------------------------------------------------------------ messages

    pub(crate) fn toast(&mut self, text: impl Into<String>, tone: Tone) {
        let text = text.into();
        self.status = text.clone();
        self.toasts.push(Toast { text, tone, at: Instant::now() });
    }

    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.toast(text, Tone::Bad);
    }

    // ------------------------------------------------------------ undo

    fn snapshot(&self) -> Snapshot {
        Snapshot { objects: self.objects.clone(), changes: self.changes.clone(), selected: self.selected }
    }

    /// Remember the plate before a change, for Undo.
    pub(crate) fn checkpoint(&mut self) {
        self.undo.push(self.snapshot());
        if self.undo.len() > 40 {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.last_checkpoint = Some(Instant::now());
    }

    /// Like `checkpoint`, but a burst of small edits (dragging a value)
    /// becomes one undo step.
    pub(crate) fn checkpoint_coalesced(&mut self) {
        if self.last_checkpoint.is_none_or(|t| t.elapsed().as_secs_f32() > 0.8) {
            self.checkpoint();
        } else {
            self.last_checkpoint = Some(Instant::now());
        }
    }

    fn restore(&mut self, s: Snapshot) {
        self.objects = s.objects;
        self.changes = s.changes;
        self.selected = s.selected.filter(|&k| k < self.objects.len());
        self.after_plate_change();
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.redo.push(self.snapshot());
            self.restore(s);
            self.last_checkpoint = None;
        }
    }

    pub(crate) fn redo(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.undo.push(self.snapshot());
            self.restore(s);
            self.last_checkpoint = None;
        }
    }

    // ------------------------------------------------------------ plate

    pub(crate) fn plate(&self) -> Plate {
        Plate { objects: self.objects.iter().map(|o| o.plate_object()).collect(), changes: self.changes.clone() }
    }

    pub(crate) fn plate_bounds(&self) -> Option<cr30_core::mesh::Aabb> {
        self.plate().bounds()
    }

    pub(crate) fn frame_camera(&mut self) {
        if let Some(b) = self.plate_bounds() {
            self.camera.frame([b.min[0] as f32, b.min[1] as f32, 0.0], [b.max[0] as f32, b.max[1] as f32, b.max[2] as f32]);
        }
    }

    fn remember(&mut self, p: &std::path::Path) {
        let p = p.to_path_buf();
        self.recent.retain(|r| r != &p);
        self.recent.insert(0, p);
        self.recent.truncate(8);
    }

    pub(crate) fn open_dialog(&mut self, replace: bool) {
        let mut d = FileDialog::new();
        d = if replace {
            d.add_filter("Models, projects and G-code", &["stl", "STL", "3mf", "3MF", "obj", "OBJ", "gcode", "GCODE", "gco"])
        } else {
            d.add_filter("3D models", &["stl", "STL", "3mf", "3MF", "obj", "OBJ"])
        };
        match d.pick_files() {
            Ok(p) if !p.is_empty() => self.open_files(p, replace),
            Ok(_) => {}
            Err(e) => self.error(e),
        }
    }

    pub(crate) fn open_gcode_dialog(&mut self) {
        match FileDialog::new().add_filter("G-code", &["gcode", "GCODE", "gco", "g"]).pick_file() {
            Ok(Some(p)) => self.open_files(vec![p], false),
            Ok(None) => {}
            Err(e) => self.error(e),
        }
    }

    /// Load models / projects / G-code. `replace` clears the plate first.
    pub(crate) fn open_files(&mut self, paths: Vec<PathBuf>, replace: bool) {
        let is_gcode = |p: &PathBuf| {
            p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["gcode", "gco", "g"].iter().any(|x| e.eq_ignore_ascii_case(x)))
        };
        let (gcode, paths): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(is_gcode);
        if let Some(g) = gcode.into_iter().next() {
            self.open_gcode(g);
        }
        if paths.is_empty() {
            return;
        }
        let before = self.objects.len();
        self.checkpoint();
        if replace {
            self.objects.clear();
            self.selected = None;
            self.project_path = None;
            self.result = None;
            self.opened_gcode = None;
            self.changes.clear();
            self.cal.loaded = false;
            self.stash = None;
        }
        let mut loaded = 0;
        let mut repaired = 0;
        for p in paths {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Object".into());
            if ext == "3mf" {
                let r = std::fs::read(&p).map_err(|e| e.to_string()).and_then(|d| project::load_3mf(&d).map_err(|e| e.to_string()));
                match r {
                    Ok(proj) => {
                        let placed = proj.settings.is_some() && self.objects.is_empty();
                        if let Some(mut s) = proj.settings {
                            if self.objects.is_empty() {
                                if s.keep_machine(&self.settings.printer, true) {
                                    self.toast("Kept your printer's start and end G-code, not the project's", Tone::Warn);
                                }
                                self.settings = s;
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
                            let rep = repair_mesh(&mut mesh, &mut paint);
                            let mut ob = Obj::new(name, mesh);
                            ob.overrides = o.overrides;
                            ob.paint = paint;
                            repaired += rep.is_some() as usize;
                            ob.repaired = rep;
                            if !placed {
                                self.place_new(&mut ob);
                            }
                            self.objects.push(ob);
                            loaded += 1;
                        }
                        self.remember(&p);
                    }
                    Err(e) => self.error(format!("Couldn't open {}: {e}", file_name(&p))),
                }
            } else {
                match Mesh::load(&p) {
                    Ok(mut m) => {
                        let rep = repair_mesh(&mut m, &mut Vec::new());
                        let mut ob = Obj::new(stem, m);
                        repaired += rep.is_some() as usize;
                        ob.repaired = rep;
                        self.place_new(&mut ob);
                        self.objects.push(ob);
                        loaded += 1;
                        self.remember(&p);
                    }
                    Err(e) => self.error(format!("Couldn't open {}: {e}", file_name(&p))),
                }
            }
        }
        if loaded > 0 {
            self.selected = Some(self.objects.len() - 1);
            self.after_plate_change();
            self.frame_camera();
            self.view = View::Prepare;
            let what = if loaded == 1 { self.objects.last().map(|o| o.name.clone()).unwrap_or_default() } else { format!("{loaded} objects") };
            if repaired > 0 {
                self.toast(format!("Added {what} (repaired {repaired} mesh{})", if repaired > 1 { "es" } else { "" }), Tone::Good);
            } else {
                self.toast(format!("Added {what}"), Tone::Good);
            }
        } else if !replace && self.objects.len() == before {
            // Nothing loaded: drop the undo step we just made.
            self.undo.pop();
        }
    }

    /// Show a G-code file in the preview (ours or another slicer's).
    pub(crate) fn open_gcode(&mut self, p: PathBuf) {
        match std::fs::read(&p) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                let r = cr30_core::gcode_import::import_gcode(&text, self.settings.printer.filament_diameter);
                if r.layers.is_empty() {
                    self.error(format!("{}: no toolpaths found", file_name(&p)));
                    return;
                }
                let name = file_name(&p);
                self.toast(format!("Opened {name}: {} layers", r.layers.len()), Tone::Good);
                self.remember(&p);
                self.opened_gcode = Some(name);
                self.check = None;
                self.layer_lo = 0;
                self.layer_hi = r.layers.len().saturating_sub(1);
                let ribbons = self.ribbons();
                self.gpu.lock().unwrap().pending_paths = Some((crate::scene::path_vertices(&r, &self.role_visible, ribbons, self.color_mode), ribbons));
                let t = BeltTransform::new(r.gantry_angle);
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for l in r.layers.iter().step_by((r.layers.len() / 50).max(1)) {
                    for path in &l.paths {
                        for q in path.points.iter().step_by(8) {
                            let w = crate::scene::world_point(&r, &t, q, l.z);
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
            Err(e) => self.error(format!("Couldn't open {}: {e}", file_name(&p))),
        }
    }

    /// A ready-made test part, to try the app without a model.
    pub(crate) fn load_sample(&mut self) {
        self.checkpoint();
        let mut m = Mesh::cube([16.0, 250.0, 6.0]);
        // Ridges every 10 mm along the top make it a belt-length check too.
        for k in 1..25 {
            let mut n = Mesh::cube([6.0, 1.0, 1.5]);
            n.translate([5.0, k as f64 * 10.0 - 0.5, 6.0]);
            m.append(&n);
        }
        let mut ob = Obj::new("Sample 250 mm bar".into(), m);
        self.place_new(&mut ob);
        self.objects.push(ob);
        self.selected = Some(self.objects.len() - 1);
        self.after_plate_change();
        self.frame_camera();
        self.view = View::Prepare;
        self.toast("Added a 250 mm sample bar, longer than most printers' beds", Tone::Info);
    }

    /// Put a new object on the belt behind everything already there.
    pub(crate) fn place_new(&self, o: &mut Obj) {
        o.pos = [0.0, 0.0];
        o.rebuild();
        let sz = o.mesh.bounds().size();
        let y = self.plate_bounds().map(|b| b.max[1] + 10.0).unwrap_or(0.0);
        o.pos = [((self.settings.printer.bed_width - sz[0]) * 0.5).max(0.0), y];
        o.rebuild();
    }

    pub(crate) fn arrange(&mut self) {
        self.checkpoint();
        self.arrange_now();
    }

    /// Arrange without an undo step of its own.
    fn arrange_now(&mut self) {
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

    pub(crate) fn duplicate_selected(&mut self) {
        let Some(k) = self.selected.filter(|&k| k < self.objects.len()) else { return };
        self.checkpoint();
        let mut c = self.objects[k].clone();
        c.name = format!("{} copy", c.name);
        self.place_new(&mut c);
        self.objects.push(c);
        self.selected = Some(self.objects.len() - 1);
        self.after_plate_change();
    }

    pub(crate) fn remove_selected(&mut self) {
        let Some(k) = self.selected.filter(|&k| k < self.objects.len()) else { return };
        self.checkpoint();
        let name = self.objects.remove(k).name;
        self.selected = if self.objects.is_empty() { None } else { Some(k.min(self.objects.len() - 1)) };
        self.after_plate_change();
        self.toast(format!("Removed {name} (Ctrl+Z brings it back)"), Tone::Info);
    }

    pub(crate) fn clear_plate(&mut self) {
        if self.objects.is_empty() {
            return;
        }
        self.checkpoint();
        self.objects.clear();
        self.changes.clear();
        self.selected = None;
        self.project_path = None;
        self.result = None;
        self.cal.loaded = false;
        self.after_plate_change();
        self.toast("Cleared the plate (Ctrl+Z brings it back)", Tone::Info);
    }

    /// Rotate the selected object so its biggest flat face is on the belt.
    pub(crate) fn lay_flat(&mut self, k: usize) {
        match self.objects[k].mesh.lay_flat_rotation() {
            Some(r) => {
                self.checkpoint();
                let o = &mut self.objects[k];
                o.ops.push(Op::Matrix(r));
                o.rebuild();
                self.after_plate_change();
            }
            None => self.toast("Already lying on its biggest flat face", Tone::Info),
        }
    }

    /// Turn the object the way that needs the least support on the belt,
    /// with a good footing, fitting under the gantry.
    pub(crate) fn auto_orient(&mut self, k: usize) {
        use cr30_core::orient::Advice;
        match cr30_core::orient::best_orientation(&self.objects[k].mesh, &self.settings) {
            Advice::Turn(r) => {
                self.checkpoint();
                let o = &mut self.objects[k];
                o.ops.push(Op::Matrix(r.rotation));
                o.rebuild();
                self.after_plate_change();
                let (b, a) = (r.before, r.after);
                let what = if a.support_area + 1.0 < b.support_area {
                    format!("{:.0} → {:.0} mm² of faces needing support", b.support_area, a.support_area)
                } else if a.contact_area > b.contact_area + 1.0 {
                    format!("{:.0} → {:.0} mm² on the belt", b.contact_area, a.contact_area)
                } else {
                    "it now fits on the printer".to_string()
                };
                self.toast(format!("Turned for the belt: {what}"), Tone::Good);
            }
            Advice::Keep => self.toast("Already stands about as well as it can", Tone::Info),
            Advice::FitsNoWay => self.toast("Too big to fit on the printer any way round: scale it down", Tone::Warn),
        }
    }

    /// Auto orient every object, then arrange the plate (one undo step).
    pub(crate) fn auto_orient_all(&mut self) {
        use cr30_core::orient::Advice;
        let advice: Vec<Advice> =
            self.objects.iter().map(|o| cr30_core::orient::best_orientation(&o.mesh, &self.settings)).collect();
        let turned = advice.iter().filter(|a| matches!(a, Advice::Turn(_))).count();
        let too_big = advice.iter().filter(|a| matches!(a, Advice::FitsNoWay)).count();
        if turned > 0 {
            self.checkpoint();
            for (o, a) in self.objects.iter_mut().zip(&advice) {
                if let Advice::Turn(r) = a {
                    o.ops.push(Op::Matrix(r.rotation));
                    o.rebuild();
                }
            }
            self.arrange_now();
        }
        let mut msg = match turned {
            0 => "Every object already stands about as well as it can".to_string(),
            1 => "Turned 1 object for the belt and re-arranged the plate".to_string(),
            n => format!("Turned {n} objects for the belt and re-arranged the plate"),
        };
        if too_big > 0 {
            msg += &format!("; {too_big} too big to fit any way round");
        }
        self.toast(msg, if too_big > 0 { Tone::Warn } else if turned > 0 { Tone::Good } else { Tone::Info });
    }

    /// Turn the object so its longest side runs along the belt.
    pub(crate) fn along_belt(&mut self, k: usize) {
        let s = self.objects[k].mesh.bounds().size();
        if s[0] > s[1] * 1.02 {
            self.checkpoint();
            let o = &mut self.objects[k];
            o.ops.push(Op::Rotate(2, 90.0));
            o.rebuild();
            self.after_plate_change();
        } else {
            self.toast("Its longest side already runs along the belt", Tone::Info);
        }
    }

    pub(crate) fn after_plate_change(&mut self) {
        self.mesh_dirty = true;
        self.belt_dirty = true;
        self.mark_stale();
    }

    pub(crate) fn mark_stale(&mut self) {
        if self.result.is_some() && self.opened_gcode.is_none() {
            self.result_stale = true;
        }
    }

    pub(crate) fn upload_mesh(&mut self) {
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

    pub(crate) fn ribbons(&self) -> bool {
        self.solid_preview && self.gpu.lock().unwrap().ribbon_error.is_none()
    }

    // ------------------------------------------------------------ slicing

    pub(crate) fn start_slice(&mut self, ctx: &egui::Context) {
        if self.objects.is_empty() || self.job.is_some() {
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
        let mode = self.color_mode;
        std::thread::spawn(move || {
            let cb = |f: f32, msg: &str| {
                *p2.lock().unwrap() = (f, msg.to_string());
                ctx2.request_repaint();
            };
            let r = cr30_core::slice_plate(&plate, &settings, &cb).map(|res| {
                cb(0.97, "Checking the G-code");
                let report = cr30_core::check::check_gcode(&res.gcode, &settings);
                let v = crate::scene::path_vertices(&res, &visible, ribbons, mode);
                (res, v, report)
            });
            let _ = tx.send(r.map_err(|e| e.to_string()));
            ctx2.request_repaint();
        });
        self.job = Some(SliceJob { rx, progress, ribbons });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        if let Ok(r) = job.rx.try_recv() {
            let ribbons = job.ribbons;
            self.job = None;
            match r {
                Ok((res, verts, report)) => {
                    self.layer_lo = 0;
                    self.layer_hi = res.layers.len().saturating_sub(1);
                    self.playing = false;
                    self.gpu.lock().unwrap().pending_paths = Some((verts, ribbons));
                    self.status = format!("Sliced in {:.2} s", res.slice_ms as f64 / 1000.0);
                    if !report.passed() {
                        self.toast(format!("{}: see the summary before printing", report.headline()), Tone::Bad);
                    } else if !res.warnings.is_empty() {
                        let n = res.warnings.len();
                        self.toast(format!("Sliced with {n} warning{}: see the summary", if n == 1 { "" } else { "s" }), Tone::Warn);
                    }
                    self.check = Some(report);
                    self.check_override = false;
                    self.result = Some(res);
                    self.opened_gcode = None;
                    self.result_stale = false;
                    if self.view == View::Prepare {
                        self.view = View::Preview;
                    }
                    self.belt_dirty = true;
                    if std::mem::take(&mut self.send_after_slice) {
                        self.send_to_printer(ctx, true);
                    }
                }
                Err(e) => {
                    self.send_after_slice = false;
                    self.error(format!("Slicing failed: {e}"));
                }
            }
        }
    }

    pub(crate) fn rebuild_paths(&mut self) {
        let ribbons = self.ribbons();
        if let Some(r) = &self.result {
            self.gpu.lock().unwrap().pending_paths = Some((crate::scene::path_vertices(r, &self.role_visible, ribbons, self.color_mode), ribbons));
        }
    }

    pub(crate) fn base_name(&self) -> String {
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

    /// The name shown in the title bar.
    pub(crate) fn project_name(&self) -> String {
        if let Some(n) = &self.opened_gcode {
            return n.clone();
        }
        if self.cal.loaded {
            return format!("Calibration: {}", self.cal.kind.label());
        }
        if self.objects.is_empty() {
            return "New project".into();
        }
        self.base_name().replace('_', " ")
    }

    pub(crate) fn gcode_filename(&self) -> String {
        if let Some(n) = &self.opened_gcode {
            return n.clone();
        }
        format!("{}_CR30_{}.gcode", self.base_name(), self.settings.process.name.replace(' ', "_"))
    }

    pub(crate) fn save_gcode(&mut self) {
        let Some(r) = &self.result else { return };
        let dlg = FileDialog::new().add_filter("G-code", &["gcode"]).set_file_name(self.gcode_filename());
        match dlg.save_file() {
            Ok(Some(path)) => match std::fs::write(&path, &r.gcode) {
                Ok(_) => self.toast(format!("Saved {}", file_name(&path)), Tone::Good),
                Err(e) => self.error(format!("Couldn't save: {e}")),
            },
            Ok(None) => {}
            Err(e) => self.error(e),
        }
    }

    pub(crate) fn save_project(&mut self, ask: bool) {
        if self.objects.is_empty() {
            return;
        }
        let path = match (&self.project_path, ask) {
            (Some(p), false) => Some(p.clone()),
            _ => match FileDialog::new().add_filter("3MF project", &["3mf"]).set_file_name(format!("{}.3mf", self.base_name())).save_file() {
                Ok(path) => path,
                Err(e) => {
                    self.error(e);
                    None
                }
            },
        };
        if let Some(path) = path {
            let r = project::save_3mf(&self.plate(), &self.settings)
                .map_err(|e| e.to_string())
                .and_then(|b| std::fs::write(&path, b).map_err(|e| e.to_string()));
            match r {
                Ok(()) => {
                    self.toast(format!("Saved {}", file_name(&path)), Tone::Good);
                    self.remember(&path);
                    self.project_path = Some(path);
                }
                Err(e) => self.error(format!("Couldn't save the project: {e}")),
            }
        }
    }

    // ------------------------------------------------------------ painting & picking

    /// Nearest object triangle under a view ray: (object, triangle, distance).
    pub(crate) fn pick(&self, o: [f32; 3], d: [f32; 3], only: Option<usize>) -> Option<(usize, usize, f64)> {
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

    pub(crate) fn paint_at(&mut self, obj: usize, p: [f64; 3], mut hit_tri: usize) {
        let tool = self.paint_tool;
        if !self.painting_stroke {
            self.checkpoint();
            self.painting_stroke = true;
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
            let m = &self.objects[obj].mesh;
            hit_tri = m
                .triangles
                .iter()
                .enumerate()
                .map(|(ti, t)| {
                    let c = (0..3).fold([0.0; 3], |acc, k| {
                        let v = m.vertices[t[k] as usize];
                        [acc[0] + v[0] / 3.0, acc[1] + v[1] / 3.0, acc[2] + v[2] / 3.0]
                    });
                    (ti, (c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2))
                })
                .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
                .map(|x| x.0)
                .unwrap_or(0);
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

    /// Paint every steep underside of an object as "support here".
    pub(crate) fn enforce_downward(&mut self, k: usize) {
        self.checkpoint();
        let thr = (90.0 - self.settings.process.support_angle).to_radians().sin();
        let o = &mut self.objects[k];
        let m = &o.mesh;
        let old = std::mem::take(&mut o.paint);
        o.paint = m
            .triangles
            .iter()
            .enumerate()
            .map(|(ti, t)| {
                let prev = old.get(ti).copied().unwrap_or(PAINT_NONE);
                let (a, b, c) = (m.vertices[t[0] as usize], m.vertices[t[1] as usize], m.vertices[t[2] as usize]);
                let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
                let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                let on_belt = a[2].max(b[2]).max(c[2]) < 0.01;
                if n[2] / l < -thr && !on_belt { (prev & !PAINT_SUPPORT_MASK) | PAINT_ENFORCE } else { prev }
            })
            .collect();
        if o.paint.iter().all(|&t| t == PAINT_NONE) {
            o.paint.clear();
        }
        self.mesh_dirty = true;
        self.mark_stale();
    }

    pub(crate) fn clear_paint(&mut self, k: usize) {
        if self.objects[k].paint.is_empty() {
            return;
        }
        self.checkpoint();
        self.objects[k].paint.clear();
        self.mesh_dirty = true;
        self.mark_stale();
    }

    // ------------------------------------------------------------ cut / split / repair

    pub(crate) fn cut_selected(&mut self, k: usize) {
        let (axis, at) = (self.cut.axis, self.cut.at);
        let (a, b) = self.objects[k].mesh.cut(axis, at);
        if a.triangles.is_empty() || b.triangles.is_empty() {
            self.error("The cut doesn't go through the object");
            return;
        }
        self.checkpoint();
        let o = &self.objects[k];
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
        self.toast(
            format!("Cut {name} in two along {}{}", ["X", "Y", "Z"][axis], if had_paint { " (paint was cleared)" } else { "" }),
            Tone::Good,
        );
    }

    pub(crate) fn split_selected(&mut self, k: usize) {
        let parts = self.objects[k].mesh.split_parts();
        if parts.len() < 2 {
            self.toast(format!("{} is already one piece", self.objects[k].name), Tone::Info);
            return;
        }
        self.checkpoint();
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
        self.toast(format!("Split {name} into {n} parts"), Tone::Good);
    }

    pub(crate) fn repair_selected(&mut self, k: usize) {
        let mut m = self.objects[k].base.clone();
        let mut paint = self.objects[k].paint.clone();
        match repair_mesh(&mut m, &mut paint) {
            Some(msg) => {
                self.checkpoint();
                let o = &mut self.objects[k];
                o.base = m;
                o.paint = paint;
                o.repaired = Some(msg.clone());
                o.rebuild();
                let name = o.name.clone();
                self.after_plate_change();
                self.toast(format!("{name}: {msg}"), Tone::Good);
            }
            None => self.toast(format!("{}: nothing to repair", self.objects[k].name), Tone::Info),
        }
    }

    // ------------------------------------------------------------ calibration

    /// Put a calibration test on the plate. The user's plate is kept aside
    /// and comes back with `restore_project`.
    pub(crate) fn load_calibration(&mut self, kind: CalibrationKind) {
        let cal = calibration::build(kind, &self.settings);
        if self.stash.is_none() && !self.cal.loaded && !self.objects.is_empty() {
            self.stash = Some((self.snapshot(), self.project_path.clone()));
        }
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
        self.cal.values = cal.values;
        self.cal.loaded = true;
        self.cal.best = self.current_value(kind);
        self.undo.clear();
        self.redo.clear();
        self.after_plate_change();
        self.frame_camera();
    }

    pub(crate) fn current_value(&self, kind: CalibrationKind) -> f64 {
        let m = &self.settings.material;
        match kind {
            CalibrationKind::Flow => m.flow_ratio,
            CalibrationKind::PressureAdvance => m.pressure_advance,
            CalibrationKind::Temperature => m.nozzle_temp,
            CalibrationKind::Retraction => m.retract_length.unwrap_or(self.settings.printer.retract_length),
            CalibrationKind::BeltAngle => self.settings.printer.gantry_angle,
        }
    }

    pub(crate) fn has_stash(&self) -> bool {
        self.stash.is_some()
    }

    /// Bring back the plate that was there before the calibration test.
    pub(crate) fn restore_project(&mut self) {
        self.cal.loaded = false;
        self.result = None;
        match self.stash.take() {
            Some((s, path)) => {
                self.restore(s);
                self.project_path = path;
                self.frame_camera();
                self.toast("Your project is back on the plate", Tone::Good);
            }
            None => {
                self.objects.clear();
                self.changes.clear();
                self.selected = None;
                self.after_plate_change();
            }
        }
        self.view = View::Prepare;
    }

    pub(crate) fn mark_done(&mut self, kind: CalibrationKind, value: String) {
        self.cal.done.retain(|d| d.0 != kind);
        self.cal.done.push((kind, value));
    }

    // ------------------------------------------------------------ printer

    pub(crate) fn host(&self) -> String {
        self.settings.printer.moonraker_host.trim().to_string()
    }

    /// Printing is held back while the self-check reports problems, until
    /// the user says to print anyway.
    fn check_blocks_print(&mut self) -> bool {
        if self.check.as_ref().is_some_and(|c| !c.passed()) && !self.check_override {
            self.error("The self-check found problems with this G-code. See the summary.");
            return true;
        }
        false
    }

    pub(crate) fn send_to_printer(&mut self, ctx: &egui::Context, start: bool) {
        if self.check_blocks_print() {
            return;
        }
        let Some(r) = &self.result else { return };
        let host = self.host();
        if host.is_empty() {
            self.setup_open = true;
            self.error("Add your Sonic Pad's IP address first");
            return;
        }
        let gcode = r.gcode.clone().into_bytes();
        let name = self.gcode_filename();
        let status = self.upload_status.clone();
        *status.lock().unwrap() = Some((format!("Sending {name} to the Sonic Pad…"), Tone::Info));
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let msg = match upload::upload(&host, &name, &gcode, start) {
                Ok(n) if start => (format!("{n} is printing"), Tone::Good),
                Ok(n) => (format!("Sent {n} to the Sonic Pad"), Tone::Good),
                Err(e) => (format!("Couldn't send to the Sonic Pad: {e}"), Tone::Bad),
            };
            *status.lock().unwrap() = Some(msg);
            ctx2.request_repaint();
        });
        if start {
            self.view = View::Device;
        }
    }

    pub(crate) fn queue_on_printer(&mut self, ctx: &egui::Context) {
        if self.check_blocks_print() {
            return;
        }
        let Some(r) = &self.result else { return };
        let host = self.host();
        if host.is_empty() {
            self.setup_open = true;
            return;
        }
        let gcode = r.gcode.clone().into_bytes();
        let name = self.gcode_filename();
        let status = self.upload_status.clone();
        *status.lock().unwrap() = Some((format!("Adding {name} to the queue…"), Tone::Info));
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let msg = match crate::monitor::queue_upload(&host, &name, &gcode) {
                Ok(n) => (format!("{n} is in the printer's queue"), Tone::Good),
                Err(e) => (format!("Couldn't queue it: {e}"), Tone::Bad),
            };
            *status.lock().unwrap() = Some(msg);
            ctx2.request_repaint();
        });
    }

    pub(crate) fn test_connection(&mut self, ctx: &egui::Context) {
        let host = self.host();
        if host.is_empty() {
            self.error("Type the Sonic Pad's IP address first");
            return;
        }
        let status = self.upload_status.clone();
        *status.lock().unwrap() = Some(("Connecting…".into(), Tone::Info));
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let msg = match upload::test_connection(&host) {
                Ok((state, _)) if state == "ready" => ("Connected: the printer is ready".to_string(), Tone::Good),
                // Reachable, but Klipper can't print yet (printer off, MCU
                // shut down, config error): say what it says.
                Ok((state, said)) if said.is_empty() => (format!("Connected, but Klipper is {state}"), Tone::Warn),
                Ok((state, said)) => (format!("Connected, but Klipper is {state}: {said}"), Tone::Warn),
                Err(e) => (format!("No connection: {e}"), Tone::Bad),
            };
            *status.lock().unwrap() = Some(msg);
            ctx2.request_repaint();
        });
    }

    /// Keep a monitor running while a host is set; webcam only when shown.
    fn keep_monitor(&mut self, ctx: &egui::Context) {
        let host = self.host();
        if self.monitor.as_ref().is_some_and(|m| m.host != host) || host.is_empty() {
            self.monitor = None;
            self.webcam_tex = None;
        }
        if self.monitor.is_none() && !host.is_empty() && !self.setup_open {
            self.monitor = Some(Monitor::start(&host, ctx.clone()));
        }
        if let Some(m) = &self.monitor {
            m.want_webcam.store(self.view == View::Device, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// (connected, label) for the header.
    pub(crate) fn printer_state(&self) -> Option<(bool, String)> {
        let m = self.monitor.as_ref()?;
        let g = m.shared.lock().unwrap();
        if g.error.is_some() {
            return Some((false, "Sonic Pad offline".into()));
        }
        let st = g.status.as_ref()?;
        Some((
            true,
            match st.state.as_str() {
                "printing" => format!("Printing {:.0}%", st.progress * 100.0),
                "paused" => "Paused".into(),
                "complete" => "Print finished".into(),
                "error" => "Printer error".into(),
                _ => "Sonic Pad ready".into(),
            },
        ))
    }

    // ------------------------------------------------------------ shortcuts

    fn shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut as K, Modifiers as M};
        let typing = ctx.egui_wants_keyboard_input();
        let hit = |m: M, k: Key| ctx.input_mut(|i| i.consume_shortcut(&K::new(m, k)));
        if hit(M::COMMAND, Key::O) {
            self.open_dialog(true);
        }
        if hit(M::COMMAND | M::SHIFT, Key::S) {
            self.save_project(true);
        }
        if hit(M::COMMAND, Key::S) {
            self.save_project(false);
        }
        if hit(M::COMMAND, Key::R) || hit(M::COMMAND, Key::Enter) {
            self.start_slice(ctx);
        }
        if hit(M::COMMAND, Key::E) {
            self.save_gcode();
        }
        if typing {
            return;
        }
        if hit(M::COMMAND | M::SHIFT, Key::Z) || hit(M::COMMAND, Key::Y) {
            self.redo();
        }
        if hit(M::COMMAND, Key::Z) {
            self.undo();
        }
        if hit(M::COMMAND, Key::D) {
            self.duplicate_selected();
        }
        if self.view == View::Prepare && (hit(M::NONE, Key::Delete) || hit(M::NONE, Key::Backspace)) {
            self.remove_selected();
        }
        if hit(M::NONE, Key::F) {
            self.frame_camera();
        }
        if hit(M::NONE, Key::Escape) {
            self.tool = Tool::Select;
            self.measure.clear();
            self.shortcuts_open = false;
        }
        if self.view == View::Prepare && !self.objects.is_empty() {
            if hit(M::NONE, Key::V) {
                self.tool = Tool::Select;
            }
            if hit(M::NONE, Key::P) {
                self.tool = Tool::Paint;
            }
            if hit(M::NONE, Key::M) {
                self.tool = Tool::Measure;
                self.measure.clear();
            }
        }
        if self.view == View::Preview && hit(M::NONE, Key::Space) {
            self.toggle_play();
        }
        for (k, v) in [(Key::Num1, View::Prepare), (Key::Num2, View::Preview), (Key::Num3, View::Device), (Key::Num4, View::Calibrate)] {
            if hit(M::NONE, k) && (v != View::Preview || self.result.is_some()) {
                self.view = v;
            }
        }
        if hit(M::SHIFT, Key::Slash) || hit(M::NONE, Key::F1) {
            self.shortcuts_open = !self.shortcuts_open;
        }
    }

    pub(crate) fn toggle_play(&mut self) {
        let Some(r) = &self.result else { return };
        let n = r.layers.len();
        if self.playing {
            self.playing = false;
        } else {
            if self.layer_hi + 1 >= n {
                self.layer_hi = self.layer_lo;
            }
            self.play_t = self.layer_hi as f64;
            self.playing = true;
        }
    }

    fn advance_play(&mut self, ctx: &egui::Context) {
        if !self.playing {
            return;
        }
        let Some(r) = &self.result else {
            self.playing = false;
            return;
        };
        let n = r.layers.len();
        // About 8 seconds for the whole print, at least 12 layers a second.
        let rate = (n as f64 / 8.0).max(12.0);
        let dt = ctx.input(|i| i.stable_dt).min(0.1) as f64;
        self.play_t += rate * dt;
        self.layer_hi = (self.play_t as usize).min(n.saturating_sub(1));
        if self.layer_hi + 1 >= n {
            self.playing = false;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_job(&ctx);
        self.keep_monitor(&ctx);
        self.advance_play(&ctx);
        if let Some((msg, tone)) = self.upload_status.lock().unwrap().take() {
            self.toasts.push(Toast { text: msg.clone(), tone, at: Instant::now() });
            self.status = msg;
        }
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            self.open_files(dropped, false);
        }
        self.shortcuts(&ctx);
        if self.view == View::Preview && self.result.is_none() {
            self.view = View::Prepare;
        }

        let bar = |y: i8| {
            egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::symmetric(16, y)).stroke(egui::Stroke::new(1.0, theme::LINE))
        };
        egui::Panel::top("top").frame(bar(9)).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("bottom").frame(bar(5)).show(ui, |ui| self.bottom_bar(ui));
        let side = |m: i8| egui::Frame::new().fill(theme::PANEL).inner_margin(egui::Margin::same(m)).stroke(egui::Stroke::new(1.0, theme::LINE));
        let canvas = egui::Frame::new().fill(theme::BG);
        match self.view {
            View::Prepare if !self.objects.is_empty() => {
                egui::Panel::left("plate").resizable(true).default_size(290.0).size_range(250.0..=440.0).frame(side(14)).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| self.plate_panel(ui));
                });
                egui::Panel::right("settings").resizable(true).default_size(350.0).size_range(310.0..=520.0).frame(side(14)).show(ui, |ui| self.settings_panel(ui));
                egui::CentralPanel::default().frame(canvas).show(ui, |ui| self.viewport(ui));
            }
            View::Prepare => {
                egui::CentralPanel::default().frame(canvas).show(ui, |ui| self.start_screen(ui));
            }
            View::Preview => {
                egui::Panel::right("summary").resizable(true).default_size(320.0).size_range(290.0..=460.0).frame(side(18)).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| self.summary_panel(ui));
                });
                egui::CentralPanel::default().frame(canvas).show(ui, |ui| self.viewport(ui));
            }
            View::Device => {
                egui::CentralPanel::default().frame(canvas.inner_margin(egui::Margin::same(20))).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| self.device_view(ui));
                });
            }
            View::Calibrate => {
                egui::Panel::left("cal_steps").resizable(false).exact_size(300.0).frame(side(16)).show(ui, |ui| self.calibrate_steps(ui));
                egui::CentralPanel::default().frame(canvas.inner_margin(egui::Margin::symmetric(36, 26))).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| self.calibrate_view(ui));
                });
            }
        }
        self.printer_setup_window(&ctx);
        self.shortcuts_window(&ctx);
        theme::show_toasts(&ctx, &mut self.toasts);
        if self.playing {
            ctx.request_repaint();
        } else if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.painting_stroke = false;
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("settings", self.settings.to_toml());
        storage.set_string("solid_preview", if self.solid_preview { "1" } else { "0" }.into());
        storage.set_string("advanced", if self.advanced { "1" } else { "0" }.into());
        storage.set_string("recent", self.recent.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n"));
        let done: Vec<String> = self.cal.done.iter().map(|(k, v)| format!("{}={v}", cal_key(*k))).collect();
        storage.set_string("cal_done", done.join("\n"));
        if !self.setup_open {
            storage.set_string("setup_done", "1".into());
        }
    }
}

pub(crate) fn cal_key(k: CalibrationKind) -> &'static str {
    match k {
        CalibrationKind::Flow => "flow",
        CalibrationKind::PressureAdvance => "pa",
        CalibrationKind::Temperature => "temp",
        CalibrationKind::Retraction => "retraction",
        CalibrationKind::BeltAngle => "belt",
    }
}

pub(crate) fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string())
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

/// Repair a mesh in place; paint stays lined up where it can. Returns what
/// was fixed, or None if the mesh was already fine.
pub(crate) fn repair_mesh(m: &mut Mesh, paint: &mut Vec<u8>) -> Option<String> {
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
