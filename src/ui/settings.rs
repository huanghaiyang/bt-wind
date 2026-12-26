use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, Layout, Rect, Sense, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use std::{fs, path::PathBuf};

use bt_wind::{
    APP_VERSION, AfterComplete, CloseAction, ProxyMode, Settings as EngineSettings, TaskSort,
    ThemeMode, settings::default_download_dir,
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
    pub http_connections: String,
    pub max_concurrent: String,
    pub close_action: CloseAction,
    pub tray_enabled: bool,
    pub proxy_mode: ProxyMode,
    pub proxy_url: String,
    pub custom_user_agent: String,
    pub custom_referer: String,
    pub custom_cookie: String,
    pub timeout_secs: String,
    pub max_retries: String,
    pub seed_ratio_limit: String,
    pub seed_time_limit_minutes: String,
    pub after_complete: AfterComplete,
    pub schedule_enabled: bool,
    pub schedule_start: String,
    pub schedule_end: String,
    pub schedule_download_limit_kib: String,
    pub schedule_upload_limit_kib: String,
    pub theme: ThemeMode,
    pub notify_on_complete: bool,
    pub task_order: Vec<String>,
    pub task_sort: TaskSort,
    pub task_sort_desc: bool,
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
            http_connections: settings.http_connections.to_string(),
            max_concurrent: settings.max_concurrent_downloads.to_string(),
            close_action: settings.close_action,
            tray_enabled: settings.tray_enabled,
            proxy_mode: settings.proxy_mode,
            proxy_url: settings.proxy_url.clone(),
            custom_user_agent: settings.custom_user_agent.clone(),
            custom_referer: settings.custom_referer.clone(),
            custom_cookie: settings.custom_cookie.clone(),
            timeout_secs: settings.timeout_secs.to_string(),
            max_retries: settings.max_retries.to_string(),
            seed_ratio_limit: format!("{}", settings.seed_ratio_limit),
            seed_time_limit_minutes: settings.seed_time_limit_minutes.to_string(),
            after_complete: settings.after_complete,
            schedule_enabled: settings.schedule_enabled,
            schedule_start: settings.schedule_start.clone(),
            schedule_end: settings.schedule_end.clone(),
            schedule_download_limit_kib: settings.schedule_download_limit_kib.to_string(),
            schedule_upload_limit_kib: settings.schedule_upload_limit_kib.to_string(),
            theme: settings.theme,
            notify_on_complete: settings.notify_on_complete,
            task_order: settings.task_order.clone(),
            task_sort: settings.task_sort,
            task_sort_desc: settings.task_sort_desc,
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
        let http_connections = parse_range("HTTP 连接数", &self.http_connections, 1, 16)?;
        let max_concurrent = parse_range("最大同时下载数", &self.max_concurrent, 0, 64)?;
        let timeout_secs = parse_range("网络超时", &self.timeout_secs, 10, 600)?;
        let max_retries = parse_range("自动重试次数", &self.max_retries, 0, 10)?;
        let seed_ratio_limit = parse_ratio(&self.seed_ratio_limit)?;
        let seed_time_limit_minutes = parse_range("做种时长", &self.seed_time_limit_minutes, 0, 60 * 24 * 365)?;
        let schedule_download_limit_kib = parse_limit("计划下载限速", &self.schedule_download_limit_kib)?;
        let schedule_upload_limit_kib = parse_limit("计划上传限速", &self.schedule_upload_limit_kib)?;
        if !valid_clock_text(&self.schedule_start) || !valid_clock_text(&self.schedule_end) {
            return Err("计划时间格式应为 HH:MM，例如 00:00 或 08:30".to_string());
        }
        if self.proxy_mode == ProxyMode::Manual && self.proxy_url.trim().is_empty() {
            return Err("已选择手动代理，请填写 HTTP 或 SOCKS5 代理地址".to_string());
        }
        Ok(EngineSettings {
            download_dir: PathBuf::from(dir),
            download_limit_kib,
            upload_limit_kib,
            listen_port,
            dht_enabled: self.dht_enabled,
            stop_seeding: self.stop_seeding,
            http_connections,
            max_concurrent_downloads: max_concurrent,
            close_action: self.close_action,
            tray_enabled: self.tray_enabled,
            proxy_mode: self.proxy_mode,
            proxy_url: self.proxy_url.trim().to_string(),
            custom_user_agent: self.custom_user_agent.trim().to_string(),
            custom_referer: self.custom_referer.trim().to_string(),
            custom_cookie: self.custom_cookie.trim().to_string(),
            timeout_secs,
            max_retries,
            seed_ratio_limit,
            seed_time_limit_minutes,
            after_complete: self.after_complete,
            schedule_enabled: self.schedule_enabled,
            schedule_start: self.schedule_start.trim().to_string(),
            schedule_end: self.schedule_end.trim().to_string(),
            schedule_download_limit_kib,
            schedule_upload_limit_kib,
            theme: self.theme,
            task_order: self.task_order.clone(),
            task_sort: self.task_sort,
            task_sort_desc: self.task_sort_desc,
            notify_on_complete: self.notify_on_complete,
        })
    }
}

fn parse_range(label: &str, text: &str, min: u64, max: u64) -> Result<u64, String> {
    let trimmed = text.trim();
    let value: u64 = if trimmed.is_empty() && min == 0 {
        0
    } else {
        trimmed
            .parse()
            .map_err(|_| format!("{label}需填写 {min}–{max} 之间的整数"))?
    };
    if value < min || value > max {
        return Err(format!("{label}需填写 {min}–{max} 之间的整数"));
    }
    Ok(value)
}

fn parse_ratio(text: &str) -> Result<f64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let value: f64 = trimmed
        .parse()
        .map_err(|_| "做种分享率需填写不小于 0 的数字（0 表示不限制）".to_string())?;
    if !value.is_finite() || value < 0.0 || value > 1000.0 {
        return Err("做种分享率需在 0–1000 之间（0 表示不限制）".to_string());
    }
    Ok(value)
}

fn valid_clock_text(text: &str) -> bool {
    let Some((h, m)) = text.trim().split_once(':') else {
        return false;
    };
    match (h.parse::<u32>(), m.parse::<u32>()) {
        (Ok(h), Ok(m)) => h < 24 && m < 60,
        _ => false,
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
                    let saved = self.engine.settings();
                    self.settings_form = SettingsForm::from_settings(&saved);
                    self.task_order = saved.task_order.clone();
                    if let Some(tray) = &self.tray {
                        tray.set_enabled(saved.tray_enabled);
                    }
                    if saved.theme.is_dark() != self.dark_mode {
                        self.dark_mode = saved.theme.is_dark();
                        self.pending_theme = Some(self.dark_mode);
                    }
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
                    theme::TEXT(),
                );
                painter.text(
                    pos2(header_rect.left(), header_rect.top() + 44.0),
                    Align2::LEFT_CENTER,
                    "下载位置、全局限速与网络连接",
                    theme::font(13.0),
                    theme::TEXT_SUB(),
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
                    let mut scroll = egui::ScrollArea::vertical()
                        .id_salt("settings_scroll")
                        .max_height(scroll_rect.height())
                        .auto_shrink([false, false]);
                    if self.preview_settings_scroll > 0.0 {
                        scroll = scroll.vertical_scroll_offset(self.preview_settings_scroll);
                    }
                    scroll.show(ui, |ui| {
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
            theme::TEXT(),
        );
        painter.text(
            pos2(ix, card1.top() + 46.0),
            Align2::LEFT_CENTER,
            "新任务默认保存到下面的位置；全局限速保存后立即生效",
            theme::font(12.0),
            theme::TEXT_SUB(),
        );

        painter.text(
            pos2(ix, card1.top() + 82.0),
            Align2::LEFT_CENTER,
            "下载位置",
            theme::bold_font(12.5),
            theme::TEXT_SUB(),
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
            theme::TEXT_SUB(),
        );
        painter.text(
            pos2(dl_x + col_w, label_y),
            Align2::RIGHT_CENTER,
            "KB/s · 0 表示不限速",
            theme::font(11.5),
            theme::TEXT_MUTED(),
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
            theme::TEXT_SUB(),
        );
        painter.text(
            pos2(ul_x + col_w, label_y),
            Align2::RIGHT_CENTER,
            "KB/s · 0 表示不限速",
            theme::font(11.5),
            theme::TEXT_MUTED(),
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
            theme::TEXT(),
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
            theme::TEXT_MUTED(),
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
            theme::TEXT(),
        );
        painter.text(
            pos2(ix, card2.top() + 46.0),
            Align2::LEFT_CENTER,
            "监听端口与 DHT 网络的修改会写入配置，在下次启动时生效",
            theme::font(12.0),
            theme::TEXT_SUB(),
        );
        widgets::paint_badge(
            &painter,
            pos2(card2.right() - pad, card2.top() + 24.0),
            "重启后生效",
            theme::AMBER_TEXT(),
            theme::AMBER_SOFT(),
        );

        let mut cy = card2.top() + 62.0;
        if network_changed {
            let banner = Rect::from_min_size(pos2(ix, cy), vec2(iw, 32.0));
            painter.rect_filled(banner, 9, theme::AMBER_SOFT());
            icons::paint(
                &painter,
                Rect::from_center_size(pos2(banner.left() + 17.0, banner.center().y), vec2(15.0, 15.0)),
                Icon::Alert,
                theme::AMBER_TEXT(),
                1.7,
            );
            painter.text(
                pos2(banner.left() + 32.0, banner.center().y),
                Align2::LEFT_CENTER,
                "已修改网络设置，重启 BT Wind 后生效",
                theme::bold_font(12.5),
                theme::AMBER_TEXT(),
            );
            cy += 44.0;
        }

        painter.text(
            pos2(ix, cy + 10.0),
            Align2::LEFT_CENTER,
            "监听端口",
            theme::bold_font(12.5),
            theme::TEXT_SUB(),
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
            theme::TEXT_SUB(),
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
            theme::TEXT(),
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
            theme::TEXT_MUTED(),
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
            theme::TEXT(),
        );
        painter.text(
            pos2(ix, card3.top() + 46.0),
            Align2::LEFT_CENTER,
            "所有配置与任务状态只保存在这台电脑上，不上传任何隐私数据",
            theme::font(12.0),
            theme::TEXT_SUB(),
        );
        painter.text(
            pos2(ix, card3.top() + 80.0),
            Align2::LEFT_CENTER,
            "数据目录",
            theme::font(11.5),
            theme::TEXT_MUTED(),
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
            theme::TEXT_SUB(),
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
            Stroke::new(1.0, theme::BORDER()),
        );

        let about_y = card3.top() + 148.0;
        let version_text = format!("BT Wind v{APP_VERSION}");
        let version_font = theme::bold_font(13.0);
        painter.text(
            pos2(ix, about_y),
            Align2::LEFT_CENTER,
            &version_text,
            version_font.clone(),
            theme::TEXT(),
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
            theme::TEXT_MUTED(),
        );
        painter.text(
            pos2(ix + iw, about_y),
            Align2::RIGHT_CENTER,
            "内核 librqbit 9.1.0",
            theme::font(11.5),
            theme::TEXT_MUTED(),
        );

        let badge_y = card3.top() + 174.0;
        let mut bx = ix;
        for (label, fg, bg) in [
            ("无广告", theme::SUCCESS_TEXT(), theme::TEAL_SOFT()),
            ("无账号", theme::PRIMARY_TEXT(), theme::PRIMARY_SOFT()),
            ("无捆绑", theme::PURPLE(), theme::PURPLE_SOFT()),
            ("无会员", Color32::from_rgb(90, 104, 127), theme::SLATE_SOFT()),
            ("本地运行", theme::SUCCESS_TEXT(), theme::TEAL_SOFT()),
        ] {
            let font = theme::bold_font(11.0);
            let tw = widgets::measure_text(&painter, label, font.clone());
            let pill = Rect::from_min_size(pos2(bx, badge_y - 10.0), vec2(tw + 20.0, 20.0));
            painter.rect_filled(pill, 10, bg);
            painter.text(pill.center(), Align2::CENTER_CENTER, label, font, fg);
            bx += tw + 20.0 + 8.0;
        }
        }

        // ===================== 下载队列与连接 =====================
        let (card4, _) = ui.allocate_exact_size(vec2(width, 252.0), Sense::hover());
        paint_card(&painter, card4);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card4_ui")
                    .max_rect(card4)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card4.left() + pad;
            let iw = card4.width() - pad * 2.0;
            painter.text(pos2(ix, card4.top() + 24.0), Align2::LEFT_CENTER, "下载队列与连接", theme::bold_font(15.0), theme::TEXT());
            painter.text(pos2(ix, card4.top() + 46.0), Align2::LEFT_CENTER, "控制同时下载的任务数量、HTTP 直链分段连接数与超时重试", theme::font(12.0), theme::TEXT_SUB());
            let gap = 12.0;
            let col_w = (iw - gap * 3.0) / 4.0;
            for (idx, (label, hint)) in [
                ("最大同时下载数（0 = 不限）", "3"),
                ("HTTP 多连接数（1–16）", "4"),
                ("读取超时（秒，10–600）", "90"),
                ("失败重试次数（0–10）", "3"),
            ]
            .iter()
            .enumerate()
            {
                let x = ix + idx as f32 * (col_w + gap);
                painter.text(pos2(x, card4.top() + 78.0), Align2::LEFT_CENTER, *label, theme::bold_font(12.0), theme::TEXT_SUB());
                let field = Rect::from_min_size(pos2(x, card4.top() + 90.0), vec2(col_w, 38.0));
                let id = ui.scope_id().with(("settings_queue_field", idx));
                match idx {
                    0 => { widgets::text_input_at(ui, field, &mut self.settings_form.max_concurrent, hint, id); }
                    1 => { widgets::text_input_at(ui, field, &mut self.settings_form.http_connections, hint, id); }
                    2 => { widgets::text_input_at(ui, field, &mut self.settings_form.timeout_secs, hint, id); }
                    _ => { widgets::text_input_at(ui, field, &mut self.settings_form.max_retries, hint, id); }
                }
            }
            let sched_top = card4.top() + 148.0;
            widgets::toggle_at(ui, Rect::from_min_size(pos2(ix, sched_top), vec2(44.0, 24.0)), &mut self.settings_form.schedule_enabled);
            painter.text(pos2(ix + 56.0, sched_top + 12.0), Align2::LEFT_CENTER, "启用定时限速", theme::bold_font(13.0), theme::TEXT());
            painter.text(pos2(card4.right() - pad, sched_top + 12.0), Align2::RIGHT_CENTER, widgets::elide(&painter, "在设定时段内自动切换为计划限速，支持跨午夜（如 23:00–07:00）", theme::font(11.5), iw - 250.0), theme::font(11.5), theme::TEXT_MUTED());
            let sched_fields: [(&str, &str, f32, &mut String); 4] = [
                ("开始时间", "00:00", 84.0, &mut self.settings_form.schedule_start),
                ("结束时间", "08:00", 84.0, &mut self.settings_form.schedule_end),
                ("计划下载限速 KB/s", "0", 128.0, &mut self.settings_form.schedule_download_limit_kib),
                ("计划上传限速 KB/s", "0", 128.0, &mut self.settings_form.schedule_upload_limit_kib),
            ];
            let mut sx = ix;
            for (idx, (label, hint, fw, value)) in sched_fields.into_iter().enumerate() {
                painter.text(pos2(sx, card4.top() + 180.0), Align2::LEFT_CENTER, label, theme::font(11.5), theme::TEXT_SUB());
                let field = Rect::from_min_size(pos2(sx, card4.top() + 190.0), vec2(fw, 36.0));
                widgets::text_input_at(ui, field, value, hint, ui.scope_id().with(("settings_sched_field", idx)));
                sx += fw + 10.0;
            }
        }

        ui.add_space(14.0);

        // ===================== 代理与请求头 =====================
        let (card5, _) = ui.allocate_exact_size(vec2(width, 226.0), Sense::hover());
        paint_card(&painter, card5);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card5_ui")
                    .max_rect(card5)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card5.left() + pad;
            let iw = card5.width() - pad * 2.0;
            painter.text(pos2(ix, card5.top() + 24.0), Align2::LEFT_CENTER, "代理与请求头", theme::bold_font(15.0), theme::TEXT());
            painter.text(pos2(ix, card5.top() + 46.0), Align2::LEFT_CENTER, "代理、User-Agent、Referer、Cookie 与超时重试仅作用于 HTTP/HTTPS 直链下载，保存后立即生效", theme::font(12.0), theme::TEXT_SUB());
            painter.text(pos2(ix, card5.top() + 82.0), Align2::LEFT_CENTER, "代理模式", theme::bold_font(12.0), theme::TEXT_SUB());
            let seg_rect = Rect::from_min_size(pos2(ix, card5.top() + 92.0), vec2(264.0, 36.0));
            painter.rect_filled(seg_rect, 10, theme::SURFACE_ALT());
            painter.rect_stroke(seg_rect, 10, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
            for (idx, (mode, label)) in [
                (ProxyMode::System, "跟随系统"),
                (ProxyMode::Direct, "直连"),
                (ProxyMode::Manual, "手动代理"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = Rect::from_min_size(pos2(seg_rect.left() + 3.0 + idx as f32 * 86.0, seg_rect.top() + 3.0), vec2(85.0, 30.0));
                let active = self.settings_form.proxy_mode == mode;
                let resp = ui.interact(r, ui.scope_id().with(("settings_proxy_mode", idx)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                if active {
                    painter.rect_filled(r, 7, theme::PRIMARY_SOFT());
                }
                painter.text(r.center(), Align2::CENTER_CENTER, label, if active { theme::bold_font(12.0) } else { theme::font(12.0) }, if active { theme::PRIMARY_TEXT() } else { theme::TEXT_SUB() });
                if resp.clicked() {
                    self.settings_form.proxy_mode = mode;
                }
            }
            let proxy_field = Rect::from_min_size(pos2(seg_rect.right() + 10.0, card5.top() + 90.0), vec2((ix + iw - seg_rect.right() - 10.0).max(160.0), 40.0));
            widgets::text_input_at(
                ui,
                proxy_field,
                &mut self.settings_form.proxy_url,
                "http://127.0.0.1:7890 或 socks5://127.0.0.1:1080",
                ui.scope_id().with("settings_proxy_url"),
            );
            let fgap = 12.0;
            let fw = (iw - fgap * 2.0) / 3.0;
            for (idx, label, hint) in [
                (0usize, "User-Agent（留空使用默认）", "BT Wind/版本号"),
                (1, "Referer（选填）", "https://example.com/"),
                (2, "Cookie（选填）", "key=value; ..."),
            ] {
                let x = ix + idx as f32 * (fw + fgap);
                painter.text(pos2(x, card5.top() + 150.0), Align2::LEFT_CENTER, label, theme::bold_font(12.0), theme::TEXT_SUB());
                let field = Rect::from_min_size(pos2(x, card5.top() + 160.0), vec2(fw, 38.0));
                let id = ui.scope_id().with(("settings_header_field", idx));
                match idx {
                    0 => { widgets::text_input_at(ui, field, &mut self.settings_form.custom_user_agent, hint, id); }
                    1 => { widgets::text_input_at(ui, field, &mut self.settings_form.custom_referer, hint, id); }
                    _ => { widgets::text_input_at(ui, field, &mut self.settings_form.custom_cookie, hint, id); }
                }
            }
        }

        ui.add_space(14.0);

        // ===================== 做种、完成动作与界面 =====================
        let (card6, _) = ui.allocate_exact_size(vec2(width, 310.0), Sense::hover());
        paint_card(&painter, card6);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card6_ui")
                    .max_rect(card6)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card6.left() + pad;
            let iw = card6.width() - pad * 2.0;
            painter.text(pos2(ix, card6.top() + 24.0), Align2::LEFT_CENTER, "做种、完成动作与界面", theme::bold_font(15.0), theme::TEXT());
            painter.text(pos2(ix, card6.top() + 46.0), Align2::LEFT_CENTER, "控制做种停止条件、全部任务完成后的动作、托盘与界面主题", theme::font(12.0), theme::TEXT_SUB());

            painter.text(pos2(ix, card6.top() + 80.0), Align2::LEFT_CENTER, "做种分享率上限（0 = 不限制）", theme::bold_font(12.0), theme::TEXT_SUB());
            widgets::text_input_at(ui, Rect::from_min_size(pos2(ix, card6.top() + 90.0), vec2(150.0, 38.0)), &mut self.settings_form.seed_ratio_limit, "0", ui.scope_id().with("settings_seed_ratio"));
            painter.text(pos2(ix + 180.0, card6.top() + 80.0), Align2::LEFT_CENTER, "做种时长上限 · 分钟（0 = 不限制）", theme::bold_font(12.0), theme::TEXT_SUB());
            widgets::text_input_at(ui, Rect::from_min_size(pos2(ix + 180.0, card6.top() + 90.0), vec2(150.0, 38.0)), &mut self.settings_form.seed_time_limit_minutes, "0", ui.scope_id().with("settings_seed_time"));
            painter.text(pos2(card6.right() - pad, card6.top() + 110.0), Align2::RIGHT_CENTER, widgets::elide(&painter, "达到任一上限后自动停止做种并释放文件句柄", theme::font(11.5), iw - 360.0), theme::font(11.5), theme::TEXT_MUTED());

            painter.text(pos2(ix, card6.top() + 152.0), Align2::LEFT_CENTER, "全部任务完成后", theme::bold_font(12.0), theme::TEXT_SUB());
            let mut ax = ix + 112.0;
            for (action, label) in [
                (AfterComplete::None, "不操作"),
                (AfterComplete::OpenFolder, "打开文件夹"),
                (AfterComplete::OpenFile, "打开文件"),
                (AfterComplete::Sleep, "休眠"),
                (AfterComplete::Shutdown, "关机"),
            ] {
                let w = if label.len() > 4 { 92.0 } else { 62.0 };
                let r = Rect::from_min_size(pos2(ax, card6.top() + 138.0), vec2(w, 30.0));
                let active = self.settings_form.after_complete == action;
                let resp = ui.interact(r, ui.scope_id().with(("settings_after_complete", label)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                painter.rect_filled(r, 8, if active { theme::PRIMARY_SOFT() } else { theme::SURFACE_ALT() });
                painter.rect_stroke(r, 8, Stroke::new(1.0, if active { theme::PRIMARY() } else { theme::BORDER() }), StrokeKind::Inside);
                painter.text(r.center(), Align2::CENTER_CENTER, label, if active { theme::bold_font(12.0) } else { theme::font(12.0) }, if active { theme::PRIMARY_TEXT() } else { theme::TEXT_SUB() });
                if resp.clicked() {
                    self.settings_form.after_complete = action;
                }
                ax += w + 6.0;
            }
            let half = iw / 2.0;
            let toggles_row1: [(&str, bool, bool); 2] = [
                ("深色主题", self.settings_form.theme.is_dark(), true),
                ("关闭窗口时最小化到托盘", self.settings_form.close_action == CloseAction::MinimizeToTray, false),
            ];
            for (idx, (label, checked, is_theme)) in toggles_row1.into_iter().enumerate() {
                let x = ix + idx as f32 * half;
                let ty = card6.top() + 198.0;
                let mut value = checked;
                widgets::toggle_at(ui, Rect::from_min_size(pos2(x, ty), vec2(44.0, 24.0)), &mut value);
                if value != checked {
                    if is_theme {
                        self.settings_form.theme = if value { ThemeMode::Dark } else { ThemeMode::Light };
                    } else if idx == 1 {
                        self.settings_form.close_action = if value { CloseAction::MinimizeToTray } else { CloseAction::Ask };
                    }
                }
                painter.text(pos2(x + 56.0, ty + 12.0), Align2::LEFT_CENTER, label, theme::bold_font(13.0), theme::TEXT());
            }
            let toggles_row2: [(&str, &mut bool); 2] = [
                ("显示系统托盘图标", &mut self.settings_form.tray_enabled),
                ("下载完成时发送系统通知", &mut self.settings_form.notify_on_complete),
            ];
            for (idx, (label, value)) in toggles_row2.into_iter().enumerate() {
                let x = ix + idx as f32 * half;
                let ty = card6.top() + 236.0;
                widgets::toggle_at(ui, Rect::from_min_size(pos2(x, ty), vec2(44.0, 24.0)), value);
                painter.text(pos2(x + 56.0, ty + 12.0), Align2::LEFT_CENTER, label, theme::bold_font(13.0), theme::TEXT());
            }
            let close_hint = if self.settings_form.close_action == CloseAction::MinimizeToTray && !self.settings_form.tray_enabled {
                "已选择最小化到托盘，但托盘图标被关闭；保存后关闭窗口仍会弹出退出确认"
            } else if self.settings_form.close_action == CloseAction::MinimizeToTray {
                "关闭窗口后程序驻留系统托盘继续下载，点击托盘图标可恢复窗口"
            } else {
                "关闭窗口时默认弹出退出确认；托盘图标开关重启后生效"
            };
            painter.text(pos2(ix, card6.top() + 284.0), Align2::LEFT_CENTER, widgets::elide(&painter, close_hint, theme::font(11.5), iw), theme::font(11.5), theme::TEXT_MUTED());
        }

        // ===================== 维护与诊断 =====================
        let (card7, _) = ui.allocate_exact_size(vec2(width, 148.0), Sense::hover());
        paint_card(&painter, card7);
        {
            let mut card_ui = ui.new_child(
                UiBuilder::new()
                    .id_salt("settings_card7_ui")
                    .max_rect(card7)
                    .layout(Layout::top_down(Align::Min)),
            );
            let ui = &mut card_ui;
            let ix = card7.left() + pad;
            let iw = card7.width() - pad * 2.0;
            painter.text(pos2(ix, card7.top() + 24.0), Align2::LEFT_CENTER, "维护与诊断", theme::bold_font(15.0), theme::TEXT());
            painter.text(pos2(ix, card7.top() + 46.0), Align2::LEFT_CENTER, "手动检查新版本，或导出不含链接、Cookie、代理地址等隐私内容的诊断日志", theme::font(12.0), theme::TEXT_SUB());
            let check_rect = Rect::from_min_size(pos2(ix, card7.top() + 70.0), vec2(132.0, 38.0));
            if widgets::button_at(ui, check_rect, ui.scope_id().with("settings_check_update"), "检查更新", Some(Icon::Refresh), ButtonKind::Secondary, true)
                .on_hover_text("访问 GitHub Releases 检查 BT Wind 是否有新版本")
                .clicked()
            {
                self.engine.check_app_update();
                self.toast("正在检查新版本…", ToastKind::Info);
            }
            let diag_rect = Rect::from_min_size(pos2(check_rect.right() + 10.0, card7.top() + 70.0), vec2(148.0, 38.0));
            if widgets::button_at(ui, diag_rect, ui.scope_id().with("settings_export_diag"), "导出诊断日志", Some(Icon::File), ButtonKind::Secondary, true)
                .on_hover_text("保存到数据目录 diagnostics 文件夹")
                .clicked()
            {
                match self.engine.export_diagnostics() {
                    Ok(path) => {
                        let msg = format!("诊断日志已导出：{}", path.display());
                        self.toast(msg, ToastKind::Success);
                    }
                    Err(err) => self.toast(format!("导出诊断日志失败：{err:#}"), ToastKind::Error),
                }
            }
            painter.text(pos2(card7.right() - pad, card7.top() + 119.0), Align2::RIGHT_CENTER, widgets::elide(&painter, &format!("当前版本 v{APP_VERSION}"), theme::font(11.5), iw), theme::font(11.5), theme::TEXT_MUTED());
            painter.text(pos2(ix, card7.top() + 119.0), Align2::LEFT_CENTER, "所有诊断内容只保存在本地，不会自动上传", theme::font(11.5), theme::TEXT_MUTED());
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
    painter.rect_filled(rect, 16, theme::SURFACE());
    painter.rect_stroke(rect, 16, Stroke::new(1.0, theme::BORDER()), StrokeKind::Inside);
}