//! Dark surveillance theme palette and reusable UI components for HikView.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Vec2};

pub const BG_CANVAS: Color32 = Color32::from_rgb(10, 13, 18);
pub const BG_PANEL: Color32 = Color32::from_rgb(15, 19, 26);
pub const BG_SURFACE: Color32 = Color32::from_rgb(22, 28, 38);
pub const BG_SURFACE_HOVER: Color32 = Color32::from_rgb(30, 38, 52);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(38, 47, 63);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(230, 237, 243);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(139, 148, 158);

pub const ACCENT_BLUE: Color32 = Color32::from_rgb(47, 129, 247);
pub const STATUS_OK: Color32 = Color32::from_rgb(46, 160, 67);
pub const STATUS_WARN: Color32 = Color32::from_rgb(210, 153, 34);
pub const STATUS_ERR: Color32 = Color32::from_rgb(248, 81, 73);
pub const STATUS_MUTED: Color32 = Color32::from_rgb(110, 118, 129);

/// Applies HikView's dark surveillance styling once at startup.
pub fn apply_surveillance_theme(ctx: &egui::Context) {
    let mut style = (*ctx.global_style()).clone();
    style.visuals = egui::Visuals::dark();

    style.visuals.window_fill = BG_PANEL;
    style.visuals.panel_fill = BG_PANEL;
    style.visuals.faint_bg_color = BG_SURFACE;
    style.visuals.extreme_bg_color = BG_CANVAS;

    style.visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    style.visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    style.visuals.widgets.inactive.bg_fill = BG_SURFACE;
    style.visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    style.visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    style.visuals.widgets.hovered.bg_fill = BG_SURFACE_HOVER;
    style.visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_HOVER;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    style.visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    style.visuals.widgets.active.bg_fill = ACCENT_BLUE;
    style.visuals.widgets.active.weak_bg_fill = ACCENT_BLUE;
    style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT_BLUE);
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    style.visuals.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(47, 129, 247, 64);
    style.visuals.selection.stroke = Stroke::new(1.0, ACCENT_BLUE);

    style.visuals.window_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    style.visuals.window_corner_radius = CornerRadius::same(8);

    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.window_margin = Margin::same(12);

    ctx.set_global_style(style);
}

/// Renders a compact colored status pill.
pub fn status_pill(ui: &mut egui::Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34);
    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 120),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(11.0).color(color).strong());
        });
}

/// Renders a primary accent action button.
pub fn primary_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let btn = egui::Button::new(egui::RichText::new(label).color(Color32::WHITE).strong())
        .fill(ACCENT_BLUE)
        .stroke(Stroke::new(1.0, ACCENT_BLUE))
        .corner_radius(CornerRadius::same(6));
    ui.add(btn)
}
