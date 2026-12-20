use eframe::egui::{
    self, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke,
    TextStyle, Visuals, vec2,
};
use std::{path::Path, sync::Arc};

pub const SIDEBAR_W: f32 = 228.0;
pub const DETAILS_W: f32 = 344.0;
pub const PAGE_PAD: f32 = 28.0;

// ── 主色板 ────────────────────────────────────────────────────────────────
pub const BG: Color32 = Color32::from_rgb(244, 247, 251);
pub const SURFACE: Color32 = Color32::from_rgb(255, 255, 255);
pub const SURFACE_ALT: Color32 = Color32::from_rgb(247, 249, 252);
pub const BORDER: Color32 = Color32::from_rgb(229, 235, 243);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(205, 217, 234);

pub const TEXT: Color32 = Color32::from_rgb(20, 30, 48);
pub const TEXT_SUB: Color32 = Color32::from_rgb(98, 112, 138);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(147, 160, 181);

pub const PRIMARY: Color32 = Color32::from_rgb(43, 110, 255);
pub const PRIMARY_HOVER: Color32 = Color32::from_rgb(30, 92, 234);
pub const PRIMARY_PRESSED: Color32 = Color32::from_rgb(24, 79, 208);
pub const PRIMARY_SOFT: Color32 = Color32::from_rgb(233, 241, 255);
pub const PRIMARY_SOFT_HOVER: Color32 = Color32::from_rgb(220, 233, 255);
pub const PRIMARY_TEXT: Color32 = Color32::from_rgb(34, 92, 224);

pub const TEAL: Color32 = Color32::from_rgb(14, 165, 128);
pub const TEAL_SOFT: Color32 = Color32::from_rgb(228, 247, 241);
pub const AMBER: Color32 = Color32::from_rgb(224, 146, 18);
pub const AMBER_TEXT: Color32 = Color32::from_rgb(176, 108, 6);
pub const AMBER_SOFT: Color32 = Color32::from_rgb(255, 244, 220);
pub const RED: Color32 = Color32::from_rgb(229, 72, 77);
pub const RED_HOVER: Color32 = Color32::from_rgb(212, 56, 62);
pub const RED_SOFT: Color32 = Color32::from_rgb(254, 236, 237);
pub const PURPLE: Color32 = Color32::from_rgb(112, 86, 232);
pub const PURPLE_SOFT: Color32 = Color32::from_rgb(239, 235, 255);
pub const SLATE_SOFT: Color32 = Color32::from_rgb(238, 242, 247);

// ── 侧栏色板 ──────────────────────────────────────────────────────────────
pub const SIDEBAR_BG: Color32 = Color32::from_rgb(15, 24, 42);
pub const SIDEBAR_CARD: Color32 = Color32::from_rgb(23, 36, 61);
pub const SIDEBAR_CARD_BORDER: Color32 = Color32::from_rgb(36, 53, 84);
pub const SIDEBAR_TEXT: Color32 = Color32::from_rgb(190, 203, 224);
pub const SIDEBAR_MUTED: Color32 = Color32::from_rgb(116, 135, 166);
pub const SIDEBAR_SELECTED: Color32 = Color32::from_rgb(32, 54, 94);
pub const SIDEBAR_HOVER: Color32 = Color32::from_rgb(23, 37, 63);
pub const SIDEBAR_ACCENT: Color32 = Color32::from_rgb(96, 158, 255);

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn bold_family() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, bold_family())
}

pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn text(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value).font(font(size)).color(color)
}

pub fn bold(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value).font(bold_font(size)).color(color)
}

pub fn install(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Light);
    install_fonts(ctx);

    let mut visuals = Visuals::light();
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.extreme_bg_color = SURFACE_ALT;
    visuals.faint_bg_color = SURFACE_ALT;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(43, 110, 255, 56);
    visuals.selection.stroke = Stroke::new(1.0, PRIMARY);
    visuals.hyperlink_color = PRIMARY;
    visuals.widgets.noninteractive.bg_fill = SURFACE;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = SURFACE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = SURFACE_ALT;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_fill = PRIMARY_SOFT;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals(visuals.clone());

    ctx.all_styles_mut(|style| {
        style.visuals = visuals.clone();
        style.spacing.item_spacing = vec2(8.0, 8.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size = vec2(36.0, 34.0);
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
        style.text_styles.insert(TextStyle::Body, font(14.0));
        style.text_styles.insert(TextStyle::Button, font(14.0));
        style.text_styles.insert(TextStyle::Small, font(12.0));
        style.text_styles.insert(TextStyle::Monospace, mono_font(13.0));
        style.text_styles.insert(TextStyle::Heading, bold_font(24.0));
    });
}

fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();

    let regular_candidates: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ];
    let bold_candidates: &[&str] = &[
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\msyhbd.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
    ];

    let regular = read_first(regular_candidates).or_else(|| read_first(bold_candidates));
    let bold = read_first(bold_candidates).or_else(|| regular.clone());

    let has_regular = if let Some(bytes) = regular {
        fonts
            .font_data
            .insert("cjk".to_string(), Arc::new(FontData::from_owned(bytes)));
        true
    } else {
        false
    };
    let has_bold = if let Some(bytes) = bold {
        fonts
            .font_data
            .insert("cjk_bold".to_string(), Arc::new(FontData::from_owned(bytes)));
        true
    } else {
        false
    };

    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_mono = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    if has_regular {
        let prop = fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default();
        if !prop.iter().any(|name| name == "cjk") {
            prop.push("cjk".to_string());
        }
        let mono = fonts.families.entry(FontFamily::Monospace).or_default();
        if !mono.iter().any(|name| name == "cjk") {
            mono.push("cjk".to_string());
        }
    }

    let mut bold_chain = Vec::new();
    if has_bold {
        bold_chain.push("cjk_bold".to_string());
    }
    if has_regular {
        bold_chain.push("cjk".to_string());
    }
    for name in &default_prop {
        if !bold_chain.contains(name) {
            bold_chain.push(name.clone());
        }
    }
    fonts.families.insert(bold_family(), bold_chain);

    if has_bold {
        let mono = fonts.families.entry(FontFamily::Monospace).or_default();
        if !mono.iter().any(|name| name == "cjk_bold") {
            mono.push("cjk_bold".to_string());
        }
    }
    let _ = default_mono;

    ctx.set_fonts(fonts);
}

fn read_first(paths: &[&str]) -> Option<Vec<u8>> {
    for path in paths {
        if Path::new(path).is_file() {
            if let Ok(bytes) = std::fs::read(path) {
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
    }
    None
}