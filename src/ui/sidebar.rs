use eframe::egui::{self, Align2, Color32, CursorIcon, Rect, Sense, Stroke, Ui, pos2, vec2};

use bt_wind::APP_VERSION;

use super::{
    app::{BtWindApp, Page},
    icons::{self, Icon},
    theme,
};

struct NavItem {
    page: Page,
    label: &'static str,
    icon: Icon,
    count: Option<usize>,
}

impl BtWindApp {
    pub(crate) fn show_sidebar(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let painter = ui.painter().clone();

        // 顶部品牌区
        let logo_rect = Rect::from_min_size(pos2(rect.left() + 20.0, rect.top() + 26.0), vec2(42.0, 42.0));
        painter.rect_filled(logo_rect, 13, theme::PRIMARY());
        // 轻微高光叠层，让纯色图标更有层次。
        painter.rect_filled(
            Rect::from_min_size(logo_rect.min, vec2(42.0, 20.0)),
            13,
            Color32::from_white_alpha(14),
        );
        icons::paint(
            &painter,
            logo_rect.shrink(9.0),
            Icon::Wind,
            Color32::WHITE,
            2.1,
        );
        painter.text(
            pos2(logo_rect.right() + 11.0, logo_rect.center().y - 8.0),
            Align2::LEFT_CENTER,
            "BT Wind",
            theme::bold_font(19.5),
            Color32::WHITE,
        );
        painter.text(
            pos2(logo_rect.right() + 12.0, logo_rect.center().y + 11.0),
            Align2::LEFT_CENTER,
            "纯下载 · 零打扰",
            theme::font(11.5),
            theme::SIDEBAR_MUTED(),
        );

        let mut target_page: Option<Page> = None;

        // 导航分组
        let item_x = rect.left() + 14.0;
        let item_w = rect.width() - 28.0;
        let mut y = rect.top() + 108.0;
        painter.text(
            pos2(item_x + 12.0, y),
            Align2::LEFT_CENTER,
            "下载管理",
            theme::font(11.0),
            theme::SIDEBAR_MUTED(),
        );
        y += 22.0;

        let all = self.tasks.len();
        let active = self.active_count();
        let completed = self.completed_count();
        let paused = self.paused_count();
        let items = [
            NavItem {
                page: Page::All,
                label: "全部任务",
                icon: Icon::Grid,
                count: Some(all),
            },
            NavItem {
                page: Page::Downloading,
                label: "正在下载",
                icon: Icon::Download,
                count: Some(active),
            },
            NavItem {
                page: Page::Completed,
                label: "已完成",
                icon: Icon::CheckCircle,
                count: Some(completed),
            },
            NavItem {
                page: Page::Paused,
                label: "已暂停",
                icon: Icon::Pause,
                count: Some(paused),
            },
        ];

        for item in &items {
            let item_rect = Rect::from_min_size(pos2(item_x, y), vec2(item_w, 46.0));
            if paint_nav_item(
                ui,
                item_rect,
                ("nav", item.label),
                item.label,
                item.icon,
                item.count,
                self.page == item.page,
            ) {
                target_page = Some(item.page);
            }
            y += 52.0;
        }

        // 分隔线
        let line_y = y + 6.0;
        painter.hline(
            (rect.left() + 22.0)..=(rect.right() - 22.0),
            line_y,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 16)),
        );
        y = line_y + 22.0;
        painter.text(
            pos2(item_x + 12.0, y),
            Align2::LEFT_CENTER,
            "系统",
            theme::font(11.0),
            theme::SIDEBAR_MUTED(),
        );
        y += 22.0;
        let system_items = [
            NavItem {
                page: Page::Traffic,
                label: "流量统计",
                icon: Icon::Traffic,
                count: None,
            },
            NavItem {
                page: Page::Settings,
                label: "设置",
                icon: Icon::Sliders,
                count: None,
            },
        ];
        for item in &system_items {
            let item_rect = Rect::from_min_size(pos2(item_x, y), vec2(item_w, 46.0));
            if paint_nav_item(
                ui,
                item_rect,
                ("nav", item.label),
                item.label,
                item.icon,
                item.count,
                self.page == item.page,
            ) {
                target_page = Some(item.page);
            }
            y += 52.0;
        }
        if let Some(page) = target_page {
            self.navigate_to(page);
        }

        // 底部引擎状态卡
        let card_h = 122.0;
        let card_rect = Rect::from_min_max(
            pos2(rect.left() + 14.0, rect.bottom() - 18.0 - card_h),
            pos2(rect.right() - 14.0, rect.bottom() - 18.0),
        );
        let painter = ui.painter();
        painter.rect_filled(card_rect, 14, theme::SIDEBAR_CARD());
        painter.rect_stroke(
            card_rect,
            14,
            Stroke::new(1.0, theme::SIDEBAR_CARD_BORDER()),
            egui::StrokeKind::Inside,
        );

        let cx = card_rect.left() + 15.0;
        let mut cy = card_rect.top() + 22.0;
        let pulse = 0.5 + 0.5 * (ui.input(|i| i.time) as f32 * 2.0).sin();
        painter.circle_filled(
            pos2(cx + 4.0, cy),
            7.0,
            Color32::from_rgba_unmultiplied(20, 190, 148, (34.0 + 30.0 * pulse) as u8),
        );
        painter.circle_filled(pos2(cx + 4.0, cy), 3.5, Color32::from_rgb(34, 211, 166));
        painter.text(
            pos2(cx + 17.0, cy),
            Align2::LEFT_CENTER,
            "引擎运行中",
            theme::bold_font(13.0),
            Color32::WHITE,
        );

        cy += 27.0;
        let port_text = match self.active_listen_port {
            Some(port) => format!("{port}"),
            None => "未监听".to_string(),
        };
        paint_status_line(painter, cx, cy, "监听端口", &port_text, card_rect.right() - 15.0);

        cy += 22.0;
        let (dht_text, dht_color) = if self.boot_dht_enabled {
            ("已启用", Color32::from_rgb(126, 222, 196))
        } else {
            ("已关闭", theme::SIDEBAR_TEXT())
        };
        paint_status_line_colored(
            painter,
            cx,
            cy,
            "DHT 网络",
            dht_text,
            dht_color,
            card_rect.right() - 15.0,
        );

        cy += 26.0;
        painter.hline(
            (card_rect.left() + 15.0)..=(card_rect.right() - 15.0),
            cy,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 12)),
        );
        painter.text(
            pos2(cx, cy + 16.0),
            Align2::LEFT_CENTER,
            format!("v{APP_VERSION}  ·  本地运行  ·  无账号"),
            theme::font(10.5),
            theme::SIDEBAR_MUTED(),
        );
    }
}

fn paint_status_line(painter: &egui::Painter, left: f32, center_y: f32, label: &str, value: &str, right: f32) {
    paint_status_line_colored(painter, left, center_y, label, value, theme::SIDEBAR_TEXT(), right);
}

fn paint_status_line_colored(
    painter: &egui::Painter,
    left: f32,
    center_y: f32,
    label: &str,
    value: &str,
    value_color: Color32,
    right: f32,
) {
    painter.text(
        pos2(left, center_y),
        Align2::LEFT_CENTER,
        label,
        theme::font(11.5),
        theme::SIDEBAR_MUTED(),
    );
    painter.text(
        pos2(right, center_y),
        Align2::RIGHT_CENTER,
        value,
        theme::bold_font(11.5),
        value_color,
    );
}

fn paint_nav_item(
    ui: &mut Ui,
    rect: Rect,
    id_salt: (&'static str, &'static str),
    label: &str,
    icon: Icon,
    count: Option<usize>,
    selected: bool,
) -> bool {
    let response = ui
        .interact(rect, ui.scope_id().with(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let hovered = response.hovered();
    let painter = ui.painter();

    if selected {
        painter.rect_filled(rect, 11, theme::SIDEBAR_SELECTED());
        painter.rect_filled(
            Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, 19.0)),
            2,
            theme::SIDEBAR_ACCENT(),
        );
    } else if hovered {
        painter.rect_filled(rect, 11, theme::SIDEBAR_HOVER());
    }

    let icon_color = if selected {
        theme::SIDEBAR_ACCENT()
    } else if hovered {
        Color32::WHITE
    } else {
        theme::SIDEBAR_TEXT()
    };
    let text_color = if selected || hovered {
        Color32::WHITE
    } else {
        theme::SIDEBAR_TEXT()
    };

    icons::paint(
        painter,
        Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(18.0, 18.0)),
        icon,
        icon_color,
        1.75,
    );
    painter.text(
        pos2(rect.left() + 48.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        if selected {
            theme::bold_font(14.0)
        } else {
            theme::font(14.0)
        },
        text_color,
    );

    if let Some(count) = count {
        if count > 0 {
            let badge_text = count.to_string();
            let count_color = if selected {
                Color32::from_rgb(214, 228, 255)
            } else {
                theme::SIDEBAR_MUTED()
            };
            painter.text(
                pos2(rect.right() - 14.0, rect.center().y),
                Align2::RIGHT_CENTER,
                badge_text,
                theme::bold_font(11.5),
                count_color,
            );
        }
    }

    response.clicked()
}