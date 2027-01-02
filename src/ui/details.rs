use eframe::egui::{
    self, Align2, Color32, Frame, Margin, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use bt_wind::{
    TaskKind, TaskStatus, TaskView, UpdateState, VerifyState,
    util::{format_bytes, format_eta, format_speed},
};

use super::{
    app::{BtWindApp, ToastKind},
    icons::{self, Icon},
    tasks::{task_percent_text, task_status_style},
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
            theme::TEXT(),
        );
        painter.hline(
            (rect.left() + 1.0)..=(rect.right() - 1.0),
            rect.top() + HEADER_H,
            Stroke::new(1.0, theme::BORDER()),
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
        let header_cy = rect.top() + HEADER_H * 0.5;
        let rename_rect = Rect::from_center_size(pos2(rect.right() - 136.0, header_cy), vec2(60.0, 28.0));
        let speed_rect = Rect::from_center_size(pos2(rect.right() - 74.0, header_cy), vec2(52.0, 28.0));
        if widgets::button_at(
            ui,
            rename_rect,
            ui.scope_id().with("details_rename"),
            "重命名",
            None,
            ButtonKind::Soft,
            !task.migrating,
        )
        .on_hover_text("修改任务在列表中的显示名称")
        .clicked()
        {
            self.rename_dialog = Some(super::dialogs::RenameDialog {
                hash: task.info_hash.clone(),
                name: task.name.clone(),
                input: task.name.clone(),
                error: None,
            });
        }
        let can_limit = !task.finished && !task.is_operating();
        if widgets::button_at(
            ui,
            speed_rect,
            ui.scope_id().with("details_speed_limit"),
            "限速",
            None,
            ButtonKind::Soft,
            can_limit,
        )
        .on_hover_text(if task.speed_limit_kib > 0 {
            format!("当前单任务限速 {} KB/s，点击修改", task.speed_limit_kib)
        } else {
            "为这个任务单独设置下载限速".to_string()
        })
        .clicked()
            && can_limit
        {
            self.speed_dialog = Some(super::dialogs::SpeedDialog {
                hash: task.info_hash.clone(),
                name: task.name.clone(),
                input: task.speed_limit_kib.to_string(),
                error: None,
            });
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
        let style = task_status_style(task);
        let painter = ui.painter().clone();
        let is_http = task.kind == TaskKind::Http;

        // ---------- 标识区：图标 + 名称 + 状态 ----------
        let tile_size = 46.0;
        let name_x = tile_size + 12.0;
        let name_w = (width - name_x).max(80.0);
        let name_galley = painter.layout(
            task.name.clone(),
            theme::bold_font(17.0),
            theme::TEXT(),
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
        painter.galley(name_pos, name_galley, theme::TEXT());
        let badge_font = theme::bold_font(11.5);
        let badge_w = widgets::measure_text(&painter, style.label, badge_font) + 20.0;
        widgets::paint_badge(
            &painter,
            pos2(ident_rect.left() + badge_w, ident_rect.top() + badge_top + 11.0),
            style.label,
            style.fg,
            style.bg,
        );

        // ---------- 特征码 / 下载链接 ----------
        let (hash_rect, _) = ui.allocate_exact_size(vec2(width, 40.0), Sense::hover());
        let (ident_label, ident_full, ident_font, copy_tip, copy_toast) = if is_http {
            (
                "下载链接",
                task.url.clone(),
                theme::font(11.0),
                "复制下载链接",
                "已复制下载链接",
            )
        } else {
            (
                "特征码",
                task.info_hash.clone(),
                theme::mono_font(10.5),
                "复制特征码",
                "已复制特征码",
            )
        };
        painter.text(
            pos2(hash_rect.left(), hash_rect.top() + 8.0),
            Align2::LEFT_CENTER,
            ident_label,
            theme::font(11.0),
            theme::TEXT_MUTED(),
        );
        let hash_text = widgets::elide(
            &painter,
            &ident_full,
            ident_font.clone(),
            (hash_rect.width() - 34.0).max(40.0),
        );
        painter.text(
            pos2(hash_rect.left(), hash_rect.top() + 25.0),
            Align2::LEFT_CENTER,
            hash_text,
            ident_font,
            theme::TEXT_SUB(),
        );
        ui.interact(
            hash_rect,
            ui.scope_id().with(("details_ident_hover", task.info_hash.as_str())),
            Sense::hover(),
        )
        .on_hover_text(ident_full.clone());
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
            copy_tip,
            true,
        )
        .clicked()
        {
            ui.ctx().copy_text(ident_full);
            self.toast(copy_toast, ToastKind::Success);
        }

        ui.add_space(8.0);

        // ---------- 进度卡片 ----------
        let progress_h = 128.0;
        let (card, _) = ui.allocate_exact_size(vec2(width, progress_h), Sense::hover());
        painter.rect_filled(card, 14, theme::SURFACE_ALT());
        painter.rect_stroke(card, 14, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
        let px = card.left() + 14.0;
        let pw = card.width() - 28.0;

        let show_progress = task.shows_progress();
        painter.text(
            pos2(px, card.top() + 16.0),
            Align2::LEFT_TOP,
            if show_progress {
                task_percent_text(task)
            } else if task.verify.is_failed() {
                "校验失败".to_string()
            } else {
                "已完成".to_string()
            },
            theme::bold_font(27.0),
            style.accent,
        );
        let amount_label = if task.migrating {
            "已迁移"
        } else if task.is_verifying() {
            "已校验"
        } else {
            "已下载"
        };
        let failed_summary = if task.status.is_completed() {
            match &task.verify {
                VerifyState::Failed { failed_files, .. } => {
                    Some(format!("{} 个文件损坏或缺失", failed_files.len()))
                }
                _ => None,
            }
        } else {
            None
        };
        let right_text = if task.migrating {
            if task.migrate_total_bytes > 0 {
                format!(
                    "已迁移 {} / {}",
                    format_bytes(task.migrate_bytes),
                    format_bytes(task.migrate_total_bytes)
                )
            } else {
                "正在准备迁移文件…".to_string()
            }
        } else if let Some(text) = failed_summary {
            text
        } else if is_http {
            if task.total_bytes > 0 {
                format!(
                    "{amount_label} {} / {}",
                    format_bytes(task.progress_bytes),
                    format_bytes(task.total_bytes)
                )
            } else if task.finished {
                format!("已下载 {}", format_bytes(task.progress_bytes))
            } else {
                format!(
                    "已下载 {} / 大小未知",
                    format_bytes(task.progress_bytes)
                )
            }
        } else if task.has_metadata && task.total_bytes > 0 {
            format!(
                "{amount_label} {} / {}",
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
            theme::TEXT_SUB(),
        );

        if show_progress {
            let bar_rect = Rect::from_min_size(pos2(px, card.top() + 58.0), vec2(pw, 8.0));
            let phase = if (matches!(task.status, TaskStatus::Downloading) && !task.finished)
                || task.migrating
                || task.is_verifying()
                || task.is_updating()
            {
                Some(ui.input(|i| i.time) as f32)
            } else {
                None
            };
            widgets::paint_progress(
                &painter,
                bar_rect,
                if task.migrating { task.migrate_progress } else { task.progress },
                style.accent,
                theme::SLATE_SOFT(),
                phase,
            );
        } else {
            let (note, color) = match &task.verify {
                VerifyState::Failed { .. } => (
                    "校验未通过，可在下方重新下载修复".to_string(),
                    theme::RED(),
                ),
                _ => match &task.update {
                    UpdateState::PendingReplace { .. } => (
                        "新版本已下载，旧文件被占用，可在下方重试替换".to_string(),
                        theme::AMBER_TEXT(),
                    ),
                    UpdateState::Available { .. } => (
                        "发现新版本，可在下方更新下载".to_string(),
                        theme::PRIMARY_TEXT(),
                    ),
                    _ => ("下载完成，文件已完整保存到本地".to_string(), theme::TEXT_SUB()),
                },
            };
            painter.text(
                pos2(px, card.top() + 62.0),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, &note, theme::font(11.5), pw),
                theme::font(11.5),
                color,
            );
        }

        let row_y = card.top() + 96.0;
        if task.migrating {
            let tip = if task.migrate_total_bytes > 0 {
                format!("正在移动文件到新位置  ·  {}", task_percent_text(task))
            } else {
                "正在扫描待迁移的文件…".to_string()
            };
            painter.text(
                pos2(px, row_y),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, &tip, theme::bold_font(12.5), pw),
                theme::bold_font(12.5),
                theme::PURPLE(),
            );
        } else {
            let down_text = format!("↓ {}", format_speed(task.download_bps));
            let down_color = if task.download_bps > 0 { theme::PRIMARY_TEXT() } else { theme::TEXT_MUTED() };
            painter.text(
                pos2(px, row_y),
                Align2::LEFT_CENTER,
                &down_text,
                theme::bold_font(12.5),
                down_color,
            );
            if is_http {
                let http_meta = if let Some(secs) = task.eta_secs {
                    format!("剩余 {}", format_eta(secs))
                } else if task.total_bytes == 0 && matches!(task.status, TaskStatus::Downloading) {
                    "大小未知".to_string()
                } else {
                    "直链下载".to_string()
                };
                painter.text(
                    pos2(card.right() - 14.0, row_y),
                    Align2::RIGHT_CENTER,
                    widgets::elide(&painter, &http_meta, theme::font(11.5), pw * 0.4),
                    theme::font(11.5),
                    theme::TEXT_SUB(),
                );
            } else {
                let up_text = format!("↑ {}", format_speed(task.upload_bps));
                let up_color = if task.upload_bps > 0 { theme::TEAL() } else { theme::TEXT_MUTED() };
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
                    theme::TEXT_SUB(),
                );
            }
        }

        ui.add_space(12.0);

        // ---------- 保存位置 ----------
        let save_h = 108.0;
        let (save_card, _) = ui.allocate_exact_size(vec2(width, save_h), Sense::hover());
        painter.rect_filled(save_card, 14, theme::SURFACE_ALT());
        painter.rect_stroke(save_card, 14, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
        painter.text(
            pos2(save_card.left() + 14.0, save_card.top() + 17.0),
            Align2::LEFT_CENTER,
            "保存位置",
            theme::font(11.0),
            theme::TEXT_MUTED(),
        );
        let path_text = task.content_path.to_string_lossy().to_string();
        let path_rect = Rect::from_min_size(pos2(save_card.left() + 14.0, save_card.top() + 28.0), vec2(save_card.width() - 28.0, 22.0));
        painter.text(
            pos2(path_rect.left(), path_rect.center().y),
            Align2::LEFT_CENTER,
            widgets::elide(&painter, &path_text, theme::font(12.5), path_rect.width()),
            theme::font(12.5),
            theme::TEXT(),
        );
        let path_hover_id = ui.scope_id().with(("details_path_tip", task.info_hash.as_str()));
        ui.interact(path_rect, path_hover_id, Sense::hover())
            .on_hover_text(path_text);

        let btn_gap = 8.0;
        let half_w = ((save_card.width() - 28.0 - btn_gap) * 0.5).max(60.0);
        let btn_y = save_card.top() + 60.0;
        let open_rect = Rect::from_min_size(
            pos2(save_card.left() + 14.0, btn_y),
            vec2(half_w, 34.0),
        );
        let migrate_rect = Rect::from_min_size(
            pos2(open_rect.right() + btn_gap, btn_y),
            vec2(half_w, 34.0),
        );
        let open_id = ui.scope_id().with(("details_open_folder", task.info_hash.as_str()));
        let can_open = !task.is_operating();
        if widgets::button_at(
            ui,
            open_rect,
            open_id,
            "打开文件夹",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            can_open,
        )
        .clicked()
            && can_open
        {
            self.open_task_folder(task);
        }

        let can_migrate = task.status.is_completed()
            && !task.is_operating()
            && !task.update.is_pending_replace();
        let migrate_id = ui.scope_id().with(("details_migrate", task.info_hash.as_str()));
        let migrate_resp = widgets::button_at(
            ui,
            migrate_rect,
            migrate_id,
            "迁移位置",
            Some(Icon::Move),
            ButtonKind::Secondary,
            can_migrate,
        );
        let migrate_resp = if task.is_operating() {
            migrate_resp.on_hover_text("任务正在校验或更新，请稍候…")
        } else if task.update.is_pending_replace() {
            migrate_resp.on_hover_text("任务有待替换的新版本，请先重试替换或重新检查更新")
        } else if !task.status.is_completed() {
            migrate_resp.on_hover_text("下载完成后可迁移保存位置")
        } else {
            migrate_resp.on_hover_text("把已下载的文件移动到新的文件夹并更新保存位置")
        };
        if migrate_resp.clicked() && can_migrate {
            self.open_migrate_dialog(task);
        }

        ui.add_space(12.0);

        // ---------- 文件校验与更新 ----------
        if task.status.is_completed()
            || task.is_verifying()
            || task.is_updating()
            || task.verify.is_failed()
            || task.verify.is_repairing()
        {
            self.show_maintenance_card(ui, task, width);
            ui.add_space(12.0);
        }

        // ---------- 文件列表 ----------
        let files: Vec<&bt_wind::engine::FileView> = task.files.iter().filter(|f| !f.padding).collect();
        let file_font = theme::bold_font(14.0);
        let (title_rect, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
        painter.text(
            pos2(title_rect.left(), title_rect.center().y),
            Align2::LEFT_CENTER,
            "文件列表",
            file_font.clone(),
            theme::TEXT(),
        );
        let count_text = format!("{} 个文件", files.len());
        painter.text(
            pos2(title_rect.right(), title_rect.center().y),
            Align2::RIGHT_CENTER,
            count_text,
            theme::font(11.5),
            theme::TEXT_MUTED(),
        );
        ui.add_space(4.0);

        let http_unknown_size = is_http && task.total_bytes == 0 && !task.finished;
        let checking_files = task.is_verifying();
        let failed_files: Option<&[String]> = match &task.verify {
            VerifyState::Failed { failed_files, .. } => Some(failed_files.as_slice()),
            _ => None,
        };

        if files.is_empty() {
            let box_h = 66.0;
            let (empty_box, _) = ui.allocate_exact_size(vec2(width, box_h), Sense::hover());
            painter.rect_filled(empty_box, 12, theme::SURFACE_ALT());
            painter.rect_stroke(empty_box, 12, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
            painter.text(
                empty_box.center(),
                Align2::CENTER_CENTER,
                if is_http {
                    "正在准备下载文件…"
                } else if task.has_metadata {
                    "种子中没有可显示的文件"
                } else {
                    "获取到种子信息后，会在这里列出文件"
                },
                theme::font(12.5),
                theme::TEXT_SUB(),
            );
        } else {
            let list_h = (files.len() as f32 * 48.0 + 8.0).clamp(56.0, 252.0);
            let (list_rect, _) = ui.allocate_exact_size(vec2(width, list_h), Sense::hover());
            painter.rect_filled(list_rect, 12, theme::SURFACE_ALT());
            painter.rect_stroke(list_rect, 12, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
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
                                let is_failed = failed_files
                                    .is_some_and(|list| list.iter().any(|path| path == &file.path));
                                let file_icon = Rect::from_center_size(pos2(row.left() + 14.0, row.top() + 16.0), vec2(15.0, 15.0));
                                icons::paint(
                                    rp,
                                    file_icon,
                                    if is_failed { Icon::Alert } else { Icon::File },
                                    if is_failed { theme::RED() } else { theme::TEXT_MUTED() },
                                    1.5,
                                );
                                let pct = (file.progress() * 100.0).clamp(0.0, 100.0);
                                let pct_text = if is_failed {
                                    "校验失败".to_string()
                                } else if checking_files {
                                    "—".to_string()
                                } else if http_unknown_size {
                                    "—".to_string()
                                } else {
                                    format!("{pct:.0}%")
                                };
                                let pct_color = if is_failed {
                                    theme::RED()
                                } else if checking_files || http_unknown_size {
                                    theme::TEXT_MUTED()
                                } else if pct >= 99.5 {
                                    theme::TEAL()
                                } else {
                                    theme::PRIMARY_TEXT()
                                };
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
                                    if is_failed { theme::RED() } else { theme::TEXT() },
                                );
                                let size_text = if http_unknown_size {
                                    "大小未知".to_string()
                                } else if is_failed {
                                    format!("{} · 需重新下载", format_bytes(file.size))
                                } else {
                                    format_bytes(file.size)
                                };
                                let size_w = widgets::measure_text(rp, &size_text, theme::font(10.5));
                                rp.text(
                                    pos2(row.right() - 10.0, row.top() + 34.0),
                                    Align2::RIGHT_CENTER,
                                    &size_text,
                                    theme::font(10.5),
                                    if is_failed { theme::RED() } else { theme::TEXT_MUTED() },
                                );
                                let bar_right = row.right() - 10.0 - size_w - 8.0;
                                let show_file_bar = (!task.finished || task.is_updating())
                                    && !checking_files
                                    && !is_failed;
                                if show_file_bar && bar_right - (row.left() + 28.0) > 20.0 {
                                    let bar = Rect::from_min_max(
                                        pos2(row.left() + 28.0, row.top() + 32.0),
                                        pos2(bar_right, row.top() + 36.0),
                                    );
                                    widgets::paint_progress(rp, bar, file.progress(), pct_color, theme::SLATE_SOFT(), None);
                                }
                                let row_id = ui.scope_id().with(("file_row", task.info_hash.as_str(), index));
                                let hover_size = if http_unknown_size {
                                    "大小未知".to_string()
                                } else {
                                    format_bytes(file.size)
                                };
                                ui.interact(row, row_id, Sense::hover())
                                    .on_hover_text(format!("{}\n{}", file.path, hover_size));
                            }
                        });
        }

        ui.add_space(12.0);

        // ---------- 信息格 ----------
        let eta_text = if task.migrating {
            "迁移中".to_string()
        } else if task.is_verifying() || task.is_updating() {
            "—".to_string()
        } else if task.status.is_completed() {
            "已完成".to_string()
        } else if let Some(secs) = task.eta_secs {
            format_eta(secs)
        } else if matches!(task.status, TaskStatus::Downloading) {
            "计算中…".to_string()
        } else {
            "—".to_string()
        };
        let metrics: [(&str, String, Color32); 6] = if is_http {
            let file_size = if task.total_bytes > 0 {
                format_bytes(task.total_bytes)
            } else {
                "未知".to_string()
            };
            [
                ("下载速度", format_speed(task.download_bps), theme::PRIMARY_TEXT()),
                ("已下载", format_bytes(task.progress_bytes), theme::TEXT()),
                ("剩余时间", eta_text, theme::TEXT()),
                ("文件大小", file_size, theme::TEXT()),
                ("任务类型", "HTTP 直链".to_string(), theme::TEXT()),
                ("文件数量", format!("{} 个文件", task.file_count()), theme::TEXT()),
            ]
        } else {
            let ratio_text = if task.uploaded_bytes == 0 && task.progress_bytes == 0 {
                "—".to_string()
            } else {
                format!("{:.2}", task.ratio())
            };
            [
                ("下载速度", format_speed(task.download_bps), theme::PRIMARY_TEXT()),
                ("上传速度", format_speed(task.upload_bps), theme::TEAL()),
                ("已上传", format_bytes(task.uploaded_bytes), theme::TEXT()),
                ("分享率", ratio_text, theme::TEXT()),
                (
                    "在线 / 累计节点",
                    format!("{} / {}", task.peers_live, task.peers_seen),
                    theme::TEXT(),
                ),
                ("剩余时间", eta_text, theme::TEXT()),
            ]
        };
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
            painter.rect_filled(cell, 12, theme::SURFACE_ALT());
            painter.rect_stroke(cell, 12, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
            painter.text(
                pos2(cell.left() + 12.0, cell.top() + 16.0),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, label, theme::font(11.0), cell_w - 22.0),
                theme::font(11.0),
                theme::TEXT_MUTED(),
            );
            painter.text(
                pos2(cell.left() + 12.0, cell.top() + 40.0),
                Align2::LEFT_CENTER,
                widgets::elide(&painter, value, theme::bold_font(13.5), cell_w - 22.0),
                theme::bold_font(13.5),
                *value_color,
            );
        }

        ui.add_space(14.0);

        // ---------- Tracker 列表 ----------
        if !is_http && !task.trackers.is_empty() {
            ui.add_space(14.0);
            let (t_title, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
            painter.text(
                pos2(t_title.left(), t_title.center().y),
                Align2::LEFT_CENTER,
                "Tracker 服务器",
                file_font.clone(),
                theme::TEXT(),
            );
            painter.text(
                pos2(t_title.right(), t_title.center().y),
                Align2::RIGHT_CENTER,
                format!("{} 个", task.trackers.len()),
                theme::font(11.5),
                theme::TEXT_MUTED(),
            );
            ui.add_space(4.0);
            let shown = task.trackers.len().min(8);
            let extra = task.trackers.len() - shown;
            let t_h = 12.0 + shown as f32 * 22.0 + if extra > 0 { 20.0 } else { 0.0 } + 8.0;
            let (t_card, _) = ui.allocate_exact_size(vec2(width, t_h), Sense::hover());
            painter.rect_filled(t_card, 12, theme::SURFACE_ALT());
            painter.rect_stroke(t_card, 12, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
            for (i, tracker) in task.trackers.iter().take(8).enumerate() {
                let ty = t_card.top() + 13.0 + i as f32 * 22.0 + 5.0;
                painter.text(
                    pos2(t_card.left() + 12.0, ty),
                    Align2::LEFT_CENTER,
                    widgets::elide(&painter, tracker, theme::font(11.5), t_card.width() - 24.0),
                    theme::font(11.5),
                    theme::TEXT_SUB(),
                );
            }
            if extra > 0 {
                painter.text(
                    pos2(t_card.left() + 12.0, t_card.bottom() - 14.0),
                    Align2::LEFT_CENTER,
                    format!("还有 {extra} 个 Tracker 未显示"),
                    theme::font(11.0),
                    theme::TEXT_MUTED(),
                );
            }
        }

        ui.add_space(14.0);
    }

    fn show_maintenance_card(&mut self, ui: &mut Ui, task: &TaskView, width: f32) {
        let is_http = task.kind == TaskKind::Http;
        let card_h = if is_http { 168.0 } else { 128.0 };
        let (card, _) = ui.allocate_exact_size(vec2(width, card_h), Sense::hover());
        let painter = ui.painter().clone();
        painter.rect_filled(card, 14, theme::SURFACE_ALT());
        painter.rect_stroke(card, 14, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);

        let left = card.left() + 14.0;
        let inner_w = card.width() - 28.0;
        let gap = 8.0;
        let half_w = ((inner_w - gap) * 0.5).max(60.0);
        let btn_h = 34.0;
        let enabled_base = task.status.is_completed() && !task.is_operating();

        painter.text(
            pos2(left, card.top() + 17.0),
            Align2::LEFT_CENTER,
            "校验与更新",
            theme::bold_font(13.5),
            theme::TEXT(),
        );

        // ---------- 文件校验 ----------
        let (verify_text, verify_color) = match &task.verify {
            VerifyState::NotChecked => (
                "尚未校验，可检查已下载文件是否损坏或缺失".to_string(),
                theme::TEXT_SUB(),
            ),
            VerifyState::Checking => (
                format!("正在校验文件完整性：{}", task_percent_text(task)),
                theme::AMBER_TEXT(),
            ),
            VerifyState::Passed { .. } => (
                "校验通过：全部文件与下载源一致".to_string(),
                theme::TEAL(),
            ),
            VerifyState::Failed {
                failed_files,
                failed_bytes,
                ..
            } => (
                format!(
                    "校验失败：{} 个文件损坏或缺失（共 {}）",
                    failed_files.len(),
                    format_bytes(*failed_bytes)
                ),
                theme::RED(),
            ),
            VerifyState::Repairing { .. } => (
                "正在重新下载损坏或缺失的文件…".to_string(),
                theme::PRIMARY_TEXT(),
            ),
        };
        painter.text(
            pos2(left, card.top() + 43.0),
            Align2::LEFT_CENTER,
            widgets::elide(&painter, &verify_text, theme::font(11.5), inner_w),
            theme::font(11.5),
            verify_color,
        );
        let verify_y = card.top() + 56.0;
        let full_rect = Rect::from_min_size(pos2(left, verify_y), vec2(inner_w, btn_h));
        let left_rect = Rect::from_min_size(pos2(left, verify_y), vec2(half_w, btn_h));
        let right_rect =
            Rect::from_min_size(pos2(left + half_w + gap, verify_y), vec2(half_w, btn_h));
        match &task.verify {
            VerifyState::Failed { .. } => {
                let recheck_id = ui.scope_id().with(("maint_recheck", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    left_rect,
                    recheck_id,
                    "重新校验",
                    Some(Icon::Refresh),
                    ButtonKind::Secondary,
                    enabled_base,
                )
                .clicked()
                    && enabled_base
                {
                    self.engine.verify_task(task.info_hash.clone());
                    self.force_refresh = true;
                }
                let repair_id = ui.scope_id().with(("maint_redownload", task.info_hash.as_str()));
                let repair_resp = widgets::button_at(
                    ui,
                    right_rect,
                    repair_id,
                    "重新下载失败文件",
                    Some(Icon::Download),
                    ButtonKind::Primary,
                    enabled_base,
                );
                let repair_resp = repair_resp.on_hover_text("只重新下载校验失败或缺失的文件");
                if repair_resp.clicked() && enabled_base {
                    self.engine.redownload_failed(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
            VerifyState::Checking => {
                let id = ui.scope_id().with(("maint_verifying", task.info_hash.as_str()));
                let _ = widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    "正在校验文件…",
                    Some(Icon::Loader),
                    ButtonKind::Secondary,
                    false,
                );
            }
            VerifyState::Repairing { .. } => {
                let id = ui.scope_id().with(("maint_repairing", task.info_hash.as_str()));
                let _ = widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    "正在重新下载…",
                    Some(Icon::Loader),
                    ButtonKind::Secondary,
                    false,
                );
            }
            _ => {
                let id = ui.scope_id().with(("maint_verify", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    "校验文件",
                    Some(Icon::CheckCircle),
                    ButtonKind::Secondary,
                    enabled_base,
                )
                .clicked()
                    && enabled_base
                {
                    self.engine.verify_task(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
        }

        // ---------- 在线更新 ----------
        if !is_http {
            painter.text(
                pos2(left, card.top() + 108.0),
                Align2::LEFT_CENTER,
                "BT 种子内容由特征码固定，不支持在线检查更新",
                theme::font(11.5),
                theme::TEXT_MUTED(),
            );
            return;
        }
        let (update_text, update_color) = match &task.update {
            UpdateState::NotSupported | UpdateState::Idle => {
                ("尚未检查更新".to_string(), theme::TEXT_MUTED())
            }
            UpdateState::Checking => (
                "正在向服务器查询是否有新版本…".to_string(),
                theme::PRIMARY_TEXT(),
            ),
            UpdateState::UpToDate { summary, .. } => {
                (format!("已是最新版本：{summary}"), theme::TEAL())
            }
            UpdateState::Available {
                old_size,
                new_size,
                ..
            } => (
                format!(
                    "发现新版本：{} → {}",
                    format_bytes(*old_size),
                    format_bytes(*new_size)
                ),
                theme::PRIMARY_TEXT(),
            ),
            UpdateState::Updating => (
                format!("正在下载更新：{}", task_percent_text(task)),
                theme::PRIMARY_TEXT(),
            ),
            UpdateState::PendingReplace { message, .. } => {
                (message.clone(), theme::AMBER_TEXT())
            }
            UpdateState::Failed { message } => {
                (format!("检查更新失败：{message}"), theme::RED())
            }
        };
        painter.text(
            pos2(left, card.top() + 108.0),
            Align2::LEFT_CENTER,
            widgets::elide(&painter, &update_text, theme::font(11.5), inner_w),
            theme::font(11.5),
            update_color,
        );
        let update_y = card.top() + 122.0;
        let full_rect = Rect::from_min_size(pos2(left, update_y), vec2(inner_w, btn_h));
        let left_rect = Rect::from_min_size(pos2(left, update_y), vec2(half_w, btn_h));
        let right_rect =
            Rect::from_min_size(pos2(left + half_w + gap, update_y), vec2(half_w, btn_h));
        match &task.update {
            UpdateState::Available { .. } | UpdateState::PendingReplace { .. } => {
                let recheck_id = ui.scope_id().with(("maint_update_check", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    left_rect,
                    recheck_id,
                    "重新检查",
                    Some(Icon::Refresh),
                    ButtonKind::Secondary,
                    enabled_base,
                )
                .clicked()
                    && enabled_base
                {
                    self.engine.check_update(task.info_hash.clone());
                    self.force_refresh = true;
                }
                let pending_replace = task.update.is_pending_replace();
                let update_id = ui.scope_id().with(("maint_update_start", task.info_hash.as_str()));
                if widgets::button_at(
                    ui,
                    right_rect,
                    update_id,
                    if pending_replace { "重试替换" } else { "更新下载" },
                    Some(if pending_replace { Icon::Refresh } else { Icon::Download }),
                    ButtonKind::Primary,
                    enabled_base,
                )
                .clicked()
                    && enabled_base
                {
                    self.engine.update_task(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
            UpdateState::Checking => {
                let id = ui.scope_id().with(("maint_checking_update", task.info_hash.as_str()));
                let _ = widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    "正在检查更新…",
                    Some(Icon::Loader),
                    ButtonKind::Secondary,
                    false,
                );
            }
            UpdateState::Updating => {
                let id = ui.scope_id().with(("maint_updating", task.info_hash.as_str()));
                let _ = widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    "正在更新下载…",
                    Some(Icon::Loader),
                    ButtonKind::Secondary,
                    false,
                );
            }
            UpdateState::NotSupported => {}
            UpdateState::Idle | UpdateState::UpToDate { .. } | UpdateState::Failed { .. } => {
                let id = ui.scope_id().with(("maint_check_update", task.info_hash.as_str()));
                let label = match &task.update {
                    UpdateState::Idle => "检查更新",
                    _ => "重新检查更新",
                };
                if widgets::button_at(
                    ui,
                    full_rect,
                    id,
                    label,
                    Some(Icon::Refresh),
                    ButtonKind::Secondary,
                    enabled_base,
                )
                .clicked()
                    && enabled_base
                {
                    self.engine.check_update(task.info_hash.clone());
                    self.force_refresh = true;
                }
            }
        }
    }

    fn show_details_action_bar(&mut self, ui: &mut Ui, rect: Rect, task: &TaskView) {
        let painter = ui.painter().clone();
        let bar = Rect::from_min_max(
            pos2(rect.left() + 1.0, rect.bottom() - ACTION_BAR_H),
            rect.max,
        );
        painter.rect_filled(bar, 0, theme::SURFACE());
        painter.hline(
            (rect.left() + 1.0)..=(rect.right() - 1.0),
            rect.bottom() - ACTION_BAR_H,
            Stroke::new(1.0, theme::BORDER()),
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

        if task.migrating {
            let id = ui.scope_id().with(("details_migrating", task.info_hash.as_str()));
            let label = if task.migrate_total_bytes > 0 {
                format!("正在迁移位置 {}…", task_percent_text(task))
            } else {
                "正在迁移位置…".to_string()
            };
            let _ = widgets::button_at(
                ui,
                main_rect,
                id,
                &label,
                Some(Icon::Loader),
                ButtonKind::Secondary,
                false,
            );
        } else if task.is_verifying() {
            let id = ui.scope_id().with(("details_verifying", task.info_hash.as_str()));
            let _ = widgets::button_at(
                ui,
                main_rect,
                id,
                "正在校验文件…",
                Some(Icon::Loader),
                ButtonKind::Secondary,
                false,
            );
        } else if task.is_updating() {
            let id = ui.scope_id().with(("details_updating", task.info_hash.as_str()));
            let _ = widgets::button_at(
                ui,
                main_rect,
                id,
                "正在更新下载…",
                Some(Icon::Loader),
                ButtonKind::Secondary,
                false,
            );
        } else if task.verify.is_repairing() && task.status.is_active() {
            let id = ui.scope_id().with(("details_repairing", task.info_hash.as_str()));
            let _ = widgets::button_at(
                ui,
                main_rect,
                id,
                "正在重新下载损坏文件…",
                Some(Icon::Loader),
                ButtonKind::Secondary,
                false,
            );
        } else if task.update.is_pending_replace() {
            let id = ui.scope_id().with(("details_retry_replace", task.info_hash.as_str()));
            if widgets::button_at(
                ui,
                main_rect,
                id,
                "重试替换",
                Some(Icon::Refresh),
                ButtonKind::Primary,
                true,
            )
            .clicked()
            {
                self.engine.update_task(task.info_hash.clone());
                self.force_refresh = true;
            }
        } else {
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
                    let label = if task.queued { "置顶优先" } else { "继续下载" };
                    if widgets::button_at(
                        ui,
                        main_rect,
                        id,
                        label,
                        Some(Icon::Play),
                        ButtonKind::Primary,
                        true,
                    )
                    .on_hover_text(if task.queued {
                        "把排队中的任务移到队首，优先开始下载"
                    } else {
                        "继续下载；超过并发上限时会自动排队"
                    })
                    .clicked()
                    {
                        if task.queued {
                            self.engine.promote_task(task.info_hash.clone());
                        } else {
                            self.engine.resume_task(task.info_hash.clone());
                        }
                        self.force_refresh = true;
                    }
                }
                TaskStatus::Error(_) if task.kind == TaskKind::Http => {
                    let id = ui.scope_id().with(("details_retry", task.info_hash.as_str()));
                    if widgets::button_at(
                        ui,
                        main_rect,
                        id,
                        "重试下载",
                        Some(Icon::Refresh),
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
        }

        let can_delete = !task.is_operating();
        let del_id = ui.scope_id().with(("details_delete", task.info_hash.as_str()));
        if widgets::button_at(
            ui,
            del_rect,
            del_id,
            "删除任务",
            Some(Icon::Trash),
            ButtonKind::DangerGhost,
            can_delete,
        )
        .clicked()
            && can_delete
        {
            self.request_delete(task);
        }
    }
}