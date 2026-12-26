use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Frame, Id, Margin, Order, Painter, Pos2, Rect,
    Response, Sense, Stroke, StrokeKind, TextEdit, Ui, pos2, vec2,
};

use super::{
    icons::{self, Icon},
    theme,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Soft,
    Danger,
    DangerGhost,
}

#[derive(Debug, Clone, Copy)]
pub struct IconButtonStyle {
    pub color: Color32,
    pub hover_bg: Color32,
    pub hover_color: Color32,
}

impl IconButtonStyle {
    pub fn neutral() -> Self {
        Self {
            color: theme::TEXT_SUB(),
            hover_bg: theme::SLATE_SOFT(),
            hover_color: theme::TEXT(),
        }
    }

    pub fn primary() -> Self {
        Self {
            color: theme::PRIMARY_TEXT(),
            hover_bg: theme::PRIMARY_SOFT_HOVER(),
            hover_color: theme::PRIMARY(),
        }
    }

    pub fn danger() -> Self {
        Self {
            color: theme::TEXT_SUB(),
            hover_bg: theme::RED_SOFT(),
            hover_color: theme::RED(),
        }
    }

    }

pub fn measure_text(painter: &Painter, value: &str, font: FontId) -> f32 {
    painter
        .layout_no_wrap(value.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

/// 若文字超出宽度则截断并追加省略号。按字符二分，兼容中文。
pub fn elide(painter: &Painter, value: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 4.0 || value.is_empty() {
        return String::new();
    }
    if measure_text(painter, value, font.clone()) <= max_width {
        return value.to_owned();
    }
    let chars: Vec<char> = value.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high + 1) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if measure_text(painter, &candidate, font.clone()) <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut result: String = chars[..low].iter().collect();
    if !result.is_empty() {
        result.push('…');
    }
    result
}

pub fn button_sized(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    kind: ButtonKind,
    height: f32,
    min_width: f32,
) -> Response {
    button_enabled(ui, label, icon, kind, height, min_width, true)
}

pub fn button_enabled(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    kind: ButtonKind,
    height: f32,
    min_width: f32,
    enabled: bool,
) -> Response {
    let font = theme::bold_font(13.5);
    let text_width = measure_text(ui.painter(), label, font);
    let icon_extra = if icon.is_some() { 23.0 } else { 0.0 };
    let width = min_width.max(text_width + icon_extra + 28.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let id = ui.scope_id().with((
        "widget_button",
        rect.left().to_bits(),
        rect.top().to_bits(),
        label,
    ));
    button_at(ui, rect, id, label, icon, kind, enabled)
}

/// 在指定矩形内绘制按钮（由调用方负责布局）。
pub fn button_at(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    label: &str,
    icon: Option<Icon>,
    kind: ButtonKind,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut response = ui.interact(rect, id, sense);
    if enabled {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
    }
    paint_button(
        ui.painter(),
        rect,
        &response,
        label,
        icon,
        kind,
        enabled,
    );
    response
}

fn paint_button(
    painter: &Painter,
    rect: Rect,
    response: &Response,
    label: &str,
    icon: Option<Icon>,
    kind: ButtonKind,
    enabled: bool,
) {
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let radius = (rect.height() * 0.28).min(12.0) as u8;

    let (bg, fg, border) = match kind {
        ButtonKind::Primary => {
            let bg = if !enabled {
                Color32::from_rgb(180, 202, 244)
            } else if pressed {
                theme::PRIMARY_PRESSED()
            } else if hovered {
                theme::PRIMARY_HOVER()
            } else {
                theme::PRIMARY()
            };
            (bg, Color32::WHITE, Color32::TRANSPARENT)
        }
        ButtonKind::Secondary => {
            let bg = if !enabled {
                theme::SURFACE_ALT()
            } else if pressed {
                Color32::from_rgb(236, 241, 248)
            } else if hovered {
                theme::SURFACE_ALT()
            } else {
                theme::SURFACE()
            };
            let border = if !enabled {
                theme::BORDER()
            } else if hovered {
                theme::BORDER_STRONG()
            } else {
                theme::BORDER()
            };
            let fg = if enabled { theme::TEXT() } else { theme::TEXT_MUTED() };
            (bg, fg, border)
        }
        ButtonKind::Soft => {
            let bg = if !enabled {
                theme::SLATE_SOFT()
            } else if pressed {
                Color32::from_rgb(205, 223, 255)
            } else if hovered {
                theme::PRIMARY_SOFT_HOVER()
            } else {
                theme::PRIMARY_SOFT()
            };
            let fg = if enabled {
                theme::PRIMARY_TEXT()
            } else {
                theme::TEXT_MUTED()
            };
            (bg, fg, Color32::TRANSPARENT)
        }
        ButtonKind::Danger => {
            let bg = if !enabled {
                Color32::from_rgb(243, 185, 188)
            } else if pressed {
                Color32::from_rgb(194, 46, 52)
            } else if hovered {
                theme::RED_HOVER()
            } else {
                theme::RED()
            };
            (bg, Color32::WHITE, Color32::TRANSPARENT)
        }
        ButtonKind::DangerGhost => {
            let bg = if pressed {
                Color32::from_rgb(252, 222, 224)
            } else if hovered {
                theme::RED_SOFT()
            } else {
                Color32::TRANSPARENT
            };
            let fg = if enabled { theme::RED() } else { theme::TEXT_MUTED() };
            (bg, fg, Color32::TRANSPARENT)
        }
    };

    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, bg);
    }
    if border != Color32::TRANSPARENT {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
    }

    let font = theme::bold_font(13.5);
    let text_width = measure_text(painter, label, font.clone());
    let icon_extra = if icon.is_some() { 23.0 } else { 0.0 };
    let mut x = rect.center().x - (text_width + icon_extra) * 0.5;
    if let Some(icon) = icon {
        let icon_rect = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
        icons::paint(painter, icon_rect, icon, fg, 1.8);
        x += 23.0;
    }
    painter.text(
        pos2(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
}

pub fn icon_button_at(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    style: IconButtonStyle,
    tooltip: &str,
    enabled: bool,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let mut response = ui.interact(rect, id, sense);
    if enabled {
        response = response.on_hover_cursor(CursorIcon::PointingHand);
        if !tooltip.is_empty() {
            response = response.on_hover_text(tooltip);
        }
    }
    let hovered = enabled && (response.hovered() || response.is_pointer_button_down_on());
    if hovered {
        ui.painter()
            .rect_filled(rect, (rect.width() * 0.28).min(10.0) as u8, style.hover_bg);
    }
    let color = if !enabled {
        theme::TEXT_MUTED()
    } else if hovered {
        style.hover_color
    } else {
        style.color
    };
    let icon_size = (rect.width() * 0.52).clamp(14.0, 20.0);
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(icon_size, icon_size)),
        icon,
        color,
        1.75,
    );
    response
}

/// 在指定矩形内绘制开关（调用方负责布局）。
pub fn toggle_at(ui: &mut Ui, rect: Rect, value: &mut bool) -> Response {
    let id = ui.scope_id().with(("toggle_at", rect.left().to_bits(), rect.top().to_bits()));
    let mut response = ui.interact(rect, id, Sense::click());
    response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.clicked() {
        *value = !*value;
    }
    let track = if *value {
        if response.hovered() {
            theme::PRIMARY_HOVER()
        } else {
            theme::PRIMARY()
        }
    } else if response.hovered() {
        Color32::from_rgb(190, 202, 220)
    } else {
        Color32::from_rgb(205, 215, 229)
    };
    let painter = ui.painter();
    painter.rect_filled(rect, 12, track);
    let cx = if *value {
        rect.right() - 12.0
    } else {
        rect.left() + 12.0
    };
    painter.circle_filled(pos2(cx, rect.center().y + 1.0), 9.0, Color32::from_black_alpha(18));
    painter.circle_filled(pos2(cx, rect.center().y), 9.0, Color32::WHITE);
    response
}

/// 绘制圆角进度条。`animated_phase` 为 Some 时叠加流动高光。
pub fn paint_progress(
    painter: &Painter,
    rect: Rect,
    fraction: f32,
    fill: Color32,
    track: Color32,
    animated_phase: Option<f32>,
) {
    let fraction = fraction.clamp(0.0, 1.0);
    let radius = (rect.height() * 0.5).round() as u8;
    painter.rect_filled(rect, radius, track);
    let width = rect.width() * fraction;
    if width <= 0.5 {
        return;
    }
    let fill_rect = Rect::from_min_size(rect.min, vec2(width, rect.height()));
    painter.rect_filled(fill_rect, radius, fill);
    if let Some(phase) = animated_phase {
        if width > 12.0 {
            let clipped = painter.with_clip_rect(fill_rect.intersect(painter.clip_rect()));
            let span = width + 80.0;
            let x = fill_rect.left() - 50.0 + (phase * 90.0).rem_euclid(span);
            clipped.rect_filled(
                Rect::from_center_size(pos2(x, rect.center().y), vec2(40.0, rect.height())),
                radius,
                Color32::from_white_alpha(58),
            );
        }
    }
}

pub fn paint_badge(
    painter: &Painter,
    right_center: Pos2,
    label: &str,
    fg: Color32,
    bg: Color32,
) -> Rect {
    let font = theme::bold_font(11.5);
    let text_width = measure_text(painter, label, font.clone());
    let width = text_width + 20.0;
    let rect = Rect::from_min_size(
        pos2(right_center.x - width, right_center.y - 11.0),
        vec2(width, 22.0),
    );
    painter.rect_filled(rect, 11, bg);
    painter.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    rect
}

/// 在给定区域内放置垂直居中的透明单行输入控件（调用方负责边框与布局）。
///
/// egui 0.38 的 TextEdit 默认文本对齐是 `LEFT_TOP`，且最小高度为 `interact_size.y`；
/// 这里显式使用 `LEFT_CENTER`，并把编辑区域按最小高度居中摆放，保证文字落在可视区域正中。
pub fn singleline_at(
    ui: &mut Ui,
    rect: Rect,
    value: &mut String,
    hint: &str,
    id: Id,
    font_size: f32,
) -> Response {
    let edit_h = rect.height().max(ui.spacing().interact_size.y);
    let edit_rect = Rect::from_center_size(rect.center(), vec2(rect.width().max(12.0), edit_h));
    ui.put(
        edit_rect,
        TextEdit::singleline(value)
            .id(id)
            .frame(Frame::NONE)
            .margin(Margin::same(0))
            .align(Align2::LEFT_CENTER)
            .min_size(vec2(0.0, edit_h))
            .desired_width(f32::INFINITY)
            .hint_text(theme::text(hint, font_size, theme::TEXT_MUTED()))
            .font(theme::font(font_size))
            .text_color(theme::TEXT()),
    )
}

/// 在指定矩形内绘制带自绘边框的单行输入框（调用方负责布局）。
pub fn text_input_at(
    ui: &mut Ui,
    rect: Rect,
    value: &mut String,
    hint: &str,
    id: Id,
) -> Response {
    paint_input_backdrop(ui.painter(), rect, false);
    let edit_area = Rect::from_min_max(
        pos2(rect.left() + 12.0, rect.top()),
        pos2(rect.right() - 12.0, rect.bottom()),
    );
    let response = singleline_at(ui, edit_area, value, hint, id, 14.0);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            10,
            Stroke::new(1.5, theme::PRIMARY()),
            StrokeKind::Inside,
        );
    }
    response
}

/// 在指定矩形内绘制带自绘边框的多行输入框（调用方负责布局）。
pub fn text_area_at(
    ui: &mut Ui,
    rect: Rect,
    value: &mut String,
    hint: &str,
    id: Id,
) -> Response {
    paint_input_backdrop(ui.painter(), rect, false);
    let input_rect = rect.shrink2(vec2(12.0, 10.0));
    let response = ui.put(
        input_rect,
        TextEdit::multiline(value)
            .id(id)
            .frame(Frame::NONE)
            .margin(Margin::same(0))
            .desired_width(f32::INFINITY)
            .desired_rows(5)
            .hint_text(theme::text(hint, 13.5, theme::TEXT_MUTED()))
            .font(theme::font(13.5))
            .text_color(theme::TEXT()),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            12,
            Stroke::new(1.5, theme::PRIMARY()),
            StrokeKind::Inside,
        );
    }
    response
}

fn paint_input_backdrop(painter: &Painter, rect: Rect, error: bool) {
    painter.rect_filled(rect, 10, theme::SURFACE());
    painter.rect_stroke(
        rect,
        10,
        Stroke::new(
            1.0,
            if error { theme::RED() } else { theme::BORDER() },
        ),
        StrokeKind::Inside,
    );
}

/// 弹窗背后的半透明遮罩，同时拦截下方界面的点击。
pub fn modal_scrim(ctx: &egui::Context, salt: &'static str) -> Response {
    let screen = ctx.content_rect();
    egui::Area::new(Id::unique(("modal_scrim", salt)))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_clip_rect(screen);
            let (rect, response) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0, Color32::from_rgba_unmultiplied(8, 14, 28, 132));
            response
        })
        .inner
}

pub fn modal_frame() -> Frame {
    Frame::new()
        .fill(theme::SURFACE())
        .corner_radius(18)
        .inner_margin(Margin::same(24))
        .shadow(egui::Shadow {
            offset: [0, 18],
            blur: 60,
            spread: 0,
            color: Color32::from_black_alpha(78),
        })
}