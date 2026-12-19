//! The Calibrate screen: five guided tests, one step at a time.

use crate::app::{App, View};
use crate::theme::{self, sb, Tone};
use cr30_core::calibration::{self, CalibrationKind};
use cr30_core::gcode::fmt_time;
use eframe::egui::{self, Color32, RichText, Stroke};

/// The order the tests are best done in.
const ORDER: [CalibrationKind; 5] =
    [CalibrationKind::BeltAngle, CalibrationKind::Temperature, CalibrationKind::Flow, CalibrationKind::PressureAdvance, CalibrationKind::Retraction];

impl App {
    pub(crate) fn calibrate_steps(&mut self, ui: &mut egui::Ui) {
        theme::caps(ui, "Calibration");
        ui.label(sb(format!("Tune {}", self.settings.material.name)).size(18.0).color(Color32::WHITE));
        ui.label(RichText::new("Do these once per filament and nozzle. Each test takes 15 to 50 minutes.").size(12.0).color(theme::MUTED));
        ui.add_space(12.0);
        let mut pick = None;
        for (i, k) in ORDER.iter().enumerate() {
            let on = self.cal.kind == *k;
            let done = self.cal.done.iter().find(|d| d.0 == *k).map(|d| d.1.clone());
            let resp = egui::Frame::new()
                .fill(if on { theme::ACCENT_SOFT } else { Color32::TRANSPARENT })
                .stroke(if on { Stroke::new(1.0, theme::ACCENT_EDGE) } else { Stroke::NONE })
                .corner_radius(10)
                .inner_margin(egui::Margin::symmetric(10, 9))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::hover());
                        let p = ui.painter();
                        if done.is_some() {
                            p.circle_filled(r.center(), 11.0, theme::GOOD);
                            let c = r.center();
                            p.line_segment([c + egui::vec2(-5.0, 0.5), c + egui::vec2(-1.5, 4.0)], Stroke::new(2.2, theme::ACCENT_INK));
                            p.line_segment([c + egui::vec2(-1.5, 4.0), c + egui::vec2(5.5, -4.0)], Stroke::new(2.2, theme::ACCENT_INK));
                        } else {
                            p.circle_stroke(r.center(), 10.5, Stroke::new(1.5, if on { theme::ACCENT } else { theme::BORDER }));
                            p.text(r.center(), egui::Align2::CENTER_CENTER, format!("{}", i + 1), egui::FontId::new(12.0, theme::semibold()), if on { theme::ACCENT_TEXT } else { theme::MUTED });
                        }
                        ui.label(if on { sb(k.label()).color(Color32::WHITE) } else { RichText::new(k.label()).color(theme::TEXT) });
                        if let Some(v) = &done {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(theme::mono(v.as_str()).color(theme::GOOD_TEXT));
                            });
                        }
                    });
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                pick = Some(*k);
            }
            ui.add_space(2.0);
        }
        if let Some(k) = pick {
            if self.cal.kind != k {
                self.cal.kind = k;
                self.cal.best = self.current_value(k);
                if self.cal.loaded {
                    self.load_calibration(k);
                } else {
                    self.cal.values = calibration::build(k, &self.settings).values;
                }
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(4.0);
            if self.has_stash() || self.cal.loaded {
                let label = if self.has_stash() { "Back to my project" } else { "Leave calibration" };
                if theme::wide_button(ui, true, label).clicked() {
                    self.restore_project();
                }
            }
            if !self.cal.done.is_empty() {
                if ui.add(egui::Button::new(RichText::new("Start over").size(12.0).color(theme::MUTED)).fill(Color32::TRANSPARENT).stroke(Stroke::NONE)).on_hover_text("Clear the ticks (your saved values stay)").clicked() {
                    self.cal.done.clear();
                }
            }
        });
    }

    pub(crate) fn calibrate_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let kind = self.cal.kind;
        if self.cal.values.is_empty() && kind != CalibrationKind::BeltAngle {
            self.cal.values = calibration::build(kind, &self.settings).values;
        }
        let step = ORDER.iter().position(|k| *k == kind).unwrap_or(0) + 1;
        ui.set_max_width(760.0);
        ui.label(RichText::new(format!("Step {step} of 5")).color(theme::ACCENT_TEXT));
        ui.label(sb(kind.label()).size(28.0).color(Color32::WHITE));
        ui.label(RichText::new(kind.summary()).size(14.0).color(theme::SOFT));
        ui.add_space(16.0);

        // Variants.
        if kind != CalibrationKind::BeltAngle && !self.cal.values.is_empty() {
            let values = self.cal.values.clone();
            let cur = self.current_value(kind);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                let n = values.len().min(8) as f32;
                let w = ((ui.available_width() - 8.0 * (n - 1.0)) / n).clamp(70.0, 110.0);
                for v in &values {
                    let on = (self.cal.best - v).abs() < 1e-6;
                    let sub = if (cur - v).abs() < 1e-6 { "now" } else { "" };
                    if theme::tile(ui, on, &kind.format_value(*v), sub, egui::vec2(w, 58.0)).on_hover_text("Pick this one if it printed best").clicked() {
                        self.cal.best = *v;
                    }
                }
            });
            ui.label(RichText::new(order_hint(kind)).size(12.0).color(theme::MUTED));
            ui.add_space(16.0);
        }

        // 1. Print it.
        theme::card(ui, |ui| {
            ui.label(sb("1 · Print it").color(theme::TEXT));
            ui.add_space(4.0);
            if !self.cal.loaded || self.cal.kind != kind {
                ui.label(RichText::new("This puts the test on the plate. Your models are kept and come back afterwards.").size(12.5).color(theme::MUTED));
                ui.add_space(6.0);
                if theme::primary(ui, true, "Load the test").clicked() {
                    self.load_calibration(kind);
                }
                return;
            }
            if let Some(job) = &self.job {
                let (f, msg) = job.progress.lock().unwrap().clone();
                ui.label(RichText::new(format!("{msg}…")).color(theme::SOFT));
                theme::bar(ui, f, 6.0, theme::ACCENT);
                return;
            }
            match &self.result {
                Some(r) if !self.result_stale => {
                    ui.label(RichText::new(format!("{} · {:.1} g", fmt_time(r.stats.time_s), r.stats.filament_g)).color(theme::SOFT));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if theme::primary(ui, true, "Print test now").clicked() {
                            self.send_to_printer(&ctx, true);
                        }
                        if theme::button(ui, true, "Save G-code").clicked() {
                            self.save_gcode();
                        }
                        if theme::button(ui, true, "See it in 3D").clicked() {
                            self.view = View::Preview;
                        }
                    });
                }
                _ => {
                    ui.label(RichText::new("The test is on the plate. Slice it to print.").size(12.5).color(theme::MUTED));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if theme::primary(ui, true, "Slice and print").on_hover_text("Slice, upload to the Sonic Pad and start").clicked() {
                            self.send_after_slice = !self.host().is_empty();
                            self.start_slice(&ctx);
                        }
                        if theme::button(ui, true, "Slice only").clicked() {
                            self.start_slice(&ctx);
                        }
                        if theme::button(ui, true, "See it on the plate").clicked() {
                            self.view = View::Prepare;
                        }
                    });
                }
            }
        });
        ui.add_space(12.0);

        // 2. Save the result.
        let mut applied: Option<String> = None;
        theme::card(ui, |ui| {
            ui.label(sb("2 · Save the result").color(theme::TEXT));
            ui.add_space(4.0);
            let s = &mut self.settings;
            let cal = &mut self.cal;
            if kind == CalibrationKind::BeltAngle {
                ui.label(RichText::new("Measure the printed frame with calipers.").size(12.5).color(theme::MUTED));
                egui::Grid::new("belt").num_columns(2).spacing(egui::vec2(12.0, 6.0)).show(ui, |ui| {
                    ui.label(RichText::new("d1: front-bottom to back-top corner").color(theme::SOFT));
                    ui.add(egui::DragValue::new(&mut cal.d1).speed(0.01).suffix(" mm"));
                    ui.end_row();
                    ui.label(RichText::new("d2: back-bottom to front-top corner").color(theme::SOFT));
                    ui.add(egui::DragValue::new(&mut cal.d2).speed(0.01).suffix(" mm"));
                    ui.end_row();
                    ui.label(RichText::new("L: bottom edge along the belt").color(theme::SOFT));
                    ui.add(egui::DragValue::new(&mut cal.measured_len).speed(0.01).suffix(" mm"));
                    ui.end_row();
                });
                let angle = (calibration::gantry_angle_from_diagonals(s.printer.gantry_angle, 40.0, 40.0, cal.d1, cal.d2) * 100.0).round() / 100.0;
                let scale = (calibration::belt_scale_from_length(s.printer.belt_scale, 40.0, cal.measured_len) * 10000.0).round() / 10000.0;
                ui.add_space(6.0);
                ui.label(RichText::new(format!("Gantry angle {:.2}° → {angle:.2}°    Belt scale {:.4} → {scale:.4}", s.printer.gantry_angle, s.printer.belt_scale)).color(theme::TEXT));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::primary(ui, true, "Save to printer").clicked() {
                        s.printer.gantry_angle = angle;
                        s.printer.belt_scale = scale;
                        applied = Some(format!("{angle:.1}°"));
                    }
                    if theme::button(ui, true, "Skip").clicked() {
                        applied = Some("skipped".into());
                    }
                });
            } else {
                let cur = match kind {
                    CalibrationKind::Flow => s.material.flow_ratio,
                    CalibrationKind::PressureAdvance => s.material.pressure_advance,
                    CalibrationKind::Temperature => s.material.nozzle_temp,
                    _ => s.material.retract_length.unwrap_or(s.printer.retract_length),
                };
                let speed = match kind {
                    CalibrationKind::Flow => 0.005,
                    CalibrationKind::PressureAdvance => 0.001,
                    CalibrationKind::Temperature => 1.0,
                    _ => 0.05,
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} {} →", kind.label(), kind.format_value(cur))).color(theme::SOFT));
                    ui.add(egui::DragValue::new(&mut cal.best).speed(speed).max_decimals(3));
                });
                ui.label(RichText::new("Pick a tile above, or type a value between two of them.").size(11.5).color(theme::MUTED));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if theme::primary(ui, true, &format!("Save to {}", s.material.name)).clicked() {
                        let m = &mut s.material;
                        match kind {
                            CalibrationKind::Flow => m.flow_ratio = cal.best,
                            CalibrationKind::PressureAdvance => m.pressure_advance = cal.best,
                            CalibrationKind::Temperature => {
                                let d = cal.best - m.nozzle_temp;
                                m.nozzle_temp = cal.best;
                                m.first_layer_nozzle_temp += d;
                            }
                            _ => {
                                m.retract_length = Some(cal.best);
                                if m.retract_speed.is_none() {
                                    m.retract_speed = Some(s.printer.retract_speed);
                                }
                            }
                        }
                        applied = Some(kind.format_value(cal.best));
                    }
                    if theme::button(ui, true, "Skip").clicked() {
                        applied = Some("skipped".into());
                    }
                });
            }
        });
        if let Some(v) = applied {
            if v != "skipped" {
                self.toast(format!("{} saved: {v}", kind.label()), Tone::Good);
            }
            self.mark_done(kind, v);
            self.mark_stale();
            // On to the next test that isn't done.
            if let Some(next) = ORDER.iter().find(|k| !self.cal.done.iter().any(|d| d.0 == **k)) {
                self.cal.kind = *next;
                self.cal.best = self.current_value(*next);
                self.cal.values = calibration::build(*next, &self.settings).values;
                if self.cal.loaded {
                    self.load_calibration(*next);
                }
            } else {
                self.toast("All five tests done. Your profile is tuned for this filament.", Tone::Good);
            }
        }

        if self.cal.loaded && self.cal.kind == kind && !self.cal.instructions.is_empty() {
            ui.add_space(12.0);
            egui::CollapsingHeader::new(RichText::new("Full instructions").color(theme::SOFT)).show(ui, |ui| {
                ui.label(RichText::new(&self.cal.instructions).size(12.5).color(theme::SOFT));
            });
        }
    }
}

fn order_hint(kind: CalibrationKind) -> &'static str {
    match kind {
        CalibrationKind::Flow => "Left to right across the belt.",
        CalibrationKind::Temperature => "Hottest prints first, nearest the belt's start.",
        _ => "In print order, first one nearest the belt's start.",
    }
}
