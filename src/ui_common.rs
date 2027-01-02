//! Shared colours and small widget helpers for the egui UI.

use egui::{Color32, CornerRadius, Margin, RichText, Stroke};

pub const BG: Color32 = Color32::from_rgb(0x11, 0x13, 0x19);
pub const PANEL: Color32 = Color32::from_rgb(0x17, 0x1a, 0x22);
pub const CARD: Color32 = Color32::from_rgb(0x1d, 0x21, 0x2c);
pub const CARD_HI: Color32 = Color32::from_rgb(0x26, 0x2c, 0x3b);
pub const BORDER: Color32 = Color32::from_rgb(0x2c, 0x33, 0x45);
pub const TEXT: Color32 = Color32::from_rgb(0xea, 0xed, 0xf5);
pub const MUTED: Color32 = Color32::from_rgb(0x8a, 0x94, 0xab);
pub const ACCENT: Color32 = Color32::from_rgb(0x6e, 0xa8, 0xff);
pub const ACCENT_DIM: Color32 = Color32::from_rgb(0x24, 0x36, 0x57);
pub const OK: Color32 = Color32::from_rgb(0x56, 0xd4, 0x89);
pub const WARN: Color32 = Color32::from_rgb(0xf4, 0xb8, 0x59);
pub const ERR: Color32 = Color32::from_rgb(0xf2, 0x6d, 0x6d);
pub const DARK_TEXT: Color32 = Color32::from_rgb(0x0b, 0x10, 0x1a);

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn kind_color(kind: crate::model::MediaKind) -> Color32 {
    use crate::model::MediaKind;
    match kind {
        MediaKind::Tv => ACCENT,
        MediaKind::Anime => Color32::from_rgb(0xff, 0x9d, 0x6e),
        MediaKind::Movie => Color32::from_rgb(0xc9, 0x92, 0xf2),
        MediaKind::Unknown => MUTED,
    }
}

pub fn kind_label(kind: crate::model::MediaKind) -> &'static str {
    use crate::model::MediaKind;
    match kind {
        MediaKind::Tv => "TV show",
        MediaKind::Anime => "Anime",
        MediaKind::Movie => "Movie",
        MediaKind::Unknown => "Unsorted",
    }
}

/// Small coloured pill label.
pub fn badge(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(fg).strong())
        })
        .inner
}

/// Pill with a translucent background derived from `color`.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    badge(ui, text, color, with_alpha(color, 34))
}

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A button with the accent colour, used for primary actions.
pub fn primary_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    primary_button_enabled(ui, true, text)
}

/// Accent primary button with explicit enabled state.
pub fn primary_button_enabled(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let button = egui::Button::new(
        RichText::new(text)
            .color(if enabled { DARK_TEXT } else { MUTED })
            .strong()
            .size(13.5),
    )
    .fill(if enabled { ACCENT } else { CARD_HI })
    .corner_radius(CornerRadius::same(8));
    ui.add_enabled(enabled, button)
}

pub fn ghost_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let button = egui::Button::new(RichText::new(text).size(13.0).color(TEXT))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8));
    ui.add(button)
}

pub fn danger_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    danger_button_enabled(ui, true, text)
}

/// Danger button with explicit enabled state.
pub fn danger_button_enabled(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let button = egui::Button::new(
        RichText::new(text)
            .size(13.5)
            .color(if enabled { ERR } else { MUTED })
            .strong(),
    )
    .fill(if enabled { with_alpha(ERR, 30) } else { CARD_HI })
    .stroke(Stroke::new(
        1.0,
        if enabled { with_alpha(ERR, 140) } else { BORDER },
    ))
    .corner_radius(CornerRadius::same(8));
    ui.add_enabled(enabled, button)
}

/// Compact horizontal progress bar (e.g. owned / total episodes).
pub fn progress_bar(ui: &mut egui::Ui, fraction: f32, height: f32, color: Color32) {
    let frac = fraction.clamp(0.0, 1.0);
    let desired = egui::vec2(ui.available_width(), height);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let radius = CornerRadius::same((height * 0.5).ceil() as u8);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, radius, with_alpha(BORDER, 180));
    if frac > 0.0 {
        let mut fill = rect;
        fill.set_width((rect.width() * frac).max(height.min(rect.width())));
        painter.rect_filled(fill, radius, color);
    }
}

/// Group header card used to separate shows in Rename Preview and Cleanup lists.
pub fn group_header_card(ui: &mut egui::Ui, title: &str, count: usize, unit: &str) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).size(14.5).strong().color(TEXT));
                pill(ui, &format!("{count} {unit}"), MUTED);
            });
        });
}

pub fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text.to_uppercase()).size(11.0).color(MUTED).strong());
}

pub fn muted(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(MUTED));
}

/// "1.2M", "34.5K", "812" for vote / member counts.
pub fn format_votes(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn stat_card(ui: &mut egui::Ui, value: &str, label: &str, color: Color32) {
    card(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.vertical(|ui| {
            ui.label(RichText::new(value).size(26.0).strong().color(color));
            ui.label(RichText::new(label.to_uppercase()).size(11.0).color(MUTED).strong());
        });
    });
}

/// Poster image with a clean placeholder (first letter on a card) when no picture is
/// loaded yet, e.g. for unmatched shows or while the download is still running.
impl crate::app::KuratorApp {
    pub fn poster(
        &self,
        ui: &mut egui::Ui,
        url: Option<&str>,
        title: &str,
        w: f32,
        h: f32,
    ) -> egui::Response {
        let size = egui::vec2(w, h);
        if let Some(tex) = url.and_then(|u| self.posters.get(u)) {
            ui.add(
                egui::Image::new(egui::load::SizedTexture::new(tex.id(), size))
                    .corner_radius(CornerRadius::same(6)),
            )
        } else {
            let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(6), CARD_HI);
            painter.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0, BORDER),
                egui::StrokeKind::Inside,
            );
            let initial = title
                .chars()
                .find(|c| c.is_alphanumeric())
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_else(|| "?".into());
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                initial,
                egui::FontId::proportional((w * 0.46).max(11.0)),
                with_alpha(ACCENT, 210),
            );
            resp
        }
    }
}
