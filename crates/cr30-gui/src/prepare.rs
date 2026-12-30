//! The Prepare screen: the plate list and object tools on the left, the
//! settings on the right, the start screen, and printer setup.

use crate::dialog::FileDialog;
use crate::app::{file_name, App, Op, Tool, View};
use crate::scene::group;
use crate::theme::{self, sb, Tone};
use cr30_core::gcode::fmt_time;
use cr30_core::settings::{
    BrimType, Firmware, InfillPattern, MaterialSettings, PrinterSettings, ProcessSettings, SeamMode, Settings, SupportStyle, WallOrder,
    DEFAULT_START_KLIPPER, DEFAULT_START_MARLIN,
};
use eframe::egui::{self, Color32, Margin, RichText, Stroke};
use std::ops::RangeInclusive;

const INFILL_OPTS: &[(InfillPattern, &str)] = &[
    (InfillPattern::Gyroid, "Gyroid"),
    (InfillPattern::Grid, "Grid"),
    (InfillPattern::Rectilinear, "Rectilinear"),
    (InfillPattern::Honeycomb, "Honeycomb"),
    (InfillPattern::Cubic, "Cubic"),
    (InfillPattern::AdaptiveCubic, "Adaptive cubic"),
    (InfillPattern::Lightning, "Lightning"),
];

const SEAM_OPTS: &[(SeamMode, &str)] = &[(SeamMode::Aligned, "Aligned (hidden corners)"), (SeamMode::Nearest, "Nearest (fastest)"), (SeamMode::Random, "Random")];

/// Settings rows that hide themselves when they don't match the search.
struct Form {
    q: String,
    /// Section title waiting to be drawn before its first matching row.
    pending: Option<&'static str>,
}

impl Form {
    fn hit(&mut self, ui: &mut egui::Ui, label: &str) -> bool {
        if self.q.is_empty() {
            return true;
        }
        if !label.to_lowercase().contains(&self.q) {
            return false;
        }
        if let Some(t) = self.pending.take() {
            ui.add_space(8.0);
            theme::caps(ui, t);
        }
        true
    }

    fn section(&mut self, ui: &mut egui::Ui, title: &'static str, open: bool, add: impl FnOnce(&mut egui::Ui, &mut Form)) {
        if self.q.is_empty() {
            egui::CollapsingHeader::new(sb(title).color(theme::TEXT)).default_open(open).show(ui, |ui| {
                ui.add_space(2.0);
                add(ui, self);
                ui.add_space(4.0);
            });
        } else {
            self.pending = Some(title);
            add(ui, self);
            self.pending = None;
        }
    }

    fn num(&mut self, ui: &mut egui::Ui, label: &str, v: &mut f64, range: RangeInclusive<f64>, speed: f64, suffix: &str) -> bool {
        if !self.hit(ui, label) {
            return false;
        }
        row(ui, label, |ui| {
            let mut dv = egui::DragValue::new(v).range(range).speed(speed);
            if !suffix.is_empty() {
                dv = dv.suffix(format!(" {suffix}"));
            }
            if speed < 0.01 {
                dv = dv.max_decimals(4);
            }
            ui.add_sized([96.0, 26.0], dv).changed()
        })
    }

    /// A fraction shown as a percentage.
    fn pct(&mut self, ui: &mut egui::Ui, label: &str, v: &mut f64, range: RangeInclusive<f64>, suffix: &str) -> bool {
        let mut p = *v * 100.0;
        let c = self.num(ui, label, &mut p, range, 1.0, suffix);
        if c {
            *v = p / 100.0;
        }
        c
    }

    fn int(&mut self, ui: &mut egui::Ui, label: &str, v: &mut u32, range: RangeInclusive<u32>) -> bool {
        if !self.hit(ui, label) {
            return false;
        }
        row(ui, label, |ui| ui.add_sized([96.0, 26.0], egui::DragValue::new(v).range(range)).changed())
    }

    fn check(&mut self, ui: &mut egui::Ui, label: &str, v: &mut bool, tip: &str) -> bool {
        if !self.hit(ui, label) {
            return false;
        }
        let r = row(ui, label, |ui| toggle(ui, v));
        if !tip.is_empty() {
            ui.label(RichText::new(tip).size(11.5).color(theme::MUTED));
        }
        r
    }

    fn combo<T: PartialEq + Copy>(&mut self, ui: &mut egui::Ui, label: &str, v: &mut T, options: &[(T, &str)]) -> bool {
        if !self.hit(ui, label) {
            return false;
        }
        row(ui, label, |ui| combo_box(ui, label, v, options))
    }

    fn note(&mut self, ui: &mut egui::Ui, text: &str) {
        if self.q.is_empty() {
            ui.label(RichText::new(text).size(11.5).color(theme::MUTED));
        }
    }
}

/// Label on the left, control on the right.
fn row(ui: &mut egui::Ui, label: &str, control: impl FnOnce(&mut egui::Ui) -> bool) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).color(theme::SOFT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), control).inner
    })
    .inner
}

fn combo_box<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, v: &mut T, options: &[(T, &str)]) -> bool {
    let before = *v;
    let current = options.iter().find(|o| o.0 == *v).map(|o| o.1).unwrap_or("?");
    egui::ComboBox::from_id_salt(id).selected_text(current).width(150.0).show_ui(ui, |ui| {
        for (val, name) in options {
            ui.selectable_value(v, *val, *name);
        }
    });
    *v != before
}

/// An on/off switch.
pub(crate) fn toggle(ui: &mut egui::Ui, on: &mut bool) -> bool {
    let size = egui::vec2(34.0, 19.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let p = ui.painter();
    let bg = if *on { theme::ACCENT } else { theme::BORDER };
    p.rect_filled(rect, 9.5, bg);
    let x = egui::lerp(rect.left() + 9.5..=rect.right() - 9.5, t);
    p.circle_filled(egui::pos2(x, rect.center().y), 7.0, if *on { theme::ACCENT_INK } else { theme::SOFT });
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A per-object override: a switch to use it, then the value.
fn ov_row<T: Copy>(ui: &mut egui::Ui, label: &str, v: &mut Option<T>, default: T, edit: impl FnOnce(&mut egui::Ui, &mut T) -> bool) -> bool {
    ui.horizontal(|ui| {
        let mut on = v.is_some();
        let mut ch = toggle(ui, &mut on);
        ui.label(RichText::new(label).color(if on { theme::TEXT } else { theme::MUTED }));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut x = v.unwrap_or(default);
            if on {
                ch |= edit(ui, &mut x);
                *v = Some(x);
            } else {
                *v = None;
            }
        });
        ch
    })
    .inner
}

impl App {
    // ------------------------------------------------------------ left panel

    pub(crate) fn plate_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            theme::caps(ui, &format!("Plate · {} object{}", self.objects.len(), if self.objects.len() == 1 { "" } else { "s" }));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(RichText::new("···").color(theme::MUTED), |ui| {
                    if ui.add_enabled(!self.objects.is_empty(), egui::Button::new("Auto orient every object")).clicked() {
                        self.auto_orient_all();
                        ui.close();
                    }
                    if ui.button("Clear the plate").clicked() {
                        self.clear_plate();
                        ui.close();
                    }
                    if ui.button("Open G-code to preview…").clicked() {
                        ui.close();
                        self.open_gcode_dialog();
                    }
                });
                if ui.add(egui::Button::new(sb("+ Add").color(theme::ACCENT_TEXT)).fill(theme::ACCENT_SOFT).stroke(Stroke::new(1.0, theme::ACCENT_EDGE)).corner_radius(7)).on_hover_text("Add models to the plate").clicked() {
                    self.open_dialog(false);
                }
            });
        });
        ui.add_space(4.0);

        let mut select = None;
        let mut action: Option<(usize, &str)> = None;
        for (k, o) in self.objects.iter().enumerate() {
            let on = self.selected == Some(k);
            let resp = egui::Frame::new()
                .fill(if on { theme::ACCENT_SOFT } else { Color32::TRANSPARENT })
                .stroke(if on { Stroke::new(1.0, theme::ACCENT_EDGE) } else { Stroke::NONE })
                .corner_radius(9)
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let sz = o.mesh.bounds().size();
                        ui.vertical(|ui| {
                            ui.label(if on { sb(o.name.as_str()).color(Color32::WHITE) } else { RichText::new(o.name.as_str()).color(theme::TEXT) });
                            ui.label(RichText::new(format!("{:.0} × {:.0} × {:.0} mm", sz[0], sz[1], sz[2])).size(11.0).color(theme::MUTED));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if !o.paint.is_empty() {
                                theme::pill(ui, "painted", theme::INFO_TEXT, theme::INFO.gamma_multiply(0.15));
                            }
                            if !o.overrides.is_empty() {
                                theme::pill(ui, "custom", theme::ACCENT_TEXT, theme::ACCENT_SOFT);
                            }
                            if o.repaired.is_some() {
                                theme::pill(ui, "repaired", theme::GOOD_TEXT, theme::GOOD_SOFT);
                            }
                        });
                    });
                })
                .response
                .interact(egui::Sense::click());
            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                select = Some(k);
            }
            resp.context_menu(|ui| {
                for a in ["Duplicate", "Auto orient", "Lay flat", "Along belt", "Remove"] {
                    if ui.button(a).clicked() {
                        action = Some((k, a));
                        ui.close();
                    }
                }
            });
        }
        if let Some(k) = select {
            self.selected = Some(k);
            self.mesh_dirty = true;
        }
        if let Some((k, a)) = action {
            self.selected = Some(k);
            self.mesh_dirty = true;
            match a {
                "Duplicate" => self.duplicate_selected(),
                "Auto orient" => self.auto_orient(k),
                "Lay flat" => self.lay_flat(k),
                "Along belt" => self.along_belt(k),
                _ => self.remove_selected(),
            }
        }

        let Some(k) = self.selected.filter(|&k| k < self.objects.len()) else {
            ui.add_space(10.0);
            ui.label(RichText::new("Click an object here or in the view to edit it.").color(theme::MUTED));
            return;
        };
        ui.add_space(10.0);
        ui.separator();
        ui.add_space(6.0);

        // Name, size, placement.
        let mut moved = false;
        let mut checkpoint = false;
        {
            let o = &mut self.objects[k];
            let r = ui.add(egui::TextEdit::singleline(&mut o.name).font(egui::FontId::new(16.0, theme::semibold())).frame(egui::Frame::NONE).desired_width(f32::INFINITY));
            checkpoint |= r.gained_focus();
            let sz = o.mesh.bounds().size();
            ui.label(RichText::new(format!("{:.1} × {:.1} × {:.1} mm", sz[0], sz[1], sz[2])).color(theme::MUTED));
            ui.label(RichText::new("X across the belt · Y along it · Z up").size(11.0).color(theme::MUTED));
            ui.add_space(6.0);
            egui::Grid::new("place").num_columns(2).spacing(egui::vec2(10.0, 6.0)).show(ui, |ui| {
                ui.label(RichText::new("Position X").color(theme::SOFT));
                let r = ui.add_sized([110.0, 26.0], egui::DragValue::new(&mut o.pos[0]).speed(0.5).suffix(" mm"));
                checkpoint |= r.drag_started() || r.gained_focus();
                moved |= r.changed();
                ui.end_row();
                ui.label(RichText::new("Position Y").color(theme::SOFT));
                let r = ui.add_sized([110.0, 26.0], egui::DragValue::new(&mut o.pos[1]).speed(0.5).range(0.0..=100000.0).suffix(" mm"));
                checkpoint |= r.drag_started() || r.gained_focus();
                moved |= r.changed();
                ui.end_row();
                ui.label(RichText::new("Scale").color(theme::SOFT));
                let r = ui.add_sized([110.0, 26.0], egui::DragValue::new(&mut o.scale_pct).range(1.0..=2000.0).speed(0.5).suffix(" %"));
                checkpoint |= r.drag_started() || r.gained_focus();
                moved |= r.changed();
                ui.end_row();
            });
        }
        if checkpoint {
            self.checkpoint_coalesced();
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Rotate").color(theme::SOFT));
            for (axis, name) in [(0usize, "X"), (1, "Y"), (2, "Z")] {
                if ui.button(format!("{name} 90°")).on_hover_text(format!("Turn 90° around {name}")).clicked() {
                    self.checkpoint();
                    self.objects[k].ops.push(Op::Rotate(axis, 90.0));
                    moved = true;
                }
            }
        });
        if moved {
            self.objects[k].rebuild();
            self.after_plate_change();
        }
        ui.add_space(6.0);
        let mut act = None;
        if ui
            .add(egui::Button::new("Auto orient").min_size(egui::vec2(ui.available_width(), 30.0)))
            .on_hover_text("Turn it the way that needs the least support on the belt, with a good footing")
            .clicked()
        {
            act = Some("Auto orient");
        }
        ui.add_space(6.0);
        // (Measured out here: inside the grid the width is that of a cell.)
        let w = (ui.available_width() - 6.0) / 2.0;
        egui::Grid::new("actions").num_columns(2).spacing(egui::vec2(6.0, 6.0)).show(ui, |ui| {
            for (i, (a, tip)) in [
                ("Lay flat", "Put the biggest flat face on the belt"),
                ("Along belt", "Turn the longest side to run along the belt"),
                ("Duplicate", "Add a copy behind the plate (Ctrl+D)"),
                ("Reset", "Undo rotations and scaling"),
            ]
            .iter()
            .enumerate()
            {
                if ui.add(egui::Button::new(*a).min_size(egui::vec2(w, 30.0))).on_hover_text(*tip).clicked() {
                    act = Some(*a);
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
        match act {
            Some("Auto orient") => self.auto_orient(k),
            Some("Lay flat") => self.lay_flat(k),
            Some("Along belt") => self.along_belt(k),
            Some("Duplicate") => self.duplicate_selected(),
            Some("Reset") => {
                self.checkpoint();
                let o = &mut self.objects[k];
                o.ops.clear();
                o.scale_pct = 100.0;
                o.rebuild();
                self.after_plate_change();
            }
            _ => {}
        }
        if let Some(msg) = self.objects.get(k).and_then(|o| o.repaired.clone()) {
            ui.add_space(6.0);
            theme::notice(ui, theme::GOOD_TEXT, theme::GOOD_SOFT, &format!("Repaired on load: {msg}"));
        }
        let Some(_) = self.objects.get(k) else { return };

        // Per-object settings.
        ui.add_space(8.0);
        let open = !self.objects[k].overrides.is_empty();
        let mut ov_changed = false;
        egui::CollapsingHeader::new(sb("Settings for this object").color(theme::TEXT)).default_open(open).show(ui, |ui| {
            let p = self.settings.process.clone();
            let flow = self.settings.material.flow_ratio;
            let ov = &mut self.objects[k].overrides;
            let mut c = false;
            let drag_u = |ui: &mut egui::Ui, x: &mut u32, r: RangeInclusive<u32>| ui.add(egui::DragValue::new(x).range(r)).changed();
            c |= ov_row(ui, "Wall loops", &mut ov.wall_count, p.wall_count, |ui, x| drag_u(ui, x, 1..=20));
            c |= ov_row(ui, "Top layers", &mut ov.top_layers, p.top_layers, |ui, x| drag_u(ui, x, 0..=50));
            c |= ov_row(ui, "Bottom layers", &mut ov.bottom_layers, p.bottom_layers, |ui, x| drag_u(ui, x, 0..=50));
            c |= ov_row(ui, "Infill", &mut ov.infill_density, p.infill_density, |ui, x| {
                let mut pct = *x * 100.0;
                let ch = ui.add(egui::DragValue::new(&mut pct).range(0.0..=100.0).suffix(" %")).changed();
                *x = pct / 100.0;
                ch
            });
            c |= ov_row(ui, "Pattern", &mut ov.infill_pattern, p.infill_pattern, |ui, x| combo_box(ui, "ov_pattern", x, INFILL_OPTS));
            c |= ov_row(ui, "Supports", &mut ov.support_enabled, p.support_enabled, |ui, x| toggle(ui, x));
            c |= ov_row(ui, "Seam", &mut ov.seam, p.seam, |ui, x| combo_box(ui, "ov_seam", x, SEAM_OPTS));
            c |= ov_row(ui, "Scarf seam", &mut ov.scarf_seam, p.scarf_seam, |ui, x| toggle(ui, x));
            c |= ov_row(ui, "Ironing", &mut ov.ironing, p.ironing, |ui, x| toggle(ui, x));
            c |= ov_row(ui, "Wavy infill", &mut ov.wavy_infill, p.wavy_infill, |ui, x| toggle(ui, x));
            c |= ov_row(ui, "Fuzzy skin", &mut ov.fuzzy_skin, p.fuzzy_skin, |ui, x| toggle(ui, x));
            c |= ov_row(ui, "Flow ratio", &mut ov.flow_ratio, flow, |ui, x| ui.add(egui::DragValue::new(x).range(0.5..=1.5).speed(0.005).max_decimals(3)).changed());
            ui.label(RichText::new("Switched-on settings replace the profile for this object only.").size(11.5).color(theme::MUTED));
            ov_changed = c;
        });
        if ov_changed {
            self.mark_stale();
        }

        // Painting.
        egui::CollapsingHeader::new(sb("Paint").color(theme::TEXT)).default_open(!self.objects[k].paint.is_empty()).show(ui, |ui| {
            ui.label(
                RichText::new(format!(
                    "Paint where supports go or never go, where the seam hides, and heights that print at {:.2} mm.",
                    self.settings.process.painted_layer_height
                ))
                .size(12.0)
                .color(theme::MUTED),
            );
            ui.add_space(4.0);
            let painting = self.tool == Tool::Paint;
            if theme::wide_button(ui, true, if painting { sb("Painting… (V to stop)").color(theme::ACCENT_TEXT) } else { RichText::new("Paint on the model (P)") }).clicked() {
                self.tool = if painting { Tool::Select } else { Tool::Paint };
            }
            ui.columns(2, |c| {
                if theme::wide_button(&mut c[0], true, "Support all undersides").on_hover_text("Paints faces steeper than the overhang threshold").clicked() {
                    self.enforce_downward(k);
                }
                if theme::wide_button(&mut c[1], !self.objects[k].paint.is_empty(), "Clear paint").clicked() {
                    self.clear_paint(k);
                }
            });
        });

        // Cut and split.
        egui::CollapsingHeader::new(sb("Cut & repair").color(theme::TEXT)).default_open(false).show(ui, |ui| {
            let b = self.objects[k].mesh.bounds();
            let cut = &mut self.cut;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Cut along").color(theme::SOFT));
                let mut axis = cut.axis;
                if theme::segmented(ui, &mut axis, &[(0usize, "X"), (1, "Y"), (2, "Z")]) {
                    cut.axis = axis;
                    cut.at = (b.min[axis] + b.max[axis]) * 0.5;
                }
            });
            let (lo, hi) = (b.min[cut.axis], b.max[cut.axis]);
            if cut.at <= lo || cut.at >= hi {
                cut.at = (lo + hi) * 0.5;
            }
            ui.spacing_mut().slider_width = ui.available_width() - 90.0;
            ui.add(egui::Slider::new(&mut cut.at, lo..=hi).suffix(" mm"));
            let mut which = None;
            ui.columns(3, |c| {
                if theme::wide_button(&mut c[0], true, "Cut").on_hover_text("Split in two with a flat cap on each part").clicked() {
                    which = Some(0);
                }
                if theme::wide_button(&mut c[1], true, "Split").on_hover_text("Separate pieces that don't touch").clicked() {
                    which = Some(1);
                }
                if theme::wide_button(&mut c[2], true, "Repair").on_hover_text("Fix flipped faces, holes and duplicates").clicked() {
                    which = Some(2);
                }
            });
            match which {
                Some(0) => self.cut_selected(k),
                Some(1) => self.split_selected(k),
                Some(2) => self.repair_selected(k),
                _ => {}
            }
        });

        // Belt production.
        egui::CollapsingHeader::new(sb("Batch printing").color(theme::TEXT)).default_open(self.settings.process.copies > 1).show(ui, |ui| {
            let p = &mut self.settings.process;
            let mut c = false;
            c |= row(ui, "Copies of the plate", |ui| ui.add_sized([90.0, 26.0], egui::DragValue::new(&mut p.copies).range(1..=500)).changed());
            c |= row(ui, "Gap between copies", |ui| ui.add_sized([90.0, 26.0], egui::DragValue::new(&mut p.copy_gap).range(0.0..=200.0).speed(0.5).suffix(" mm")).changed());
            ui.label(RichText::new("Copies print one after another down the belt; the belt never runs out.").size(11.5).color(theme::MUTED));
            if c {
                self.mark_stale();
                self.belt_dirty = true;
            }
        });

        egui::CollapsingHeader::new(sb("Belt tips").color(theme::TEXT)).default_open(false).show(ui, |ui| {
            for t in [
                "Lay long parts along Y: the belt has no length limit.",
                "The face towards the nozzle prints as a 45° overhang and needs no support.",
                "Ceilings that run along the belt print without support; only their leading edge needs it.",
                "Small belt contact? Turn on mouse ears under Belt grip.",
            ] {
                ui.label(RichText::new(format!("•  {t}")).size(12.0).color(theme::SOFT));
            }
        });
    }

    // ------------------------------------------------------------ right panel

    pub(crate) fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.to_toml();
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let w = ui.available_width() - 40.0;
            ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search settings").desired_width(w).margin(Margin::symmetric(10, 6)));
            ui.menu_button(RichText::new("···").color(theme::MUTED), |ui| {
                if ui.button("Import profile…").clicked() {
                    ui.close();
                    let picked = FileDialog::new().add_filter("Profile", &["toml"]).pick_file();
                    if let Err(e) = &picked {
                        self.error(e.clone());
                    }
                    if let Ok(Some(p)) = picked {
                        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| Settings::from_toml(&t).map_err(|e| e.to_string())) {
                            Ok(mut s) => {
                                // A profile picked here brings its G-code, but not where uploads go.
                                if !self.settings.printer.moonraker_host.is_empty() {
                                    s.keep_machine(&self.settings.printer, false);
                                }
                                let gcode = |s: &Settings| (s.printer.start_gcode.clone(), s.printer.end_gcode.clone());
                                let changed = gcode(&s) != gcode(&self.settings);
                                self.settings = s;
                                if changed {
                                    self.toast(format!("Loaded {}. It changes the start and end G-code: check them in Printer setup", file_name(&p)), Tone::Warn);
                                } else {
                                    self.toast(format!("Loaded {}", file_name(&p)), Tone::Good);
                                }
                            }
                            Err(e) => self.error(format!("Couldn't load the profile: {e}")),
                        }
                    }
                }
                if ui.button("Export profile…").clicked() {
                    ui.close();
                    let picked = FileDialog::new().add_filter("Profile", &["toml"]).set_file_name("cr30-profile.toml").save_file();
                    if let Err(e) = &picked {
                        self.error(e.clone());
                    }
                    if let Ok(Some(p)) = picked {
                        match std::fs::write(&p, self.settings.to_toml()) {
                            Ok(_) => self.toast(format!("Saved {}", file_name(&p)), Tone::Good),
                            Err(e) => self.error(e.to_string()),
                        }
                    }
                }
                ui.separator();
                if ui.button("Reset everything to defaults").clicked() {
                    ui.close();
                    let host = self.settings.printer.moonraker_host.clone();
                    self.settings = Settings::default();
                    self.settings.printer.moonraker_host = host;
                    self.toast("Settings are back to the defaults", Tone::Info);
                }
            });
        });
        ui.add_space(8.0);
        let q = self.search.trim().to_lowercase();

        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            if q.is_empty() {
                self.profile_cards(ui);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    theme::caps(ui, "Process");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        theme::segmented(ui, &mut self.advanced, &[(false, "Simple"), (true, "Advanced")]);
                    });
                });
                ui.add_space(4.0);
            }
            let mut f = Form { q: q.clone(), pending: None };
            if q.is_empty() && !self.advanced {
                self.simple_settings(ui, &mut f);
            } else {
                let test = self.advanced_settings(ui, &mut f);
                if test {
                    self.test_connection(&ctx);
                }
                if !q.is_empty() {
                    ui.add_space(10.0);
                    ui.label(RichText::new("Clear the search to see every setting.").size(11.5).color(theme::MUTED));
                }
            }

            if let Some(r) = &self.result {
                ui.add_space(14.0);
                let st = &r.stats;
                let stale = self.result_stale;
                let clicked = theme::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        theme::caps(ui, "Last slice");
                        if stale {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| theme::pill(ui, "out of date", theme::WARN, theme::WARN_SOFT));
                        }
                    });
                    ui.label(sb(fmt_time(st.time_s)).size(22.0).color(Color32::WHITE));
                    ui.label(RichText::new(format!("{:.1} g · {:.1} m · belt {:.0} mm", st.filament_g, st.filament_mm / 1000.0, st.belt_length_mm)).size(12.0).color(theme::MUTED));
                    ui.add_space(2.0);
                    ui.link("Open the preview").clicked()
                });
                if clicked {
                    self.view = View::Preview;
                }
            }
        });
        if self.settings.to_toml() != before {
            self.mark_stale();
            self.belt_dirty = true;
        }
    }

    /// Printer and filament cards and the quality tiles.
    fn profile_cards(&mut self, ui: &mut egui::Ui) {
        let setup = theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Printer").size(11.5).color(theme::MUTED));
                    ui.label(sb(if self.host().is_empty() { "CR-30" } else { "CR-30 · Sonic Pad" }).color(theme::TEXT));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui.link("Set up");
                    let fw = match self.settings.printer.firmware {
                        Firmware::Klipper => "Klipper",
                        Firmware::Marlin => "Marlin",
                    };
                    theme::pill(ui, fw, theme::SOFT, theme::HOVER);
                    r.clicked()
                })
                .inner
            })
            .inner
        });
        if setup {
            self.setup_open = true;
        }
        ui.add_space(6.0);
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Filament").size(11.5).color(theme::MUTED));
                    egui::ComboBox::from_id_salt("material").selected_text(sb(self.settings.material.name.clone())).width(170.0).show_ui(ui, |ui| {
                        for m in MaterialSettings::presets_for(self.settings.printer.bowden) {
                            let name = m.name.clone();
                            if ui.selectable_label(self.settings.material.name == name, &name).clicked() {
                                self.settings.material = m;
                            }
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(theme::mono(format!("{:.0}°", self.settings.material.nozzle_temp)).color(theme::SOFT));
                });
            });
            if self.settings.material.needs_enclosure() {
                ui.label(RichText::new("ABS and ASA need an enclosure to stop warping.").size(11.5).color(theme::WARN));
            }
            if self.settings.printer.bowden && self.settings.material.struggles_in_bowden() {
                ui.label(RichText::new("TPU buckles in a Bowden tube: print it slowly.").size(11.5).color(theme::WARN));
            }
        });
        ui.add_space(12.0);
        theme::caps(ui, "Quality");
        ui.add_space(2.0);
        let presets = ProcessSettings::presets();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let w = (ui.available_width() - 12.0) / 3.0;
            for preset in presets {
                let title = preset.name.split_whitespace().nth(1).unwrap_or(&preset.name).to_string();
                let title = if title == "Fine" { "Detail".to_string() } else { title };
                let sub = format!("{:.2} mm", preset.layer_height);
                let on = self.settings.process.name == preset.name;
                if theme::tile(ui, on, &title, &sub, egui::vec2(w, 54.0)).on_hover_text(preset.name.clone()).clicked() && !on {
                    let p = &self.settings.process;
                    let (copies, gap, sup, style, brim) = (p.copies, p.copy_gap, p.support_enabled, p.support_style, p.brim_type);
                    self.settings.process = preset;
                    let p = &mut self.settings.process;
                    p.copies = copies;
                    p.copy_gap = gap;
                    p.support_enabled = sup;
                    p.support_style = style;
                    p.brim_type = brim;
                }
            }
        });
    }

    fn simple_settings(&mut self, ui: &mut egui::Ui, f: &mut Form) {
        let s = &mut self.settings;
        let p = &mut s.process;
        theme::card(ui, |ui| {
            f.int(ui, "Walls", &mut p.wall_count, 1..=20);
            f.pct(ui, "Infill", &mut p.infill_density, 0.0..=100.0, "%");
            f.combo(ui, "Infill pattern", &mut p.infill_pattern, INFILL_OPTS);
            ui.separator();
            f.check(ui, "Supports", &mut p.support_enabled, "");
            if p.support_enabled {
                f.combo(ui, "Support style", &mut p.support_style, &[(SupportStyle::Tree, "Tree"), (SupportStyle::Grid, "Grid")]);
            }
            f.combo(ui, "Belt grip", &mut p.brim_type, &[(BrimType::None, "None"), (BrimType::MouseEars, "Mouse ears"), (BrimType::Outer, "Brim")]);
            ui.separator();
            let mut seam = if p.scarf_seam { 1 } else { 0 };
            if f.combo(ui, "Seam", &mut seam, &[(0, "Hidden in corners"), (1, "Scarf (invisible)")]) {
                p.scarf_seam = seam == 1;
            }
            f.check(ui, "Ironing", &mut p.ironing, "");
            f.check(ui, "Adaptive layers", &mut p.adaptive_layers, "");
            f.check(ui, "Variable-width walls", &mut p.variable_width, "");
        });
        ui.add_space(6.0);
        ui.label(RichText::new("Switch to Advanced for speeds, cooling, supports, the printer and more.").size(11.5).color(theme::MUTED));
    }

    /// Every setting, in sections. Returns true when Test connection was pressed.
    fn advanced_settings(&mut self, ui: &mut egui::Ui, f: &mut Form) -> bool {
        let s = &mut self.settings;
        f.section(ui, "Quality", true, |ui, f| {
            let p = &mut s.process;
            f.num(ui, "Layer height", &mut p.layer_height, 0.04..=0.4, 0.01, "mm");
            f.check(ui, "Adaptive layer height", &mut p.adaptive_layers, "");
            if p.adaptive_layers {
                f.num(ui, "Thinnest layer", &mut p.adaptive_min_height, 0.04..=0.3, 0.01, "mm");
                f.num(ui, "Thickest layer", &mut p.adaptive_max_height, 0.08..=0.4, 0.01, "mm");
                f.num(ui, "Max step on slopes", &mut p.adaptive_max_cusp, 0.02..=0.4, 0.005, "mm");
            }
            f.num(ui, "Line width", &mut p.line_width, 0.2..=1.0, 0.01, "mm");
            f.num(ui, "Outer wall width", &mut p.outer_wall_width, 0.2..=1.0, 0.01, "mm");
            f.num(ui, "First layer width", &mut p.first_layer_width, 0.2..=1.0, 0.01, "mm");
            f.combo(ui, "Seam position", &mut p.seam, SEAM_OPTS);
            f.check(ui, "Scarf seam", &mut p.scarf_seam, "");
            if p.scarf_seam {
                f.num(ui, "Scarf length", &mut p.scarf_length, 1.0..=50.0, 0.5, "mm");
                f.pct(ui, "Scarf start flow", &mut p.scarf_start_height, 0.0..=90.0, "% of full");
                f.int(ui, "Scarf steps", &mut p.scarf_steps, 2..=50);
            }
            f.check(ui, "Ironing", &mut p.ironing, "");
            f.num(ui, "Painted fine layers", &mut p.painted_layer_height, 0.04..=0.3, 0.01, "mm");
        });
        f.section(ui, "Walls & shells", true, |ui, f| {
            let p = &mut s.process;
            f.int(ui, "Wall loops", &mut p.wall_count, 1..=20);
            f.combo(ui, "Wall order", &mut p.wall_order, &[(WallOrder::InnerOuterInner, "Inner/Outer/Inner"), (WallOrder::InnerOuter, "Inner > Outer"), (WallOrder::OuterInner, "Outer > Inner")]);
            f.int(ui, "Top layers", &mut p.top_layers, 0..=50);
            f.int(ui, "Bottom layers", &mut p.bottom_layers, 0..=50);
            f.num(ui, "Belt floor thickness", &mut p.belt_floor_thickness, 0.0..=5.0, 0.05, "mm");
            f.check(ui, "Gap fill", &mut p.gap_fill, "");
            f.check(ui, "Thin walls", &mut p.thin_walls, "");
            f.check(ui, "Variable-width walls", &mut p.variable_width, "Line count follows the wall's thickness and each line widens or narrows to fill it (Arachne-style).");
            if p.variable_width {
                f.num(ui, "Narrowest line", &mut p.min_line_width, 0.05..=0.6, 0.01, "mm");
                f.pct(ui, "Widest line", &mut p.max_line_width_factor, 100.0..=250.0, "% of width");
            }
        });
        f.section(ui, "Infill", true, |ui, f| {
            let p = &mut s.process;
            f.pct(ui, "Infill density", &mut p.infill_density, 0.0..=100.0, "%");
            f.combo(ui, "Infill pattern", &mut p.infill_pattern, INFILL_OPTS);
            f.check(ui, "Wavy infill", &mut p.wavy_infill, "");
            if p.wavy_infill {
                f.pct(ui, "Wave height", &mut p.wavy_infill_amplitude, 0.0..=50.0, "% of layer");
                f.num(ui, "Wave length", &mut p.wavy_infill_wavelength, 4.0..=40.0, 0.5, "mm");
                f.note(ui, "The belt rides back and forth under the infill so layers nest together. Those lines slow down to stay within the belt's 5 mm/s.");
            }
            if p.infill_pattern == InfillPattern::Lightning {
                f.num(ui, "Lightning branch angle", &mut p.lightning_angle, 10.0..=80.0, 1.0, "°");
                f.note(ui, "Lightning only holds up top surfaces: use it for looks, not strength.");
            }
            f.pct(ui, "Infill wall overlap", &mut p.infill_wall_overlap, 0.0..=50.0, "%");
        });
        f.section(ui, "Supports", false, |ui, f| {
            let p = &mut s.process;
            f.check(ui, "Belt supports", &mut p.support_enabled, "");
            f.combo(ui, "Support style", &mut p.support_style, &[(SupportStyle::Tree, "Tree (easy removal)"), (SupportStyle::Grid, "Grid (sturdy)")]);
            f.num(ui, "Overhang threshold", &mut p.support_angle, 10.0..=89.0, 1.0, "°");
            f.pct(ui, "Support density", &mut p.support_density, 5.0..=100.0, "%");
            f.num(ui, "Support XY distance", &mut p.support_xy_gap, 0.1..=3.0, 0.05, "mm");
            f.int(ui, "Interface layers", &mut p.support_interface_layers, 0..=10);
            f.num(ui, "No support in gaps up to", &mut p.support_skip_gap, 0.0..=20.0, 0.5, "mm");
            if p.support_skip_gap > 0.0 {
                f.note(ui, "Hole ceilings and gaps this close above the model print without support: it would stand inside them and be hard to get out. 5-7 mm suits bolt holes.");
            }
            if p.support_style == SupportStyle::Tree {
                f.num(ui, "Branch tip diameter", &mut p.tree_tip_diameter, 0.4..=5.0, 0.1, "mm");
                f.num(ui, "Max trunk diameter", &mut p.tree_max_diameter, 1.0..=30.0, 0.5, "mm");
                f.num(ui, "Max branch lean", &mut p.tree_branch_angle, 0.0..=70.0, 1.0, "°");
                f.num(ui, "Tip spacing", &mut p.tree_tip_spacing, 1.0..=10.0, 0.1, "mm");
            }
            f.note(ui, "Supports stand straight up from the belt (or from the model's floor inside a cavity), and print before the part reaches them.");
        });
        f.section(ui, "Belt grip", false, |ui, f| {
            let p = &mut s.process;
            f.combo(ui, "Brim type", &mut p.brim_type, &[(BrimType::None, "None"), (BrimType::Outer, "Brim"), (BrimType::MouseEars, "Mouse ears")]);
            match p.brim_type {
                BrimType::Outer => {
                    f.num(ui, "Brim width", &mut p.brim_width, 1.0..=30.0, 0.5, "mm");
                }
                BrimType::MouseEars => {
                    f.num(ui, "Ear diameter", &mut p.ear_diameter, 3.0..=40.0, 0.5, "mm");
                }
                BrimType::None => {}
            }
            if p.brim_type != BrimType::None {
                f.num(ui, "Brim gap to part", &mut p.brim_gap, 0.0..=1.0, 0.05, "mm");
            }
        });
        f.section(ui, "Bridges & overhangs", false, |ui, f| {
            let p = &mut s.process;
            f.check(ui, "Detect bridges", &mut p.bridge_detection, "");
            f.num(ui, "Bridge speed", &mut p.bridge_speed, 5.0..=200.0, 1.0, "mm/s");
            f.pct(ui, "Bridge flow", &mut p.bridge_flow, 50.0..=150.0, "%");
            f.num(ui, "Overhang wall speed", &mut p.overhang_speed, 5.0..=200.0, 1.0, "mm/s");
        });
        f.section(ui, "Surface", false, |ui, f| {
            let p = &mut s.process;
            f.check(ui, "Fuzzy skin", &mut p.fuzzy_skin, "");
            if p.fuzzy_skin {
                f.num(ui, "Fuzzy thickness", &mut p.fuzzy_thickness, 0.05..=1.5, 0.01, "mm");
                f.num(ui, "Fuzzy point distance", &mut p.fuzzy_point_distance, 0.1..=5.0, 0.05, "mm");
            }
        });
        f.section(ui, "Speed", false, |ui, f| {
            let p = &mut s.process;
            f.num(ui, "Outer wall speed", &mut p.outer_wall_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Inner wall speed", &mut p.inner_wall_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Sparse infill speed", &mut p.infill_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Solid infill speed", &mut p.solid_infill_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Top surface speed", &mut p.top_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Gap fill speed", &mut p.gap_fill_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Support speed", &mut p.support_speed, 5.0..=500.0, 1.0, "mm/s");
            f.num(ui, "Initial layers speed", &mut p.initial_layer_speed, 5.0..=200.0, 1.0, "mm/s");
            f.num(ui, "Belt contact speed", &mut p.belt_contact_speed, 5.0..=200.0, 1.0, "mm/s");
            f.num(ui, "Small perimeter speed", &mut p.small_perimeter_speed, 5.0..=200.0, 1.0, "mm/s");
            f.num(ui, "Travel speed", &mut s.printer.travel_speed, 10.0..=600.0, 1.0, "mm/s");
            f.note(ui, "Speeds are capped by the filament's max volumetric flow.");
        });
        f.section(ui, "Acceleration", false, |ui, f| {
            let p = &mut s.process;
            f.num(ui, "Outer wall acceleration", &mut p.outer_wall_accel, 100.0..=20000.0, 50.0, "mm/s²");
            f.num(ui, "Inner wall acceleration", &mut p.inner_wall_accel, 100.0..=20000.0, 50.0, "mm/s²");
            f.num(ui, "Infill acceleration", &mut p.infill_accel, 100.0..=20000.0, 50.0, "mm/s²");
            f.num(ui, "Top surface acceleration", &mut p.top_accel, 100.0..=20000.0, 50.0, "mm/s²");
            f.num(ui, "Initial layers acceleration", &mut p.initial_layer_accel, 100.0..=20000.0, 50.0, "mm/s²");
            f.num(ui, "Travel acceleration", &mut s.printer.travel_accel, 100.0..=20000.0, 50.0, "mm/s²");
        });
        f.section(ui, "Cooling", false, |ui, f| {
            let m = &mut s.material;
            f.num(ui, "Fan min", &mut m.fan_min, 0.0..=100.0, 1.0, "%");
            f.num(ui, "Fan max", &mut m.fan_max, 0.0..=100.0, 1.0, "%");
            f.num(ui, "Full fan below layer time", &mut m.full_fan_layer_time, 0.0..=120.0, 1.0, "s");
            f.num(ui, "Slow down below layer time", &mut m.min_layer_time, 0.0..=60.0, 0.5, "s");
            f.num(ui, "Overhang wall fan", &mut m.overhang_fan, 0.0..=100.0, 1.0, "%");
            f.num(ui, "Bridge fan", &mut m.bridge_fan, 0.0..=100.0, 1.0, "%");
            f.num(ui, "Support interface fan", &mut m.support_interface_fan, 0.0..=100.0, 1.0, "%");
            f.int(ui, "Fan off for first layers", &mut m.fan_off_first_layers, 0..=20);
        });
        f.section(ui, "Filament", false, |ui, f| {
            let m = &mut s.material;
            if f.hit(ui, "Filament name") {
                row(ui, "Filament name", |ui| ui.add(egui::TextEdit::singleline(&mut m.name).desired_width(150.0)).changed());
            }
            f.num(ui, "Nozzle temperature", &mut m.nozzle_temp, 150.0..=300.0, 1.0, "°C");
            f.num(ui, "First layers temperature", &mut m.first_layer_nozzle_temp, 150.0..=300.0, 1.0, "°C");
            f.num(ui, "Belt temperature", &mut m.bed_temp, 0.0..=110.0, 1.0, "°C");
            f.num(ui, "Max volumetric flow", &mut m.max_volumetric_flow, 1.0..=60.0, 0.5, "mm³/s");
            f.num(ui, "Flow ratio", &mut m.flow_ratio, 0.5..=1.5, 0.005, "");
            f.num(ui, "Pressure advance", &mut m.pressure_advance, 0.0..=1.0, 0.001, "");
            f.num(ui, "Filament density", &mut m.density, 0.5..=3.0, 0.01, "g/cm³");
            f.num(ui, "Filament cost", &mut m.cost_per_kg, 0.0..=200.0, 0.5, "/kg");
            let mut own = m.retract_length.is_some();
            if f.check(ui, "Own retraction", &mut own, "") {
                m.retract_length = own.then_some(s.printer.retract_length);
                m.retract_speed = own.then_some(s.printer.retract_speed);
            }
            if let (Some(l), Some(v)) = (m.retract_length.as_mut(), m.retract_speed.as_mut()) {
                f.num(ui, "Filament retraction length", l, 0.0..=10.0, 0.05, "mm");
                f.num(ui, "Filament retraction speed", v, 5.0..=150.0, 1.0, "mm/s");
            }
            f.note(ui, "Hardened and steel nozzles pass heat less well than brass: keep max flow conservative and temperatures a little higher.");
        });
        let mut test = false;
        f.section(ui, "Printer", false, |ui, f| {
            let pr = &mut s.printer;
            let fw_before = pr.firmware;
            f.combo(ui, "Firmware", &mut pr.firmware, &[(Firmware::Klipper, "Klipper (Sonic Pad)"), (Firmware::Marlin, "Marlin (stock)")]);
            if pr.firmware != fw_before {
                pr.start_gcode = match pr.firmware {
                    Firmware::Klipper => DEFAULT_START_KLIPPER.into(),
                    Firmware::Marlin => DEFAULT_START_MARLIN.into(),
                };
            }
            if f.hit(ui, "Sonic Pad IP address") {
                row(ui, "Sonic Pad IP address", |ui| ui.add(egui::TextEdit::singleline(&mut pr.moonraker_host).hint_text("192.168.1.50").desired_width(140.0)).changed());
                if f.q.is_empty() {
                    test = ui.button("Test connection").clicked();
                }
            }
            f.num(ui, "Belt width (X)", &mut pr.bed_width, 50.0..=500.0, 1.0, "mm");
            f.num(ui, "Gantry travel (Y)", &mut pr.gantry_travel, 50.0..=500.0, 1.0, "mm");
            f.num(ui, "Gantry angle", &mut pr.gantry_angle, 15.0..=75.0, 0.5, "°");
            let mut reversed = pr.belt_direction < 0.0;
            if f.check(ui, "Reverse belt direction", &mut reversed, "") {
                pr.belt_direction = if reversed { -1.0 } else { 1.0 };
            }
            f.num(ui, "Belt scale", &mut pr.belt_scale, 0.1..=10.0, 0.001, "");
            if f.hit(ui, "Belt levelling") {
                ui.collapsing(format!("Belt levelling ({} points)", pr.belt_level.len()), |ui| {
                    ui.label("If the belt isn't level across its width: at each point, the gantry height (Y) where the nozzle just touches the belt. Every move is raised to follow it. Leave empty for a level belt, and redo it after levelling the belt by hand.");
                    let mut remove = None;
                    for (i, p) in pr.belt_level.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label("X");
                            ui.add(egui::DragValue::new(&mut p[0]).speed(1.0).range(0.0..=500.0).suffix(" mm"));
                            ui.label("touches at Y");
                            ui.add(egui::DragValue::new(&mut p[1]).speed(0.01).range(-5.0..=10.0).max_decimals(3).suffix(" mm"));
                            if ui.small_button("✕").on_hover_text("Remove this point").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        pr.belt_level.remove(i);
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Add point").clicked() {
                            let x = pr.belt_level.iter().map(|p| p[0]).fold(f64::NAN, f64::max);
                            let x = if x.is_nan() { 15.0 } else { (x + 50.0).min(pr.bed_width - 10.0) };
                            pr.belt_level.push([x, 0.0]);
                        }
                        if !pr.belt_level.is_empty() && ui.button("Clear (belt is level)").clicked() {
                            pr.belt_level.clear();
                        }
                    });
                });
            }
            f.num(ui, "Nozzle diameter", &mut pr.nozzle_diameter, 0.1..=1.2, 0.05, "mm");
            f.num(ui, "Max acceleration", &mut pr.max_accel, 100.0..=30000.0, 100.0, "mm/s²");
            f.num(ui, "Max speed", &mut pr.max_speed, 10.0..=1000.0, 5.0, "mm/s");
            f.num(ui, "Square corner velocity", &mut pr.square_corner_velocity, 1.0..=30.0, 0.5, "mm/s");
            if f.check(ui, "Bowden extruder", &mut pr.bowden, "Motor on the frame, filament through a tube (stock CR-30).") {
                // Switching changes how far the filament has to be pulled back.
                (pr.retract_length, pr.retract_speed) = PrinterSettings::default_retraction(pr.bowden);
            }
            f.num(ui, "Retraction length", &mut pr.retract_length, 0.0..=10.0, 0.05, "mm");
            f.num(ui, "Retraction speed", &mut pr.retract_speed, 5.0..=150.0, 1.0, "mm/s");
            f.num(ui, "Wipe distance", &mut pr.wipe_distance, 0.0..=5.0, 0.1, "mm");
            f.check(ui, "Arc fitting (G2/G3)", &mut pr.arc_fitting, "");
            if pr.arc_fitting {
                f.num(ui, "Arc tolerance", &mut pr.arc_tolerance, 0.005..=0.2, 0.005, "mm");
                if pr.firmware == Firmware::Klipper {
                    f.note(ui, "Add [gcode_arcs] resolution: 0.1 to printer.cfg on the Sonic Pad.");
                }
            }
            if f.hit(ui, "Start G-code") {
                ui.collapsing("Start G-code", |ui| {
                    ui.add(egui::TextEdit::multiline(&mut pr.start_gcode).code_editor().desired_rows(10).desired_width(f32::INFINITY));
                });
            }
            if f.hit(ui, "End G-code") {
                ui.collapsing("End G-code", |ui| {
                    ui.add(egui::TextEdit::multiline(&mut pr.end_gcode).code_editor().desired_rows(8).desired_width(f32::INFINITY));
                });
            }
        });
        test
    }

    // ------------------------------------------------------------ start screen

    pub(crate) fn start_screen(&mut self, ui: &mut egui::Ui) {
        let w = 760.0f32.min(ui.available_width() - 40.0);
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.08).clamp(20.0, 70.0));
                theme::logo(ui, 56.0);
                ui.add_space(10.0);
                ui.label(sb("Start a new print").size(28.0).color(Color32::WHITE));
                ui.label(RichText::new("Open a model, or drop STL, 3MF, OBJ and G-code files anywhere in this window.").color(theme::MUTED));
                ui.add_space(22.0);
            });
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - w) * 0.5).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let cw = (w - 30.0) / 4.0;
                        let cards = [
                            ("Open a model", "STL, OBJ or 3MF project", true),
                            ("Preview G-code", "From any slicer", false),
                            ("Calibrate", "Five quick tests", false),
                            ("Try a sample", "A 250 mm bar", false),
                        ];
                        for (i, (title, sub, main)) in cards.iter().enumerate() {
                            if start_card(ui, title, sub, *main, cw).clicked() {
                                match i {
                                    0 => self.open_dialog(true),
                                    1 => self.open_gcode_dialog(),
                                    2 => self.view = View::Calibrate,
                                    _ => self.load_sample(),
                                }
                            }
                        }
                    });
                    ui.add_space(24.0);
                    let recent: Vec<_> = self.recent.iter().filter(|p| p.exists()).cloned().collect();
                    let mut open = None;
                    ui.columns(2, |c| {
                        theme::caps(&mut c[0], "Recent");
                        c[0].add_space(2.0);
                        if recent.is_empty() {
                            c[0].label(RichText::new("Files you open show up here.").color(theme::MUTED));
                        }
                        for p in recent.iter().take(6) {
                            let r = c[0].add(
                                egui::Button::new(RichText::new(file_name(p)).color(theme::TEXT))
                                    .fill(Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                    .min_size(egui::vec2(c[0].available_width(), 30.0)),
                            );
                            if r.on_hover_text(p.display().to_string()).clicked() {
                                open = Some(p.clone());
                            }
                        }
                        theme::caps(&mut c[1], "Your printer");
                        c[1].add_space(2.0);
                        let state = self.printer_state();
                        let setup = theme::card(&mut c[1], |ui| {
                            ui.horizontal(|ui| {
                                let (col, text) = match &state {
                                    Some((true, l)) => (theme::GOOD, l.clone()),
                                    Some((false, l)) => (theme::BAD, l.clone()),
                                    None if self.host().is_empty() => (theme::MUTED, "Not connected yet".to_string()),
                                    None => (theme::WARN, "Connecting…".to_string()),
                                };
                                theme::dot(ui, col, 4.0);
                                ui.label(sb("Creality CR-30").color(theme::TEXT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(text).size(12.0).color(theme::MUTED)));
                            });
                            ui.label(
                                RichText::new(format!(
                                    "{} · {} · {:.1} mm nozzle",
                                    match self.settings.printer.firmware {
                                        Firmware::Klipper => "Klipper on Sonic Pad",
                                        Firmware::Marlin => "Stock Marlin",
                                    },
                                    self.settings.material.name,
                                    self.settings.printer.nozzle_diameter
                                ))
                                .size(12.0)
                                .color(theme::MUTED),
                            );
                            ui.add_space(4.0);
                            ui.link(if self.host().is_empty() { "Connect the Sonic Pad" } else { "Printer setup" }).clicked()
                        });
                        if setup {
                            self.setup_open = true;
                        }
                        let done = self.cal.done.len();
                        c[1].add_space(6.0);
                        c[1].label(
                            RichText::new(if done == 0 {
                                "No calibration yet: the Calibrate tab tunes flow, pressure advance and more for your nozzle.".to_string()
                            } else {
                                format!("{done} of 5 calibration tests done.")
                            })
                            .size(12.0)
                            .color(theme::MUTED),
                        );
                    });
                    if let Some(p) = open {
                        self.open_files(vec![p], true);
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------ printer setup

    pub(crate) fn printer_setup_window(&mut self, ctx: &egui::Context) {
        if !self.setup_open {
            return;
        }
        let mut open = true;
        let mut done = false;
        let mut test = false;
        egui::Modal::new(egui::Id::unique("setup")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.horizontal(|ui| {
                theme::logo(ui, 30.0);
                ui.vertical(|ui| {
                    ui.label(sb("Set up your CR-30").size(18.0).color(Color32::WHITE));
                    ui.label(RichText::new("You can change all of this later.").color(theme::MUTED));
                });
            });
            ui.add_space(14.0);
            theme::caps(ui, "Firmware");
            let pr = &mut self.settings.printer;
            let before = pr.firmware;
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 8.0) / 2.0;
                if theme::tile(ui, pr.firmware == Firmware::Klipper, "Klipper", "Sonic Pad", egui::vec2(w, 56.0)).clicked() {
                    pr.firmware = Firmware::Klipper;
                }
                if theme::tile(ui, pr.firmware == Firmware::Marlin, "Marlin", "Stock board", egui::vec2(w, 56.0)).clicked() {
                    pr.firmware = Firmware::Marlin;
                }
            });
            if pr.firmware != before {
                pr.start_gcode = match pr.firmware {
                    Firmware::Klipper => DEFAULT_START_KLIPPER.into(),
                    Firmware::Marlin => DEFAULT_START_MARLIN.into(),
                };
            }
            ui.add_space(12.0);
            theme::caps(ui, "Sonic Pad address");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut pr.moonraker_host).hint_text("e.g. 192.168.1.50").desired_width(300.0).margin(Margin::symmetric(10, 7)));
                test = theme::button(ui, !pr.moonraker_host.trim().is_empty(), "Test").clicked();
            });
            ui.label(RichText::new("On the Sonic Pad: Settings > Network. Leave it empty to only save files.").size(11.5).color(theme::MUTED));
            ui.add_space(12.0);
            theme::caps(ui, "Nozzle");
            ui.horizontal(|ui| {
                ui.label(RichText::new("Diameter").color(theme::SOFT));
                ui.add(egui::DragValue::new(&mut pr.nozzle_diameter).range(0.2..=1.0).speed(0.05).suffix(" mm"));
                ui.add_space(12.0);
                ui.label(RichText::new("Max flow").color(theme::SOFT));
                ui.add(egui::DragValue::new(&mut self.settings.material.max_volumetric_flow).range(2.0..=40.0).speed(0.5).suffix(" mm³/s"));
            });
            ui.label(RichText::new("Stock heater block: keep max flow around 11 mm³/s.").size(11.5).color(theme::MUTED));
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                if theme::primary(ui, true, "  Done  ").clicked() {
                    done = true;
                }
                if ui.add(egui::Button::new(RichText::new("Skip for now").color(theme::MUTED)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).clicked() {
                    open = false;
                }
            });
        });
        if test {
            self.test_connection(ctx);
        }
        if done || !open {
            self.setup_open = false;
            self.monitor = None;
            if done {
                self.toast("Printer settings saved", Tone::Good);
            }
        }
    }
}

/// A big clickable card on the start screen.
fn start_card(ui: &mut egui::Ui, title: &str, sub: &str, main: bool, w: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 96.0), egui::Sense::click());
    let hover = resp.hovered();
    let (fill, stroke) = match (main, hover) {
        (true, _) => (if hover { Color32::from_rgb(0xFF, 0x9B, 0x57) } else { theme::ACCENT }, Stroke::NONE),
        (false, true) => (theme::HOVER, Stroke::new(1.0, Color32::from_rgb(0x3A, 0x40, 0x4C))),
        (false, false) => (theme::RAISED, Stroke::new(1.0, theme::BORDER)),
    };
    let p = ui.painter();
    p.rect(rect, 14.0, fill, stroke, egui::StrokeKind::Inside);
    let (tc, sc) = if main { (theme::ACCENT_INK, theme::ACCENT_INK.gamma_multiply(0.75)) } else { (theme::TEXT, theme::MUTED) };
    p.text(rect.left_bottom() + egui::vec2(14.0, -34.0), egui::Align2::LEFT_BOTTOM, title, egui::FontId::new(15.0, theme::semibold()), tc);
    p.text(rect.left_bottom() + egui::vec2(14.0, -14.0), egui::Align2::LEFT_BOTTOM, sub, egui::FontId::proportional(12.0), sc);
    let _ = group;
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}
