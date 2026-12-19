//! Main window: model handling, settings, slicing and preview.

use crate::upload;
use crate::viewer::{self, Camera, DrawParams, SharedGpu};
use cr30_core::belt::BeltTransform;
use cr30_core::gcode::fmt_time;
use cr30_core::paths::Role;
use cr30_core::settings::{
    Firmware, InfillPattern, ProcessSettings, SeamMode, Settings, WallOrder, DEFAULT_START_KLIPPER,
    DEFAULT_START_MARLIN,
};
use cr30_core::{Mesh, SliceResult};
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

struct SliceJob {
    rx: Receiver<Result<(SliceResult, Vec<f32>), String>>,
    progress: Arc<Mutex<(f32, String)>>,
}

pub struct App {
    settings: Settings,
    base_mesh: Option<Mesh>,
    mesh: Option<Mesh>,
    model_name: String,
    model_path: Option<PathBuf>,
    ops: Vec<Op>,
    scale_pct: f64,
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
    status: String,
    error: Option<String>,
    upload_status: Arc<Mutex<Option<String>>>,
    start_after_upload: bool,
    belt_dirty: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = cc
            .storage
            .and_then(|s| s.get_string("settings"))
            .and_then(|t| Settings::from_toml(&t).ok())
            .unwrap_or_default();
        let mut style = (*cc.egui_ctx.global_style()).clone();
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        cc.egui_ctx.set_global_style(style);
        let mut app = App {
            settings,
            base_mesh: None,
            mesh: None,
            model_name: String::new(),
            model_path: None,
            ops: Vec::new(),
            scale_pct: 100.0,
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
            status: "Open an STL or 3MF to start (or drop it on the window).".into(),
            error: None,
            upload_status: Arc::new(Mutex::new(None)),
            start_after_upload: true,
            belt_dirty: true,
        };
        // "Open with" / command line: load the model passed as an argument.
        if let Some(arg) = std::env::args().nth(1) {
            let p = PathBuf::from(arg);
            if p.exists() {
                app.load_model(p);
            }
        }
        app
    }

    fn load_model(&mut self, path: PathBuf) {
        match Mesh::load(&path) {
            Ok(m) => {
                self.model_name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                self.model_path = Some(path);
                self.base_mesh = Some(m);
                self.ops.clear();
                self.scale_pct = 100.0;
                self.rebuild_mesh(true);
                self.view = View::Prepare;
                self.error = None;
            }
            Err(e) => self.error = Some(format!("Could not load {}: {e}", path.display())),
        }
    }

    fn rebuild_mesh(&mut self, frame_camera: bool) {
        let Some(base) = &self.base_mesh else { return };
        let mut m = base.clone();
        let s = self.scale_pct / 100.0;
        if (s - 1.0).abs() > 1e-9 {
            m.scale([s; 3]);
        }
        for op in &self.ops {
            match *op {
                Op::Rotate(axis, deg) => m.rotate(axis, deg),
            }
        }
        m.place_on_belt(self.settings.printer.bed_width);
        self.gpu.lock().unwrap().pending_mesh = Some(viewer::mesh_vertices(&m));
        if frame_camera {
            let b = m.bounds();
            self.camera.frame(
                [b.min[0] as f32, b.min[1] as f32, 0.0],
                [b.max[0] as f32, b.max[1] as f32, b.max[2] as f32],
            );
        }
        let size = m.bounds().size();
        self.status = format!(
            "{}: {} triangles, {:.1} × {:.1} × {:.1} mm",
            self.model_name,
            m.triangles.len(),
            size[0],
            size[1],
            size[2]
        );
        self.mesh = Some(m);
        self.mark_stale();
        self.belt_dirty = true;
    }

    fn mark_stale(&mut self) {
        if self.result.is_some() {
            self.result_stale = true;
        }
    }

    fn start_slice(&mut self, ctx: &egui::Context) {
        let Some(mesh) = self.mesh.clone() else { return };
        let settings = self.settings.clone();
        let progress = Arc::new(Mutex::new((0.0f32, "Starting".to_string())));
        let (tx, rx) = channel();
        let p2 = progress.clone();
        let ctx2 = ctx.clone();
        let visible = self.role_visible.clone();
        std::thread::spawn(move || {
            let cb = |f: f32, msg: &str| {
                *p2.lock().unwrap() = (f, msg.to_string());
                ctx2.request_repaint();
            };
            let r = cr30_core::slice(&mesh, &settings, &cb).map(|res| {
                let v = path_vertices(&res, &visible);
                (res, v)
            });
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.job = Some(SliceJob { rx, progress });
        self.error = None;
    }

    fn poll_job(&mut self) {
        let Some(job) = &self.job else { return };
        if let Ok(r) = job.rx.try_recv() {
            self.job = None;
            match r {
                Ok((res, verts)) => {
                    self.layer_lo = 0;
                    self.layer_hi = res.layers.len().saturating_sub(1);
                    self.gpu.lock().unwrap().pending_paths = Some(verts);
                    self.status = format!("{} layers ready", res.layers.len());
                    self.result = Some(res);
                    self.result_stale = false;
                    self.view = View::Preview;
                    self.belt_dirty = true;
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn rebuild_paths(&mut self) {
        if let Some(r) = &self.result {
            self.gpu.lock().unwrap().pending_paths = Some(path_vertices(r, &self.role_visible));
        }
    }

    fn gcode_filename(&self) -> String {
        let name = if self.model_name.is_empty() { "print".to_string() } else { self.model_name.clone() };
        format!("{}_CR30_{}.gcode", name, self.settings.process.name.replace(' ', "_"))
    }

    fn save_gcode(&mut self) {
        let Some(r) = &self.result else { return };
        let mut dlg = rfd::FileDialog::new().add_filter("G-code", &["gcode"]).set_file_name(self.gcode_filename());
        if let Some(dir) = self.model_path.as_ref().and_then(|p| p.parent()) {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.save_file() {
            match std::fs::write(&path, &r.gcode) {
                Ok(_) => self.status = format!("Saved {}", path.display()),
                Err(e) => self.error = Some(format!("Could not save: {e}")),
            }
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

    // ------------------------------------------------------------------ UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("CR30 Slicer").strong().color(Color32::from_rgb(255, 160, 60)));
            ui.separator();
            if ui.button("Open model...").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("3D model", &["stl", "STL", "3mf", "3MF"]).pick_file() {
                    self.load_model(p);
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.view, View::Prepare, "Prepare");
            ui.add_enabled_ui(self.result.is_some(), |ui| {
                ui.selectable_value(&mut self.view, View::Preview, "Preview");
            });
            ui.separator();
            let can_slice = self.mesh.is_some() && self.job.is_none();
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
        ui.heading("Object");
        if self.mesh.is_none() {
            ui.label("No model loaded.");
            return;
        }
        ui.label(RichText::new(&self.model_name).strong());
        let b = self.mesh.as_ref().unwrap().bounds();
        let sz = b.size();
        ui.label(format!("{:.1} × {:.1} × {:.1} mm", sz[0], sz[1], sz[2]));
        ui.label(
            RichText::new("X across belt · Y along belt · Z up").small().color(Color32::GRAY),
        );
        ui.separator();
        ui.label("Rotate");
        let mut changed = false;
        for (axis, name) in [(0usize, "X"), (1, "Y"), (2, "Z")] {
            ui.horizontal(|ui| {
                ui.label(format!("{name}:"));
                if ui.button("−90°").clicked() {
                    self.ops.push(Op::Rotate(axis, -90.0));
                    changed = true;
                }
                if ui.button("+90°").clicked() {
                    self.ops.push(Op::Rotate(axis, 90.0));
                    changed = true;
                }
                if ui.button("+45°").clicked() {
                    self.ops.push(Op::Rotate(axis, 45.0));
                    changed = true;
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label("Scale");
            if ui.add(egui::DragValue::new(&mut self.scale_pct).range(1.0..=2000.0).speed(0.5).suffix(" %")).changed() {
                changed = true;
            }
        });
        if ui.button("Reset transform").clicked() {
            self.ops.clear();
            self.scale_pct = 100.0;
            changed = true;
        }
        if changed {
            self.rebuild_mesh(false);
        }
        ui.separator();
        ui.label(RichText::new("Belt production").strong());
        let p = &mut self.settings.process;
        let mut c = false;
        ui.horizontal(|ui| {
            ui.label("Copies");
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
        }
        if let Some(m) = &self.mesh {
            let w = cr30_core::pipeline::check_fits(m, &self.settings);
            for msg in w {
                ui.colored_label(Color32::from_rgb(255, 200, 80), format!("! {msg}"));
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
            ui.label("Preset");
            egui::ComboBox::from_id_salt("preset")
                .selected_text(self.settings.process.name.clone())
                .show_ui(ui, |ui| {
                    for preset in ProcessSettings::presets() {
                        let name = preset.name.clone();
                        if ui.selectable_label(self.settings.process.name == name, &name).clicked() {
                            let copies = self.settings.process.copies;
                            let gap = self.settings.process.copy_gap;
                            let sup = self.settings.process.support_enabled;
                            self.settings.process = preset;
                            self.settings.process.copies = copies;
                            self.settings.process.copy_gap = gap;
                            self.settings.process.support_enabled = sup;
                        }
                    }
                });
        });
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let s = &mut self.settings;
            section(ui, "Quality", true, |ui| {
                num(ui, "Layer height", &mut s.process.layer_height, 0.04..=0.4, 0.01, "mm");
                num(ui, "Line width", &mut s.process.line_width, 0.2..=1.0, 0.01, "mm");
                num(ui, "Outer wall width", &mut s.process.outer_wall_width, 0.2..=1.0, 0.01, "mm");
                num(ui, "First layer width", &mut s.process.first_layer_width, 0.2..=1.0, 0.01, "mm");
                combo(ui, "Seam", &mut s.process.seam, &[(SeamMode::Aligned, "Aligned (hidden corners)"), (SeamMode::Nearest, "Nearest (fastest)"), (SeamMode::Random, "Random")]);
                ui.checkbox(&mut s.process.ironing, "Ironing (smooth top surfaces)");
            });
            section(ui, "Walls & shells", true, |ui| {
                int(ui, "Wall loops", &mut s.process.wall_count, 1..=20);
                combo(ui, "Wall order", &mut s.process.wall_order, &[(WallOrder::InnerOuterInner, "Inner/Outer/Inner"), (WallOrder::InnerOuter, "Inner > Outer"), (WallOrder::OuterInner, "Outer > Inner (accuracy)")]);
                int(ui, "Top layers", &mut s.process.top_layers, 0..=50);
                int(ui, "Bottom layers", &mut s.process.bottom_layers, 0..=50);
                num(ui, "Belt floor thickness", &mut s.process.belt_floor_thickness, 0.0..=5.0, 0.05, "mm");
                ui.checkbox(&mut s.process.gap_fill, "Gap fill");
                ui.checkbox(&mut s.process.thin_walls, "Thin walls");
            });
            section(ui, "Infill", true, |ui| {
                let mut pct = s.process.infill_density * 100.0;
                if num(ui, "Density", &mut pct, 0.0..=100.0, 1.0, "%") {
                    s.process.infill_density = pct / 100.0;
                }
                combo(ui, "Pattern", &mut s.process.infill_pattern, &[(InfillPattern::Gyroid, "Gyroid"), (InfillPattern::Grid, "Grid"), (InfillPattern::Rectilinear, "Rectilinear"), (InfillPattern::Honeycomb, "Honeycomb")]);
                let mut ov = s.process.infill_wall_overlap * 100.0;
                if num(ui, "Wall overlap", &mut ov, 0.0..=50.0, 1.0, "%") {
                    s.process.infill_wall_overlap = ov / 100.0;
                }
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
                num(ui, "Overhangs", &mut p.overhang_speed, 5.0..=200.0, 1.0, "mm/s");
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
                num(ui, "Overhang threshold", &mut p.support_angle, 10.0..=89.0, 1.0, "°");
                let mut d = p.support_density * 100.0;
                if num(ui, "Density", &mut d, 5.0..=100.0, 1.0, "%") {
                    p.support_density = d / 100.0;
                }
                num(ui, "XY distance", &mut p.support_xy_gap, 0.1..=3.0, 0.05, "mm");
                int(ui, "Interface layers", &mut p.support_interface_layers, 0..=10);
                ui.label(RichText::new("Supports drop straight down onto the belt and are printed before the part reaches them.").small().color(Color32::GRAY));
            });
            section(ui, "Material (PLA)", false, |ui| {
                let m = &mut s.material;
                ui.horizontal(|ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut m.name);
                });
                num(ui, "Nozzle temp", &mut m.nozzle_temp, 150.0..=300.0, 1.0, "°C");
                num(ui, "First layers temp", &mut m.first_layer_nozzle_temp, 150.0..=300.0, 1.0, "°C");
                num(ui, "Bed (belt) temp", &mut m.bed_temp, 0.0..=110.0, 1.0, "°C");
                num(ui, "Max volumetric flow", &mut m.max_volumetric_flow, 1.0..=60.0, 0.5, "mm³/s");
                num(ui, "Flow ratio", &mut m.flow_ratio, 0.5..=1.5, 0.005, "");
                num(ui, "Pressure advance", &mut m.pressure_advance, 0.0..=1.0, 0.001, "");
                num(ui, "Fan min", &mut m.fan_min, 0.0..=100.0, 1.0, "%");
                num(ui, "Fan max", &mut m.fan_max, 0.0..=100.0, 1.0, "%");
                num(ui, "Min layer time", &mut m.min_layer_time, 0.0..=60.0, 0.5, "s");
                num(ui, "Density", &mut m.density, 0.5..=3.0, 0.01, "g/cm³");
                num(ui, "Cost", &mut m.cost_per_kg, 0.0..=200.0, 0.5, "/kg");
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
            if self.settings.printer.bed_width.to_bits() != Settings::from_toml(&before).map(|s| s.printer.bed_width.to_bits()).unwrap_or(0) {
                self.rebuild_mesh(false);
            }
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
                ui.label(format!("sliced in {} ms", r.slice_ms));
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
        if resp.dragged_by(egui::PointerButton::Primary) {
            let d = resp.drag_delta();
            self.camera.orbit(d.x, d.y);
        }
        if resp.dragged_by(egui::PointerButton::Secondary) || resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            self.camera.pan(d.x, d.y);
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
            if let Some(m) = &self.mesh {
                let b = m.bounds();
                self.camera.frame([b.min[0] as f32, b.min[1] as f32, 0.0], [b.max[0] as f32, b.max[1] as f32, b.max[2] as f32]);
            }
        }
        if self.belt_dirty {
            let len = self.mesh.as_ref().map(|m| m.bounds().max[1]).unwrap_or(0.0)
                + self.result.as_ref().map(|r| r.stats.belt_length_mm).unwrap_or(0.0) * 0.0;
            let copies = self.settings.process.copies.max(1) as f64;
            let total = len * copies + self.settings.process.copy_gap * (copies - 1.0) + 60.0;
            let pr = &self.settings.printer;
            let t = BeltTransform::new(pr.gantry_angle);
            self.gpu.lock().unwrap().pending_belt =
                Some(viewer::belt_vertices(pr.bed_width, total, pr.gantry_travel * t.sin, pr.gantry_angle));
            self.belt_dirty = false;
        }
        let aspect = rect.width() / rect.height().max(1.0);
        let (mvp, eye) = self.camera.matrices(aspect);
        let preview = self.view == View::Preview && self.result.is_some();
        let params = DrawParams {
            mvp,
            eye,
            layer_lo: self.layer_lo as f32,
            layer_hi: self.layer_hi as f32,
            show_mesh: !preview || self.show_mesh_in_preview,
            mesh_alpha: if preview { 0.25 } else { 1.0 },
            show_paths: preview,
        };
        let gpu = self.gpu.clone();
        let cb = egui_glow::CallbackFn::new(move |_info, painter| {
            gpu.lock().unwrap().paint(painter.gl(), &params);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        if let Some(e) = &self.gpu.lock().unwrap().error {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, format!("OpenGL error: {e}"), egui::FontId::proportional(14.0), Color32::RED);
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
                if let Some(r) = &self.result {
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
        } else if self.mesh.is_none() {
            overlay.centered_and_justified(|ui| {
                ui.label(RichText::new("Drop an STL or 3MF here").size(22.0).color(Color32::GRAY));
            });
        }
        let help = "Left drag: orbit · Right drag: pan · Scroll: zoom · Double-click: frame · Up/Down keys: layers";
        ui.painter().text(rect.left_bottom() + egui::vec2(10.0, -8.0), egui::Align2::LEFT_BOTTOM, help, egui::FontId::proportional(11.0), Color32::from_gray(140));
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_job();
        let dropped: Vec<PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if let Some(p) = dropped.into_iter().next() {
            self.load_model(p);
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
        egui::Panel::left("object").resizable(true).default_size(230.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.object_panel(ui));
        });
        egui::Panel::right("settings").resizable(true).default_size(330.0).show(ui, |ui| {
            self.settings_panel(ui);
        });
        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
            self.viewport(ui);
        });
        if self.job.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("settings", self.settings.to_toml());
    }
}

/// Toolpaths as coloured line segments in world space: [x y z r g b layer].
fn path_vertices(r: &SliceResult, visible: &[(Role, bool)]) -> Vec<f32> {
    let t = BeltTransform::new(r.gantry_angle);
    let show = |role: Role| visible.iter().find(|(r2, _)| *r2 == role).map(|v| v.1).unwrap_or(true);
    let mut v = Vec::new();
    for l in &r.layers {
        let z = l.z + r.z_origin;
        let li = l.index as f32;
        for p in &l.paths {
            if !show(p.role) || p.points.len() < 2 {
                continue;
            }
            let c = p.role.color();
            let col = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
            let w: Vec<[f64; 3]> = p.points.iter().map(|q| t.machine_to_world([q[0], q[1], z])).collect();
            let n = w.len();
            let segs = if p.closed { n } else { n - 1 };
            for j in 0..segs {
                let a = w[j];
                let b = w[(j + 1) % n];
                for q in [a, b] {
                    v.extend_from_slice(&[q[0] as f32, q[1] as f32, q[2] as f32, col[0], col[1], col[2], li]);
                }
            }
        }
    }
    v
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
