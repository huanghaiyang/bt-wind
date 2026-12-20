use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Layout, Rect, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use std::{fs, path::PathBuf};

use bt_wind::{
    APP_VERSION, Settings as EngineSettings,
    settings::default_download_dir,
};

use super::{
    app::{BtWindApp, ToastKind, open_in_file_manager},
    icons::{self, Icon},
    theme,
    widgets::{self, ButtonKind},
};

pub struct SettingsForm {
    pub download_dir: String,
    pub download_limit_kib: String,
    pub upload_limit_kib: String,
    pub listen_port: String,
    pub dht_enabled: bool,
    pub stop_seeding: bool,
}

impl SettingsForm {
    pub fn from_settings(settings: &EngineSettings) -> Self {
        Self {
            download_dir: settings.download_dir.to_string_lossy().to_string(),
            download_limit_kib: settings.download_limit_kib.to_string(),
            upload_limit_kib: settings.upload_limit_kib.to_string(),
            listen_port: settings.listen_port.to_string(),
            dht_enabled: settings.dht_enabled,
            stop_seeding: settings.stop_seeding,
        }
    }

    pub fn parse(&self) -> Result<EngineSettings, String> {
        let dir = self.download_dir.trim();
        if dir.is_empty() {
            return Err("请填写下载位置".to_string());
        }
        let download_limit_kib = parse_limit("下载限速", &self.download_limit_kib)?;
        let upload_limit_kib = parse_limit("上传限速", &self.upload_limit_kib)?;
        let listen_port = parse_port(&self.listen_port)?;
        Ok(EngineSettings {
            download_dir: PathBuf::from(dir),
            download_limit_kib,
            upload_limit_kib,
            listen_port,
            dht_enabled: self.dht_enabled,
            stop_seeding: self.stop_seeding,
        })
    }
}

fn parse_limit(label: &str, text: &str) -> Result<u64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let value: u64 = trimmed
        .parse()
        .map_err(|_| format!("{label}需填写不小于 0 的整数（单位 KB/s）"))?;
    if value > bt_wind::settings::MAX_LIMIT_KIB {
        return Err(format!(
            "{label}过大，最大为 {} KB/s",
            bt_wind::settings::MAX_LIMIT_KIB
        ));
    }
    Ok(value)
}

fn parse_port(text: &str) -> Result<u16, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    trimmed
        .parse::<u16>()
        .map_err(|_| "监听端口需填写 0–65535 之间的整数（0 表示自动选择）".to_string())
}

impl BtWindApp {
    pub(crate) fn save_settings(&mut self) {
        match self.settings_form.parse() {
            Ok(settings) => match self.engine.apply_settings(settings) {
                Ok(outcome) => {
                    self.settings_form = SettingsForm::from_settings(&self.engine.settings());
                    self.force_refresh = true;
                    if outcome.restart_required {
                        self.toast(
                            "设置已保存；端口 / DHT 修改将在重启 BT Wind 后生效",
                            ToastKind::Info,
                        );
                    } else {
                        self.toast("设置已保存并生效", ToastKind::Success);
                    }
                }
                Err(err) => self.toast(format!("保存设置失败：{err:#}"), ToastKind::Error),
            },
            Err(message) => self.toast(message, ToastKind::Error),
        }
    }

    pub(crate) fn show_settings_page(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let pad = if full.width() < 720.0 { 20.0 } else { theme::PAGE_PAD };
        let available = (full.width() - pad * 2.0).max(420.0);
        let width = available.min(840.0);
        let left = full.left() + pad + (available - width).max(0.0) * 0.5;

        let header_rect = Rect::from_min_size(pos2(left, full.top() + 20.0), vec2(width, 60.0));
        let mut save_clicked = false;
        ui.scope_builder(
            UiBuilder::new()
                .id_salt("settings_header_scope")
                .max_rect(header_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_width(width);
                let painter = ui.painter().clone();
                painter.text(
                    pos2(header_rect.left(), header_rect.top() + 16.0),
                    Align2::LEFT_CENTER,
                    "设置",
                    theme::bold_font(26.0),
                    theme::TEXT,
                );
                painter.text(
                    pos2(header_rect.left(), header_rect.top() + 44.0),
                    Align2::LEFT_CENTER,
                    "下载位置、全局限速与网络连接",
                    theme::font(13.0),
                    theme::TEXT_SUB,
                );
                let save_rect = Rect::from_min_size(
                    pos2(header_rect.right() - 124.0, header_rect.top() + 10.0),
                    vec2(124.0, 38.0),
                );
                if widgets::button_at(
                    ui,
                    save_rect,
                    ui.scope_id().with("settings_save_top"),
                    "保存设置",
                    Some(Icon::CheckCircle),
                    ButtonKind::Primary,
                    true,
                )
                .clicked()
                {
                    save_clicked = true;
                }
            },
        );
        if save_clicked {
            self.save_settings();
        }

        let scroll_rect = Rect::from_min_max(
            pos2(left, header_rect.bottom() + 14.0),
            pos2(left + width, full.bottom() - 14.0),
        );
        if scroll_rect.height() > 60.0 {
            ui.scope_builder(
                UiBuilder::new()
                    .id_salt("settings_scroll_scope")
                    .max_rect(scroll_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_width(width);
                    ui.set_height(scroll_rect.height());
                    egui::ScrollArea::vertical()
                        .id_salt("settings_scroll")
                        .max_height(scroll_rect.height())
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            self.paint_settings_content(ui);
                        });
                },
            );
        }
    }

    fn paint_settings_content(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let painter = ui.painter().clone();
        let pad = 20.0;

        let mut browse_dir = false;
        let mut open_dir = false;
        let mut open_data = false;

        // ===================== 下载与保存 =====================
        let (card1, _) = ui.allocate_exact_size(vec2(width, 262.0), Sense::hover());
        paint_card(&painter, card1);
        // 卡片内部使用独立的子 Ui：put()/interact() 只影响子 Ui 的布局游标，不会打乱外层卡片排布。
        // 注意不能用 scope_builder，它会把子 Ui 的内容矩形回写给父布局游标。
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card1_ui")
                    .max_rect(card1)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card1.left() + pad;
        let iw = card1.width() - pad * 2.0;
        painter.text(
            pos2(ix, card1.top() + 24.0),
            Align2::LEFT_CENTER,
            "下载与保存",
            theme::bold_font(15.0),
            theme::TEXT,
        );
        painter.text(
            pos2(ix, card1.top() + 46.0),
            Align2::LEFT_CENTER,
            "新任务默认保存到下面的位置；全局限速保存后立即生效",
            theme::font(12.0),
            theme::TEXT_SUB,
        );

        painter.text(
            pos2(ix, card1.top() + 82.0),
            Align2::LEFT_CENTER,
            "下载位置",
            theme::bold_font(12.5),
            theme::TEXT_SUB,
        );
        let row1_y = card1.top() + 94.0;
        let field_w = iw - 176.0;
        let dir_field = Rect::from_min_size(pos2(ix, row1_y), vec2(field_w, 40.0));
        widgets::text_input_at(
            ui,
            dir_field,
            &mut self.settings_form.download_dir,
            "下载保存目录",
            ui.scope_id().with("settings_download_dir"),
        );
        let browse_rect = Rect::from_min_size(pos2(ix + field_w + 8.0, row1_y), vec2(86.0, 40.0));
        if widgets::button_at(
            ui,
            browse_rect,
            ui.scope_id().with("settings_browse_dir"),
            "浏览…",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            true,
        )
        .clicked()
        {
            browse_dir = true;
        }
        let open_dir_btn = Rect::from_min_size(pos2(browse_rect.right() + 8.0, row1_y), vec2(74.0, 40.0));
        if widgets::button_at(
            ui,
            open_dir_btn,
            ui.scope_id().with("settings_open_dir"),
            "打开",
            None,
            ButtonKind::Secondary,
            true,
        )
        .clicked()
        {
            open_dir = true;
        }

        // 限速两列
        let col_gap = 16.0;
        let col_w = (iw - col_gap) * 0.5;
        let label_y = card1.top() + 152.0;
        let field_y = card1.top() + 164.0;
        let dl_x = ix;
        let ul_x = ix + col_w + col_gap;
        painter.text(
            pos2(dl_x, label_y),
            Align2::LEFT_CENTER,
            "下载限速",
            theme::bold_font(12.5),
            theme::TEXT_SUB,
        );
        painter.text(
            pos2(dl_x + col_w, label_y),
            Align2::RIGHT_CENTER,
            "KB/s · 0 表示不限速",
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        widgets::text_input_at(
            ui,
            Rect::from_min_size(pos2(dl_x, field_y), vec2(col_w, 40.0)),
            &mut self.settings_form.download_limit_kib,
            "0（不限速）",
            ui.scope_id().with("settings_dl_limit"),
        );
        painter.text(
            pos2(ul_x, label_y),
            Align2::LEFT_CENTER,
            "上传限速",
            theme::bold_font(12.5),
            theme::TEXT_SUB,
        );
        painter.text(
            pos2(ul_x + col_w, label_y),
            Align2::RIGHT_CENTER,
            "KB/s · 0 表示不限速",
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        widgets::text_input_at(
            ui,
            Rect::from_min_size(pos2(ul_x, field_y), vec2(col_w, 40.0)),
            &mut self.settings_form.upload_limit_kib,
            "0（不限速）",
            ui.scope_id().with("settings_ul_limit"),
        );

        // 自动停止做种
        let toggle_top = card1.top() + 220.0;
        let toggle_rect = Rect::from_min_size(pos2(ix, toggle_top), vec2(44.0, 24.0));
        widgets::toggle_at(ui, toggle_rect, &mut self.settings_form.stop_seeding);
        let label_rect = Rect::from_min_size(pos2(ix + 56.0, toggle_top - 4.0), vec2(250.0, 32.0));
        if ui
            .interact(label_rect, ui.scope_id().with("settings_stop_seeding_label"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        {
            self.settings_form.stop_seeding = !self.settings_form.stop_seeding;
        }
        painter.text(
            pos2(ix + 56.0, toggle_top + 12.0),
            Align2::LEFT_CENTER,
            "下载完成后自动停止做种",
            theme::bold_font(13.5),
            theme::TEXT,
        );
        painter.text(
            pos2(card1.right() - pad, toggle_top + 12.0),
            Align2::RIGHT_CENTER,
            widgets::elide(
                &painter,
                "关闭后会继续向其他节点上传，占用上传带宽",
                theme::font(11.5),
                iw - 330.0,
            ),
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        }

        ui.add_space(14.0);

        // ===================== 网络连接 =====================
        let port_text = self.settings_form.listen_port.trim().to_string();
        let port_matches_boot = if port_text.is_empty() {
            self.boot_listen_port == 0
        } else {
            port_text.parse::<u16>().ok() == Some(self.boot_listen_port)
        };
        let network_changed =
            !port_matches_boot || self.settings_form.dht_enabled != self.boot_dht_enabled;
        let card2_h = 180.0 + if network_changed { 44.0 } else { 0.0 };
        let (card2, _) = ui.allocate_exact_size(vec2(width, card2_h), Sense::hover());
        paint_card(&painter, card2);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card2_ui")
                    .max_rect(card2)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card2.left() + pad;
        let iw = card2.width() - pad * 2.0;
        painter.text(
            pos2(ix, card2.top() + 24.0),
            Align2::LEFT_CENTER,
            "网络连接",
            theme::bold_font(15.0),
            theme::TEXT,
        );
        painter.text(
            pos2(ix, card2.top() + 46.0),
            Align2::LEFT_CENTER,
            "监听端口与 DHT 网络的修改会写入配置，在下次启动时生效",
            theme::font(12.0),
            theme::TEXT_SUB,
        );
        widgets::paint_badge(
            &painter,
            pos2(card2.right() - pad, card2.top() + 24.0),
            "重启后生效",
            theme::AMBER_TEXT,
            theme::AMBER_SOFT,
        );

        let mut cy = card2.top() + 62.0;
        if network_changed {
            let banner = Rect::from_min_size(pos2(ix, cy), vec2(iw, 32.0));
            painter.rect_filled(banner, 9, theme::AMBER_SOFT);
            icons::paint(
                &painter,
                Rect::from_center_size(pos2(banner.left() + 17.0, banner.center().y), vec2(15.0, 15.0)),
                Icon::Alert,
                theme::AMBER_TEXT,
                1.7,
            );
            painter.text(
                pos2(banner.left() + 32.0, banner.center().y),
                Align2::LEFT_CENTER,
                "已修改网络设置，重启 BT Wind 后生效",
                theme::bold_font(12.5),
                theme::AMBER_TEXT,
            );
            cy += 44.0;
        }

        painter.text(
            pos2(ix, cy + 10.0),
            Align2::LEFT_CENTER,
            "监听端口",
            theme::bold_font(12.5),
            theme::TEXT_SUB,
        );
        let port_field = Rect::from_min_size(pos2(ix, cy + 20.0), vec2(160.0, 40.0));
        widgets::text_input_at(
            ui,
            port_field,
            &mut self.settings_form.listen_port,
            "0（自动）",
            ui.scope_id().with("settings_listen_port"),
        );
        let active_text = match self.active_listen_port {
            Some(port) => format!("当前生效端口：{port}  ·  0 表示自动选择可用端口"),
            None => "0 表示自动选择可用端口".to_string(),
        };
        painter.text(
            pos2(port_field.right() + 14.0, port_field.center().y),
            Align2::LEFT_CENTER,
            widgets::elide(
                &painter,
                &active_text,
                theme::font(12.0),
                (card2.right() - pad - port_field.right() - 14.0).max(60.0),
            ),
            theme::font(12.0),
            theme::TEXT_SUB,
        );

        let toggle_top = cy + 74.0;
        let dht_toggle = Rect::from_min_size(pos2(ix, toggle_top), vec2(44.0, 24.0));
        widgets::toggle_at(ui, dht_toggle, &mut self.settings_form.dht_enabled);
        let dht_label_rect = Rect::from_min_size(pos2(ix + 56.0, toggle_top - 4.0), vec2(170.0, 32.0));
        if ui
            .interact(dht_label_rect, ui.scope_id().with("settings_dht_label"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .clicked()
        {
            self.settings_form.dht_enabled = !self.settings_form.dht_enabled;
        }
        painter.text(
            pos2(ix + 56.0, toggle_top + 12.0),
            Align2::LEFT_CENTER,
            "启用 DHT 网络",
            theme::bold_font(13.5),
            theme::TEXT,
        );
        painter.text(
            pos2(card2.right() - pad, toggle_top + 12.0),
            Align2::RIGHT_CENTER,
            widgets::elide(
                &painter,
                "去中心化节点发现；关闭后仅通过 Tracker 与手动节点连接",
                theme::font(11.5),
                iw - 250.0,
            ),
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        }

        ui.add_space(14.0);

        // ===================== 数据与关于 =====================
        let (card3, _) = ui.allocate_exact_size(vec2(width, 198.0), Sense::hover());
        paint_card(&painter, card3);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card3_ui")
                    .max_rect(card3)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card3.left() + pad;
        let iw = card3.width() - pad * 2.0;
        painter.text(
            pos2(ix, card3.top() + 24.0),
            Align2::LEFT_CENTER,
            "数据与关于",
            theme::bold_font(15.0),
            theme::TEXT,
        );
        painter.text(
            pos2(ix, card3.top() + 46.0),
            Align2::LEFT_CENTER,
            "所有配置与任务状态只保存在这台电脑上，不上传任何隐私数据",
            theme::font(12.0),
            theme::TEXT_SUB,
        );
        painter.text(
            pos2(ix, card3.top() + 80.0),
            Align2::LEFT_CENTER,
            "数据目录",
            theme::font(11.5),
            theme::TEXT_MUTED,
        );
        let open_data_btn = Rect::from_min_size(pos2(card3.right() - pad - 136.0, card3.top() + 68.0), vec2(136.0, 34.0));
        if widgets::button_at(
            ui,
            open_data_btn,
            ui.scope_id().with("settings_open_data"),
            "打开数据目录",
            Some(Icon::Folder),
            ButtonKind::Secondary,
            true,
        )
        .clicked()
        {
            open_data = true;
        }
        let data_path = self.engine.data_dir().to_string_lossy().to_string();
        let data_path_w = (iw - 136.0 - 16.0).max(120.0);
        let data_path_rect = Rect::from_min_size(pos2(ix, card3.top() + 91.0), vec2(data_path_w, 22.0));
        painter.text(
            pos2(data_path_rect.left(), data_path_rect.center().y),
            Align2::LEFT_CENTER,
            widgets::elide(&painter, &data_path, theme::font(12.5), data_path_w),
            theme::font(12.5),
            theme::TEXT_SUB,
        );
        ui.interact(
            data_path_rect,
            ui.scope_id().with("settings_data_path_tip"),
            Sense::hover(),
        )
        .on_hover_text(data_path.clone());

        painter.hline(
            ix..=(ix + iw),
            card3.top() + 126.0,
            Stroke::new(1.0, theme::BORDER),
        );

        let about_y = card3.top() + 148.0;
        let version_text = format!("BT Wind v{APP_VERSION}");
        let version_font = theme::bold_font(13.0);
        painter.text(
            pos2(ix, about_y),
            Align2::LEFT_CENTER,
            &version_text,
            version_font.clone(),
            theme::TEXT,
        );
        let version_w = widgets::measure_text(&painter, &version_text, version_font);
        painter.text(
            pos2(ix + version_w + 10.0, about_y),
            Align2::LEFT_CENTER,
            widgets::elide(
                &painter,
                "只做下载这一件事的纯 Rust 桌面 BT 下载器",
                theme::font(12.0),
                iw - version_w - 160.0,
            ),
            theme::font(12.0),
            theme::TEXT_MUTED,
        );
        painter.text(
            pos2(ix + iw, about_y),
            Align2::RIGHT_CENTER,
            "内核 librqbit 9.1.0",
            theme::font(11.5),
            theme::TEXT_MUTED,
        );

        let badge_y = card3.top() + 174.0;
        let mut bx = ix;
        for (label, fg, bg) in [
            ("无广告", Color32::from_rgb(11, 132, 102), theme::TEAL_SOFT),
            ("无账号", theme::PRIMARY_TEXT, theme::PRIMARY_SOFT),
            ("无捆绑", theme::PURPLE, theme::PURPLE_SOFT),
            ("无会员", Color32::from_rgb(90, 104, 127), theme::SLATE_SOFT),
            ("本地运行", Color32::from_rgb(11, 132, 102), theme::TEAL_SOFT),
        ] {
            let font = theme::bold_font(11.0);
            let tw = widgets::measure_text(&painter, label, font.clone());
            let pill = Rect::from_min_size(pos2(bx, badge_y - 10.0), vec2(tw + 20.0, 20.0));
            painter.rect_filled(pill, 10, bg);
            painter.text(pill.center(), Align2::CENTER_CENTER, label, font, fg);
            bx += tw + 20.0 + 8.0;
        }
        }

        ui.add_space(20.0);

        // ---------- 延迟处理动作 ----------
        if browse_dir {
            let current = PathBuf::from(self.settings_form.download_dir.trim());
            let mut picker = rfd::FileDialog::new().set_title("选择下载保存位置");
            if current.is_dir() {
                picker = picker.set_directory(current);
            } else {
                let fallback = self.engine.download_dir();
                if fallback.is_dir() {
                    picker = picker.set_directory(fallback);
                } else {
                    let default_dir = default_download_dir();
                    if default_dir.is_dir() {
                        picker = picker.set_directory(default_dir);
                    }
                }
            }
            if let Some(folder) = picker.pick_folder() {
                self.settings_form.download_dir = folder.to_string_lossy().to_string();
            }
        }
        if open_dir {
            let raw = self.settings_form.download_dir.trim().to_string();
            let path = if raw.is_empty() {
                self.engine.download_dir()
            } else {
                PathBuf::from(raw)
            };
            if path.is_dir() {
                open_in_file_manager(&path);
            } else {
                // 尝试创建后再打开；失败时给出明确提示。
                match fs::create_dir_all(&path) {
                    Ok(()) => open_in_file_manager(&path),
                    Err(err) => self.toast(format!("无法打开下载目录：{err}"), ToastKind::Error),
                }
            }
        }
        if open_data {
            let data_dir = self.engine.data_dir();
            if !data_dir.exists() {
                let _ = fs::create_dir_all(&data_dir);
            }
            open_in_file_manager(&data_dir);
        }
    }
}

fn paint_card(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, 16, theme::SURFACE);
    painter.rect_stroke(rect, 16, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
}