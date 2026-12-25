#![allow(dead_code, non_snake_case)]
use eframe::egui::{
    self, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, RichText, Stroke,
    TextStyle, Visuals, vec2,
};
use std::{path::Path, sync::{Arc, atomic::{AtomicBool, Ordering}}};

pub const SIDEBAR_W: f32 = 228.0;
pub const DETAILS_W: f32 = 344.0;
pub const PAGE_PAD: f32 = 28.0;

static DARK: AtomicBool = AtomicBool::new(false);

pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

pub fn is_dark_theme(dark: bool) -> bool { dark }

fn pick(light: (u8, u8, u8), dark: (u8, u8, u8)) -> Color32 {
    let (r, g, b) = if is_dark() { dark } else { light };
    Color32::from_rgb(r, g, b)
}

pub fn BG() -> Color32 { pick((244, 247, 251), (15, 22, 36)) }
pub fn SURFACE() -> Color32 { pick((255, 255, 255), (23, 33, 52)) }
pub fn SURFACE_ALT() -> Color32 { pick((247, 249, 252), (30, 43, 66)) }
pub fn BORDER() -> Color32 { pick((229, 235, 243), (43, 58, 86)) }
pub fn BORDER_STRONG() -> Color32 { pick((205, 217, 234), (60, 80, 114)) }

pub fn TEXT() -> Color32 { pick((20, 30, 48), (230, 237, 247)) }
pub fn TEXT_SUB() -> Color32 { pick((98, 112, 138), (164, 179, 204)) }
pub fn TEXT_MUTED() -> Color32 { pick((147, 160, 181), (117, 134, 163)) }

pub fn PRIMARY() -> Color32 { pick((43, 110, 255), (77, 141, 255)) }
pub fn PRIMARY_HOVER() -> Color32 { pick((30, 92, 234), (106, 160, 255)) }
pub fn PRIMARY_PRESSED() -> Color32 { pick((24, 79, 208), (61, 123, 224)) }
pub fn PRIMARY_SOFT() -> Color32 { pick((233, 241, 255), (31, 52, 92)) }
pub fn PRIMARY_SOFT_HOVER() -> Color32 { pick((220, 233, 255), (39, 65, 112)) }
pub fn PRIMARY_TEXT() -> Color32 { pick((34, 92, 224), (127, 176, 255)) }

pub fn TEAL() -> Color32 { pick((14, 165, 128), (45, 212, 168)) }
pub fn TEAL_SOFT() -> Color32 { pick((228, 247, 241), (22, 58, 54)) }
pub fn AMBER() -> Color32 { pick((224, 146, 18), (240, 178, 74)) }
pub fn AMBER_TEXT() -> Color32 { pick((176, 108, 6), (244, 194, 106)) }
pub fn AMBER_SOFT() -> Color32 { pick((255, 244, 220), (58, 46, 24)) }
pub fn RED() -> Color32 { pick((229, 72, 77), (255, 107, 112)) }
pub fn RED_HOVER() -> Color32 { pick((212, 56, 62), (255, 133, 137)) }
pub fn RED_SOFT() -> Color32 { pick((254, 236, 237), (61, 32, 38)) }
pub fn PURPLE() -> Color32 { pick((112, 86, 232), (167, 139, 250)) }
pub fn PURPLE_SOFT() -> Color32 { pick((239, 235, 255), (45, 38, 78)) }
pub fn SLATE_SOFT() -> Color32 { pick((238, 242, 247), (36, 50, 74)) }

// 卡片选中 / 悬停底色与通用语义色（随主题变化）。
pub fn CARD_SELECTED() -> Color32 { pick((240, 246, 255), (28, 45, 76)) }
pub fn CARD_HOVER() -> Color32 { pick((250, 252, 255), (27, 39, 61)) }
pub fn SUCCESS_TEXT() -> Color32 { pick((11, 132, 102), (52, 211, 153)) }
pub fn PAUSED_TEXT() -> Color32 { pick((90, 104, 127), (164, 179, 204)) }
pub fn PAUSED_ACCENT() -> Color32 { pick((126, 142, 166), (140, 158, 187)) }
pub fn CHIP_BG() -> Color32 { pick((238, 243, 250), (30, 43, 66)) }
pub fn SCRIM() -> Color32 { Color32::from_rgba_unmultiplied(10, 16, 28, if is_dark() { 150 } else { 96 }) }

// ── 侧栏色板 ──────────────────────────────────────────────────────────────
pub fn SIDEBAR_BG() -> Color32 { pick((15, 24, 42), (9, 15, 27)) }
pub fn SIDEBAR_CARD() -> Color32 { pick((23, 36, 61), (17, 27, 46)) }
pub fn SIDEBAR_CARD_BORDER() -> Color32 { pick((36, 53, 84), (30, 45, 72)) }
pub fn SIDEBAR_TEXT() -> Color32 { pick((190, 203, 224), (190, 203, 224)) }
pub fn SIDEBAR_MUTED() -> Color32 { pick((116, 135, 166), (116, 135, 166)) }
pub fn SIDEBAR_SELECTED() -> Color32 { pick((32, 54, 94), (28, 48, 86)) }
pub fn SIDEBAR_HOVER() -> Color32 { pick((23, 37, 63), (21, 34, 58)) }
pub fn SIDEBAR_ACCENT() -> Color32 { Color32::from_rgb(96, 158, 255) }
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

pub fn install(ctx: &Context, dark: bool) {
    install_fonts(ctx);
    apply(ctx, dark);
}

/// 安装字体（同一进程内每个 Context 只装一次）。
pub fn install_fonts_once(ctx: &Context) {
    use std::sync::atomic::AtomicUsize;
    static LAST: AtomicUsize = AtomicUsize::new(0);
    let key = ctx as *const Context as usize;
    if LAST.swap(key, Ordering::Relaxed) != key {
        install_fonts(ctx);
    }
}

/// 应用浅色 / 深色主题到 egui 样式与全局调色板。
pub fn apply(ctx: &Context, dark: bool) {
    DARK.store(dark, Ordering::Relaxed);
    ctx.set_theme(if dark { egui::ThemePreference::Dark } else { egui::ThemePreference::Light });
    let mut visuals = if dark { Visuals::dark() } else { Visuals::light() };
    visuals.panel_fill = BG();
    visuals.window_fill = SURFACE();
    visuals.extreme_bg_color = SURFACE_ALT();
    visuals.faint_bg_color = SURFACE_ALT();
    visuals.override_text_color = Some(TEXT());
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(43, 110, 255, 56);
    visuals.selection.stroke = Stroke::new(1.0, PRIMARY());
    visuals.hyperlink_color = PRIMARY();
    visuals.widgets.noninteractive.bg_fill = SURFACE();
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT());
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, TEXT_MUTED());
    visuals.widgets.inactive.bg_fill = SURFACE();
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER());
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT());
    visuals.widgets.hovered.bg_fill = SURFACE_ALT();
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG());
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT());
    visuals.widgets.active.bg_fill = PRIMARY_SOFT();
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, PRIMARY());
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT());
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