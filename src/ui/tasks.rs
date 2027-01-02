use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Frame, Key, Layout, Margin, Rect, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use bt_wind::{
    TaskKind, TaskSort, TaskStatus, TaskView, UpdateState, VerifyState,
    util::{format_bytes, format_eta, format_speed, percent_text},
};

use super::{
    app::{BtWindApp, Page, ToastKind},
    icons::{self, Icon},
    theme,
    widgets::{self, ButtonKind, IconButtonStyle},
};

const TASK_CARD_H: f32 = 112.0;

pub(crate) struct StatusStyle {
    pub label: &'static str,
    pub fg: Color32,
    pub bg: Color32,
    pub accent: Color32,
    pub soft: Color32,
    pub icon: Icon,
    pub spinner: bool,
}

pub(crate) fn status_style(status: &TaskStatus) -> StatusStyle {
    match status {
        TaskStatus::FetchingMetadata => StatusStyle {
            label: "获取信息",
            fg: theme::PURPLE(),
            bg: theme::PURPLE_SOFT(),
            accent: theme::PURPLE(),
            soft: theme::PURPLE_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        },
        TaskStatus::Checking => StatusStyle {
            label: "校验中",
            fg: theme::AMBER_TEXT(),
            bg: theme::AMBER_SOFT(),
            accent: theme::AMBER(),
            soft: theme::AMBER_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        },
        TaskStatus::Downloading => StatusStyle {
            label: "下载中",
            fg: theme::PRIMARY_TEXT(),
            bg: theme::PRIMARY_SOFT(),
            accent: theme::PRIMARY(),
            soft: theme::PRIMARY_SOFT(),
            icon: Icon::Download,
            spinner: false,
        },
        TaskStatus::Completed => StatusStyle {
            label: "已完成",
            fg: theme::SUCCESS_TEXT(),
            bg: theme::TEAL_SOFT(),
            accent: theme::TEAL(),
            soft: theme::TEAL_SOFT(),
            icon: Icon::CheckCircle,
            spinner: false,
        },
        TaskStatus::Paused => StatusStyle {
            label: "已暂停",
            fg: theme::PAUSED_TEXT(),
            bg: theme::SLATE_SOFT(),
            accent: theme::PAUSED_ACCENT(),
            soft: theme::SLATE_SOFT(),
            icon: Icon::Pause,
            spinner: false,
        },
        TaskStatus::Error(_) => StatusStyle {
            label: "出错",
            fg: theme::RED(),
            bg: theme::RED_SOFT(),
            accent: theme::RED(),
            soft: theme::RED_SOFT(),
            icon: Icon::Alert,
            spinner: false,
        },
    }
}

pub(crate) fn task_status_style(task: &TaskView) -> StatusStyle {
    if task.queued && task.status.is_paused() {
        return StatusStyle {
            label: "排队中",
            fg: theme::PRIMARY_TEXT(),
            bg: theme::PRIMARY_SOFT(),
            accent: theme::PRIMARY(),
            soft: theme::PRIMARY_SOFT(),
            icon: Icon::Loader,
            spinner: false,
        };
    }
    if task.migrating {
        return StatusStyle {
            label: "迁移中",
            fg: theme::PURPLE(),
            bg: theme::PURPLE_SOFT(),
            accent: theme::PURPLE(),
            soft: theme::PURPLE_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        };
    }
    if task.is_verifying() {
        return StatusStyle {
            label: "校验中",
            fg: theme::AMBER_TEXT(),
            bg: theme::AMBER_SOFT(),
            accent: theme::AMBER(),
            soft: theme::AMBER_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        };
    }
    if task.is_updating() {
        return StatusStyle {
            label: "更新中",
            fg: theme::PRIMARY_TEXT(),
            bg: theme::PRIMARY_SOFT(),
            accent: theme::PRIMARY(),
            soft: theme::PRIMARY_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        };
    }
    if task.is_checking_update() {
        return StatusStyle {
            label: "检查中",
            fg: theme::AMBER_TEXT(),
            bg: theme::AMBER_SOFT(),
            accent: theme::AMBER(),
            soft: theme::AMBER_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        };
    }
    if task.verify.is_repairing() && task.status.is_active() {
        return StatusStyle {
            label: "修复中",
            fg: theme::PRIMARY_TEXT(),
            bg: theme::PRIMARY_SOFT(),
            accent: theme::PRIMARY(),
            soft: theme::PRIMARY_SOFT(),
            icon: Icon::Loader,
            spinner: true,
        };
    }
    if task.status.is_completed() && task.verify.is_failed() {
        return StatusStyle {
            label: "校验失败",
            fg: theme::RED(),
            bg: theme::RED_SOFT(),
            accent: theme::RED(),
            soft: theme::RED_SOFT(),
            icon: Icon::Alert,
            spinner: false,
        };
    }
    if task.status.is_completed() && task.update.is_pending_replace() {
        return StatusStyle {
            label: "待替换",
            fg: theme::AMBER_TEXT(),
            bg: theme::AMBER_SOFT(),
            accent: theme::AMBER(),
            soft: theme::AMBER_SOFT(),
            icon: Icon::Alert,
            spinner: false,
        };
    }
    if task.status.is_completed() && matches!(task.update, UpdateState::Available { .. }) {
        return StatusStyle {
            label: "有新版本",
            fg: theme::PRIMARY_TEXT(),
            bg: theme::PRIMARY_SOFT(),
            accent: theme::PRIMARY(),
            soft: theme::PRIMARY_SOFT(),
            icon: Icon::Download,
            spinner: false,
        };
    }
    status_style(&task.status)
}

pub(crate) fn task_percent_text(task: &TaskView) -> String {
    if task.migrating {
        if task.migrate_total_bytes == 0 && task.migrate_bytes == 0 && task.migrate_progress <= 0.0 {
            "—".to_string()
        } else {
            percent_text(task.migrate_progress, task.migrate_progress >= 1.0)
        }
    } else if task.is_verifying() || task.is_updating() {
        percent_text(task.progress, false)
    } else if task.finished {
        "100%".to_string()
    } else if task.kind == TaskKind::Http && task.total_bytes == 0 {
        "—".to_string()
    } else {
        percent_text(task.progress, task.finished)
    }
}

impl BtWindApp {
    pub(crate) fn show_tasks_page(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let pad = if full.width() < 720.0 { 20.0 } else { theme::PAGE_PAD };
        let content = Rect::from_min_max(
            pos2(full.left() + pad, full.top() + 20.0),
            pos2(full.right() - pad, full.bottom() - 16.0),
        );
        let width = content.width();

        // 顶栏
        let header_rect = Rect::from_min_size(content.min, vec2(width, 60.0));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("header_scope")
                .max_rect(header_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(width);
                self.show_page_header(ui);
            },
        );
        let mut y = header_rect.bottom() + 14.0;

        // 快捷添加栏（输入行 + 保存位置行）
        let quick_rect = Rect::from_min_size(pos2(content.left(), y), vec2(width, 102.0));
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("quick_add_scope")
                .max_rect(quick_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(width);
                self.show_quick_add(ui, quick_rect);
            },
        );
        y = quick_rect.bottom() + 12.0;

        // 后台添加进度
        if !self.pending_labels.is_empty() {
            let banner = Rect::from_min_size(pos2(content.left(), y), vec2(width, 44.0));
            paint_pending_banner(ui, banner, &self.pending_labels);
            y = banner.bottom() + 12.0;
        }

        // 数据概览
        let stats_top = y;
        let stats_h = self.paint_stats_cards(ui, Rect::from_min_size(pos2(content.left(), y), vec2(width, 120.0)));
        y = stats_top + stats_h + 14.0;

        // 任务列表标题行
        let filtered = self.filtered_tasks();
        let title_rect = Rect::from_min_size(pos2(content.left(), y), vec2(width, 26.0));
        let title_w = widgets::measure_text(ui.painter(), "任务列表", theme::bold_font(15.0));
        let sub_text = if self.search.trim().is_empty() {
            format!("共 {} 个任务", filtered.len())
        } else {
            format!("搜索到 {} 个任务", filtered.len())
        };
        let sub_w = widgets::measure_text(ui.painter(), &sub_text, theme::font(12.0));
        // 右侧固定为“全部继续 / 全部暂停 / 批量管理”三个按钮，共 256。
        let toolbar_w = 256.0;
        let reserved_right = title_rect.right() - toolbar_w - 10.0;
        let full_sort_w = 136.0;
        let show_count =
            title_rect.left() + title_w + 10.0 + sub_w + 14.0 + full_sort_w <= reserved_right;
        let text_right = paint_list_title(ui, title_rect, &sub_text, show_count);
        let sort_left = text_right + if show_count { 14.0 } else { 10.0 };
        let sort_right = reserved_right.min(sort_left + full_sort_w);
        if sort_right - sort_left >= 64.0 {
            let sort_rect = Rect::from_min_size(
                pos2(sort_left, title_rect.top()),
                vec2(sort_right - sort_left, title_rect.height()),
            );
            self.show_sort_control(ui, sort_rect);
        }
        self.show_list_toolbar(ui, title_rect);
        y = title_rect.bottom() + 8.0;

        // 任务列表主体
        let list_rect = Rect::from_min_max(pos2(content.left(), y), content.max);
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("task_list_scope")
                .max_rect(list_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(list_rect.width());
                ui.set_height(list_rect.height());
                self.show_task_list(ui, list_rect, filtered);
            },
        );
    }

    fn show_quick_add(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, 16, theme::SURFACE());
        painter.rect_stroke(rect, 16, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);

        let inner = rect.shrink2(vec2(14.0, 13.0));
        let row_rect = Rect::from_min_size(inner.min, vec2(inner.width(), 44.0));
        let mut submit = false;
        let mut open_file = false;
        let save_hint = format!(
            "选择一个或多个 .torrent 文件并保存到：{}",
            self.effective_download_dir().display()
        );
        // 打开详情面板或窗口较窄时，隐藏“打开种子”按钮，把空间留给输入框。
        // 仍可通过新建下载弹窗、空态按钮或拖放添加种子文件。
        let show_open_button = rect.width() >= 470.0;

        ui.scope_builder(
            UiBuilder::new()
                .id_salt("quick_add_row")
                .max_rect(row_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;

                let (tile, _) = ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                ui.painter().rect_filled(tile, 12, theme::PRIMARY_SOFT());
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(tile.center(), vec2(20.0, 20.0)),
                    Icon::Link,
                    theme::PRIMARY(),
                    1.9,
                );

                let buttons_w = if show_open_button { 102.0 + 106.0 + 12.0 } else { 102.0 };
                let input_w = (ui.available_width() - buttons_w - 16.0).max(120.0);
                let frame = Frame::new()
                    .fill(theme::SURFACE_ALT())
                    .corner_radius(10)
                    .stroke(Stroke::new(1.0, theme::BORDER()))
                    .inner_margin(Margin::symmetric(12, 7));

                let response = frame
                    .show(ui, |ui| {
                        ui.set_width((input_w - 24.0).max(60.0));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.quick_add)
                                .id(ui.scope_id().with("quick_add_input"))
                                .frame(Frame::NONE)
                                .margin(Margin::same(0))
                                .align(Align2::LEFT_CENTER)
                                .desired_width(f32::INFINITY)
                                .hint_text(theme::text(
                                    "粘贴下载直链、磁力链接或 40 位特征码，按回车开始",
                                    13.5,
                                    theme::TEXT_MUTED(),
                                ))
                                .font(theme::font(13.5))
                                .text_color(theme::TEXT()),
                        )
                    });
                if response.inner.has_focus() {
                    ui.painter().rect_stroke(
                        response.response.rect,
                        10,
                        Stroke::new(1.5, theme::PRIMARY()),
                        StrokeKind::Inside,
                    );
                }
                if response.inner.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    submit = true;
                }

                if widgets::button_sized(
                    ui,
                    "解析下载",
                    Some(Icon::Download),
                    ButtonKind::Primary,
                    40.0,
                    102.0,
                )
                .clicked()
                {
                    submit = true;
                }
                if show_open_button
                    && widgets::button_sized(
                        ui,
                        "打开种子",
                        Some(Icon::Folder),
                        ButtonKind::Secondary,
                        40.0,
                        106.0,
                    )
                    .on_hover_text(save_hint)
                    .clicked()
                {
                    open_file = true;
                }
            },
        );

        let location_rect = Rect::from_min_size(
            pos2(inner.left(), row_rect.bottom() + 6.0),
            vec2(inner.width(), 26.0),
        );
        self.show_quick_location_row(ui, location_rect);

        if submit {
            self.submit_quick_add();
        }
        if open_file {
            self.pick_and_add_torrent();
        }
    }

    /// 快捷添加栏第二行：展示并选择本次新建任务的保存位置，默认跟随设置中的下载目录。
    fn show_quick_location_row(&mut self, ui: &mut Ui, rect: Rect) {
        let effective = self.effective_download_dir();
        let is_custom = self.quick_target_dir.is_some();
        let right = rect.right();
        let locate_w = 94.0;
        let reset_w = 78.0;
        let gap = 8.0;

        let locate_rect = Rect::from_min_size(pos2(right - locate_w, rect.top()), vec2(locate_w, rect.height()));
        let reset_rect = is_custom.then(|| {
            Rect::from_min_size(
                pos2(locate_rect.left() - gap - reset_w, rect.top()),
                vec2(reset_w, rect.height()),
            )
        });
        let controls_left = reset_rect.map(|r| r.left()).unwrap_or(locate_rect.left());
        let pill_rect = Rect::from_min_max(rect.min, pos2(controls_left - 12.0, rect.max.y));

        let pill_id = ui.scope_id().with("quick_target_pill");
        let pill_resp = ui
            .interact(pill_rect, pill_id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{}：{}\n点击更改保存位置",
                if is_custom {
                    "当前保存位置"
                } else {
                    "默认保存位置（跟随设置中的下载目录）"
                },
                effective.display()
            ));
        let pill_clicked = pill_resp.clicked();
        let pill_hovered = pill_resp.hovered();

        {
            let painter = ui.painter();
            painter.rect_filled(
                pill_rect,
                8,
                if pill_hovered {
                    theme::PRIMARY_SOFT()
                } else {
                    theme::SURFACE_ALT()
                },
            );
            painter.rect_stroke(
                pill_rect,
                8,
                Stroke::new(
                    1.0,
                    if pill_hovered {
                        theme::BORDER_STRONG()
                    } else {
                        theme::BORDER()
                    },
                ),
                StrokeKind::Inside,
            );

            let icon_rect = Rect::from_center_size(
                pos2(pill_rect.left() + 17.0, pill_rect.center().y),
                vec2(14.0, 14.0),
            );
            icons::paint(painter, icon_rect, Icon::Folder, theme::TEXT_SUB(), 1.6);

            let mut x = pill_rect.left() + 29.0;
            painter.text(
                pos2(x, pill_rect.center().y),
                Align2::LEFT_CENTER,
                "保存到",
                theme::font(12.0),
                theme::TEXT_MUTED(),
            );
            x += widgets::measure_text(painter, "保存到", theme::font(12.0)) + 8.0;

            let badge_label = if is_custom { "自定义" } else { "默认" };
            let badge_font = theme::bold_font(10.5);
            let badge_w = widgets::measure_text(painter, badge_label, badge_font.clone()) + 12.0;
            let badge_rect = Rect::from_min_size(pos2(x, pill_rect.center().y - 9.0), vec2(badge_w, 18.0));
            let (badge_bg, badge_fg) = if is_custom {
                (theme::AMBER_SOFT(), theme::AMBER_TEXT())
            } else {
                (theme::PRIMARY_SOFT(), theme::PRIMARY_TEXT())
            };
            painter.rect_filled(badge_rect, 5, badge_bg);
            painter.text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                badge_label,
                badge_font,
                badge_fg,
            );
            x = badge_rect.right() + 8.0;

            let path_font = theme::font(12.5);
            let max_path_w = (pill_rect.right() - 10.0 - x).max(0.0);
            let path_text = widgets::elide(
                painter,
                &effective.to_string_lossy(),
                path_font.clone(),
                max_path_w,
            );
            painter.text(
                pos2(x, pill_rect.center().y),
                Align2::LEFT_CENTER,
                path_text,
                path_font,
                theme::TEXT(),
            );
        }

        let mut pick_clicked = pill_clicked;
        if widgets::button_at(
            ui,
            locate_rect,
            ui.scope_id().with("quick_target_browse"),
            "更改位置",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            true,
        )
        .clicked()
        {
            pick_clicked = true;
        }

        let mut reset_clicked = false;
        if let Some(reset_rect) = reset_rect {
            if widgets::button_at(
                ui,
                reset_rect,
                ui.scope_id().with("quick_target_reset"),
                "恢复默认",
                None,
                ButtonKind::Secondary,
                true,
            )
            .on_hover_text("恢复为设置中的默认下载目录")
            .clicked()
            {
                reset_clicked = true;
            }
        }

        if reset_clicked {
            self.quick_target_dir = None;
            self.toast(
                format!("已恢复默认保存位置：{}", self.engine.download_dir().display()),
                ToastKind::Info,
            );
        } else if pick_clicked {
            self.pick_quick_target_dir();
        }
    }

    fn paint_stats_cards(&self, ui: &Ui, rect: Rect) -> f32 {
        let gap = 12.0;
        let cols = if rect.width() >= 760.0 { 4 } else { 2 };
        let rows = (4 + cols - 1) / cols;
        let card_w = (rect.width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let card_h = if rows == 1 { 86.0 } else { 78.0 };
        let total_h = rows as f32 * card_h + (rows as f32 - 1.0) * gap;

        let cards = [
            (
                "下载速度",
                format_speed(self.total_download_bps()),
                "全局实时下载速度",
                Icon::Download,
                theme::PRIMARY(),
                theme::PRIMARY_SOFT(),
            ),
            (
                "上传速度",
                format_speed(self.total_upload_bps()),
                "正在共享给其他节点",
                Icon::Upload,
                theme::TEAL(),
                theme::TEAL_SOFT(),
            ),
            (
                "进行中",
                format!("{} 个", self.active_count()),
                "下载与校验中的任务",
                Icon::Refresh,
                theme::AMBER_TEXT(),
                theme::AMBER_SOFT(),
            ),
            (
                "已完成",
                format!("{} 个", self.completed_count()),
                "已保存到本地的任务",
                Icon::CheckCircle,
                theme::PURPLE(),
                theme::PURPLE_SOFT(),
            ),
        ];

        let painter = ui.painter();
        for (index, (label, value, sub, icon, accent, soft)) in cards.iter().enumerate() {
            let col = index % cols;
            let row = index / cols;
            let x = rect.left() + col as f32 * (card_w + gap);
            let y = rect.top() + row as f32 * (card_h + gap);
            let card = Rect::from_min_size(pos2(x, y), vec2(card_w, card_h));
            painter.rect_filled(card, 14, theme::SURFACE());
            painter.rect_stroke(card, 14, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);

            let tile = Rect::from_min_size(pos2(card.left() + 13.0, card.center().y - 19.0), vec2(38.0, 38.0));
            painter.rect_filled(tile, 11, *soft);
            icons::paint(
                painter,
                Rect::from_center_size(tile.center(), vec2(18.0, 18.0)),
                *icon,
                *accent,
                1.9,
            );

            let text_x = tile.right() + 11.0;
            let text_w = (card.right() - 12.0 - text_x).max(40.0);
            painter.text(
                pos2(text_x, card.top() + 17.0),
                Align2::LEFT_CENTER,
                widgets::elide(painter, label, theme::font(12.0), text_w),
                theme::font(12.0),
                theme::TEXT_SUB(),
            );
            painter.text(
                pos2(text_x, card.top() + 41.0),
                Align2::LEFT_CENTER,
                widgets::elide(painter, value, theme::bold_font(20.0), text_w),
                theme::bold_font(20.0),
                theme::TEXT(),
            );
            let sub_y = if card_h >= 82.0 { card.top() + 64.0 } else { card.top() + 62.0 };
            painter.text(
                pos2(text_x, sub_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, sub, theme::font(11.0), text_w),
                theme::font(11.0),
                theme::TEXT_MUTED(),
            );
        }
        total_h
    }

    /// 标题行里的排序控件：字段下拉菜单 + 升/降序切换按钮。
    fn show_sort_control(&mut self, ui: &mut Ui, rect: Rect) {
        let current = self.task_sort;
        let desc = self.task_sort_desc;
        let manual = current == TaskSort::Manual;
        let dir_w = 26.0;
        let gap = 4.0;
        let show_dir = rect.width() >= 84.0;
        let field_right = if show_dir { rect.right() - dir_w - gap } else { rect.right() };
        let field_rect = Rect::from_min_max(rect.min, pos2(field_right, rect.max.y));
        let field_id = egui::Id::unique("task_sort_field");
        let field_resp = ui
            .interact(field_rect, field_id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let popup_open = egui::Popup::is_id_open(ui.ctx(), field_id.with("popup"));
        {
            let painter = ui.painter();
            let hovered = field_resp.hovered() || field_resp.is_pointer_button_down_on();
            let active = !manual;
            let bg = if popup_open || hovered {
                if active {
                    theme::PRIMARY_SOFT_HOVER()
                } else {
                    theme::SURFACE_ALT()
                }
            } else if active {
                theme::PRIMARY_SOFT()
            } else {
                theme::SURFACE()
            };
            let border = if popup_open {
                theme::PRIMARY()
            } else if hovered || active {
                theme::BORDER_STRONG()
            } else {
                theme::BORDER()
            };
            painter.rect_filled(field_rect, 8, bg);
            painter.rect_stroke(field_rect, 8, Stroke::new(1.0, border), StrokeKind::Inside);
            let label = if field_rect.width() >= 96.0 {
                format!("排序：{}", current.button_label())
            } else {
                current.button_label().to_string()
            };
            let font = if active {
                theme::bold_font(12.0)
            } else {
                theme::font(12.0)
            };
            let text_color = if active { theme::PRIMARY_TEXT() } else { theme::TEXT() };
            let label = widgets::elide(painter, &label, font.clone(), (field_rect.width() - 34.0).max(12.0));
            painter.text(
                pos2(field_rect.left() + 11.0, field_rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                text_color,
            );
            let cx = field_rect.right() - 15.0;
            let cy = field_rect.center().y + 0.5;
            let chevron = Stroke::new(
                1.6,
                if active { theme::PRIMARY_TEXT() } else { theme::TEXT_SUB() },
            );
            painter.line_segment([pos2(cx - 4.0, cy - 2.0), pos2(cx, cy + 2.0)], chevron);
            painter.line_segment([pos2(cx, cy + 2.0), pos2(cx + 4.0, cy - 2.0)], chevron);
        }
        let field_resp = field_resp
            .on_hover_text("任务排序方式：点击选择排序字段；切回「手动排序」后可拖拽调整顺序");

        if show_dir {
            let dir_rect = Rect::from_min_max(pos2(rect.right() - dir_w, rect.top()), rect.max);
            let dir_id = egui::Id::unique("task_sort_direction");
            let dir_resp = ui.interact(
                dir_rect,
                dir_id,
                if manual { Sense::hover() } else { Sense::click() },
            );
            let dir_resp = if manual {
                dir_resp.on_hover_text("手动排序：直接拖拽任务卡片即可调整顺序")
            } else {
                dir_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(format!(
                        "当前：{}，点击切换为{}",
                        current.order_label(desc),
                        current.order_label(!desc)
                    ))
            };
            let hovered = dir_resp.hovered();
            let pressed = dir_resp.is_pointer_button_down_on();
            let painter = ui.painter();
            let (bg, fg, border) = if manual {
                (theme::SLATE_SOFT(), theme::TEXT_MUTED(), theme::BORDER())
            } else if pressed {
                (
                    Color32::from_rgb(236, 241, 248),
                    theme::PRIMARY_TEXT(),
                    theme::BORDER_STRONG(),
                )
            } else if hovered {
                (theme::SURFACE_ALT(), theme::PRIMARY_TEXT(), theme::BORDER_STRONG())
            } else {
                (theme::SURFACE(), theme::TEXT_SUB(), theme::BORDER())
            };
            painter.rect_filled(dir_rect, 8, bg);
            painter.rect_stroke(dir_rect, 8, Stroke::new(1.0, border), StrokeKind::Inside);
            let cx = dir_rect.center().x;
            let cy = dir_rect.center().y;
            let stroke = Stroke::new(1.6, fg);
            painter.line_segment([pos2(cx, cy - 5.5), pos2(cx, cy + 5.5)], stroke);
            if manual {
                painter.line_segment([pos2(cx - 3.5, cy - 2.0), pos2(cx, cy - 5.5)], stroke);
                painter.line_segment([pos2(cx, cy - 5.5), pos2(cx + 3.5, cy - 2.0)], stroke);
                painter.line_segment([pos2(cx - 3.5, cy + 2.0), pos2(cx, cy + 5.5)], stroke);
                painter.line_segment([pos2(cx, cy + 5.5), pos2(cx + 3.5, cy + 2.0)], stroke);
            } else if desc {
                painter.line_segment([pos2(cx - 3.5, cy + 2.0), pos2(cx, cy + 5.5)], stroke);
                painter.line_segment([pos2(cx, cy + 5.5), pos2(cx + 3.5, cy + 2.0)], stroke);
            } else {
                painter.line_segment([pos2(cx - 3.5, cy - 2.0), pos2(cx, cy - 5.5)], stroke);
                painter.line_segment([pos2(cx, cy - 5.5), pos2(cx + 3.5, cy - 2.0)], stroke);
            }
            if dir_resp.clicked() && !manual {
                self.apply_task_sort(current, !desc);
            }
        }

        #[cfg(debug_assertions)]
        if std::mem::take(&mut self.preview_sort_menu) {
            egui::Popup::open_id(ui.ctx(), field_id.with("popup"));
        }
        let popup = egui::Popup::menu(&field_resp)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .gap(6.0)
            .width(196.0)
            .frame(
                Frame::new()
                    .fill(theme::SURFACE())
                    .corner_radius(12)
                    .stroke(Stroke::new(1.0, theme::BORDER()))
                    .inner_margin(Margin::same(6))
                    .shadow(egui::Shadow {
                        offset: [0, 10],
                        blur: 30,
                        spread: 0,
                        color: Color32::from_black_alpha(46),
                    }),
            );
        let chosen = popup
            .show(|ui| {
                ui.set_width(184.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                let mut picked = None;
                for option in TaskSort::ALL {
                    let selected = option == current;
                    let (row, resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 34.0),
                        Sense::click(),
                    );
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    let bg = if selected {
                        theme::PRIMARY_SOFT()
                    } else if resp.hovered() {
                        theme::SURFACE_ALT()
                    } else {
                        Color32::TRANSPARENT
                    };
                    let painter = ui.painter();
                    painter.rect_filled(row, 8, bg);
                    let font = if selected {
                        theme::bold_font(13.0)
                    } else {
                        theme::font(13.0)
                    };
                    let color = if selected { theme::PRIMARY_TEXT() } else { theme::TEXT() };
                    painter.text(
                        pos2(row.left() + 12.0, row.center().y),
                        Align2::LEFT_CENTER,
                        option.label(),
                        font,
                        color,
                    );
                    if selected {
                        let cx = row.right() - 17.0;
                        let cy = row.center().y;
                        let stroke = Stroke::new(1.9, theme::PRIMARY());
                        painter.line_segment([pos2(cx - 4.5, cy + 0.4), pos2(cx - 1.4, cy + 3.6)], stroke);
                        painter.line_segment([pos2(cx - 1.4, cy + 3.6), pos2(cx + 4.8, cy - 3.4)], stroke);
                    }
                    if resp.clicked() {
                        picked = Some(option);
                    }
                }
                picked
            })
            .and_then(|response| response.inner);
        if let Some(option) = chosen {
            let new_desc = if option == TaskSort::Manual {
                false
            } else if option == self.task_sort {
                self.task_sort_desc
            } else {
                option.default_desc()
            };
            self.apply_task_sort(option, new_desc);
        }
    }

    fn show_list_toolbar(&mut self, ui: &mut Ui, rect: Rect) {
        let batch_w = 88.0;
        let action_w = 78.0;
        let gap = 6.0;
        let h = 26.0;
        let y = rect.center().y - h * 0.5;
        let resume_rect =
            Rect::from_min_size(pos2(rect.right() - action_w, y), vec2(action_w, h));
        let pause_rect = Rect::from_min_size(
            pos2(resume_rect.left() - gap - action_w, y),
            vec2(action_w, h),
        );
        let batch_rect = Rect::from_min_size(
            pos2(pause_rect.left() - gap - batch_w, y),
            vec2(batch_w, h),
        );

        let has_running = self
            .tasks
            .iter()
            .any(|t| !t.finished && t.status.is_active() && !t.is_operating());
        let has_paused = self.tasks.iter().any(|t| {
            !t.finished && !t.is_operating() && matches!(t.status, TaskStatus::Paused | TaskStatus::Error(_))
        });
        let has_tasks = !self.tasks.is_empty();

        let pause_resp = widgets::button_at(
            ui,
            pause_rect,
            ui.scope_id().with("toolbar_pause_all"),
            "全部暂停",
            None,
            ButtonKind::Soft,
            has_running,
        )
        .on_hover_text("暂停所有进行中的任务；排队中的任务也会一并暂停");
        if pause_resp.clicked() && has_running {
            self.engine.pause_all();
            self.force_refresh = true;
            self.toast("已暂停全部进行中的任务", ToastKind::Info);
        }
        let resume_resp = widgets::button_at(
            ui,
            resume_rect,
            ui.scope_id().with("toolbar_resume_all"),
            "全部继续",
            None,
            ButtonKind::Soft,
            has_paused,
        )
        .on_hover_text("继续所有已暂停的任务，超出并发上限的任务会自动排队");
        if resume_resp.clicked() && has_paused {
            self.engine.resume_all();
            self.force_refresh = true;
            self.toast("已继续全部已暂停的任务", ToastKind::Info);
        }
        let batch_label = if self.multi_select_mode {
            "退出批量"
        } else {
            "批量管理"
        };
        if widgets::button_at(
            ui,
            batch_rect,
            ui.scope_id().with("toolbar_batch_toggle"),
            batch_label,
            None,
            if self.multi_select_mode {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            },
            has_tasks,
        )
        .on_hover_text("进入后可多选任务，批量暂停、继续或删除")
        .clicked()
            && has_tasks
        {
            self.multi_select_mode = !self.multi_select_mode;
            if !self.multi_select_mode {
                self.multi_selected.clear();
            }
        }
    }

    pub(crate) fn ordered_tasks(&self) -> Vec<TaskView> {
        let mut tasks = self.tasks.clone();
        if self.task_sort == TaskSort::Manual {
            let order = &self.task_order;
            tasks.sort_by(|a, b| {
                let pa = order.iter().position(|h| h == &a.info_hash);
                let pb = order.iter().position(|h| h == &b.info_hash);
                match (pa, pb) {
                    (Some(ia), Some(ib)) => ia.cmp(&ib),
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (None, None) => b
                        .added_at
                        .cmp(&a.added_at)
                        .then_with(|| a.info_hash.cmp(&b.info_hash)),
                }
            });
        } else {
            let sort = self.task_sort;
            let desc = self.task_sort_desc;
            tasks.sort_by(|a, b| {
                let primary = compare_task_field(sort, a, b);
                let primary = if desc { primary.reverse() } else { primary };
                // 主排序字段相同时，新添加的任务排在前面；再用特征码兜底保证顺序确定。
                primary
                    .then_with(|| b.added_at.cmp(&a.added_at))
                    .then_with(|| a.info_hash.cmp(&b.info_hash))
            });
        }
        tasks
    }

    pub(crate) fn finish_drag_reorder(&mut self, target_hash: Option<&str>) {
        if !self.manual_task_sort() {
            self.dragging_task = None;
            self.drag_target = None;
            return;
        }
        let Some(source) = self.dragging_task.take() else {
            return;
        };
        self.drag_target = None;
        let Some(target) = target_hash else {
            return;
        };
        if source == target {
            return;
        }
        let mut hashes: Vec<String> = self
            .ordered_tasks()
            .into_iter()
            .map(|t| t.info_hash)
            .collect();
        let Some(source_pos) = hashes.iter().position(|h| h == &source) else {
            return;
        };
        let Some(original_target_pos) = hashes.iter().position(|h| h == target) else {
            return;
        };
        let moving_down = source_pos < original_target_pos;
        hashes.remove(source_pos);
        if let Some(target_pos) = hashes.iter().position(|h| h == target) {
            // 向下拖拽时插到目标卡片之后，向上拖拽时插到目标卡片之前，与鼠标落点方向一致。
            let insert_pos = if moving_down { target_pos + 1 } else { target_pos };
            hashes.insert(insert_pos, source);
        } else {
            hashes.push(source);
        }
        self.engine.set_task_order(hashes.clone());
        self.task_order = hashes;
        self.force_refresh = true;
        self.toast("已调整任务顺序", ToastKind::Info);
    }

    fn show_task_list(&mut self, ui: &mut Ui, rect: Rect, tasks: Vec<TaskView>) {
        if tasks.is_empty() {
            if self.tasks.is_empty() {
                self.show_empty_state(ui, rect);
            } else {
                self.show_filtered_empty(ui, rect);
            }
            return;
        }

        let mut list_rect = rect;
        if self.multi_select_mode || !self.multi_selected.is_empty() {
            let bar = Rect::from_min_size(rect.min, vec2(rect.width(), 38.0));
            let painter = ui.painter();
            painter.rect_filled(bar, 10, theme::PRIMARY_SOFT());
            painter.rect_stroke(bar, 10, Stroke::new(1.0, theme::BORDER_STRONG()), StrokeKind::Inside);
            let count = self.multi_selected.len();
            painter.text(
                pos2(bar.left() + 14.0, bar.center().y),
                Align2::LEFT_CENTER,
                if count == 0 {
                    "批量管理：点击任务卡片勾选".to_string()
                } else {
                    format!("已选择 {count} 个任务")
                },
                theme::bold_font(12.5),
                theme::PRIMARY_TEXT(),
            );
            let btn_h = 28.0;
            let by = bar.center().y - btn_h * 0.5;
            let mut bx = bar.right() - 8.0;
            let specs: [(&str, f32, bool); 5] = [
                ("取消", 58.0, true),
                ("删除", 58.0, count > 0),
                ("继续", 58.0, count > 0),
                ("暂停", 58.0, count > 0),
                ("全选", 58.0, !tasks.is_empty()),
            ];
            let mut clicked: Vec<&str> = Vec::new();
            for (label, w, enabled) in specs {
                let r = Rect::from_min_size(pos2(bx - w, by), vec2(w, btn_h));
                bx -= w + 6.0;
                let kind = if label == "删除" {
                    ButtonKind::DangerGhost
                } else if label == "全选" || label == "取消" {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Soft
                };
                let resp = widgets::button_at(
                    ui,
                    r,
                    ui.scope_id().with(("batch_action", label)),
                    label,
                    None,
                    kind,
                    enabled,
                );
                if resp.clicked() && enabled {
                    clicked.push(label);
                }
            }
            for label in clicked {
                match label {
                    "取消" => {
                        self.multi_select_mode = false;
                        self.multi_selected.clear();
                    }
                    "全选" => {
                        self.multi_selected =
                            tasks.iter().map(|t| t.info_hash.clone()).collect();
                    }
                    "暂停" => {
                        let hashes: Vec<String> = self.multi_selected.iter().cloned().collect();
                        for hash in hashes {
                            self.engine.pause_task(hash);
                        }
                        self.force_refresh = true;
                        self.toast("已暂停所选任务", ToastKind::Info);
                    }
                    "继续" => {
                        let hashes: Vec<String> = self.multi_selected.iter().cloned().collect();
                        for hash in hashes {
                            let queued = self
                                .tasks
                                .iter()
                                .find(|t| t.info_hash == hash)
                                .is_some_and(|t| t.queued);
                            if queued {
                                self.engine.promote_task(hash);
                            } else {
                                self.engine.resume_task(hash);
                            }
                        }
                        self.force_refresh = true;
                        self.toast("已继续所选任务", ToastKind::Info);
                    }
                    "删除" => {
                        self.batch_delete_confirm = true;
                    }
                    _ => {}
                }
            }
            list_rect = Rect::from_min_max(pos2(rect.left(), bar.bottom() + 10.0), rect.max);
        }

        let dragging = self.dragging_task.clone();
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("task_scroll_scope")
                .max_rect(list_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(list_rect.width());
                egui::ScrollArea::vertical()
                    .id_salt("task_scroll")
                    .max_height(list_rect.height())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing = vec2(0.0, 10.0);
                        for task in &tasks {
                            let is_drag_source =
                                dragging.as_deref() == Some(task.info_hash.as_str());
                            let is_drop_target =
                                self.drag_target.as_deref() == Some(task.info_hash.as_str());
                            self.show_task_card(ui, task, is_drag_source, is_drop_target);
                        }
                        ui.add_space(8.0);
                    });
            },
        );
    }

    fn show_task_card(&mut self, ui: &mut Ui, task: &TaskView, is_drag_source: bool, is_drop_target: bool) {
        let width = ui.available_width();
        let (card, _) = ui.allocate_exact_size(vec2(width, TASK_CARD_H), Sense::hover());
        let card_id = ui.scope_id().with(("task_card", task.info_hash.as_str()));
        let row_response = ui
            .interact(card, card_id, Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        let checked = self.multi_selected.contains(task.info_hash.as_str());
        let selected = self.selected_hash.as_deref() == Some(task.info_hash.as_str())
            || (self.multi_select_mode && checked);
        let hovered = row_response.hovered();
        let style = task_status_style(task);

        // 拖拽排序：仅在手动排序模式下生效；按住卡片上下拖动，松开后按拖动方向插到目标卡片之前或之后。
        let manual_sort = self.manual_task_sort();
        if manual_sort && self.dragging_task.is_some() {
            let pointer_down = ui.input(|i| i.pointer.primary_down());
            if !pointer_down {
                let target = self.drag_target.clone().or_else(|| {
                    row_response
                        .hovered()
                        .then(|| task.info_hash.clone())
                });
                self.finish_drag_reorder(target.as_deref());
            } else if hovered
                && self.dragging_task.as_deref() != Some(task.info_hash.as_str())
            {
                self.drag_target = Some(task.info_hash.clone());
            }
        }
        if manual_sort && row_response.drag_started() && !self.multi_select_mode {
            self.dragging_task = Some(task.info_hash.clone());
            self.drag_target = None;
        }

        let painter = ui.painter();
        let bg = if selected {
            theme::CARD_SELECTED()
        } else if hovered {
            theme::CARD_HOVER()
        } else {
            theme::SURFACE()
        };
        let border = if selected {
            theme::PRIMARY()
        } else if is_drop_target {
            theme::TEAL()
        } else if hovered {
            theme::BORDER_STRONG()
        } else {
            theme::BORDER()
        };
        painter.rect_filled(card, 14, bg);
        painter.rect_stroke(
            card,
            14,
            Stroke::new(if selected || is_drop_target { 1.5 } else { 1.0 }, border),
            StrokeKind::Inside,
        );
        if is_drag_source {
            painter.rect_filled(card, 14, Color32::from_rgba_unmultiplied(43, 110, 255, 18));
        }

        // 左侧图标
        let tile = Rect::from_min_size(pos2(card.left() + 16.0, card.center().y - 25.0), vec2(50.0, 50.0));
        painter.rect_filled(tile, 14, style.soft);
        if style.spinner {
            let phase = (ui.input(|i| i.time) as f32 * 0.85).rem_euclid(1.0);
            let ring = Color32::from_rgba_unmultiplied(
                style.accent.r(),
                style.accent.g(),
                style.accent.b(),
                52,
            );
            icons::paint_spinner(
                painter,
                Rect::from_center_size(tile.center(), vec2(20.0, 20.0)),
                style.accent,
                ring,
                2.2,
                phase,
            );
        } else {
            icons::paint(
                painter,
                Rect::from_center_size(tile.center(), vec2(23.0, 23.0)),
                style.icon,
                style.accent,
                2.0,
            );
        }

        // 右侧操作按钮布局
        let action_size = 34.0;
        let action_gap = 4.0;
        let http_retry =
            task.kind == TaskKind::Http && matches!(task.status, TaskStatus::Error(_));
        let action_count = if http_retry {
            3
        } else if task.status.is_completed() || matches!(task.status, TaskStatus::Error(_)) {
            2
        } else {
            3
        };
        let actions_enabled = !task.is_operating();
        let actions_w = action_count as f32 * action_size + (action_count as f32 - 1.0) * action_gap;
        let actions_left = card.right() - 14.0 - actions_w;
        let actions_y = card.center().y - action_size * 0.5;

        let content_left = tile.right() + 14.0;
        let content_right = actions_left - 12.0;
        let content_w = (content_right - content_left).max(120.0);

        let show_progress = task.shows_progress();
        let dense_completed = task.status.is_completed() && !show_progress;
        let title_y = card.top() + if dense_completed { 22.0 } else { 17.0 };

        // 批量模式：卡片左上角展示勾选标记。
        let painter = ui.painter();
        if self.multi_select_mode {
            let center = pos2(tile.right() - 4.0, tile.top() + 4.0);
            painter.circle_filled(center, 10.0, if checked { theme::PRIMARY() } else { theme::SURFACE() });
            painter.circle_stroke(
                center,
                10.0,
                Stroke::new(1.5, if checked { theme::PRIMARY() } else { theme::BORDER_STRONG() }),
            );
            if checked {
                painter.line_segment(
                    [center + vec2(-4.6, 0.4), center + vec2(-1.4, 3.6)],
                    Stroke::new(1.9, Color32::WHITE),
                );
                painter.line_segment(
                    [center + vec2(-1.4, 3.6), center + vec2(4.6, -3.2)],
                    Stroke::new(1.9, Color32::WHITE),
                );
            }
        }

        // 标题 + 状态徽标
        let badge_font = theme::bold_font(11.5);
        let badge_w = widgets::measure_text(painter, style.label, badge_font) + 20.0;
        widgets::paint_badge(
            painter,
            pos2(content_right, title_y),
            style.label,
            style.fg,
            style.bg,
        );
        let title_font = theme::bold_font(15.5);
        let title = widgets::elide(
            painter,
            &task.name,
            title_font.clone(),
            (content_w - badge_w - 10.0).max(40.0),
        );
        painter.text(
            pos2(content_left, title_y),
            Align2::LEFT_CENTER,
            title,
            title_font,
            theme::TEXT(),
        );

        // 进度条 + 百分比：已完成任务不再绘制进度条；校验 / 更新期间继续显示进度。
        if show_progress {
            let bar_y = card.top() + 46.0;
            let percent_font = theme::bold_font(13.0);
            painter.text(
                pos2(content_right, bar_y),
                Align2::RIGHT_CENTER,
                task_percent_text(task),
                percent_font,
                style.accent,
            );
            let bar_right = content_right - 54.0;
            if bar_right - content_left > 24.0 {
                let bar_rect = Rect::from_min_max(
                    pos2(content_left, bar_y - 3.0),
                    pos2(bar_right, bar_y + 3.0),
                );
                let animated = (matches!(task.status, TaskStatus::Downloading) && !task.finished)
                    || task.migrating
                    || task.is_verifying()
                    || task.is_updating();
                let phase = if animated {
                    Some(ui.input(|i| i.time) as f32)
                } else {
                    None
                };
                widgets::paint_progress(
                    painter,
                    bar_rect,
                    if task.migrating { task.migrate_progress } else { task.progress },
                    style.accent,
                    theme::SLATE_SOFT(),
                    phase,
                );
            }
        }

        // 元信息行
        let meta_font = theme::font(12.0);
        let meta_text = if task.migrating {
            if task.migrate_total_bytes > 0 {
                format!(
                    "已迁移 {} / {}",
                    format_bytes(task.migrate_bytes),
                    format_bytes(task.migrate_total_bytes)
                )
            } else {
                "正在准备迁移文件…".to_string()
            }
        } else if !task.has_metadata {
            "正在获取种子信息…".to_string()
        } else if task.kind == TaskKind::Http {
            if task.total_bytes > 0 {
                format!(
                    "{} / {}  ·  直链文件",
                    format_bytes(task.progress_bytes),
                    format_bytes(task.total_bytes)
                )
            } else {
                format!(
                    "已下载 {}  ·  服务器未提供文件大小",
                    format_bytes(task.progress_bytes)
                )
            }
        } else if task.total_bytes > 0 {
            let mut parts = vec![format!(
                "{} / {}",
                format_bytes(task.progress_bytes),
                format_bytes(task.total_bytes)
            )];
            let files = task.file_count();
            if files > 0 {
                parts.push(format!("{files} 个文件"));
            }
            if task.speed_limit_kib > 0 {
                parts.push(format!("限速 {} KB/s", task.speed_limit_kib));
            }
            parts.join("  ·  ")
        } else {
            "等待获取文件列表…".to_string()
        };
        let meta_y = card.top() + if dense_completed { 53.0 } else { 68.0 };
        painter.text(
            pos2(content_left, meta_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, &meta_text, meta_font.clone(), content_w),
            meta_font,
            theme::TEXT_SUB(),
        );

        // 底部状态与速度行
        let bottom_y = card.top() + if dense_completed { 79.0 } else { 91.0 };
        paint_task_summary(painter, task, content_left, content_right, bottom_y);

        // 操作按钮
        let actions_rect = Rect::from_min_size(pos2(actions_left, actions_y - 4.0), vec2(actions_w + 8.0, action_size + 8.0));
        let mut x = actions_left;
        let mut action_clicked = false;
        match &task.status {
            TaskStatus::Downloading | TaskStatus::Checking | TaskStatus::FetchingMetadata => {
                let rect = Rect::from_min_size(pos2(x, actions_y), vec2(action_size, action_size));
                let id = ui.scope_id().with(("task_action", task.info_hash.as_str(), "pause"));
                if widgets::icon_button_at(
                    ui,
                    rect,
                    id,
                    Icon::Pause,
                    IconButtonStyle::neutral(),
                    "暂停下载",
                    actions_enabled,
                )
                .clicked()
                    && actions_enabled
                {
                    self.engine.pause_task(task.info_hash.clone());
                    self.force_refresh = true;
                    action_clicked = true;
                }
                x += action_size + action_gap;
            }
            TaskStatus::Paused => {
                let rect = Rect::from_min_size(pos2(x, actions_y), vec2(action_size, action_size));
                let id = ui.scope_id().with(("task_action", task.info_hash.as_str(), "resume"));
                let tip = if task.queued { "置顶并继续" } else { "继续下载" };
                if widgets::icon_button_at(
                    ui,
                    rect,
                    id,
                    Icon::Play,
                    IconButtonStyle::primary(),
                    tip,
                    actions_enabled,
                )
                .clicked()
                    && actions_enabled
                {
                    if task.queued {
                        self.engine.promote_task(task.info_hash.clone());
                    } else {
                        self.engine.resume_task(task.info_hash.clone());
                    }
                    self.force_refresh = true;
                    action_clicked = true;
                }
                x += action_size + action_gap;
            }
            TaskStatus::Error(_) if task.kind == TaskKind::Http => {
                let rect = Rect::from_min_size(pos2(x, actions_y), vec2(action_size, action_size));
                let id = ui.scope_id().with(("task_action", task.info_hash.as_str(), "retry"));
                if widgets::icon_button_at(
                    ui,
                    rect,
                    id,
                    Icon::Play,
                    IconButtonStyle::primary(),
                    "重试下载",
                    actions_enabled,
                )
                .clicked()
                    && actions_enabled
                {
                    self.engine.resume_task(task.info_hash.clone());
                    self.force_refresh = true;
                    action_clicked = true;
                }
                x += action_size + action_gap;
            }
            TaskStatus::Completed | TaskStatus::Error(_) => {}
        }

        // 打开文件夹
        {
            let rect = Rect::from_min_size(pos2(x, actions_y), vec2(action_size, action_size));
            let id = ui.scope_id().with(("task_action", task.info_hash.as_str(), "folder"));
            let tip = if task.is_operating() {
                "任务正在处理中"
            } else {
                "打开所在文件夹"
            };
            if widgets::icon_button_at(
                ui,
                rect,
                id,
                Icon::Folder,
                IconButtonStyle::neutral(),
                tip,
                actions_enabled,
            )
            .clicked()
                && actions_enabled
            {
                self.open_task_folder(task);
                action_clicked = true;
            }
            x += action_size + action_gap;
        }

        // 删除
        {
            let rect = Rect::from_min_size(pos2(x, actions_y), vec2(action_size, action_size));
            let id = ui.scope_id().with(("task_action", task.info_hash.as_str(), "delete"));
            if widgets::icon_button_at(
                ui,
                rect,
                id,
                Icon::Trash,
                IconButtonStyle::danger(),
                "删除任务",
                actions_enabled,
            )
            .clicked()
                && actions_enabled
            {
                self.request_delete(task);
                action_clicked = true;
            }
        }

        let pointer_in_actions = ui
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|p| actions_rect.contains(p));
        if row_response.clicked() && !action_clicked && !pointer_in_actions {
            if self.multi_select_mode {
                if !self.multi_selected.remove(task.info_hash.as_str()) {
                    self.multi_selected.insert(task.info_hash.clone());
                }
            } else {
                self.selected_hash = Some(task.info_hash.clone());
            }
        }
        if row_response.double_clicked()
            && !self.multi_select_mode
            && task.status.is_completed()
            && !task.is_operating()
        {
            self.open_task_folder(task);
        }
    }

    fn show_empty_state(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 16, theme::SURFACE());
        painter.rect_stroke(rect, 16, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);

        let cx = rect.center().x;
        let cy = rect.center().y - 10.0;

        // 简洁的风+下载插画
        let circle_center = pos2(cx, cy - 78.0);
        painter.circle_filled(circle_center, 58.0, theme::PRIMARY_SOFT());
        painter.circle_stroke(circle_center, 70.0, Stroke::new(1.0, theme::BORDER_STRONG()));
        painter.circle_stroke(circle_center, 82.0, Stroke::new(1.0, theme::BORDER()));
        icons::paint(
            &painter,
            Rect::from_center_size(circle_center, vec2(58.0, 58.0)),
            Icon::Wind,
            theme::PRIMARY(),
            2.3,
        );
        // 漂浮的小圆点
        painter.circle_filled(pos2(circle_center.x + 66.0, circle_center.y - 40.0), 6.0, theme::TEAL());
        painter.circle_filled(pos2(circle_center.x - 72.0, circle_center.y + 24.0), 4.5, theme::AMBER());
        painter.circle_filled(pos2(circle_center.x + 76.0, circle_center.y + 32.0), 3.0, theme::PRIMARY());

        painter.text(
            pos2(cx, cy + 8.0),
            Align2::CENTER_CENTER,
            "还没有下载任务",
            theme::bold_font(20.0),
            theme::TEXT(),
        );
        painter.text(
            pos2(cx, cy + 37.0),
            Align2::CENTER_CENTER,
            "粘贴下载直链或磁力链接，或打开 .torrent 文件，开始纯粹的下载体验",
            theme::font(13.5),
            theme::TEXT_SUB(),
        );

        let btn_y = cy + 68.0;
        let button_w1 = 128.0;
        let button_w2 = 124.0;
        let gap = 10.0;
        let start_x = cx - (button_w1 + button_w2 + gap) * 0.5;
        let id1 = ui.scope_id().with("empty_new_task");
        let id2 = ui.scope_id().with("empty_open_torrent");
        let rect1 = Rect::from_min_size(pos2(start_x, btn_y), vec2(button_w1, 40.0));
        let rect2 = Rect::from_min_size(pos2(start_x + button_w1 + gap, btn_y), vec2(button_w2, 40.0));
        let clicked_new = widgets::button_at(
            ui,
            rect1,
            id1,
            "新建下载",
            Some(Icon::Plus),
            ButtonKind::Primary,
            true,
        )
        .clicked();
        let clicked_open = widgets::button_at(
            ui,
            rect2,
            id2,
            "打开种子",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            true,
        )
        .clicked();

        painter.text(
            pos2(cx, btn_y + 68.0),
            Align2::CENTER_CENTER,
            "也可以把 .torrent 文件直接拖进窗口  ·  无广告  ·  无捆绑  ·  无账号",
            theme::font(11.5),
            theme::TEXT_MUTED(),
        );

        if clicked_new {
            self.open_add_dialog(None);
        }
        if clicked_open {
            self.pick_and_add_torrent();
        }
    }

    fn show_filtered_empty(&mut self, ui: &mut Ui, rect: Rect) {
        let painter = ui.painter().clone();
        painter.rect_filled(rect, 16, theme::SURFACE());
        painter.rect_stroke(rect, 16, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);

        let cx = rect.center().x;
        let cy = rect.center().y - 16.0;
        let tile = Rect::from_center_size(pos2(cx, cy - 38.0), vec2(56.0, 56.0));
        painter.rect_filled(tile, 17, theme::SLATE_SOFT());
        icons::paint(
            &painter,
            Rect::from_center_size(tile.center(), vec2(26.0, 26.0)),
            if self.search.trim().is_empty() { Icon::Folder } else { Icon::Search },
            theme::TEXT_MUTED(),
            1.9,
        );

        let (title, desc) = if !self.search.trim().is_empty() {
            (
                "没有找到匹配的任务",
                format!("没有名称或链接包含“{}”的任务，换个关键词试试", self.search.trim()),
            )
        } else {
            match self.page {
                Page::Downloading => ("当前没有正在下载的任务", "添加新任务，或去“已完成 / 已暂停”看看".to_string()),
                Page::Completed => ("还没有已完成的任务", "任务下载完成后会出现在这里".to_string()),
                Page::Paused => ("没有已暂停的任务", "在下载中的任务上点击暂停按钮即可停在这里".to_string()),
                _ => ("这里暂时没有任务", "切换分类看看，或添加新的下载".to_string()),
            }
        };

        painter.text(pos2(cx, cy + 14.0), Align2::CENTER_CENTER, title, theme::bold_font(17.0), theme::TEXT());
        painter.text(
            pos2(cx, cy + 40.0),
            Align2::CENTER_CENTER,
            widgets::elide(&painter, &desc, theme::font(13.0), rect.width() - 48.0),
            theme::font(13.0),
            theme::TEXT_SUB(),
        );

        let btn_w = 164.0;
        let btn_rect = Rect::from_center_size(pos2(cx, cy + 84.0), vec2(btn_w, 38.0));
        let id = ui.scope_id().with("clear_filter_button");
        if widgets::button_at(
            ui,
            btn_rect,
            id,
            "查看全部任务",
            None,
            ButtonKind::Soft,
            true,
        )
        .clicked()
        {
            self.search.clear();
            self.navigate_to(Page::All);
        }
    }
}

fn paint_pending_banner(ui: &Ui, rect: Rect, labels: &[String]) {
    let painter = ui.painter();
    painter.rect_filled(rect, 12, theme::PRIMARY_SOFT());
    painter.rect_stroke(
        rect,
        12,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(43, 110, 255, 38)),
        StrokeKind::Inside,
    );
    let phase = (ui.input(|i| i.time) as f32 * 0.9).rem_euclid(1.0);
    icons::paint_spinner(
        painter,
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(16.0, 16.0)),
        theme::PRIMARY(),
        Color32::from_rgb(198, 217, 255),
        2.0,
        phase,
    );
    let text = if labels.len() == 1 {
        labels[0].clone()
    } else {
        format!("{}（另有 {} 个请求正在处理）", labels[0], labels.len() - 1)
    };
    painter.text(
        pos2(rect.left() + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        widgets::elide(painter, &text, theme::bold_font(13.0), rect.width() - 240.0),
        theme::bold_font(13.0),
        theme::PRIMARY_TEXT(),
    );
    painter.text(
        pos2(rect.right() - 16.0, rect.center().y),
        Align2::RIGHT_CENTER,
        "后台处理中，可继续操作其他任务",
        theme::font(11.5),
        Color32::from_rgb(90, 124, 198),
    );
}

/// 绘制任务列表标题与任务数量，返回文字末尾的 x 坐标（供排序控件定位）。
fn paint_list_title(ui: &Ui, rect: Rect, sub: &str, show_count: bool) -> f32 {
    let painter = ui.painter();
    let title_font = theme::bold_font(15.0);
    painter.text(
        pos2(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        "任务列表",
        title_font.clone(),
        theme::TEXT(),
    );
    let title_w = widgets::measure_text(painter, "任务列表", title_font);
    if !show_count {
        return rect.left() + title_w;
    }
    let sub_font = theme::font(12.0);
    let sub_x = rect.left() + title_w + 10.0;
    painter.text(
        pos2(sub_x, rect.center().y + 1.0),
        Align2::LEFT_CENTER,
        sub,
        sub_font.clone(),
        theme::TEXT_MUTED(),
    );
    sub_x + widgets::measure_text(painter, sub, sub_font)
}

/// 按指定字段比较两个任务（不含方向与并列兜底规则）。
fn compare_task_field(sort: TaskSort, a: &TaskView, b: &TaskView) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match sort {
        TaskSort::Manual => Ordering::Equal,
        TaskSort::AddedTime => a
            .added_at
            .cmp(&b.added_at)
            .then_with(|| a.info_hash.cmp(&b.info_hash)),
        TaskSort::Name => a
            .name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name)),
        TaskSort::Progress => a.progress.total_cmp(&b.progress),
        TaskSort::DownloadSpeed => a.download_bps.cmp(&b.download_bps),
        TaskSort::TotalSize => a.total_bytes.cmp(&b.total_bytes),
        TaskSort::Status => task_status_sort_rank(a).cmp(&task_status_sort_rank(b)),
    }
}

/// 状态排序权重：下载中 → 校验/获取信息 → 排队中 → 已暂停 → 出错 → 已完成。
fn task_status_sort_rank(task: &TaskView) -> u8 {
    use bt_wind::TaskStatus;
    if task.status.is_completed() {
        5
    } else if matches!(task.status, TaskStatus::Error(_)) {
        4
    } else if task.queued {
        2
    } else if matches!(task.status, TaskStatus::Checking | TaskStatus::FetchingMetadata) {
        1
    } else if matches!(task.status, TaskStatus::Downloading) {
        0
    } else {
        3
    }
}

fn paint_task_summary(
    painter: &egui::Painter,
    task: &TaskView,
    left: f32,
    right: f32,
    center_y: f32,
) {
    let font = theme::font(12.0);
    let bold = theme::bold_font(12.5);
    let color_sub = theme::TEXT_SUB();
    let color_muted = theme::TEXT_MUTED();

    if task.migrating {
        let text = if task.migrate_total_bytes > 0 {
            format!(
                "正在迁移位置  ·  {} / {}",
                format_bytes(task.migrate_bytes),
                format_bytes(task.migrate_total_bytes)
            )
        } else {
            "正在迁移位置，请稍候…".to_string()
        };
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, &text, bold.clone(), right - left),
            bold,
            theme::PURPLE(),
        );
        return;
    }
    if task.is_verifying() {
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(
                painter,
                "正在校验文件完整性，请稍候…",
                bold.clone(),
                right - left,
            ),
            bold,
            theme::AMBER_TEXT(),
        );
        return;
    }
    if task.is_checking_update() {
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(
                painter,
                "正在向服务器检查是否有更新…",
                bold.clone(),
                right - left,
            ),
            bold,
            theme::AMBER_TEXT(),
        );
        return;
    }
    if task.is_updating() {
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(
                painter,
                "正在下载更新，完成后替换旧文件…",
                bold.clone(),
                right - left,
            ),
            bold,
            theme::PRIMARY_TEXT(),
        );
        return;
    }
    if task.verify.is_repairing() && task.status.is_active() {
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(
                painter,
                "正在重新下载损坏或缺失的文件…",
                bold.clone(),
                right - left,
            ),
            bold,
            theme::PRIMARY_TEXT(),
        );
        return;
    }
    if let VerifyState::Failed { failed_files, .. } = &task.verify {
        let text = format!("校验失败  ·  {} 个文件损坏或缺失，可在详情中重新下载", failed_files.len());
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, &text, bold.clone(), right - left),
            bold,
            theme::RED(),
        );
        return;
    }
    if let UpdateState::PendingReplace { .. } = &task.update {
        let text = "新版本已下载  ·  旧文件被其他程序占用，关闭占用程序后可在详情中重试替换";
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, text, bold.clone(), right - left),
            bold,
            theme::AMBER_TEXT(),
        );
        return;
    }
    if let UpdateState::Available { reason, .. } = &task.update {
        let text = format!("发现新版本  ·  {reason}，可在详情中更新下载");
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, &text, bold.clone(), right - left),
            bold,
            theme::PRIMARY_TEXT(),
        );
        return;
    }

    if task.queued {
        let text = "排队中  ·  当前并发已满，点击右侧继续按钮可置顶优先";
        painter.text(
            pos2(left, center_y),
            Align2::LEFT_CENTER,
            widgets::elide(painter, text, bold.clone(), right - left),
            bold,
            theme::PRIMARY_TEXT(),
        );
        return;
    }
    match &task.status {
        TaskStatus::Downloading => {
            let mut x = left;
            let down_color = if task.download_bps > 0 { theme::PRIMARY_TEXT() } else { color_sub };
            let s = format!("↓ {}", format_speed(task.download_bps));
            painter.text(pos2(x, center_y), Align2::LEFT_CENTER, &s, bold.clone(), down_color);
            x += widgets::measure_text(painter, &s, bold.clone()) + 14.0;

            if task.kind == TaskKind::Http {
                let label = "·  直链下载";
                let max_w = (right - x - 92.0).max(0.0);
                if max_w > 50.0 {
                    painter.text(
                        pos2(x, center_y),
                        Align2::LEFT_CENTER,
                        widgets::elide(painter, label, font.clone(), max_w),
                        font.clone(),
                        color_sub,
                    );
                }
            } else {
                let up_color = if task.upload_bps > 0 { theme::TEAL() } else { color_muted };
                let s = format!("↑ {}", format_speed(task.upload_bps));
                painter.text(pos2(x, center_y), Align2::LEFT_CENTER, &s, font.clone(), up_color);
                x += widgets::measure_text(painter, &s, font.clone()) + 12.0;

                let nodes = if task.peers_live > 0 {
                    format!("·  {} 个节点已连接", task.peers_live)
                } else if task.peers_seen > 0 {
                    format!("·  发现 {} 个节点，正在连接", task.peers_seen)
                } else {
                    "·  正在寻找节点…".to_string()
                };
                let max_nodes_w = (right - x - 92.0).max(0.0);
                if max_nodes_w > 40.0 {
                    painter.text(
                        pos2(x, center_y),
                        Align2::LEFT_CENTER,
                        widgets::elide(painter, &nodes, font.clone(), max_nodes_w),
                        font.clone(),
                        color_sub,
                    );
                }
            }
            if let Some(eta) = task.eta_secs {
                painter.text(
                    pos2(right, center_y),
                    Align2::RIGHT_CENTER,
                    format!("剩余 {}", format_eta(eta)),
                    font,
                    color_sub,
                );
            } else if task.download_bps == 0 {
                painter.text(
                    pos2(right, center_y),
                    Align2::RIGHT_CENTER,
                    "等待数据",
                    font,
                    color_muted,
                );
            }
        }
        TaskStatus::Checking => {
            let text = "正在校验已有文件，请稍候…";
            painter.text(
                pos2(left, center_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, text, font.clone(), right - left),
                font,
                color_sub,
            );
        }
        TaskStatus::FetchingMetadata => {
            let text = "正在获取种子元数据…";
            painter.text(
                pos2(left, center_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, text, font.clone(), right - left),
                font,
                theme::PURPLE(),
            );
        }
        TaskStatus::Paused => {
            let text = if task.progress > 0.0 {
                "已暂停  ·  点击右侧继续按钮恢复下载"
            } else {
                "已暂停  ·  尚未开始下载"
            };
            painter.text(
                pos2(left, center_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, text, font.clone(), right - left),
                font,
                color_sub,
            );
        }
        TaskStatus::Completed => {
            let mut text = if task.kind == TaskKind::Http {
                "已完成  ·  文件已保存到本地".to_string()
            } else if task.seeding && task.upload_bps > 0 {
                format!("已完成  ·  正在做种  ↑ {}", format_speed(task.upload_bps))
            } else if task.seeding {
                "已完成  ·  做种中".to_string()
            } else {
                "已完成  ·  已停止上传，文件已保存到本地".to_string()
            };
            if task.seeding {
                text.push_str(&format!("  ·  分享率 {:.2}", task.ratio()));
            }
            if task.speed_limit_kib > 0 {
                text.push_str(&format!("  ·  限速 {} KB/s", task.speed_limit_kib));
            }
            painter.text(
                pos2(left, center_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, &text, font.clone(), right - left),
                font,
                theme::SUCCESS_TEXT(),
            );
        }
        TaskStatus::Error(message) => {
            let text = format!("出错：{message}");
            painter.text(
                pos2(left, center_y),
                Align2::LEFT_CENTER,
                widgets::elide(painter, &text, font.clone(), right - left),
                font,
                theme::RED(),
            );
        }
    }
}