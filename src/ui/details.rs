use eframe::egui::{
    self, Align2, Color32, Frame, Margin, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use bt_wind::{
    TaskStatus, TaskView,
    util::{format_bytes, format_eta, format_speed, percent_text},
};

use super::{
    app::{BtWindApp, ToastKind},
    icons::{self, Icon},
    tasks::status_style,
    theme,
    widgets::{self, ButtonKind, IconButtonStyle},
};

const HEADER_H: f32 = 58.0;
const ACTION_BAR_H: f32 = 70.0;

impl BtWindApp {
    pub(crate) fn show_details_panel(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let Some(task) = self.selected_task() else {
            return;
        };
        let painter = ui.painter().clone();

        // 顶部标题
        painter.text(
            pos2(rect.left() + 20.0, rect.top() + HEADER_H * 0.5),
            Align2::LEFT_CENTER,
            "任务详情",
            theme::bold_font(15.0),
            theme::TEXT,
        );
        painter.hline(
            (rect.left() + 1.0)..=(rect.right() - 1.0),
            rect.top() + HEADER_H,
            Stroke::new(1.0, theme::BORDER),
        );
        let close_rect = Rect::from_center_size(
            pos2(rect.right() - 30.0, rect.top() + HEADER_H * 0.5),
            vec2(32.0, 32.0),
        );
        let close_id = ui.scope_id().with("details_close");
        if widgets::icon_button_at(
            ui,
            close_rect,
            close_id,
            Icon::Close,
            IconButtonStyle::neutral(),
            "关闭详情（Esc）",
            true,
        )
        .clicked()
        {
            self.selected_hash = None;
            return;
        }

        // 可滚动内容区
        let scroll_rect = Rect::from_min_max(
            pos2(rect.left(), rect.top() + HEADER_H + 1.0),
            pos2(rect.right(), rect.bottom() - ACTION_BAR_H),
        );
        if scroll_rect.height() > 40.0 {
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt(("details_scroll_scope", task.info_hash.as_str()))
                    .max_rect(scroll_rect),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("details_scroll", task.info_hash.as_str()))
                        .max_height(scroll_rect.height())
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            Frame::new()
                                .inner_margin(Margin::symmetric(20, 16))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    self.paint_details_content(ui, &task);
                                });
                        });
                },
            );
        }

        // 底部固定操作条
        self.show_details_action_bar(ui, rect, &task);
    }

    fn paint_details_content(&mut self, ui: &mut Ui, task: &TaskView) {
        let width = ui.available_width();
        let style = status_style(&task.status);
        let painter = ui.painter().clone();

        // ---------- 标识区：图标 + 名称 + 状态 ----------
        let tile_size = 46.0;
        let name_x = tile_size + 12.0;
        let name_w = (width - name_x).max(80.0);
        let name_galley = painter.layout(
            task.name.clone(),
            theme::bold_font(17.0),
            theme::TEXT,
            name_w,
        );
        let name_h = name_galley.size().y;
        let badge_top = 16.0 + name_h + 6.0;
        let ident_h = (badge_top + 22.0 + 2.0).max(16.0 + tile_size);

        let (ident_rect, _) = ui.allocate_exact_size(vec2(width, ident_h), Sense::hover());
        let tile = Rect::from_min_size(ident_rect.min + vec2(0.0, 16.0), vec2(tile_size, tile_size));
        painter.rect_filled(tile, 13, style.soft);
        if style.spinner {
            let phase = (ui.input(|i| i.time) as f32 * 0.85).rem_euclid(1.0);
            let ring = Color32::from_rgba_unmultiplied(
                style.accent.r(),
                style.accent.g(),
                style.accent.b(),
                52,
            );
            icons::paint_spinner(
                &painter,
                Rect::from_center_size(tile.center(), vec2(19.0, 19.0)),
                style.accent,
                ring,
                2.1,
                phase,
            );
        } else {
            icons::paint(
                &painter,
                Rect::from_center_size(tile.center(), vec2(22.0, 22.0)),
                style.icon,
                style.accent,
                1.95,
            );
        }
        let name_pos = pos2(ident_rect.left() + name_x, ident_rect.top() + 16.0);
        painter.galley(name_pos, name_galley, theme::TEXT);
        let badge_font = theme::bold_font(11.5);
        let badge_w = widgets::measure_text(&painter, style.label, badge_font) + 20.0;
        widgets::paint_badge(
            &painter,
            pos2(ident_rect.left() + badge_w, ident_rect.top() + badge_top + 11.0),
            style.label,
            style.fg,
            style.bg,
        );

        // ---------- 特征码 ----------
        let (hash_rect, _) = ui.allocate_exact_size(vec2(width, 40.0), Sense::hover());
        painter.text(
            pos2(hash_rect.left(), hash_rect.top() + 8.0),
            Align2::LEFT_CENTER,
            "特征码",
            theme::font(11.0),
            theme::TEXT_MUTED,
        );
        let hash_text = widgets::elide(
            &painter,
            &task.info_hash,
            theme::mono_font(10.5),
            (hash_rect.width() - 34.0).max(40.0),
        );
        painter.text(
            pos2(hash_rect.left(), hash_rect.top() + 25.0),
            Align2::LEFT_CENTER,
            hash_text,
            theme::mono_font(10.5),
            theme::TEXT_SUB,
        );
        let copy_rect = Rect::from_center_size(
            pos2(hash_rect.right() - 13.0, hash_rect.top() + 22.0),
            vec2(28.0, 28.0),
        );
        let copy_id = ui.scope_id().with(("details_copy", task.info_hash.as_str()));
        if widgets::icon_button_at(
            ui,
            copy_rect,
            copy_id,
            Icon::Copy,
            IconButtonStyle::neutral(),
            "复制特征码",
            true,
        )
        .clicked()
        {
            ui.ctx().copy_text(task.info_hash.clone());
            self.toast("已复制特征码", ToastKind::Success);
        }

        ui.add_space(8.0);

        // ---------- 进度卡片 ----------
        let progress_h = 128.0;
        let (card, _) = ui.allocate_exact_size(vec2(width, progress_h), Sense::hover());
        painter.rect_filled(card, 14, theme::SURFACE_ALT);
        painter.rect_stroke(card, 14, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
        let px = card.left() + 14.0;
        let pw = card.width() - 28.0;

        painter.text(
            pos2(px, card.top() + 16.0),
            Align2::LEFT_TOP,
            percent_text(task.progress, task.finished),
            theme::bold_font(27.0),
            style.accent,
        );
        let right_text = if task.has_metadata && task.total_bytes > 0 {
            format!(
                "已下载 {} / {}",
                format_bytes(task.progress_bytes),
                format_bytes(task.total_bytes)
            )
        } else {
            "正在获取种子信息…".to_string()
        };
        painter.text(
            pos2(card.right() - 14.0, card.top() + 28.0),
            Align2::RIGHT_CENTER,
            widgets::elide(&painter, &right_text, theme::font(12.0), pw - 108.0),
            theme::font(12.0),
            theme::TEXT_SUB,
        );

        let bar_rect = Rect::from_min_size(pos2(px, card.top() + 58.0), vec2(pw, 8.0));
        let phase = if matches!(task.status, TaskStatus::Downloading) && !task.finished {
            Some(ui.input(|i| i.time) as f32)
        } else {
            None
        };
        widgets::paint_progress(&painter, bar_rect, task.progress, style.accent, theme::SLATE_SOFT, phase);

        let row_y = card.top() + 96.0;
        let down_text = format!("↓ {}", format_speed(task.download_bps));
        let down_color = if task.download_bps > 0 { theme::PRIMARY_TEXT } else { theme::TEXT_MUTED };
        painter.text(
            pos2(px, row_y),
            Align2::LEFT_CENTER,
            &down_text,
            theme::bold_font(12.5),
            down_color,
        );
        let up_text = format!("↑ {}", format_speed(task.upload_bps));
        let up_color = if task.upload_bps > 0 { theme::TEAL } else { theme::TEXT_MUTED };
        painter.text(
            pos2(px + pw * 0.5, row_y),
            Align2::LEFT_CENTER,
            &up_text,
            theme::font(12.5),
            up_color,
        );
        let nodes_text = format!("{} 节点在线", task.peers_live);
        painter.text(
            pos2(card.right() - 14.0, row_y),
            Align2::RIGHT_CENTER,
            widgets::elide(&painter, &nodes_text, theme::font(11.5), pw * 0.36),
            theme::font(11.5),
            theme::TEXT_SUB,
        );

        ui.add_space(12.0);

        // ---------- 文件列表 ----------
        let files: Vec<&bt_wind::engine::FileView> = task.files.iter().filter(|f| !f.padding).collect();
        let file_font = theme::bold_font(14.0);
        let (title_rect, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
        painter.text(
            pos2(title_rect.left(), title_rect.center().y),
            Align2::LEFT_CENTER,
            "文件列表",
            file_font.clone(),
            theme::TEXT,
        );
        let count_text = format!("{} 个文件", files.len());
        painter.text(
            pos2(title_rect.right(), title_rect.center().y),
            Align2::RIGHT_CENTER,
            count_text,
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        ui.add_space(4.0);

        if files.is_empty() {
            let box_h = 66.0;
            let (empty_box, _) = ui.allocate_exact_size(vec2(width, box_h), Sense::hover());
            painter.rect_filled(empty_box, 12, theme::SURFACE_ALT);
            painter.rect_stroke(empty_box, 12, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
            painter.text(
                empty_box.center(),
                Align2::CENTER_CENTER,
                if task.has_metadata {
                    "种子中没有可显示的文件"
                } else {
                    "获取到种子信息后，会在这里列出文件"
                },
                theme::font(12.5),
                theme::TEXT_SUB,
            );
        } else {
            let list_h = (files.len() as f32 * 48.0 + 8.0).clamp(56.0, 252.0);
            let (list_rect, _) = ui.allocate_exact_size(vec2(width, list_h), Sense::hover());
            painter.rect_filled(list_rect, 12, theme::SURFACE_ALT);
            painter.rect_stroke(list_rect, 12, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
            let inner = list_rect.shrink(4.0);
            // 独立子 Ui：滚动列表不影响外层详情内容的排布游标。
            let mut list_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt(("files_scope", task.info_hash.as_str()))
                    .max_rect(inner),
            );
            egui::ScrollArea::vertical()
                .id_salt(("files_scroll", task.info_hash.as_str()))
                .max_height(inner.height())
                .auto_shrink([false, false])
                .show_rows(&mut list_ui, 48.0, files.len(), |ui, range| {
                            for index in range {
                                let file = files[index];
                                let row_w = ui.available_width();
                                let (row, _) = ui.allocate_exact_size(vec2(row_w, 48.0), Sense::hover());
                                let rp = ui.painter();
                                let file_icon = Rect::from_center_size(pos2(row.left() + 14.0, row.top() + 16.0), vec2(15.0, 15.0));
                                icons::paint(rp, file_icon, Icon::File, theme::TEXT_MUTED, 1.5);
                                let pct = (file.progress() * 100.0).clamp(0.0, 100.0);
                                let pct_text = format!("{pct:.0}%");
                                let pct_color = if pct >= 99.5 { theme::TEAL } else { theme::PRIMARY_TEXT };
                                rp.text(
                                    pos2(row.right() - 10.0, row.top() + 16.0),
                                    Align2::RIGHT_CENTER,
                                    &pct_text,
                                    theme::bold_font(11.5),
                                    pct_color,
                                );
                                let pct_w = widgets::measure_text(rp, &pct_text, theme::bold_font(11.5));
                                let path_text = widgets::elide(
                                    rp,
                                    &file.path,
                                    theme::font(12.5),
                                    (row.width() - 32.0 - pct_w - 18.0).max(30.0),
                                );
                                rp.text(
                                    pos2(row.left() + 28.0, row.top() + 16.0),
                                    Align2::LEFT_CENTER,
                                    path_text,
                                    theme::font(12.5),
                                    theme::TEXT,
                                );
                                let size_text = format_bytes(file.size);
                                let size_w = widgets::measure_text(rp, &size_text, theme::font(10.5));
                                rp.text(
                                    pos2(row.right() - 10.0, row.top() + 34.0),
                                    Align2::RIGHT_CENTER,
                                    &size_text,
                                    theme::font(10.5),
                                    theme::TEXT_MUTED,
                                );
                                let bar_right = row.right() - 10.0 - size_w - 8.0;
                                if bar_right - (row.left() + 28.0) > 20.0 {
                                    let bar = Rect::from_min_max(
                                        pos2(row.left() + 28.0, row.top() + 32.0),
                                        pos2(bar_right, row.top() + 36.0),
                                    );
                                    widgets::paint_progress(rp, bar, file.progress(), pct_color, theme::SLATE_SOFT, None);
                                }
                                let row_id = ui.scope_id().with(("file_row", task.info_hash.as_str(), index));
                                ui.interact(row, row_id, Sense::hover())
                                    .on_hover_text(format!("{}\n{}", file.path, format_bytes(file.size)));
                            }
                        });
        }

        ui.add_space(12.0);

        // ---------- 信息格 ----------
        let eta_text = if task.status.is_completed() {
            "已完成".to_string()
        } else if let Some(secs) = task.eta_secs {
            format_eta(secs)
        } else if matches!(task.status, TaskStatus::Downloading) {
            "计算中…".to_string()
        } else {
            "—".to_string()
        };
        let ratio_text = if task.uploaded_bytes == 0 && task.progress_bytes == 0 {
            "—".to_string()
        } else {
            format!("{:.2}", task.ratio())
        };
        let metrics: [(&str, String, Color32); 6] = [
            ("下载速度", format_speed(task.download_bps), theme::PRIMARY_TEXT),
            ("上传速度", format_speed(task.upload_bps), theme::TEAL),
            ("已上传", format_bytes(task.uploaded_bytes), theme::TEXT),
            ("分享率", ratio_text, theme::TEXT),
            (
                "在线 / 累计节点",
                format!("{} / {}", task.peers_live, task.peers_seen),
                theme::TEXT,
            ),
            ("剩余时间", eta_text, theme::TEXT),
        ];
        let gap = 8.0;
        let cell_w = (width - gap) * 0.5;
        let cell_h = 62.0;
        let grid_h = cell_h * 3.0 + gap * 2.0;
        let (grid_rect, _) = ui.allocate_exact_size(vec2(width, grid_h), Sense::hover());
        for (index, (label, value, value_color)) in metrics.iter().enumerate() {
            let col = index % 2;
            let row = index / 2;
            let cell = Rect::from_min_size(
                pos2(
                    grid_rect.left() + col as f32 * (cell_w + gap),
                    grid_rect.top() + row as f32 * (cell_h + gap),
                ),
                vec2(cell_w, cell_h),
            );
            painter.rect_filled(cell, 12, theme::SURFACE_ALT);
            painter.rect_stroke(cell, 12, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
            painter.text(
                pos2(cell.left() + 12.0, cell.top() + 16.0),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, label, theme::font(11.0), cell_w - 22.0),
                theme::font(11.0),
                theme::TEXT_MUTED,
            );
            painter.text(
                pos2(cell.left() + 12.0, cell.top() + 40.0),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, value, theme::bold_font(13.5), cell_w - 22.0),
                theme::bold_font(13.5),
                *value_color,
            );
        }

        ui.add_space(12.0);

        // ---------- 保存位置 ----------
        let save_h = 108.0;
        let (save_card, _) = ui.allocate_exact_size(vec2(width, save_h), Sense::hover());
        painter.rect_filled(save_card, 14, theme::SURFACE_ALT);
        painter.rect_stroke(save_card, 14, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
        painter.text(
            pos2(save_card.left() + 14.0, save_card.top() + 17.0),
            Align2::LEFT_CENTER,
            "保存位置",
            theme::font(11.0),
            theme::TEXT_MUTED,
        );
        let path_text = task.content_path.to_string_lossy().to_string();
        let path_rect = Rect::from_min_size(pos2(save_card.left() + 14.0, save_card.top() + 28.0), vec2(save_card.width() - 28.0, 22.0));
        painter.text(
            pos2(path_rect.left(), path_rect.center().y),
            Align2::LEFT_CENTER,
            widgets::elide(&painter, &path_text, theme::font(12.5), path_rect.width()),
            theme::font(12.5),
            theme::TEXT,
        );
        let path_hover_id = ui.scope_id().with(("details_path_tip", task.info_hash.as_str()));
        ui.interact(path_rect, path_hover_id, Sense::hover())
            .on_hover_text(path_text);

        let open_rect = Rect::from_min_size(pos2(save_card.left() + 14.0, save_card.top() + 60.0), vec2(save_card.width() - 28.0, 34.0));
        let open_id = ui.scope_id().with(("details_open_folder", task.info_hash.as_str()));
        if widgets::button_at(
            ui,
            open_rect,
            open_id,
            "打开文件夹",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            true,
        )
        .clicked()
        {
            self.open_task_folder(task);
        }

        ui.add_space(14.0);

        // ---------- Tracker 列表 ----------
        if !task.trackers.is_empty() {
            ui.add_space(14.0);
            let (t_title, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
            painter.text(
                pos2(t_title.left(), t_title.center().y),
                Align2::LEFT_CENTER,
                "Tracker 服务器",
                file_font.clone(),
                theme::TEXT,
            );
            painter.text(
                pos2(t_title.right(), t_title.center().y),
                Align2::RIGHT_CENTER,
                format!("{} 个", task.trackers.len()),
                theme::font(11.5),
                theme::TEXT_MUTED,
            );
            ui.add_space(4.0);
            let shown = task.trackers.len().min(8);
            let extra = task.trackers.len() - shown;
            let t_h = 12.0 + shown as f32 * 22.0 + if extra > 0 { 20.0 } else { 0.0 } + 8.0;
            let (t_card, _) = ui.allocate_exact_size(vec2(width, t_h), Sense::hover());
            painter.rect_filled(t_card, 12, theme::SURFACE_ALT);
            painter.rect_stroke(t_card, 12, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
            for (i, tracker) in task.trackers.iter().take(8).enumerate() {
                let ty = t_card.top() + 13.0 + i as f32 * 22.0 + 5.0;
                painter.text(
                    pos2(t_card.left() + 12.0, ty),
                    Align2::LEFT_CENTER,
                    widgets::elide(&painter, tracker, theme::font(11.5), t_card.width() - 24.0),
                    theme::font(11.5),
                    theme::TEXT_SUB,
                );
            }
            if extra > 0 {
                painter.text(
                    pos2(t_card.left() + 12.0, t_card.bottom() - 14.0),
                    Align2::LEFT_CENTER,
                    format!("还有 {extra} 个 Tracker 未显示"),
                    theme::font(11.0),
                    theme::TEXT_MUTED,
                );
            }
        }

        ui.add_space(14.0);
    }

    fn show_details_action_bar(&mut self, ui: &mut Ui, rect: Rect, task: &TaskView) {
        let painter = ui.painter().clone();
        let bar = Rect::from_min_max(
            pos2(rect.left() + 1.0, rect.bottom() - ACTION_BAR_H),
            rect.max,
        );
        painter.rect_filled(bar, 0, theme::SURFACE);
        painter.hline(
            (rect.left() + 1.0)..=(rect.right() - 1.0),
            rect.bottom() - ACTION_BAR_H,
            Stroke::new(1.0, theme::BORDER),
        );

        let inner_left = bar.left() + 18.0;
        let inner_right = bar.right() - 18.0;
        let btn_w = inner_right - inner_left;
        let gap = 8.0;
        let delete_w = 102.0;
        let main_w = btn_w - delete_w - gap;
        let btn_y = bar.center().y - 20.0;

        let main_rect = Rect::from_min_size(pos2(inner_left, btn_y), vec2(main_w, 40.0));
        let del_rect = Rect::from_min_size(pos2(inner_left + main_w + gap, btn_y), vec2(delete_w, 40.0));

        match &task.status {
            TaskStatus::Downloading | TaskStatus::Checking | TaskStatus::FetchingMetadata => {
                let id = ui.scope_id().with(("details_pause", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    main_rect,
                    id,
                    "暂停下载",
                    Some(Icon::Pause),
                    ButtonKind::Secondary,
                    true,
                )
                .clicked()
                {
                    self.engine.pause_task(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
            TaskStatus::Paused => {
                let id = ui.scope_id().with(("details_resume", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    main_rect,
                    id,
                    "继续下载",
                    Some(Icon::Play),
                    ButtonKind::Primary,
                    true,
                )
                .clicked()
                {
                    self.engine.resume_task(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
            TaskStatus::Completed | TaskStatus::Error(_) => {
                let id = ui.scope_id().with(("details_folder_main", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    main_rect,
                    id,
                    "打开文件夹",
                    Some(Icon::Folder),
                    ButtonKind::Secondary,
                    true,
                )
                .clicked()
                {
                    self.open_task_folder(task);
                }
            }
        }

        let del_id = ui.scope_id().with(("details_delete", task.info_hash.as_str()));
        if widgets::button_at(
            ui,
            del_rect,
            del_id,
            "删除任务",
            Some(Icon::Trash),
            ButtonKind::DangerGhost,
            true,
        )
        .clicked()
        {
            self.request_delete(task);
        }
    }
}