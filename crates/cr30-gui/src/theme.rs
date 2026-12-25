//! The app's look: colours, fonts and a few shared widgets.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText, Stroke, TextStyle};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x0F, 0x11, 0x15);
pub const PANEL: Color32 = Color32::from_rgb(0x14, 0x17, 0x1C);
pub const RAISED: Color32 = Color32::from_rgb(0x1C, 0x20, 0x27);
pub const HOVER: Color32 = Color32::from_rgb(0x25, 0x2A, 0x33);
pub const LINE: Color32 = Color32::from_rgb(0x22, 0x26, 0x2E);
pub const BORDER: Color32 = Color32::from_rgb(0x2C, 0x31, 0x3B);
pub const TEXT: Color32 = Color32::from_rgb(0xE8, 0xEA, 0xED);
pub const SOFT: Color32 = Color32::from_rgb(0xC9, 0xCE, 0xD6);
pub const MUTED: Color32 = Color32::from_rgb(0x8E, 0x97, 0xA5);
pub const ACCENT: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x3D);
pub const ACCENT_INK: Color32 = Color32::from_rgb(0x1A, 0x12, 0x06);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x2A, 0x1E, 0x14);
pub const ACCENT_EDGE: Color32 = Color32::from_rgb(0x5C, 0x3A, 0x1E);
pub const ACCENT_TEXT: Color32 = Color32::from_rgb(0xFF, 0xB2, 0x7D);
pub const GOOD: Color32 = Color32::from_rgb(0x3D, 0xD6, 0x8C);
pub const GOOD_SOFT: Color32 = Color32::from_rgb(0x13, 0x26, 0x1C);
pub const GOOD_TEXT: Color32 = Color32::from_rgb(0x9F, 0xE3, 0xBC);
pub const WARN: Color32 = Color32::from_rgb(0xFF, 0xC4, 0x6B);
pub const WARN_SOFT: Color32 = Color32::from_rgb(0x2B, 0x23, 0x12);
pub const BAD: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x8A);
pub const BAD_SOFT: Color32 = Color32::from_rgb(0x2A, 0x15, 0x15);
pub const INFO: Color32 = Color32::from_rgb(0x4C, 0x9B, 0xFF);
pub const INFO_TEXT: Color32 = Color32::from_rgb(0x7F, 0xB8, 0xFF);

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Text in the semibold face.
pub fn sb(text: impl Into<String>) -> RichText {
    RichText::new(text).family(semibold())
}

pub fn mono(text: impl Into<String>) -> RichText {
    RichText::new(text).monospace()
}

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert("inter".into(), Arc::new(FontData::from_static(include_bytes!("../assets/fonts/Inter-Regular.ttf"))));
    fonts.font_data.insert("inter_sb".into(), Arc::new(FontData::from_static(include_bytes!("../assets/fonts/Inter-SemiBold.ttf"))));
    fonts.font_data.insert("mono".into(), Arc::new(FontData::from_static(include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"))));
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
    fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    let mut sbf = vec!["inter_sb".to_string()];
    sbf.extend(fallback);
    fonts.families.insert(semibold(), sbf);
    ctx.set_fonts(fonts);

    // The app is dark only. Left to follow the system, a Windows PC in light
    // mode gets egui's light style (white dialogs with white headings).
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.global_style()).clone();
    style.text_styles = [
        (TextStyle::Small, FontId::new(11.5, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Heading, FontId::new(22.0, semibold())),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(36.0, 28.0);
    style.spacing.slider_width = 160.0;
    style.spacing.combo_width = 150.0;
    style.spacing.icon_width = 16.0;
    style.spacing.window_margin = Margin::same(16);
    // Scroll bars take their own space instead of covering the panel edge.
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.spacing.scroll.floating = false;

    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.extreme_bg_color = BG;
    v.faint_bg_color = RAISED;
    v.hyperlink_color = ACCENT_TEXT;
    v.selection.bg_fill = Color32::from_rgb(0x5C, 0x3A, 0x1E);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.warn_fg_color = WARN;
    v.slider_trailing_fill = true;
    v.error_fg_color = BAD;
    let r = CornerRadius::same(8);
    v.widgets.noninteractive.bg_fill = PANEL;
    v.widgets.noninteractive.weak_bg_fill = PANEL;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, SOFT);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.bg_fill = HOVER;
    v.widgets.inactive.weak_bg_fill = RAISED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.bg_fill = HOVER;
    v.widgets.hovered.weak_bg_fill = HOVER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3A, 0x40, 0x4C));
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.hovered.corner_radius = r;
    v.widgets.hovered.expansion = 0.0;
    v.widgets.active.bg_fill = ACCENT_SOFT;
    v.widgets.active.weak_bg_fill = ACCENT_SOFT;
    v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.active.corner_radius = r;
    v.widgets.active.expansion = 0.0;
    v.widgets.open = v.widgets.hovered;
    style.visuals = v;
    ctx.set_global_style(style);
}

/// The orange call-to-action button.
pub fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let b = egui::Button::new(sb(text).color(if enabled { ACCENT_INK } else { MUTED }))
        .fill(if enabled { ACCENT } else { RAISED })
        .stroke(Stroke::NONE)
        .corner_radius(8)
        .min_size(egui::vec2(0.0, 34.0));
    ui.add_enabled(enabled, b)
}

/// A plain button with the standard height.
pub fn button(ui: &mut egui::Ui, enabled: bool, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add_enabled(enabled, egui::Button::new(text).min_size(egui::vec2(0.0, 32.0)))
}

/// A button that fills the width it is given.
pub fn wide_button(ui: &mut egui::Ui, enabled: bool, text: impl Into<egui::WidgetText>) -> egui::Response {
    let w = ui.available_width();
    ui.add_enabled(enabled, egui::Button::new(text).min_size(egui::vec2(w, 32.0)))
}

/// Small grey uppercase section label.
pub fn caps(ui: &mut egui::Ui, text: &str) {
    ui.label(sb(text.to_uppercase()).size(10.5).color(MUTED));
}

/// A raised box around a group of controls.
pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(RAISED)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Coloured notice box (repairs, warnings, tips).
pub fn notice(ui: &mut egui::Ui, fg: Color32, bg: Color32, text: &str) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, fg.gamma_multiply(0.35)))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).color(fg).size(12.5));
        });
}

/// A small rounded tag.
pub fn pill(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new().fill(bg).corner_radius(99).inner_margin(Margin::symmetric(8, 2)).show(ui, |ui| {
        ui.label(RichText::new(text).size(11.0).color(fg));
    });
}

/// Segmented control; returns true when the value changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(BG)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(10)
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            // Keep the options in reading order inside right-to-left rows.
            let rtl = ui.layout().prefer_right_to_left();
            ui.horizontal(|ui| {
                let order: Vec<&(T, &str)> = if rtl { options.iter().rev().collect() } else { options.iter().collect() };
                for (v, label) in order {
                    let on = *value == *v;
                    let text = if on { sb(*label).color(Color32::WHITE) } else { RichText::new(*label).color(Color32::from_rgb(0xA3, 0xAB, 0xB8)) };
                    let b = egui::Button::new(text)
                        .fill(if on { HOVER } else { Color32::TRANSPARENT })
                        .stroke(Stroke::NONE)
                        .corner_radius(7)
                        .min_size(egui::vec2(0.0, 28.0));
                    if ui.add(b).clicked() && !on {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// A selectable tile with a title and a sub line (quality presets, calibration variants).
pub fn tile(ui: &mut egui::Ui, selected: bool, title: &str, sub: &str, size: egui::Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    let (fill, stroke) = if selected {
        (ACCENT_SOFT, Stroke::new(1.5, ACCENT))
    } else if resp.hovered() {
        (HOVER, Stroke::new(1.0, Color32::from_rgb(0x3A, 0x40, 0x4C)))
    } else {
        (RAISED, Stroke::new(1.0, BORDER))
    };
    let p = ui.painter();
    p.rect(rect, 10.0, fill, stroke, egui::StrokeKind::Inside);
    let c = rect.center();
    let has_sub = !sub.is_empty();
    p.text(
        c - egui::vec2(0.0, if has_sub { 8.0 } else { 0.0 }),
        egui::Align2::CENTER_CENTER,
        title,
        FontId::new(14.0, semibold()),
        if selected { Color32::WHITE } else { TEXT },
    );
    if has_sub {
        p.text(c + egui::vec2(0.0, 10.0), egui::Align2::CENTER_CENTER, sub, FontId::proportional(11.5), if selected { ACCENT_TEXT } else { MUTED });
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A filled progress bar.
pub fn bar(ui: &mut egui::Ui, frac: f32, height: f32, color: Color32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, height), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, height * 0.5, LINE);
    let mut r = rect;
    r.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if r.width() > 0.5 {
        p.rect_filled(r, height * 0.5, color);
    }
}

/// A coloured dot.
pub fn dot(ui: &mut egui::Ui, color: Color32, r: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(r * 2.0 + 2.0, r * 2.0 + 2.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), r, color);
}

pub fn c32(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// The app mark: an orange rounded square with a belt and a peak.
pub fn logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let p = ui.painter();
    let s = size / 28.0;
    let r = rect.shrink(2.0 * s);
    p.rect_filled(r, 7.0 * s, ACCENT);
    let at = |x: f32, y: f32| rect.min + egui::vec2(x * s, y * s);
    let ink = Stroke::new(2.6 * s, PANEL);
    p.line_segment([at(7.0, 19.0), at(14.0, 9.0)], ink);
    p.line_segment([at(14.0, 9.0), at(21.0, 19.0)], ink);
    p.line_segment([at(6.0, 21.0), at(22.0, 21.0)], ink);
}

/// Toast notifications.
#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    Info,
    Warn,
    Bad,
}

pub struct Toast {
    pub text: String,
    pub tone: Tone,
    pub at: std::time::Instant,
}

impl Tone {
    pub fn colors(self) -> (Color32, Color32) {
        match self {
            Tone::Good => (GOOD_TEXT, GOOD_SOFT),
            Tone::Info => (TEXT, RAISED),
            Tone::Warn => (WARN, WARN_SOFT),
            Tone::Bad => (BAD, BAD_SOFT),
        }
    }
}

/// Draw the toasts in the bottom-right corner; old ones fade out.
pub fn show_toasts(ctx: &egui::Context, toasts: &mut Vec<Toast>) {
    let life = 5.0;
    toasts.retain(|t| t.at.elapsed().as_secs_f32() < life + if t.tone == Tone::Bad { 5.0 } else { 0.0 });
    if toasts.is_empty() {
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
    egui::Area::new(egui::Id::unique("toasts"))
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -54.0))
        .order(egui::Order::Foreground)
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_max_width(380.0);
            for t in toasts.iter().rev().take(4).collect::<Vec<_>>().into_iter().rev() {
                let lifetime = life + if t.tone == Tone::Bad { 5.0 } else { 0.0 };
                let age = t.at.elapsed().as_secs_f32();
                let alpha = ((lifetime - age) / 0.6).clamp(0.0, 1.0);
                let (fg, bg) = t.tone.colors();
                egui::Frame::new()
                    .fill(bg.gamma_multiply(alpha))
                    .stroke(Stroke::new(1.0, fg.gamma_multiply(0.4 * alpha)))
                    .corner_radius(10)
                    .inner_margin(Margin::symmetric(14, 10))
                    .shadow(egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha((90.0 * alpha) as u8) })
                    .show(ui, |ui| {
                        ui.label(RichText::new(&t.text).color(fg.gamma_multiply(alpha)));
                    });
                ui.add_space(6.0);
            }
        });
}
