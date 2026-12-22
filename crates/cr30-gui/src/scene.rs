//! The 3D view (Prepare and Preview), the header and footer bars, and the
//! print summary next to the preview.

use crate::app::{App, ColorMode, PaintTool, Tool, View};
use crate::theme::{self, sb};
use crate::viewer::{self, DrawParams, Mat4};
use cr30_core::belt::BeltTransform;
use cr30_core::gcode::fmt_time;
use cr30_core::paths::Role;
use cr30_core::SliceResult;
use eframe::egui::{self, Color32, Margin, RichText, Stroke};
use std::sync::Arc;

/// A floating box over the 3D view.
fn float_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::PANEL.gamma_multiply(0.96))
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(10))
        .shadow(egui::epaint::Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(80) })
}

/// Screen position of a world point, or None when behind the camera.
fn project(mvp: &Mat4, rect: egui::Rect, p: [f64; 3]) -> Option<egui::Pos2> {
    let v = [p[0] as f32, p[1] as f32, p[2] as f32, 1.0];
    let mut c = [0.0f32; 4];
    for (r, cr) in c.iter_mut().enumerate() {
        *cr = (0..4).map(|k| mvp[k * 4 + r] * v[k]).sum();
    }
    if c[3] <= 1e-4 {
        return None;
    }
    let (x, y) = (c[0] / c[3], c[1] / c[3]);
    Some(egui::pos2(rect.left() + (x + 1.0) * 0.5 * rect.width(), rect.top() + (1.0 - y) * 0.5 * rect.height()))
}

impl App {
    // ------------------------------------------------------------ header

    pub(crate) fn top_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            theme::logo(ui, 26.0);
            ui.label(sb("CR30 Slicer").size(15.0).color(theme::TEXT));
            ui.add_space(6.0);
            ui.label(RichText::new(self.project_name()).color(theme::MUTED));
            ui.add_space(18.0);

            // Tabs.
            egui::Frame::new().fill(theme::BG).stroke(Stroke::new(1.0, theme::LINE)).corner_radius(10).inner_margin(Margin::same(3)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (v, label, key) in [(View::Prepare, "Prepare", "1"), (View::Preview, "Preview", "2"), (View::Device, "Device", "3"), (View::Calibrate, "Calibrate", "4")] {
                    let on = self.view == v;
                    let enabled = v != View::Preview || self.result.is_some();
                    let text = if on {
                        sb(label).color(Color32::WHITE)
                    } else if enabled {
                        RichText::new(label).color(Color32::from_rgb(0xA3, 0xAB, 0xB8))
                    } else {
                        RichText::new(label).color(theme::BORDER)
                    };
                    let b = egui::Button::new(text).fill(if on { theme::HOVER } else { Color32::TRANSPARENT }).stroke(Stroke::NONE).corner_radius(7).min_size(egui::vec2(84.0, 28.0));
                    let tip = if enabled { format!("{label} ({key})") } else { "Slice the plate first".into() };
                    if ui.add(b).on_hover_text(tip).clicked() && enabled {
                        self.view = v;
                    }
                }
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                match self.view {
                    View::Preview => {
                        let has = self.result.is_some() && self.job.is_none();
                        if theme::primary(ui, has, "Print on Sonic Pad").on_hover_text("Upload and start the print").clicked() {
                            self.send_to_printer(&ctx, true);
                        }
                        if theme::button(ui, has, "Export G-code").on_hover_text("Save the G-code file (Ctrl+E)").clicked() {
                            self.save_gcode();
                        }
                        if self.result_stale && self.job.is_none() {
                            if theme::button(ui, true, RichText::new("Slice again").color(theme::ACCENT_TEXT)).clicked() {
                                self.start_slice(&ctx);
                            }
                        }
                    }
                    View::Prepare | View::Calibrate => {
                        let can = !self.objects.is_empty() && self.job.is_none();
                        let label = if let Some(job) = &self.job {
                            format!("Slicing {:.0}%", job.progress.lock().unwrap().0 * 100.0)
                        } else if self.result.is_some() && !self.result_stale && self.view == View::Prepare {
                            "Show preview".into()
                        } else {
                            "Slice plate".into()
                        };
                        if theme::primary(ui, can, &label).on_hover_text("Slice everything on the plate (Ctrl+R)").clicked() {
                            if label == "Show preview" {
                                self.view = View::Preview;
                            } else {
                                self.start_slice(&ctx);
                            }
                        }
                        if self.view == View::Prepare {
                            if theme::button(ui, !self.objects.is_empty(), "Save project").on_hover_text("Save models, positions, paint and settings as a 3MF (Ctrl+S)").clicked() {
                                self.save_project(false);
                            }
                            if theme::button(ui, true, "Open").on_hover_text("Open models, a project or G-code (Ctrl+O)").clicked() {
                                self.open_dialog(self.objects.is_empty());
                            }
                        }
                    }
                    View::Device => {
                        let has = self.result.is_some() && self.job.is_none();
                        if theme::button(ui, has, "Send current G-code").on_hover_text("Upload the sliced plate and start it").clicked() {
                            self.send_to_printer(&ctx, true);
                        }
                    }
                }
                if matches!(self.view, View::Prepare | View::Preview) {
                    ui.add_space(4.0);
                    let small = |t: &str| egui::Button::new(RichText::new(t).color(theme::SOFT)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE).min_size(egui::vec2(30.0, 30.0));
                    if ui.add_enabled(self.can_redo(), small("Redo")).on_hover_text("Redo (Ctrl+Shift+Z)").clicked() {
                        self.redo();
                    }
                    if ui.add_enabled(self.can_undo(), small("Undo")).on_hover_text("Undo (Ctrl+Z)").clicked() {
                        self.undo();
                    }
                }
            });
        });
    }

    // ------------------------------------------------------------ footer

    pub(crate) fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(job) = &self.job {
                let (f, msg) = job.progress.lock().unwrap().clone();
                ui.label(RichText::new(format!("{msg}…")).color(theme::SOFT).size(12.0));
                ui.add(egui::ProgressBar::new(f).desired_width(220.0).desired_height(6.0).fill(theme::ACCENT).corner_radius(3));
            } else {
                let n_obj = self.objects.len();
                let n_tri: usize = self.objects.iter().map(|o| o.mesh.triangles.len()).sum();
                let text = if !self.status.is_empty() {
                    self.status.clone()
                } else if n_obj > 0 {
                    format!("{n_obj} object{} · {} triangles", if n_obj == 1 { "" } else { "s" }, group(n_tri))
                } else {
                    "Ready".into()
                };
                ui.label(RichText::new(text).color(theme::MUTED).size(12.0));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Shortcuts").size(12.0).color(theme::MUTED)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).on_hover_text("Keyboard shortcuts (?)").clicked() {
                    self.shortcuts_open = !self.shortcuts_open;
                }
                ui.label(RichText::new("·").color(theme::BORDER));
                let (col, label) = match self.printer_state() {
                    Some((true, l)) => (theme::GOOD, l),
                    Some((false, l)) => (theme::BAD, l),
                    None if self.host().is_empty() => (theme::MUTED, "No printer set up".into()),
                    None => (theme::WARN, "Connecting…".into()),
                };
                let r = ui.add(egui::Button::new(RichText::new(label).size(12.0).color(theme::SOFT)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE));
                if r.on_hover_text("Open the Device tab").clicked() {
                    if self.host().is_empty() {
                        self.setup_open = true;
                    } else {
                        self.view = View::Device;
                    }
                }
                theme::dot(ui, col, 4.0);
                ui.label(RichText::new("·").color(theme::BORDER));
                ui.label(RichText::new(format!("{} · {}", self.settings.process.name, self.settings.material.name)).size(12.0).color(theme::MUTED));
            });
        });
    }

    // ------------------------------------------------------------ 3D view

    pub(crate) fn viewport(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let aspect = rect.width() / rect.height().max(1.0);
        let preview = self.view == View::Preview && self.result.is_some();
        let tool = if preview { Tool::Select } else { self.tool };
        let painting = tool == Tool::Paint && self.selected.is_some();
        let to_ndc = |p: egui::Pos2| {
            [(p.x - rect.left()) / rect.width().max(1.0) * 2.0 - 1.0, 1.0 - (p.y - rect.top()) / rect.height().max(1.0) * 2.0]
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
                        let hit = [o[0] as f64 + d[0] as f64 * dist, o[1] as f64 + d[1] as f64 * dist, o[2] as f64 + d[2] as f64 * dist];
                        self.paint_at(k, hit, tri);
                    }
                }
            }
        } else if resp.clicked() && !preview {
            if let Some(pos) = resp.interact_pointer_pos() {
                let (o, d) = self.camera.ray(to_ndc(pos), aspect);
                let hit = self.pick(o, d, None);
                match tool {
                    Tool::Measure => {
                        if let Some((_, _, dist)) = hit {
                            if self.measure.len() >= 2 {
                                self.measure.clear();
                            }
                            self.measure.push([o[0] as f64 + d[0] as f64 * dist, o[1] as f64 + d[1] as f64 * dist, o[2] as f64 + d[2] as f64 * dist]);
                        }
                    }
                    _ => {
                        let k = hit.map(|h| h.0);
                        if k != self.selected {
                            self.selected = k;
                            self.mesh_dirty = true;
                        }
                    }
                }
            }
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom(scroll);
            }
            if preview {
                let n = self.result.as_ref().map(|r| r.layers.len()).unwrap_or(1).max(1);
                ui.input(|i| {
                    if i.key_pressed(egui::Key::ArrowUp) {
                        self.layer_hi = (self.layer_hi + 1).min(n - 1);
                    }
                    if i.key_pressed(egui::Key::ArrowDown) {
                        self.layer_hi = self.layer_hi.saturating_sub(1).max(self.layer_lo);
                    }
                });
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
            self.gpu.lock().unwrap().pending_belt = Some(viewer::belt_vertices(pr.bed_width, total, pr.gantry_travel * t.sin, pr.gantry_angle));
            self.belt_dirty = false;
        }
        let (mvp, eye) = self.camera.matrices(aspect);
        let t = BeltTransform::new(self.result.as_ref().map(|r| r.gantry_angle).unwrap_or(self.settings.printer.gantry_angle));
        let params = DrawParams {
            mvp,
            eye,
            layer_lo: self.layer_lo as f32,
            layer_hi: self.layer_hi as f32,
            show_mesh: !preview || self.show_mesh_in_preview,
            mesh_alpha: if preview { 0.22 } else { 1.0 },
            show_paths: preview,
            layer_normal: if self.result.as_ref().is_some_and(|r| r.planar) && preview { [0.0, 0.0, 1.0] } else { [0.0, t.sin as f32, t.cos as f32] },
        };
        let gpu = self.gpu.clone();
        let cb = egui_glow::CallbackFn::new(move |_info, painter| {
            gpu.lock().unwrap().paint(painter.gl(), &params);
        });
        ui.painter().add(egui::PaintCallback { rect, callback: Arc::new(cb) });
        if let Some(e) = &self.gpu.lock().unwrap().error {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, format!("The 3D view couldn't start: {e}"), egui::FontId::proportional(14.0), theme::BAD);
        }
        if let Some((pos, r)) = brush {
            ui.painter().circle_stroke(pos, r, Stroke::new(1.5, self.paint_tool.color()));
        }
        if tool == Tool::Measure {
            self.draw_measure(ui, rect, &mvp);
        }

        if preview {
            self.preview_overlays(ui, rect);
        } else {
            self.prepare_overlays(ui, rect, tool);
        }
    }

    fn draw_measure(&mut self, ui: &mut egui::Ui, rect: egui::Rect, mvp: &Mat4) {
        let p = ui.painter_at(rect);
        let pts: Vec<egui::Pos2> = self.measure.iter().filter_map(|w| project(mvp, rect, *w)).collect();
        for q in &pts {
            p.circle_filled(*q, 4.5, theme::INFO);
            p.circle_stroke(*q, 4.5, Stroke::new(1.5, Color32::WHITE));
        }
        if self.measure.len() == 2 && pts.len() == 2 {
            p.line_segment([pts[0], pts[1]], Stroke::new(2.0, theme::INFO));
            let (a, b) = (self.measure[0], self.measure[1]);
            let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            let mid = pts[0] + (pts[1] - pts[0]) * 0.5;
            let text = format!("{len:.2} mm");
            let galley = p.layout_no_wrap(text, egui::FontId::new(13.0, theme::semibold()), Color32::WHITE);
            let r = egui::Rect::from_center_size(mid - egui::vec2(0.0, 16.0), galley.size() + egui::vec2(14.0, 8.0));
            p.rect_filled(r, 6.0, theme::INFO.gamma_multiply(0.9));
            p.galley(r.min + egui::vec2(7.0, 4.0), galley, Color32::WHITE);
            let sub = format!("X {:.2}   Y {:.2}   Z {:.2}", d[0].abs(), d[1].abs(), d[2].abs());
            p.text(r.center_bottom() + egui::vec2(0.0, 12.0), egui::Align2::CENTER_CENTER, sub, egui::FontId::proportional(11.0), theme::SOFT);
        }
    }

    fn prepare_overlays(&mut self, ui: &mut egui::Ui, rect: egui::Rect, tool: Tool) {
        // Tool rail.
        let rail = egui::Rect::from_min_size(rect.min + egui::vec2(12.0, 12.0), egui::vec2(120.0, 160.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rail));
        float_frame().inner_margin(Margin::same(5)).show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            for (t, label, key) in [(Tool::Select, "Select", "V"), (Tool::Paint, "Paint", "P"), (Tool::Measure, "Measure", "M")] {
                let on = tool == t;
                let b = egui::Button::new(if on { sb(label).color(theme::ACCENT_TEXT) } else { RichText::new(label).color(theme::SOFT) })
                    .fill(if on { theme::ACCENT_SOFT } else { Color32::TRANSPARENT })
                    .stroke(if on { Stroke::new(1.0, theme::ACCENT_EDGE) } else { Stroke::NONE })
                    .corner_radius(8)
                    .min_size(egui::vec2(92.0, 30.0));
                if ui.add(b).on_hover_text(format!("{label} ({key})")).clicked() {
                    self.tool = t;
                    self.measure.clear();
                }
            }
        });

        // Paint options.
        if tool == Tool::Paint {
            let w = 640.0f32.min(rect.width() - 160.0).max(300.0);
            let area = egui::Rect::from_min_size(egui::pos2(rect.center().x - w * 0.5 + 50.0, rect.top() + 12.0), egui::vec2(w, 120.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
            let sel = self.selected;
            float_frame().show(&mut child, |ui| {
                if sel.is_none() {
                    ui.label(RichText::new("Click an object in the list to paint on it").color(theme::SOFT));
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (t, name, tip) in [
                        (PaintTool::Enforce, "Support", "Always support here"),
                        (PaintTool::Block, "No support", "Never support here"),
                        (PaintTool::Seam, "Seam", "Put the seam in this area"),
                        (PaintTool::NoSeam, "No seam", "Keep the seam out of this area"),
                        (PaintTool::Fine, "Fine layers", "Print these heights with thin layers"),
                        (PaintTool::Erase, "Erase", "Remove paint"),
                    ] {
                        let on = self.paint_tool == t;
                        let b = egui::Button::new(RichText::new(name).color(if on { Color32::WHITE } else { theme::SOFT }))
                            .fill(if on { theme::HOVER } else { Color32::TRANSPARENT })
                            .stroke(if on { Stroke::new(1.0, t.color()) } else { Stroke::NONE })
                            .corner_radius(7);
                        let r = ui.add(b).on_hover_text(tip);
                        if r.clicked() {
                            self.paint_tool = t;
                        }
                        let c = r.rect.left_top() + egui::vec2(4.0, 4.0);
                        ui.painter().circle_filled(c, 3.0, t.color());
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Brush").color(theme::MUTED).size(12.0));
                    ui.add(egui::Slider::new(&mut self.brush_mm, 0.5..=30.0).logarithmic(true).suffix(" mm").show_value(true));
                    ui.label(RichText::new("Left drag paints · Right drag orbits").color(theme::MUTED).size(11.5));
                });
            });
        }

        // View buttons and hints.
        let bottom = egui::Rect::from_min_max(egui::pos2(rect.left() + 12.0, rect.bottom() - 48.0), egui::pos2(rect.right() - 12.0, rect.bottom() - 10.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(bottom).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let mut arrange = false;
        let mut fit = false;
        float_frame().inner_margin(Margin::same(4)).show(&mut child, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let flat = |t: &str| egui::Button::new(RichText::new(t).color(theme::SOFT)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE).corner_radius(7).min_size(egui::vec2(0.0, 28.0));
                arrange = ui.add_enabled(self.objects.len() > 1, flat("Arrange")).on_hover_text("Pack the objects across and along the belt").clicked();
                fit = ui.add(flat("Fit view")).on_hover_text("Frame everything (F or double-click)").clicked();
            });
        });
        let hint = match tool {
            Tool::Paint => "Left drag paint · Right drag orbit · Middle drag pan · Scroll zoom",
            Tool::Measure => "Click two points on a model to measure · Esc to stop",
            Tool::Select => "Left drag orbit · Right drag pan · Scroll zoom · Click to select",
        };
        child.add_space(10.0);
        child.label(RichText::new(hint).size(11.5).color(theme::MUTED));
        if arrange {
            self.arrange();
        }
        if fit {
            self.frame_camera();
        }

        // Settings that can't work (slicing would refuse), then fit warnings.
        let mut warns: Vec<String> = self.settings.problems();
        for o in &self.objects {
            if !o.overrides.is_empty() {
                for msg in self.settings.with_overrides(&o.overrides).problems() {
                    if !warns.contains(&msg) {
                        warns.push(format!("{}: {msg}", o.name));
                    }
                }
            }
        }
        for o in &self.objects {
            for msg in cr30_core::pipeline::check_fits(&o.mesh, &self.settings) {
                warns.push(format!("{}: {msg}", o.name));
            }
        }
        if !warns.is_empty() {
            let w = 330.0f32.min(rect.width() * 0.45);
            let area = egui::Rect::from_min_size(egui::pos2(rect.right() - w - 12.0, rect.top() + 12.0), egui::vec2(w, rect.height() - 80.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
            for msg in warns.iter().take(4) {
                theme::notice(&mut child, theme::WARN, theme::WARN_SOFT, msg);
                child.add_space(4.0);
            }
        }

        // Belt direction hint along the belt edge.
        let p = ui.painter_at(rect);
        let w = self.settings.printer.bed_width;
        let (mvp, _) = self.camera.matrices(rect.width() / rect.height().max(1.0));
        if let (Some(a), Some(b)) = (project(&mvp, rect, [w + 8.0, -20.0, 0.0]), project(&mvp, rect, [w + 8.0, 20.0, 0.0])) {
            if rect.contains(a) && rect.contains(b) && (b - a).length() > 12.0 {
                let col = theme::INFO.gamma_multiply(0.8);
                p.arrow(a, b - a, Stroke::new(2.0, col));
                p.text(b + (b - a).normalized() * 10.0, egui::Align2::LEFT_CENTER, "belt moves this way", egui::FontId::proportional(11.0), col);
            }
        }
    }

    fn preview_overlays(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let Some(n) = self.result.as_ref().map(|r| r.layers.len().max(1)) else { return };
        // Legend.
        let area = egui::Rect::from_min_size(rect.min + egui::vec2(12.0, 12.0), egui::vec2(230.0f32.min(rect.width() - 24.0), rect.height() - 90.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let mut rebuild = false;
        float_frame().inner_margin(Margin::same(12)).show(&mut child, |ui| {
            ui.set_width(204.0);
            theme::caps(ui, "Color by");
            let before = self.color_mode;
            theme::segmented(ui, &mut self.color_mode, &[(ColorMode::Feature, "Feature"), (ColorMode::Width, "Width"), (ColorMode::Height, "Layer")]);
            rebuild |= before != self.color_mode;
            ui.add_space(6.0);
            let r = self.result.as_ref().unwrap();
            match self.color_mode {
                ColorMode::Feature => {
                    let times: Vec<(Role, f64)> = r.stats.time_by_role.clone();
                    for (role, vis) in self.role_visible.iter_mut() {
                        let t = times.iter().find(|x| x.0 == *role).map(|x| x.1);
                        if t.is_none() && !r.layers.iter().take(400).any(|l| l.paths.iter().any(|p| p.role == *role)) {
                            continue;
                        }
                        ui.horizontal(|ui| {
                            let c = theme::c32(role.color());
                            let (dot, resp) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::click());
                            if *vis {
                                ui.painter().rect_filled(dot.shrink(1.0), 4.0, c);
                            } else {
                                ui.painter().rect_stroke(dot.shrink(1.5), 4.0, Stroke::new(1.5, c), egui::StrokeKind::Inside);
                            }
                            let label = ui.add(egui::Label::new(RichText::new(role.label()).color(if *vis { theme::TEXT } else { theme::MUTED })).sense(egui::Sense::click()));
                            if resp.clicked() || label.clicked() {
                                *vis = !*vis;
                                rebuild = true;
                            }
                            if let Some(t) = t {
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(RichText::new(fmt_time(t)).size(11.5).color(theme::MUTED));
                                });
                            }
                        });
                    }
                }
                mode => {
                    let (lo, hi) = value_range(r, mode);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 12.0), egui::Sense::hover());
                    let steps = 24;
                    for k in 0..steps {
                        let x0 = rect.left() + rect.width() * k as f32 / steps as f32;
                        let x1 = rect.left() + rect.width() * (k + 1) as f32 / steps as f32 + 0.5;
                        let c = gradient(k as f32 / (steps - 1) as f32);
                        ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(x0, rect.top()), egui::pos2(x1, rect.bottom())), 0.0, rgb(c));
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{lo:.2} mm")).size(11.5).color(theme::MUTED));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(format!("{hi:.2} mm")).size(11.5).color(theme::MUTED));
                        });
                    });
                    ui.label(RichText::new(if mode == ColorMode::Width { "Line width: variable-width walls show as a blend" } else { "Layer thickness: adaptive and painted fine layers stand out" }).size(11.5).color(theme::MUTED));
                }
            }
            ui.add_space(4.0);
            ui.separator();
            ui.checkbox(&mut self.show_mesh_in_preview, "Show model");
            let ribbon_err = self.gpu.lock().unwrap().ribbon_error.is_some();
            ui.add_enabled_ui(!ribbon_err, |ui| {
                rebuild |= ui.checkbox(&mut self.solid_preview, "Solid toolpaths").on_disabled_hover_text("Needs OpenGL 3.3").changed();
            });
        });
        if rebuild {
            self.rebuild_paths();
        }

        // Layer slider on the right edge.
        let h = (rect.height() - 140.0).max(120.0);
        let col = egui::Rect::from_min_size(egui::pos2(rect.right() - 66.0, rect.top() + 14.0), egui::vec2(54.0, h + 50.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(col).layout(egui::Layout::top_down(egui::Align::Center)));
        float_frame().inner_margin(Margin::symmetric(6, 8)).show(&mut child, |ui| {
            ui.label(sb(format!("{}", self.layer_hi + 1)).size(12.5).color(theme::TEXT));
            ui.spacing_mut().slider_width = h - 20.0;
            let mut hi = self.layer_hi;
            if ui.add(egui::Slider::new(&mut hi, 0..=n - 1).vertical().show_value(false)).changed() {
                self.layer_hi = hi.max(self.layer_lo);
                self.playing = false;
            }
            ui.label(RichText::new(format!("{}", self.layer_lo + 1)).size(11.5).color(theme::MUTED));
        });

        // Play bar along the bottom.
        let w = (rect.width() - 120.0).clamp(260.0, 760.0);
        let area = egui::Rect::from_min_size(egui::pos2(rect.center().x - w * 0.5, rect.bottom() - 58.0), egui::vec2(w, 46.0));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let mut toggle = false;
        float_frame().inner_margin(Margin::symmetric(10, 6)).show(&mut child, |ui| {
            ui.horizontal(|ui| {
                let b = egui::Button::new("").fill(theme::ACCENT).stroke(Stroke::NONE).corner_radius(99).min_size(egui::vec2(30.0, 30.0));
                let r = ui.add(b).on_hover_text("Play the print layer by layer (Space)");
                let c = r.rect.center();
                let p = ui.painter();
                if self.playing {
                    for dx in [-3.5, 3.5] {
                        p.rect_filled(egui::Rect::from_center_size(c + egui::vec2(dx, 0.0), egui::vec2(3.5, 11.0)), 1.0, theme::ACCENT_INK);
                    }
                } else {
                    let pts = vec![c + egui::vec2(-3.5, -6.5), c + egui::vec2(6.5, 0.0), c + egui::vec2(-3.5, 6.5)];
                    p.add(egui::Shape::convex_polygon(pts, theme::ACCENT_INK, Stroke::NONE));
                }
                toggle = r.clicked();
                ui.label(RichText::new("From").size(12.0).color(theme::MUTED));
                ui.spacing_mut().slider_width = (ui.available_width() - 150.0).max(60.0);
                let mut lo = self.layer_lo;
                if ui.add(egui::Slider::new(&mut lo, 0..=n - 1).show_value(false)).changed() {
                    self.layer_lo = lo.min(self.layer_hi);
                }
                if let Some(l) = self.result.as_ref().and_then(|r| r.layers.get(self.layer_hi)) {
                    ui.label(RichText::new(format!("Layer {} of {n}", l.index + 1)).size(12.0).color(theme::SOFT));
                }
            });
        });
        if toggle {
            self.toggle_play();
        }
    }

    // ------------------------------------------------------------ print summary

    pub(crate) fn summary_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some(res) = self.result.take() else { return };
        let r = &res;
        // What was clicked; done once the result is back in place.
        let mut slice = false;
        let mut send: Option<bool> = None;
        let mut queue = false;
        let st = &r.stats;
        theme::caps(ui, if self.opened_gcode.is_some() { "Opened G-code" } else { "Print summary" });
        ui.label(sb(fmt_time(st.time_s)).size(34.0).color(Color32::WHITE));
        let finish = chrono::Local::now() + chrono::Duration::seconds(st.time_s.max(0.0) as i64);
        let day = if finish.date_naive() == chrono::Local::now().date_naive() { "" } else { " tomorrow" };
        ui.label(RichText::new(format!("Finishes around {}{day} if you start now", finish.format("%-I:%M %p"))).color(theme::MUTED));
        if self.opened_gcode.is_some() {
            ui.label(RichText::new("Times for other slicers' files leave out acceleration, so they come out short.").size(11.5).color(theme::MUTED));
        }
        ui.add_space(10.0);

        let tiles = [
            ("Filament", format!("{:.1} g", st.filament_g), format!("{:.2} m", st.filament_mm / 1000.0)),
            ("Cost", format!("{:.2}", st.cost), format!("{}/kg", self.settings.material.cost_per_kg)),
            ("Belt used", format!("{:.0} mm", st.belt_length_mm), format!("{} cop{}", self.settings.process.copies.max(1), if self.settings.process.copies > 1 { "ies" } else { "y" })),
            ("Layers", group(st.layers), if self.opened_gcode.is_some() { "from file".into() } else { format!("sliced in {:.2} s", r.slice_ms as f64 / 1000.0) }),
        ];
        let w = ((ui.available_width() - 8.0) / 2.0).max(60.0);
        egui::Grid::new("tiles").num_columns(2).spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
            for (i, (label, value, sub)) in tiles.iter().enumerate() {
                egui::Frame::new().fill(theme::RAISED).stroke(Stroke::new(1.0, theme::BORDER)).corner_radius(10).inner_margin(Margin::same(10)).show(ui, |ui| {
                    ui.set_width(w - 22.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(RichText::new(*label).size(11.5).color(theme::MUTED));
                        ui.label(sb(value.as_str()).size(17.0).color(theme::TEXT));
                        ui.label(RichText::new(sub.as_str()).size(11.0).color(theme::MUTED));
                    });
                });
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });

        if !st.time_by_role.is_empty() {
            ui.add_space(12.0);
            theme::caps(ui, "Time by feature");
            let total: f64 = st.time_by_role.iter().map(|x| x.1).sum::<f64>().max(1e-9);
            let (bar, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 10.0), egui::Sense::hover());
            let mut x = bar.left();
            let p = ui.painter();
            p.rect_filled(bar, 5.0, theme::LINE);
            for (role, t) in &st.time_by_role {
                let w = bar.width() * (*t / total) as f32;
                if w > 0.5 {
                    p.rect_filled(egui::Rect::from_min_size(egui::pos2(x, bar.top()), egui::vec2(w, bar.height())), 0.0, theme::c32(role.color()));
                }
                x += w;
            }
            ui.add_space(4.0);
            for (role, t) in st.time_by_role.iter().take(8) {
                ui.horizontal(|ui| {
                    theme::dot(ui, theme::c32(role.color()), 4.0);
                    ui.label(RichText::new(role.label()).size(12.5).color(theme::SOFT));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{:.0}%", t / total * 100.0)).size(12.0).color(theme::MUTED));
                        ui.label(RichText::new(fmt_time(*t)).size(12.0).color(theme::SOFT));
                    });
                });
            }
        }

        if let Some(l) = r.layers.get(self.layer_hi) {
            ui.add_space(12.0);
            theme::card(ui, |ui| {
                ui.label(sb(format!("Layer {}", l.index + 1)).color(theme::TEXT));
                let len: f64 = l.paths.iter().map(|p| p.length()).sum();
                ui.label(RichText::new(format!("{:.2} mm thick · belt at {:.1} mm", l.height, l.z)).size(12.5).color(theme::SOFT));
                let what = if l.paths.is_empty() { "Nothing prints on this layer".to_string() } else { format!("{} path{} · {:.0} mm of extrusion", l.paths.len(), if l.paths.len() == 1 { "" } else { "s" }, len.max(0.0)) };
                ui.label(RichText::new(what).size(12.5).color(theme::MUTED));
            });
        }

        if self.result_stale {
            ui.add_space(10.0);
            theme::notice(ui, theme::WARN, theme::WARN_SOFT, "The plate or settings changed since this slice.");
            ui.add_space(4.0);
            slice = theme::wide_button(ui, self.job.is_none(), RichText::new("Slice again").color(theme::ACCENT_TEXT)).clicked();
        }
        for w in &r.warnings {
            ui.add_space(6.0);
            theme::notice(ui, theme::WARN, theme::WARN_SOFT, w);
        }
        let held = self.check_card(ui);

        ui.add_space(16.0);
        let ok = self.job.is_none() && !held;
        ui.scope(|ui| {
            let w = ui.available_width();
            let b = egui::Button::new(sb("Print on Sonic Pad").color(theme::ACCENT_INK)).fill(theme::ACCENT).stroke(Stroke::NONE).corner_radius(8).min_size(egui::vec2(w, 38.0));
            if ui.add_enabled(ok, b).clicked() {
                send = Some(true);
            }
        });
        ui.add_space(4.0);
        ui.columns(2, |c| {
            if theme::wide_button(&mut c[0], ok, "Add to queue").on_hover_text("Upload into the Sonic Pad's job queue").clicked() {
                queue = true;
            }
            if theme::wide_button(&mut c[1], ok, "Upload only").on_hover_text("Put the file on the Sonic Pad without starting it").clicked() {
                send = Some(false);
            }
        });
        ui.add_space(4.0);
        let save = theme::wide_button(ui, self.job.is_none(), "Save G-code to disk").clicked();
        self.result = Some(res);
        if slice {
            self.start_slice(&ctx);
        }
        if let Some(start) = send {
            self.send_to_printer(&ctx, start);
        }
        if queue {
            self.queue_on_printer(&ctx);
        }
        if save {
            self.save_gcode();
        }
    }

    /// The G-code self-check: a green line when it passed, the problems when
    /// not. Returns true while printing is held back by errors.
    fn check_card(&mut self, ui: &mut egui::Ui) -> bool {
        use cr30_core::check::Severity;
        let Some(c) = &self.check else { return false };
        ui.add_space(10.0);
        let (errors, warnings) = (c.errors(), c.warnings());
        let (fg, bg) = match (errors, warnings) {
            (0, 0) => (theme::GOOD, theme::GOOD_SOFT),
            (0, _) => (theme::WARN, theme::WARN_SOFT),
            _ => (theme::BAD, theme::BAD_SOFT),
        };
        let mut over = self.check_override;
        egui::Frame::new().fill(bg).stroke(Stroke::new(1.0, fg.gamma_multiply(0.35))).corner_radius(10).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::dot(ui, fg, 4.0);
                ui.label(sb("G-code self-check").color(theme::TEXT));
            });
            let what = match (errors, warnings) {
                (0, 0) => format!("Passed. Replayed {} moves: stays on the belt, belt only moves forward, heats before extruding, flow within the hotend's limit.", group(c.moves)),
                (0, w) => format!("Passed with {w} thing{} to look at.", if w == 1 { "" } else { "s" }),
                (e, _) => format!("Found {e} problem{} that could ruin the print or harm the printer.", if e == 1 { "" } else { "s" }),
            };
            ui.label(RichText::new(what).size(12.5).color(theme::SOFT));
            let shown: Vec<_> = c.issues.iter().filter(|i| i.severity != Severity::Note).take(6).collect();
            for i in &shown {
                let col = if i.severity == Severity::Error { theme::BAD } else { theme::WARN };
                let more = if i.count > 1 { format!(" ({} lines)", i.count) } else { String::new() };
                ui.label(RichText::new(format!("Line {}: {}{more}", i.line, i.message)).size(12.0).color(col));
            }
            let notes = c.issues.iter().filter(|i| i.severity == Severity::Note).count();
            let hidden = c.issues.len() - shown.len() - notes;
            if hidden > 0 {
                ui.label(RichText::new(format!("…and {hidden} more")).size(12.0).color(theme::MUTED));
            }
            if notes > 0 {
                ui.collapsing(RichText::new(format!("{notes} note{}", if notes == 1 { "" } else { "s" })).size(12.0).color(theme::MUTED), |ui| {
                    for i in c.issues.iter().filter(|i| i.severity == Severity::Note) {
                        ui.label(RichText::new(format!("Line {}: {}", i.line, i.message)).size(11.5).color(theme::MUTED));
                    }
                });
            }
            if errors > 0 {
                ui.add_space(4.0);
                ui.checkbox(&mut over, RichText::new("I've checked these, let me print anyway").size(12.0).color(theme::SOFT));
            }
        });
        self.check_override = over;
        errors > 0 && !over
    }

    pub(crate) fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.shortcuts_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Keyboard shortcuts").open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
            egui::Grid::new("keys").num_columns(2).spacing(egui::vec2(28.0, 6.0)).show(ui, |ui| {
                for (k, what) in [
                    ("Ctrl+O", "Open models, a project or G-code"),
                    ("Ctrl+S / Ctrl+Shift+S", "Save project / Save as"),
                    ("Ctrl+R", "Slice the plate"),
                    ("Ctrl+E", "Export G-code"),
                    ("Ctrl+Z / Ctrl+Shift+Z", "Undo / Redo"),
                    ("Ctrl+D", "Duplicate the selected object"),
                    ("Delete", "Remove the selected object"),
                    ("V / P / M", "Select, Paint, Measure"),
                    ("F or double-click", "Fit the view"),
                    ("1 2 3 4", "Prepare, Preview, Device, Calibrate"),
                    ("Up / Down", "Move through layers in Preview"),
                    ("Space", "Play the preview"),
                    ("Esc", "Back to Select"),
                ] {
                    ui.label(theme::mono(k).color(theme::ACCENT_TEXT));
                    ui.label(RichText::new(what).color(theme::SOFT));
                    ui.end_row();
                }
            });
        });
        self.shortcuts_open &= open;
    }
}

/// Toolpaths in world space. Lines: [x y z r g b layer] per vertex.
/// Ribbons: one instance per segment, [a b width height r g b layer].
pub(crate) fn path_vertices(r: &SliceResult, visible: &[(Role, bool)], ribbons: bool, mode: ColorMode) -> Vec<f32> {
    let t = BeltTransform::new(r.gantry_angle);
    let show = |role: Role| visible.iter().find(|(r2, _)| *r2 == role).map(|v| v.1).unwrap_or(true);
    let (lo, hi) = value_range(r, mode);
    let norm = |v: f64| if hi - lo > 1e-9 { ((v - lo) / (hi - lo)) as f32 } else { 0.5 };
    let mut v = Vec::new();
    for l in &r.layers {
        let li = l.index as f32;
        for p in &l.paths {
            if !show(p.role) || p.points.len() < 2 {
                continue;
            }
            let c = p.role.color();
            let role_col = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
            let w: Vec<[f64; 3]> = p.points.iter().map(|q| world_point(r, &t, q, l.z)).collect();
            let n = w.len();
            let segs = if p.closed { n } else { n - 1 };
            for j in 0..segs {
                let a = w[j];
                let b = w[(j + 1) % n];
                let width = p.segment_width(j);
                let col = match mode {
                    ColorMode::Feature => role_col,
                    ColorMode::Width => gradient(norm(width)),
                    ColorMode::Height => gradient(norm(l.height)),
                };
                if ribbons {
                    let h = if p.role == Role::Bridge { width as f32 } else { l.height as f32 };
                    let h = if p.role == Role::Ironing { h * 0.3 } else { h };
                    v.extend_from_slice(&[a[0] as f32, a[1] as f32, a[2] as f32, b[0] as f32, b[1] as f32, b[2] as f32, width as f32, h, col[0], col[1], col[2], li]);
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

/// Smallest and largest line width or layer height in a result.
fn value_range(r: &SliceResult, mode: ColorMode) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::MAX, f64::MIN);
    for l in &r.layers {
        match mode {
            ColorMode::Height => {
                lo = lo.min(l.height);
                hi = hi.max(l.height);
            }
            ColorMode::Width => {
                for p in &l.paths {
                    match &p.widths {
                        Some(ws) => ws.iter().for_each(|w| {
                            lo = lo.min(*w);
                            hi = hi.max(*w);
                        }),
                        None => {
                            lo = lo.min(p.width);
                            hi = hi.max(p.width);
                        }
                    }
                }
            }
            ColorMode::Feature => return (0.0, 1.0),
        }
    }
    if lo > hi { (0.0, 1.0) } else { (lo, hi) }
}

/// Blue (low) through green to orange (high).
fn gradient(t: f32) -> [f32; 3] {
    let stops = [[0.30, 0.55, 1.0], [0.24, 0.84, 0.66], [0.98, 0.84, 0.35], [1.0, 0.50, 0.22]];
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let i = (t as usize).min(stops.len() - 2);
    let f = t - i as f32;
    let (a, b) = (stops[i], stops[i + 1]);
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

fn rgb(c: [f32; 3]) -> Color32 {
    Color32::from_rgb((c[0] * 255.0) as u8, (c[1] * 255.0) as u8, (c[2] * 255.0) as u8)
}

/// World position of a toolpath point of layer `z` (relative).
pub(crate) fn world_point(r: &SliceResult, t: &BeltTransform, q: &[f64; 2], z: f64) -> [f64; 3] {
    if r.planar {
        [q[0], q[1], z]
    } else {
        t.machine_to_world([q[0], q[1], z + r.z_origin])
    }
}

/// 12345 -> "12,345".
pub(crate) fn group(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

