//! The Device screen: the printer on the Sonic Pad, live.

use crate::app::App;
use crate::monitor::PrinterStatus;
use crate::theme::{self, sb};
use cr30_core::gcode::fmt_time;
use eframe::egui::{self, Color32, Margin, RichText, Stroke};

impl App {
    pub(crate) fn device_view(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let host = self.host();
        if host.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.label(sb("Connect your Sonic Pad").size(24.0).color(Color32::WHITE));
                ui.label(RichText::new("Watch prints, see the webcam, change speed, pause and queue jobs from here.").color(theme::MUTED));
                ui.add_space(14.0);
                if theme::primary(ui, true, "  Set up the printer  ").clicked() {
                    self.setup_open = true;
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Without it you can still save G-code and copy it over yourself.").size(12.0).color(theme::MUTED));
            });
            return;
        }
        let Some(m) = &self.monitor else {
            ui.label(RichText::new("Connecting…").color(theme::MUTED));
            return;
        };
        let shared = m.shared.clone();
        let mut g = shared.lock().unwrap();

        // Header line.
        ui.horizontal(|ui| {
            let (col, text) = if g.error.is_some() { (theme::BAD, "Offline") } else if g.status.is_some() { (theme::GOOD, "Online") } else { (theme::WARN, "Connecting") };
            theme::dot(ui, col, 4.5);
            ui.label(sb(format!("Sonic Pad · {host}")).size(16.0).color(theme::TEXT));
            theme::pill(ui, text, col, col.gamma_multiply(0.15));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.link("Printer setup").clicked() {
                    self.setup_open = true;
                }
                if let Some(r) = &g.action_result {
                    ui.label(RichText::new(r).size(12.0).color(theme::MUTED));
                }
            });
        });
        if let Some(e) = g.error.clone() {
            ui.add_space(8.0);
            theme::notice(ui, theme::BAD, theme::BAD_SOFT, &format!("Can't reach the Sonic Pad: {e}. Check it's on and on the same network."));
        }
        ui.add_space(14.0);

        // New webcam picture.
        if let Some((w, h, rgba)) = g.snapshot.as_ref().filter(|_| g.snapshot_new) {
            let img = egui::ColorImage::from_rgba_unmultiplied([*w, *h], rgba);
            match &mut self.webcam_tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => self.webcam_tex = Some(ctx.load_texture("webcam", img, egui::TextureOptions::LINEAR)),
            }
            g.snapshot_new = false;
        }
        let st = g.status.clone();
        let temps: Vec<(f64, f64)> = g.temps.iter().copied().collect();
        let queue = g.queue.clone();
        let history = g.history.clone();
        let webcam_error = g.webcam_error.clone();
        drop(g);

        let mut action: Option<&'static str> = None;
        let mut speed: Option<u32> = None;
        let mut remove: Option<String> = None;
        let mut start_queue = false;
        let mut queue_current = false;
        let total = ui.available_width();
        let left_w = (total * 0.6).max(380.0).min(total - 300.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| {
                ui.set_width(left_w);
                // Webcam.
                egui::Frame::new().fill(Color32::BLACK).stroke(Stroke::new(1.0, theme::BORDER)).corner_radius(14).show(ui, |ui| {
                    let w = ui.available_width();
                    let h = w * 9.0 / 16.0;
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
                    if let Some(t) = &self.webcam_tex {
                        let size = t.resolution_vec2();
                        let s = (w / size.x.max(1.0)).min(h / size.y.max(1.0));
                        let r = egui::Rect::from_center_size(rect.center(), size * s);
                        ui.painter().image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        let galley = ui.painter().layout_no_wrap("Refreshes every few seconds".into(), egui::FontId::proportional(11.0), theme::SOFT);
                        let tag = egui::Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), galley.size() + egui::vec2(16.0, 10.0));
                        ui.painter().rect_filled(tag, 6.0, Color32::from_black_alpha(170));
                        ui.painter().galley(tag.min + egui::vec2(8.0, 5.0), galley, theme::SOFT);
                    } else {
                        let msg = webcam_error.clone().map(|e| format!("Webcam: {e}")).unwrap_or_else(|| "Waiting for the webcam…".into());
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(13.0), theme::MUTED);
                    }
                });
                ui.add_space(12.0);
                // Current print.
                theme::card(ui, |ui| match &st {
                    Some(s) => print_card(ui, s, &mut action, &mut speed, &mut self.speed_pct, &mut self.confirm_cancel),
                    None => {
                        ui.label(RichText::new("No status yet.").color(theme::MUTED));
                    }
                });
            });
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                // Temperatures.
                theme::card(ui, |ui| {
                    theme::caps(ui, "Temperatures · last 10 min");
                    ui.add_space(4.0);
                    if let Some(s) = &st {
                        ui.columns(2, |c| {
                            temp_block(&mut c[0], "Hotend", s.hotend, theme::ACCENT);
                            temp_block(&mut c[1], "Belt", s.bed, theme::INFO);
                        });
                    }
                    temp_graph(ui, &temps);
                });
                ui.add_space(12.0);
                // Queue.
                theme::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        theme::caps(ui, "Up next on the belt");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add_enabled(self.result.is_some(), egui::Button::new(RichText::new("+ Queue current").size(12.0))).on_hover_text("Add the sliced plate to the queue").on_disabled_hover_text("Slice a plate first").clicked() {
                                queue_current = true;
                            }
                        });
                    });
                    if queue.is_empty() {
                        ui.label(RichText::new("The queue is empty. Queue several plates to print them back to back, the belt keeps going.").size(12.0).color(theme::MUTED));
                    }
                    for (i, q) in queue.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(theme::mono(format!("{}", i + 1)).color(theme::MUTED));
                            ui.label(RichText::new(&q.filename).color(theme::TEXT));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(q.id.clone());
                                }
                            });
                        });
                    }
                    if !queue.is_empty() {
                        let idle = st.as_ref().is_some_and(|s| !matches!(s.state.as_str(), "printing" | "paused"));
                        if theme::wide_button(ui, idle, "Start the queue").on_disabled_hover_text("Starts when the current print ends").clicked() {
                            start_queue = true;
                        }
                    }
                });
                ui.add_space(12.0);
                // History.
                theme::card(ui, |ui| {
                    theme::caps(ui, "Recent prints");
                    if history.is_empty() {
                        ui.label(RichText::new("Nothing printed yet.").size(12.0).color(theme::MUTED));
                    }
                    for j in history.iter().take(6) {
                        ui.horizontal(|ui| {
                            let (col, word) = match j.status.as_str() {
                                "completed" => (theme::GOOD, "Finished"),
                                "cancelled" => (theme::WARN, "Cancelled"),
                                "in_progress" => (theme::INFO, "Printing"),
                                _ => (theme::BAD, "Failed"),
                            };
                            theme::dot(ui, col, 3.5);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&j.filename).color(theme::TEXT));
                                ui.label(RichText::new(format!("{word} · {}", fmt_time(j.duration))).size(11.5).color(theme::MUTED));
                            });
                        });
                    }
                });
            });
        });

        if let Some(m) = &self.monitor {
            if let Some(a) = action {
                m.action(a);
            }
            if let Some(p) = speed {
                m.set_speed(p);
            }
            if let Some(id) = remove {
                m.remove_queued(&id);
            }
            if start_queue {
                m.start_queue();
            }
        }
        if queue_current {
            self.queue_on_printer(&ctx);
        }
    }
}

fn print_card(ui: &mut egui::Ui, s: &PrinterStatus, action: &mut Option<&'static str>, speed: &mut Option<u32>, speed_pct: &mut u32, confirm: &mut bool) {
    let active = matches!(s.state.as_str(), "printing" | "paused");
    let (col, word) = match s.state.as_str() {
        "printing" => (theme::GOOD, "PRINTING"),
        "paused" => (theme::WARN, "PAUSED"),
        "complete" => (theme::GOOD, "FINISHED"),
        "cancelled" => (theme::WARN, "CANCELLED"),
        "error" => (theme::BAD, "ERROR"),
        _ => (theme::MUTED, "IDLE"),
    };
    ui.horizontal(|ui| {
        theme::pill(ui, word, col, col.gamma_multiply(0.15));
        if !s.filename.is_empty() {
            ui.label(sb(s.filename.as_str()).color(theme::TEXT));
        }
    });
    if !active {
        ui.add_space(4.0);
        let next = match s.state.as_str() {
            "complete" => "Take the part off the belt end, then start the next one.",
            "cancelled" => "Cancelled. Clear the belt before the next print.",
            // Klipper has stopped (MCU shutdown, a heater fault, a config
            // error): it can't print until the cause is fixed and it restarts.
            "error" => "Klipper has stopped and can't print. Fix the cause below, then run FIRMWARE_RESTART on the Sonic Pad.",
            _ => "Ready for the next print.",
        };
        ui.label(RichText::new(next).color(if s.state == "error" { theme::BAD } else { theme::MUTED }));
        if !s.message.is_empty() {
            ui.label(RichText::new(&s.message).size(12.0).color(theme::MUTED));
        }
        *speed_pct = (s.speed_factor * 100.0).round() as u32;
        return;
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(sb(format!("{:.0}%", s.progress * 100.0)).size(30.0).color(Color32::WHITE));
        ui.label(RichText::new("done").color(theme::MUTED));
    });
    theme::bar(ui, s.progress as f32, 8.0, theme::ACCENT);
    ui.add_space(6.0);
    let left = if s.progress > 0.01 { s.print_duration * (1.0 - s.progress) / s.progress } else { 0.0 };
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} printed", fmt_time(s.print_duration))).color(theme::SOFT));
        if left > 0.0 {
            ui.label(RichText::new("·").color(theme::BORDER));
            ui.label(RichText::new(format!("{} left", fmt_time(left))).color(theme::SOFT));
            let done = chrono::Local::now() + chrono::Duration::seconds(left as i64);
            ui.label(RichText::new("·").color(theme::BORDER));
            ui.label(RichText::new(format!("done at {}", done.format("%-I:%M %p"))).color(theme::SOFT));
        }
    });
    if !s.message.is_empty() {
        ui.label(RichText::new(&s.message).size(12.0).color(theme::MUTED));
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if s.state == "paused" {
            if theme::primary(ui, true, "Resume").clicked() {
                *action = Some("resume");
            }
        } else if theme::button(ui, true, "Pause").clicked() {
            *action = Some("pause");
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Speed").color(theme::SOFT));
        ui.spacing_mut().slider_width = 130.0;
        let r = ui.add(egui::Slider::new(speed_pct, 50..=200).suffix(" %").step_by(5.0));
        if r.drag_stopped() || (r.changed() && !r.dragged()) {
            *speed = Some(*speed_pct);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !*confirm {
                if ui.add(egui::Button::new(RichText::new("Cancel print").color(theme::BAD)).fill(Color32::TRANSPARENT).stroke(Stroke::new(1.0, theme::BAD.gamma_multiply(0.4))).min_size(egui::vec2(0.0, 32.0))).clicked() {
                    *confirm = true;
                }
            } else {
                if ui.add(egui::Button::new(sb("Yes, cancel").color(Color32::WHITE)).fill(Color32::from_rgb(0xC2, 0x3B, 0x3B)).min_size(egui::vec2(0.0, 32.0))).clicked() {
                    *action = Some("cancel");
                    *confirm = false;
                }
                if theme::button(ui, true, "Keep printing").clicked() {
                    *confirm = false;
                }
            }
        });
    });
}

fn temp_block(ui: &mut egui::Ui, label: &str, t: (f64, f64), col: Color32) {
    egui::Frame::new().fill(theme::BG).corner_radius(10).inner_margin(Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            theme::dot(ui, col, 3.5);
            ui.label(RichText::new(label).size(12.0).color(theme::MUTED));
        });
        ui.label(sb(format!("{:.1}°", t.0)).size(22.0).color(Color32::WHITE));
        ui.label(RichText::new(if t.1 > 0.0 { format!("target {:.0}°", t.1) } else { "off".into() }).size(11.5).color(theme::MUTED));
    });
}

/// The last ten minutes of hotend and belt temperatures.
fn temp_graph(ui: &mut egui::Ui, temps: &[(f64, f64)]) {
    ui.add_space(8.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 90.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 8.0, theme::BG);
    for k in 1..4 {
        let y = rect.top() + rect.height() * k as f32 / 4.0;
        p.line_segment([egui::pos2(rect.left() + 6.0, y), egui::pos2(rect.right() - 6.0, y)], Stroke::new(1.0, theme::LINE));
    }
    if temps.len() < 2 {
        p.text(rect.center(), egui::Align2::CENTER_CENTER, "Collecting temperatures…", egui::FontId::proportional(11.5), theme::MUTED);
        return;
    }
    let max = temps.iter().map(|t| t.0.max(t.1)).fold(60.0, f64::max) * 1.1;
    let n = crate::monitor::TEMP_HISTORY.max(temps.len());
    let start = n - temps.len();
    let to = |i: usize, v: f64| {
        egui::pos2(rect.left() + 6.0 + (rect.width() - 12.0) * (start + i) as f32 / (n - 1) as f32, rect.bottom() - 6.0 - (rect.height() - 12.0) * (v / max) as f32)
    };
    let hot: Vec<egui::Pos2> = temps.iter().enumerate().map(|(i, t)| to(i, t.0)).collect();
    let bed: Vec<egui::Pos2> = temps.iter().enumerate().map(|(i, t)| to(i, t.1)).collect();
    p.add(egui::Shape::line(bed, Stroke::new(1.5, theme::INFO)));
    p.add(egui::Shape::line(hot, Stroke::new(1.5, theme::ACCENT)));
}
