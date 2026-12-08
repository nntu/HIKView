//! Dark surveillance theme palette and reusable UI components for HikView.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Margin, Stroke, Vec2,
};
use std::sync::Arc;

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

fn load_first_available_font(candidates: &[&str]) -> Option<Vec<u8>> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }
    None
}

fn resolve_custom_fonts_dir() -> Option<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("fonts");
        if p.is_dir() {
            return Some(p);
        }
    }
    let cwd_fonts = std::path::PathBuf::from("fonts");
    if cwd_fonts.is_dir() {
        Some(cwd_fonts)
    } else {
        None
    }
}

fn load_named_font_bytes(name: &str) -> Option<Vec<u8>> {
    let direct = std::path::Path::new(name);
    if direct.is_file()
        && let Ok(bytes) = std::fs::read(direct)
        && !bytes.is_empty()
    {
        return Some(bytes);
    }

    if let Some(custom_dir) = resolve_custom_fonts_dir() {
        let p = custom_dir.join(name);
        if p.is_file()
            && let Ok(bytes) = std::fs::read(&p)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }

    #[cfg(target_os = "windows")]
    let sys_dirs: &[&str] = &[r"C:\Windows\Fonts"];
    #[cfg(target_os = "macos")]
    let sys_dirs: &[&str] = &[
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
        "/Library/Fonts",
    ];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let sys_dirs: &[&str] = &[
        "/usr/share/fonts/truetype",
        "/usr/share/fonts/opentype",
        "/usr/share/fonts",
    ];

    for dir in sys_dirs {
        let p = std::path::Path::new(dir).join(name);
        if p.is_file()
            && let Ok(bytes) = std::fs::read(&p)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }

    None
}

/// Registers language-preferred fonts, custom `./fonts/*.ttf|otf`, and system Unicode/Symbol fonts
/// while preserving egui defaults as fallbacks.
pub fn configure_unicode_fonts(ctx: &egui::Context, preferred_fonts: &[String]) {
    let mut fonts = FontDefinitions::default();
    let mut proportional_priority: Vec<String> = Vec::new();
    let mut mono_priority: Vec<String> = Vec::new();

    // 0. Fonts declared in the active language/*.json ("font" / "fonts")
    for (idx, font_name) in preferred_fonts.iter().enumerate() {
        if let Some(bytes) = load_named_font_bytes(font_name) {
            let key = format!("lang_font_{idx}");
            fonts
                .font_data
                .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
            proportional_priority.push(key);
        }
    }

    // 1. Optional user-provided fonts in <exe_dir>/fonts/ (or ./fonts/)
    if let Some(dir) = resolve_custom_fonts_dir()
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        let mut paths: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().and_then(|e| e.to_str()).is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("ttf") || ext.eq_ignore_ascii_case("otf")
                    })
            })
            .collect();
        paths.sort();
        for (idx, path) in paths.into_iter().enumerate() {
            if let Ok(bytes) = std::fs::read(&path)
                && !bytes.is_empty()
            {
                let key = format!("custom_font_{idx}");
                fonts
                    .font_data
                    .insert(key.clone(), Arc::new(FontData::from_owned(bytes)));
                proportional_priority.push(key);
            }
        }
    }

    #[cfg(target_os = "windows")]
    let ui_candidates: &[&str] = &[
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
    ];
    #[cfg(target_os = "macos")]
    let ui_candidates: &[&str] = &[
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/Library/Fonts/Arial Unicode.ttf",
    ];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let ui_candidates: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];

    #[cfg(target_os = "windows")]
    let symbol_candidates: &[&str] = &[r"C:\Windows\Fonts\seguisym.ttf"];
    #[cfg(not(target_os = "windows"))]
    let symbol_candidates: &[&str] = &[];

    #[cfg(target_os = "windows")]
    let mono_candidates: &[&str] = &[
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\lucon.ttf",
    ];
    #[cfg(target_os = "macos")]
    let mono_candidates: &[&str] = &[
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
    ];
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mono_candidates: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ];

    // 2. System UI font (Vietnamese + Latin + Cyrillic + Greek)
    if let Some(bytes) = load_first_available_font(ui_candidates) {
        fonts.font_data.insert(
            "system_ui".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        proportional_priority.push("system_ui".to_owned());
    }

    // 3. System Symbol font (◀ ▶ ★ ● ← × •)
    if let Some(bytes) = load_first_available_font(symbol_candidates) {
        fonts.font_data.insert(
            "system_symbol".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        proportional_priority.push("system_symbol".to_owned());
    }

    // 4. System Monospace font
    if let Some(bytes) = load_first_available_font(mono_candidates) {
        fonts.font_data.insert(
            "system_mono".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        mono_priority.push("system_mono".to_owned());
    }

    if let Some(family) = fonts.families.get_mut(&FontFamily::Proportional) {
        for (pos, name) in proportional_priority.iter().enumerate() {
            family.insert(pos, name.clone());
        }
    }

    if let Some(family) = fonts.families.get_mut(&FontFamily::Monospace) {
        for (pos, name) in mono_priority.iter().enumerate() {
            family.insert(pos, name.clone());
        }
        for name in &proportional_priority {
            family.push(name.clone());
        }
    }

    ctx.set_fonts(fonts);
}

/// Applies HikView's dark surveillance styling once at startup.
pub fn apply_surveillance_theme(ctx: &egui::Context, preferred_fonts: &[String]) {
    configure_unicode_fonts(ctx, preferred_fonts);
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

/// Renders a semantic tinted button (e.g. green=play/scan, amber=edit/zoom, red=delete/stop).
pub fn colored_button(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 145);
    let btn = egui::Button::new(egui::RichText::new(label).color(color).strong())
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(6));
    ui.add(btn)
}

/// Renders a compact semantic tinted small button for cards, trees, and tile footers.
pub fn colored_small_button(ui: &mut egui::Ui, label: &str, color: Color32) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32);
    let border = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 135);
    let btn = egui::Button::new(egui::RichText::new(label).size(11.0).color(color).strong())
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .min_size(Vec2::new(0.0, 20.0))
        .corner_radius(CornerRadius::same(5));
    ui.add(btn)
}
