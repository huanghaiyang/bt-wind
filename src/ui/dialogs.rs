use eframe::egui::{
    self, Align2, Color32, Context, CursorIcon, Id, Order, Rect, Sense, Stroke, StrokeKind, Ui, pos2,
    vec2,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use bt_wind::util::{format_bytes, format_speed};

use super::{
    app::{BtWindApp, ToastKind, read_torrent_file},
    icons::{self, Icon},
    theme,
    widgets::{self, ButtonKind, IconButtonStyle},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddTab {
    Magnet,
    Torrent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentBatchItem {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

pub struct AddDialog {
    pub tab: AddTab,
    pub magnet_text: String,
    pub torrent_name: Option<String>,
    pub torrent_path: Option<PathBuf>,
    pub torrent_bytes: Option<Vec<u8>>,
    /// 种子内可选择的文件（原始文件索引, 路径, 大小）；仅多文件种子非空。
    pub torrent_files: Vec<(usize, String, u64)>,
    pub selected_files: HashSet<usize>,
    /// 一次选择多个种子时的文件列表；单个种子仍走 `torrent_path` / `torrent_bytes`。
    pub torrent_batch: Vec<TorrentBatchItem>,
    pub target_dir: String,
    /// 设置页中保存的默认下载目录，用于「恢复默认」与提示。
    pub default_dir: PathBuf,
    pub start_now: bool,
    pub error: Option<String>,
    pub focus_magnet: bool,
}

impl AddDialog {
    pub fn new(default_dir: &Path) -> Self {
        Self {
            tab: AddTab::Magnet,
            magnet_text: String::new(),
            torrent_name: None,
            torrent_path: None,
            torrent_bytes: None,
            torrent_files: Vec::new(),
            selected_files: HashSet::new(),
            torrent_batch: Vec::new(),
            target_dir: default_dir.to_string_lossy().to_string(),
            default_dir: default_dir.to_path_buf(),
            start_now: true,
            error: None,
            focus_magnet: true,
        }
    }

    pub fn set_torrent_file(&mut self, path: &Path) -> Result<(), String> {
        let (name, bytes) = read_torrent_file(path)?;
        self.torrent_name = Some(name);
        self.torrent_path = Some(path.to_path_buf());
        self.torrent_files.clear();
        self.selected_files.clear();
        if let Ok(parsed) = bt_wind::torrent_queue::parse_torrent_bytes(&bytes) {
            let files: Vec<(usize, String, u64)> = parsed
                .files
                .into_iter()
                .enumerate()
                .filter(|(_, f)| !f.padding)
                .map(|(index, f)| (index, f.path, f.size))
                .collect();
            if files.len() > 1 {
                self.selected_files = files.iter().map(|(index, _, _)| *index).collect();
                self.torrent_files = files;
            }
        }
        self.torrent_bytes = Some(bytes);
        self.torrent_batch.clear();
        self.tab = AddTab::Torrent;
        self.error = None;
        Ok(())
    }

    /// 载入一个或多个 `.torrent` 文件。只选一个时沿用完整解析与选择性下载；
    /// 选择多个时只记录路径与大小，确认后交给后台解析队列逐个读取，避免界面线程同步解析大种子。
    pub fn set_torrent_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for path in paths {
            if seen.insert(path.clone()) {
                unique.push(path.clone());
            }
        }
        if unique.is_empty() {
            return Err("请选择 .torrent 格式的种子文件".to_string());
        }
        if unique.len() == 1 {
            return self.set_torrent_file(&unique[0]);
        }
        let mut items = Vec::with_capacity(unique.len());
        for path in unique {
            let display = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
                .unwrap_or_else(|| path.to_string_lossy().to_string());
            let (name, size) = bt_wind::torrent_queue::validate_torrent_file(&path)
                .map_err(|err| format!("{display}：{err}"))?;
            items.push(TorrentBatchItem { name, path, size });
        }
        self.torrent_name = None;
        self.torrent_path = None;
        self.torrent_bytes = None;
        self.torrent_files.clear();
        self.selected_files.clear();
        self.torrent_batch = items;
        self.tab = AddTab::Torrent;
        self.error = None;
        Ok(())
    }

    pub fn is_multi_torrent(&self) -> bool {
        self.torrent_batch.len() > 1
    }

    pub fn batch_total_bytes(&self) -> u64 {
        self.torrent_batch.iter().map(|item| item.size).sum()
    }

    /// 选择性下载参数：全部选中或不可选择时返回 None。
    pub fn only_files(&self) -> Result<Option<Vec<usize>>, String> {
        if self.torrent_files.is_empty() {
            return Ok(None);
        }
        if self.selected_files.is_empty() {
            return Err("请至少勾选一个要下载的文件".to_string());
        }
        if self.selected_files.len() >= self.torrent_files.len() {
            return Ok(None);
        }
        let mut list: Vec<usize> = self
            .torrent_files
            .iter()
            .map(|(index, _, _)| *index)
            .filter(|index| self.selected_files.contains(index))
            .collect();
        list.sort_unstable();
        Ok(Some(list))
    }
}

pub struct DeleteDialog {
    pub hash: String,
    pub name: String,
    pub delete_files: bool,
}

pub struct MigrateDialog {
    pub hash: String,
    pub name: String,
    pub source_path: PathBuf,
    pub target_dir: String,
    /// 设置页中保存的默认下载目录。
    pub default_dir: PathBuf,
    pub error: Option<String>,
}

pub struct RenameDialog {
    pub hash: String,
    pub name: String,
    pub input: String,
    pub error: Option<String>,
}

pub struct SpeedDialog {
    pub hash: String,
    pub name: String,
    pub input: String,
    pub error: Option<String>,
}

impl BtWindApp {
    pub(crate) fn show_add_dialog(&mut self, ctx: &Context) {
        if self.add_dialog.is_none() {
            return;
        }
        if widgets::modal_scrim(ctx, "add_dialog").clicked() {
            self.add_dialog = None;
            return;
        }

        let mut dialog = self.add_dialog.take().expect("checked above");
        let w = 592.0_f32;
        // 本帧按进入时的错误状态确定弹窗高度并绘制错误条。
        // 若本帧交互产生了新的错误，下一帧再带着正确高度显示，避免错误条与表单重叠一帧。
        let shown_error = dialog.error.clone();
        let error_extra = if shown_error.is_some() { 46.0 } else { 0.0 };
        let batch_selected = dialog.is_multi_torrent();
        let file_list_h = if dialog.tab == AddTab::Torrent {
            let rows = if batch_selected {
                dialog.torrent_batch.len().min(4)
            } else if dialog.torrent_files.len() > 1 {
                dialog.torrent_files.len().min(4)
            } else {
                0
            };
            if rows > 0 { rows as f32 * 26.0 + 42.0 } else { 0.0 }
        } else {
            0.0
        };
        let content_end = match dialog.tab {
            AddTab::Magnet => 394.0 + error_extra,
            AddTab::Torrent => 360.0 + file_list_h + error_extra,
        };
        let buttons_y = content_end + 26.0;
        let height = buttons_y + 40.0;

        let mut close = false;
        let mut confirm = false;
        let mut paste_clicked = false;
        let mut browse_torrent_clicked = false;

        egui::Area::new(Id::unique("add_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    // 拦截弹窗空白处的点击，避免穿透到遮罩导致弹窗被关闭。
                    ui.interact(rect, ui.scope_id().with("add_dialog_blocker"), Sense::click());

                    // ---------- 头部 ----------
                    let tile = Rect::from_min_size(origin, vec2(44.0, 44.0));
                    painter.rect_filled(tile, 12, theme::PRIMARY_SOFT());
                    icons::paint(
                        &painter,
                        Rect::from_center_size(tile.center(), vec2(21.0, 21.0)),
                        if dialog.tab == AddTab::Magnet { Icon::Link } else { Icon::Upload },
                        theme::PRIMARY(),
                        1.9,
                    );
                    painter.text(
                        origin + vec2(56.0, 12.0),
                        Align2::LEFT_CENTER,
                        "新建下载",
                        theme::bold_font(20.0),
                        theme::TEXT(),
                    );
                    painter.text(
                        origin + vec2(56.0, 35.0),
                        Align2::LEFT_CENTER,
                        "添加下载直链、磁力链接或 .torrent 种子文件，干净利落开始下载",
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    let close_rect = Rect::from_min_size(origin + vec2(w - 32.0, 5.0), vec2(32.0, 32.0));
                    if widgets::icon_button_at(
                        ui,
                        close_rect,
                        ui.scope_id().with("add_dialog_close"),
                        Icon::Close,
                        IconButtonStyle::neutral(),
                        "关闭（Esc）",
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }

                    // ---------- 分段标签 ----------
                    let tabs_rect = Rect::from_min_size(origin + vec2(0.0, 56.0), vec2(226.0, 38.0));
                    painter.rect_filled(tabs_rect, 11, theme::CHIP_BG());
                    let tabs = [
                        (AddTab::Magnet, "链接 / 磁力", Icon::Link),
                        (AddTab::Torrent, "种子文件", Icon::Upload),
                    ];
                    for (index, (tab, label, icon)) in tabs.iter().enumerate() {
                        let tab_rect = Rect::from_min_size(
                            tabs_rect.min + vec2(4.0 + index as f32 * 109.0, 4.0),
                            vec2(109.0, 30.0),
                        );
                        let active = dialog.tab == *tab;
                        if active {
                            painter.rect_filled(tab_rect, 9, theme::SURFACE());
                            painter.rect_stroke(
                                tab_rect,
                                9,
                                Stroke::new(1.0, theme::BORDER()),
                                StrokeKind::Inside,
                            );
                        }
                        let color = if active { theme::PRIMARY_TEXT() } else { theme::TEXT_SUB() };
                        let font = if active { theme::bold_font(13.0) } else { theme::font(13.0) };
                        let tw = widgets::measure_text(&painter, label, font.clone());
                        let content_w = 16.0 + 7.0 + tw;
                        let sx = tab_rect.center().x - content_w * 0.5;
                        icons::paint(
                            &painter,
                            Rect::from_center_size(
                                pos2(sx + 8.0, tab_rect.center().y),
                                vec2(16.0, 16.0),
                            ),
                            *icon,
                            color,
                            1.7,
                        );
                        painter.text(
                            pos2(sx + 23.0, tab_rect.center().y),
                            Align2::LEFT_CENTER,
                            *label,
                            font,
                            color,
                        );
                        let resp = ui
                            .interact(tab_rect, ui.scope_id().with(("add_tab", *label)), Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        if resp.clicked() && !active {
                            dialog.tab = *tab;
                            dialog.error = None;
                        }
                    }
                    let helper = match dialog.tab {
                        AddTab::Magnet => "支持 HTTP/HTTPS 直链、磁力链接与 40 位特征码",
                        AddTab::Torrent => "支持多选 · 单个 .torrent 最大 32 MB",
                    };
                    painter.text(
                        pos2(rect.right(), tabs_rect.center().y),
                        Align2::RIGHT_CENTER,
                        helper,
                        theme::font(11.5),
                        theme::TEXT_MUTED(),
                    );

                    // ---------- 表单内容 ----------
                    match dialog.tab {
                        AddTab::Magnet => {
                            let area_rect =
                                Rect::from_min_size(origin + vec2(0.0, 110.0), vec2(w, 124.0));
                            let resp = widgets::text_area_at(
                                ui,
                                area_rect,
                                &mut dialog.magnet_text,
                                "粘贴 HTTP/HTTPS 下载直链、magnet 磁力链接，或 40 位 BTv1 特征码…",
                                ui.scope_id().with("add_magnet_input"),
                            );
                            if dialog.focus_magnet {
                                resp.request_focus();
                                dialog.focus_magnet = false;
                            }
                            if resp.changed() {
                                dialog.error = None;
                            }

                            let paste_rect =
                                Rect::from_min_size(origin + vec2(0.0, 244.0), vec2(92.0, 32.0));
                            if widgets::button_at(
                                ui,
                                paste_rect,
                                ui.scope_id().with("add_paste"),
                                "粘贴",
                                Some(Icon::Clipboard),
                                ButtonKind::Soft,
                                true,
                            )
                            .clicked()
                            {
                                paste_clicked = true;
                            }
                            painter.text(
                                pos2(rect.right(), paste_rect.center().y),
                                Align2::RIGHT_CENTER,
                                "也可以直接点击输入框，按 Ctrl+V 粘贴",
                                theme::font(11.5),
                                theme::TEXT_MUTED(),
                            );

                            paint_save_dir_row(
                                ui,
                                &painter,
                                origin,
                                w,
                                294.0,
                                &mut dialog.target_dir,
                                "留空则使用设置中的下载目录",
                                &dialog.default_dir,
                                dialog.tab,
                            );
                            paint_start_toggle_row(ui, &painter, origin, rect.right(), 370.0, &mut dialog.start_now);
                        }
                        AddTab::Torrent => {
                            let area_rect =
                                Rect::from_min_size(origin + vec2(0.0, 110.0), vec2(w, 132.0));
                            let hovered = ui.rect_contains_pointer(area_rect);
                            painter.rect_filled(
                                area_rect,
                                14,
                                if hovered { theme::SURFACE() } else { theme::SURFACE_ALT() },
                            );
                            painter.rect_stroke(
                                area_rect,
                                14,
                                Stroke::new(
                                    1.0,
                                    if hovered { theme::PRIMARY() } else { theme::BORDER_STRONG() },
                                ),
                                StrokeKind::Inside,
                            );
                            let selected_summary: Option<(String, String, String, &str)> = if batch_selected {
                                let total = dialog.batch_total_bytes();
                                Some((
                                    format!("已选择 {} 个种子文件", dialog.torrent_batch.len()),
                                    format!("共 {}  ·  点击此处可重新选择", format_bytes(total)),
                                    "将同时加入解析队列，并下载每个种子的全部文件".to_string(),
                                    "重新选择",
                                ))
                            } else {
                                dialog.torrent_name.as_ref().zip(dialog.torrent_bytes.as_ref()).map(
                                    |(name, bytes)| {
                                        let path_line = dialog
                                            .torrent_path
                                            .as_ref()
                                            .map(|p| p.to_string_lossy().to_string())
                                            .unwrap_or_default();
                                        (
                                            name.clone(),
                                            format!("{}  ·  点击此处可更换种子文件", format_bytes(bytes.len() as u64)),
                                            path_line,
                                            "更换文件",
                                        )
                                    },
                                )
                            };
                            match selected_summary {
                                Some((title, size_line, third_line, button_label)) => {
                                    let file_tile = Rect::from_center_size(
                                        pos2(area_rect.left() + 40.0, area_rect.center().y),
                                        vec2(44.0, 44.0),
                                    );
                                    painter.rect_filled(file_tile, 12, theme::TEAL_SOFT());
                                    icons::paint(
                                        &painter,
                                        Rect::from_center_size(file_tile.center(), vec2(22.0, 22.0)),
                                        Icon::File,
                                        theme::TEAL(),
                                        1.9,
                                    );
                                    let text_x = area_rect.left() + 74.0;
                                    let button_rect = Rect::from_center_size(
                                        pos2(area_rect.right() - 62.0, area_rect.center().y),
                                        vec2(96.0, 36.0),
                                    );
                                    let text_w = (button_rect.left() - 14.0 - text_x).max(80.0);
                                    painter.text(
                                        pos2(text_x, area_rect.center().y - 24.0),
                                        Align2::LEFT_CENTER,
                                        widgets::elide(
                                            &painter,
                                            &title,
                                            theme::bold_font(14.0),
                                            text_w,
                                        ),
                                        theme::bold_font(14.0),
                                        theme::TEXT(),
                                    );
                                    painter.text(
                                        pos2(text_x, area_rect.center().y + 1.0),
                                        Align2::LEFT_CENTER,
                                        widgets::elide(
                                            &painter,
                                            &size_line,
                                            theme::font(12.0),
                                            text_w,
                                        ),
                                        theme::font(12.0),
                                        theme::TEXT_SUB(),
                                    );
                                    painter.text(
                                        pos2(text_x, area_rect.center().y + 24.0),
                                        Align2::LEFT_CENTER,
                                        widgets::elide(
                                            &painter,
                                            &third_line,
                                            theme::font(11.5),
                                            text_w,
                                        ),
                                        theme::font(11.5),
                                        theme::TEXT_MUTED(),
                                    );
                                    if widgets::button_at(
                                        ui,
                                        button_rect,
                                        ui.scope_id().with("add_torrent_change"),
                                        button_label,
                                        Some(Icon::Refresh),
                                        ButtonKind::Secondary,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        browse_torrent_clicked = true;
                                    }
                                }
                                _ => {
                                    let circle = Rect::from_center_size(
                                        pos2(area_rect.center().x, area_rect.center().y - 34.0),
                                        vec2(40.0, 40.0),
                                    );
                                    painter.circle_filled(circle.center(), 20.0, theme::PRIMARY_SOFT());
                                    icons::paint(
                                        &painter,
                                        Rect::from_center_size(circle.center(), vec2(20.0, 20.0)),
                                        Icon::Upload,
                                        theme::PRIMARY(),
                                        1.9,
                                    );
                                    painter.text(
                                        pos2(area_rect.center().x, area_rect.center().y + 6.0),
                                        Align2::CENTER_CENTER,
                                        "点击选择 .torrent 种子文件（可多选）",
                                        theme::bold_font(14.0),
                                        theme::TEXT(),
                                    );
                                    painter.text(
                                        pos2(area_rect.center().x, area_rect.center().y + 30.0),
                                        Align2::CENTER_CENTER,
                                        "支持一次选择多个 .torrent 文件，单个最大 32 MB",
                                        theme::font(12.0),
                                        theme::TEXT_SUB(),
                                    );
                                }
                            }
                            let area_resp = ui
                                .interact(
                                    area_rect,
                                    ui.scope_id().with("add_torrent_dropzone"),
                                    Sense::click(),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if area_resp.clicked() {
                                browse_torrent_clicked = true;
                            }

                            if file_list_h > 0.0 {
                                if batch_selected {
                                    paint_torrent_batch_list(
                                        ui,
                                        &painter,
                                        origin,
                                        w,
                                        250.0,
                                        file_list_h,
                                        &dialog.torrent_batch,
                                    );
                                } else {
                                    paint_torrent_file_picker(
                                        ui,
                                        &painter,
                                        origin,
                                        w,
                                        250.0,
                                        file_list_h,
                                        &dialog.torrent_files,
                                        &mut dialog.selected_files,
                                    );
                                }
                            }
                            paint_save_dir_row(
                                ui,
                                &painter,
                                origin,
                                w,
                                260.0 + file_list_h,
                                &mut dialog.target_dir,
                                "留空则使用设置中的下载目录",
                                &dialog.default_dir,
                                dialog.tab,
                            );
                            paint_start_toggle_row(
                                ui,
                                &painter,
                                origin,
                                rect.right(),
                                336.0 + file_list_h,
                                &mut dialog.start_now,
                            );
                        }
                    }

                    if let Some(error) = shown_error.clone() {
                        let err_rect = Rect::from_min_size(
                            origin + vec2(0.0, content_end - 32.0),
                            vec2(w, 32.0),
                        );
                        painter.rect_filled(err_rect, 9, theme::RED_SOFT());
                        icons::paint(
                            &painter,
                            Rect::from_center_size(
                                pos2(err_rect.left() + 17.0, err_rect.center().y),
                                vec2(15.0, 15.0),
                            ),
                            Icon::Alert,
                            theme::RED(),
                            1.7,
                        );
                        let shown = widgets::elide(&painter, &error, theme::font(12.5), w - 44.0);
                        painter.text(
                            pos2(err_rect.left() + 32.0, err_rect.center().y),
                            Align2::LEFT_CENTER,
                            shown,
                            theme::font(12.5),
                            theme::RED(),
                        );
                        ui.interact(err_rect, ui.scope_id().with("add_error_box"), Sense::hover())
                            .on_hover_text(error);
                    }

                    // ---------- 底部按钮 ----------
                    painter.hline(
                        origin.x..=(origin.x + w),
                        origin.y + buttons_y - 14.0,
                        Stroke::new(1.0, theme::BORDER()),
                    );
                    let confirm_w = 132.0;
                    let cancel_w = 86.0;
                    let confirm_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w, buttons_y),
                        vec2(confirm_w, 40.0),
                    );
                    let cancel_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w - 10.0 - cancel_w, buttons_y),
                        vec2(cancel_w, 40.0),
                    );
                    let can_submit = match dialog.tab {
                        AddTab::Magnet => !dialog.magnet_text.trim().is_empty(),
                        AddTab::Torrent => {
                            dialog.torrent_bytes.is_some() || !dialog.torrent_batch.is_empty()
                        }
                    };
                    if widgets::button_at(
                        ui,
                        cancel_rect,
                        ui.scope_id().with("add_cancel"),
                        "取消",
                        None,
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    if widgets::button_at(
                        ui,
                        confirm_rect,
                        ui.scope_id().with("add_confirm"),
                        "开始下载",
                        Some(Icon::Download),
                        ButtonKind::Primary,
                        can_submit,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }

                    // ---------- 延迟处理外部动作 ----------
                    if paste_clicked {
                        match arboard::Clipboard::new()
                            .ok()
                            .and_then(|mut clipboard| clipboard.get_text().ok())
                        {
                            Some(text) if !text.trim().is_empty() => {
                                dialog.magnet_text = text.trim().to_string();
                                dialog.error = None;
                                dialog.focus_magnet = true;
                            }
                            _ => {
                                dialog.error =
                                    Some("读取剪贴板失败，请点击输入框后按 Ctrl+V 粘贴".to_string());
                            }
                        }
                    }
                    if browse_torrent_clicked {
                        let start_dir = dialog
                            .torrent_path
                            .as_ref()
                            .and_then(|p| p.parent().map(Path::to_path_buf))
                            .filter(|p| p.is_dir());
                        let mut picker = rfd::FileDialog::new()
                            .set_title("选择 .torrent 种子文件（可多选）")
                            .add_filter("BitTorrent 种子文件", &["torrent"]);
                        if let Some(dir) = start_dir {
                            picker = picker.set_directory(dir);
                        }
                        if let Some(paths) = picker.pick_files() {
                            if let Err(message) = dialog.set_torrent_files(&paths) {
                                dialog.error = Some(message);
                            }
                        }
                    }
                });
            });

        if dialog.error != shown_error {
            ctx.request_repaint();
        }
        if close {
            self.add_dialog = None;
        } else if confirm {
            self.add_dialog = Some(dialog);
            self.confirm_add_dialog();
        } else {
            self.add_dialog = Some(dialog);
        }
    }

    pub(crate) fn show_delete_dialog(&mut self, ctx: &Context) {
        if self.delete_dialog.is_none() {
            return;
        }
        if widgets::modal_scrim(ctx, "delete_dialog").clicked() {
            self.delete_dialog = None;
            return;
        }

        let mut dialog = self.delete_dialog.take().expect("checked above");
        let w = 372.0_f32;
        let mut close = false;
        let mut confirm = false;

        egui::Area::new(Id::unique("delete_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    // 先测量内容高度，再分配矩形进行绘制。
                    let painter_probe = ui.painter().clone();
                    let body = if dialog.delete_files {
                        "任务记录和磁盘上已下载的文件都会被删除，此操作无法撤销。"
                    } else {
                        "删除后任务将从列表中移除，已下载的文件会保留在磁盘。"
                    };
                    let body_galley = painter_probe.layout(
                        body.to_string(),
                        theme::font(13.0),
                        theme::TEXT_SUB(),
                        w,
                    );
                    let body_h = body_galley.size().y;
                    let toggle_y = 64.0 + body_h + 12.0;
                    let toggle_h = 58.0;
                    let warning = dialog.delete_files;
                    let warning_extra = if warning { 12.0 + 36.0 } else { 0.0 };
                    let content_end = toggle_y + toggle_h + warning_extra;
                    let buttons_y = content_end + 22.0;
                    let height = buttons_y + 40.0;

                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(rect, ui.scope_id().with("delete_dialog_blocker"), Sense::click());

                    // 头部
                    let tile = Rect::from_min_size(origin, vec2(44.0, 44.0));
                    painter.rect_filled(tile, 12, theme::RED_SOFT());
                    icons::paint(
                        &painter,
                        Rect::from_center_size(tile.center(), vec2(21.0, 21.0)),
                        Icon::Trash,
                        theme::RED(),
                        1.9,
                    );
                    painter.text(
                        origin + vec2(56.0, 11.0),
                        Align2::LEFT_CENTER,
                        "删除这个任务？",
                        theme::bold_font(18.0),
                        theme::TEXT(),
                    );
                    let name = widgets::elide(&painter, &dialog.name, theme::font(12.5), w - 56.0 - 34.0);
                    painter.text(
                        origin + vec2(56.0, 34.0),
                        Align2::LEFT_CENTER,
                        name,
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    let close_rect = Rect::from_min_size(origin + vec2(w - 32.0, 5.0), vec2(32.0, 32.0));
                    if widgets::icon_button_at(
                        ui,
                        close_rect,
                        ui.scope_id().with("delete_dialog_close"),
                        Icon::Close,
                        IconButtonStyle::neutral(),
                        "关闭（Esc）",
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }

                    // 说明文字
                    painter.galley(origin + vec2(0.0, 64.0), body_galley, theme::TEXT_SUB());

                    // 删除文件开关卡片
                    let toggle_card =
                        Rect::from_min_size(origin + vec2(0.0, toggle_y), vec2(w, toggle_h));
                    painter.rect_filled(toggle_card, 12, theme::SURFACE_ALT());
                    painter.rect_stroke(
                        toggle_card,
                        12,
                        Stroke::new(1.0, theme::BORDER()),
                        StrokeKind::Inside,
                    );
                    let switch_rect = Rect::from_center_size(
                        pos2(toggle_card.left() + 14.0 + 22.0, toggle_card.center().y),
                        vec2(44.0, 24.0),
                    );
                    widgets::toggle_at(ui, switch_rect, &mut dialog.delete_files);
                    let label_rect = Rect::from_min_max(
                        pos2(switch_rect.right() + 10.0, toggle_card.top() + 6.0),
                        pos2(toggle_card.right() - 14.0, toggle_card.bottom() - 6.0),
                    );
                    let label_resp = ui
                        .interact(label_rect, ui.scope_id().with("delete_files_label"), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if label_resp.clicked() {
                        dialog.delete_files = !dialog.delete_files;
                    }
                    let text_x = switch_rect.right() + 12.0;
                    painter.text(
                        pos2(text_x, toggle_card.center().y - 9.0),
                        Align2::LEFT_CENTER,
                        "同时删除已下载的文件",
                        theme::bold_font(13.5),
                        theme::TEXT(),
                    );
                    painter.text(
                        pos2(text_x, toggle_card.center().y + 10.0),
                        Align2::LEFT_CENTER,
                        widgets::elide(
                            &painter,
                            "关闭时只移除任务记录，已下载的文件保留在磁盘",
                            theme::font(11.5),
                            toggle_card.right() - 14.0 - text_x,
                        ),
                        theme::font(11.5),
                        theme::TEXT_MUTED(),
                    );

                    // 二次警示
                    if dialog.delete_files {
                        let warn_rect = Rect::from_min_size(
                            origin + vec2(0.0, toggle_y + toggle_h + 12.0),
                            vec2(w, 36.0),
                        );
                        painter.rect_filled(warn_rect, 10, theme::RED_SOFT());
                        icons::paint(
                            &painter,
                            Rect::from_center_size(
                                pos2(warn_rect.left() + 18.0, warn_rect.center().y),
                                vec2(15.0, 15.0),
                            ),
                            Icon::Alert,
                            theme::RED(),
                            1.8,
                        );
                        painter.text(
                            pos2(warn_rect.left() + 34.0, warn_rect.center().y),
                            Align2::LEFT_CENTER,
                            "文件将从磁盘永久删除，无法恢复",
                            theme::bold_font(12.5),
                            theme::RED(),
                        );
                    }

                    // 底部按钮
                    painter.hline(
                        origin.x..=(origin.x + w),
                        origin.y + buttons_y - 14.0,
                        Stroke::new(1.0, theme::BORDER()),
                    );
                    let confirm_w = 116.0;
                    let cancel_w = 86.0;
                    let confirm_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w, buttons_y),
                        vec2(confirm_w, 40.0),
                    );
                    let cancel_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w - 10.0 - cancel_w, buttons_y),
                        vec2(cancel_w, 40.0),
                    );
                    if widgets::button_at(
                        ui,
                        cancel_rect,
                        ui.scope_id().with("delete_cancel"),
                        "取消",
                        None,
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    let confirm_label = if dialog.delete_files { "永久删除" } else { "确认删除" };
                    if widgets::button_at(
                        ui,
                        confirm_rect,
                        ui.scope_id().with("delete_confirm"),
                        confirm_label,
                        Some(Icon::Trash),
                        ButtonKind::Danger,
                        true,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                });
            });

        if close {
            self.delete_dialog = None;
        } else if confirm {
            self.delete_dialog = Some(dialog);
            self.confirm_delete_dialog();
        } else {
            self.delete_dialog = Some(dialog);
        }
    }

    pub(crate) fn show_exit_dialog(&mut self, ctx: &Context) {
        if !self.exit_confirm {
            return;
        }
        if widgets::modal_scrim(ctx, "exit_dialog").clicked() {
            self.cancel_exit();
            return;
        }

        let active = self.active_count();
        let seeding = self.tasks.iter().filter(|task| task.seeding).count();
        let body = if active > 0 || seeding > 0 {
            let mut parts = Vec::new();
            if active > 0 {
                parts.push(format!("{active} 个任务正在下载或校验"));
            }
            if seeding > 0 {
                parts.push(format!("{seeding} 个任务正在做种"));
            }
            format!(
                "当前有 {}。\n当前速度：下载 {} · 上传 {}。\n\n退出后所有网络传输都会停止，任务进度与流量统计会保存到本地，下次启动自动恢复。",
                parts.join("，"),
                format_speed(self.total_download_bps()),
                format_speed(self.total_upload_bps()),
            )
        } else {
            "当前没有进行中的下载或上传任务。\n\n退出后会保存任务进度与流量统计，下次启动可直接继续。"
                .to_string()
        };

        let w = 430.0_f32;
        let mut close = false;
        let mut confirm = false;
        egui::Area::new(Id::unique("exit_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let painter_probe = ui.painter().clone();
                    let body_galley =
                        painter_probe.layout(body.clone(), theme::font(13.0), theme::TEXT_SUB(), w);
                    let body_h = body_galley.size().y;
                    let buttons_y = 64.0 + body_h + 26.0;
                    let height = buttons_y + 40.0;

                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(
                        rect,
                        ui.scope_id().with("exit_dialog_blocker"),
                        Sense::click(),
                    );

                    // 头部
                    let tile = Rect::from_min_size(origin, vec2(44.0, 44.0));
                    painter.rect_filled(tile, 12, theme::PRIMARY_SOFT());
                    icons::paint(
                        &painter,
                        Rect::from_center_size(tile.center(), vec2(21.0, 21.0)),
                        Icon::Info,
                        theme::PRIMARY(),
                        1.9,
                    );
                    painter.text(
                        origin + vec2(56.0, 11.0),
                        Align2::LEFT_CENTER,
                        "确认退出 BT Wind？",
                        theme::bold_font(18.5),
                        theme::TEXT(),
                    );
                    painter.text(
                        origin + vec2(56.0, 34.0),
                        Align2::LEFT_CENTER,
                        "退出前请确认是否还有正在进行的传输",
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    let close_rect = Rect::from_min_size(origin + vec2(w - 32.0, 5.0), vec2(32.0, 32.0));
                    if widgets::icon_button_at(
                        ui,
                        close_rect,
                        ui.scope_id().with("exit_dialog_close"),
                        Icon::Close,
                        IconButtonStyle::neutral(),
                        "关闭（Esc）",
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }

                    // 说明正文
                    painter.galley(origin + vec2(0.0, 64.0), body_galley, theme::TEXT_SUB());

                    // 底部按钮
                    painter.hline(
                        origin.x..=(origin.x + w),
                        origin.y + buttons_y - 14.0,
                        Stroke::new(1.0, theme::BORDER()),
                    );
                    let confirm_w = 118.0;
                    let cancel_w = 96.0;
                    let confirm_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w, buttons_y),
                        vec2(confirm_w, 40.0),
                    );
                    let cancel_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w - 10.0 - cancel_w, buttons_y),
                        vec2(cancel_w, 40.0),
                    );
                    if widgets::button_at(
                        ui,
                        cancel_rect,
                        ui.scope_id().with("exit_cancel"),
                        "继续使用",
                        None,
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    if widgets::button_at(
                        ui,
                        confirm_rect,
                        ui.scope_id().with("exit_confirm"),
                        "退出程序",
                        Some(Icon::Close),
                        ButtonKind::Primary,
                        true,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                });
            });

        if confirm {
            self.confirm_exit(ctx);
        } else if close {
            self.cancel_exit();
        }
    }

    pub(crate) fn show_migrate_dialog(&mut self, ctx: &Context) {
        if self.migrate_dialog.is_none() {
            return;
        }
        if widgets::modal_scrim(ctx, "migrate_dialog").clicked() {
            self.migrate_dialog = None;
            return;
        }

        let mut dialog = self.migrate_dialog.take().expect("checked above");
        let w = 560.0_f32;
        let shown_error = dialog.error.clone();
        let error_extra = if shown_error.is_some() { 46.0 } else { 0.0 };
        let content_end = 208.0 + error_extra;
        let buttons_y = content_end + 26.0;
        let height = buttons_y + 40.0;
        let mut close = false;
        let mut confirm = false;
        let mut browse_clicked = false;

        egui::Area::new(Id::unique("migrate_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(rect, ui.scope_id().with("migrate_dialog_blocker"), Sense::click());

                    // 头部
                    let tile = Rect::from_min_size(origin, vec2(44.0, 44.0));
                    painter.rect_filled(tile, 12, theme::PRIMARY_SOFT());
                    icons::paint(
                        &painter,
                        Rect::from_center_size(tile.center(), vec2(21.0, 21.0)),
                        Icon::Move,
                        theme::PRIMARY(),
                        1.9,
                    );
                    painter.text(
                        origin + vec2(56.0, 11.0),
                        Align2::LEFT_CENTER,
                        "迁移保存位置",
                        theme::bold_font(19.0),
                        theme::TEXT(),
                    );
                    let name = widgets::elide(&painter, &dialog.name, theme::font(12.5), w - 56.0 - 34.0);
                    painter.text(
                        origin + vec2(56.0, 34.0),
                        Align2::LEFT_CENTER,
                        name,
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    let close_rect = Rect::from_min_size(origin + vec2(w - 32.0, 5.0), vec2(32.0, 32.0));
                    if widgets::icon_button_at(
                        ui,
                        close_rect,
                        ui.scope_id().with("migrate_dialog_close"),
                        Icon::Close,
                        IconButtonStyle::neutral(),
                        "关闭（Esc）",
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }

                    // 当前保存位置
                    let current_rect =
                        Rect::from_min_size(origin + vec2(0.0, 62.0), vec2(w, 46.0));
                    painter.rect_filled(current_rect, 10, theme::SURFACE_ALT());
                    painter.rect_stroke(
                        current_rect,
                        10,
                        Stroke::new(1.0, theme::BORDER()),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        pos2(current_rect.left() + 12.0, current_rect.center().y - 9.0),
                        Align2::LEFT_CENTER,
                        "当前位置",
                        theme::font(11.5),
                        theme::TEXT_MUTED(),
                    );
                    let source_text = dialog.source_path.to_string_lossy().to_string();
                    let source_elided = widgets::elide(
                        &painter,
                        &source_text,
                        theme::font(12.5),
                        w - 24.0,
                    );
                    painter.text(
                        pos2(current_rect.left() + 12.0, current_rect.center().y + 8.0),
                        Align2::LEFT_CENTER,
                        source_elided,
                        theme::font(12.5),
                        theme::TEXT(),
                    );
                    ui.interact(current_rect, ui.scope_id().with("migrate_source"), Sense::hover())
                        .on_hover_text(source_text);

                    // 目标保存位置
                    painter.text(
                        origin + vec2(0.0, 126.0),
                        Align2::LEFT_CENTER,
                        "迁移到",
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    let field_y = 140.0;
                    let field_rect =
                        Rect::from_min_size(origin + vec2(0.0, field_y), vec2(w - 106.0, 40.0));
                    widgets::text_input_at(
                        ui,
                        field_rect,
                        &mut dialog.target_dir,
                        "选择新的保存目录",
                        ui.scope_id().with("migrate_target_dir"),
                    );
                    let browse_rect =
                        Rect::from_min_size(origin + vec2(w - 98.0, field_y), vec2(98.0, 40.0));
                    if widgets::button_at(
                        ui,
                        browse_rect,
                        ui.scope_id().with("migrate_browse"),
                        "浏览…",
                        Some(Icon::Folder),
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                    {
                        browse_clicked = true;
                    }
                    painter.text(
                        origin + vec2(0.0, 194.0),
                        Align2::LEFT_CENTER,
                        "留空则使用设置中的下载目录；目标存在同名文件或文件夹时会中止，不会覆盖",
                        theme::font(11.5),
                        theme::TEXT_MUTED(),
                    );

                    if let Some(error) = shown_error.clone() {
                        let err_rect =
                            Rect::from_min_size(origin + vec2(0.0, 208.0), vec2(w, 32.0));
                        painter.rect_filled(err_rect, 9, theme::RED_SOFT());
                        icons::paint(
                            &painter,
                            Rect::from_center_size(
                                pos2(err_rect.left() + 17.0, err_rect.center().y),
                                vec2(15.0, 15.0),
                            ),
                            Icon::Alert,
                            theme::RED(),
                            1.7,
                        );
                        let shown = widgets::elide(&painter, &error, theme::font(12.5), w - 44.0);
                        painter.text(
                            pos2(err_rect.left() + 32.0, err_rect.center().y),
                            Align2::LEFT_CENTER,
                            shown,
                            theme::font(12.5),
                            theme::RED(),
                        );
                        ui.interact(err_rect, ui.scope_id().with("migrate_error_box"), Sense::hover())
                            .on_hover_text(error);
                    }

                    // 底部按钮
                    painter.hline(
                        origin.x..=(origin.x + w),
                        origin.y + buttons_y - 14.0,
                        Stroke::new(1.0, theme::BORDER()),
                    );
                    let confirm_w = 120.0;
                    let cancel_w = 86.0;
                    let confirm_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w, buttons_y),
                        vec2(confirm_w, 40.0),
                    );
                    let cancel_rect = Rect::from_min_size(
                        origin + vec2(w - confirm_w - 10.0 - cancel_w, buttons_y),
                        vec2(cancel_w, 40.0),
                    );
                    if widgets::button_at(
                        ui,
                        cancel_rect,
                        ui.scope_id().with("migrate_cancel"),
                        "取消",
                        None,
                        ButtonKind::Secondary,
                        true,
                    )
                    .clicked()
                    {
                        close = true;
                    }
                    if widgets::button_at(
                        ui,
                        confirm_rect,
                        ui.scope_id().with("migrate_confirm"),
                        "开始迁移",
                        Some(Icon::Move),
                        ButtonKind::Primary,
                        true,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }

                    if browse_clicked {
                        let current = PathBuf::from(dialog.target_dir.trim());
                        let mut picker = rfd::FileDialog::new().set_title("选择新的保存位置");
                        if current.is_dir() {
                            picker = picker.set_directory(current);
                        } else if dialog.default_dir.is_dir() {
                            picker = picker.set_directory(&dialog.default_dir);
                        } else if let Some(parent) = dialog.source_path.parent() {
                            if parent.is_dir() {
                                picker = picker.set_directory(parent);
                            }
                        }
                        if let Some(folder) = picker.pick_folder() {
                            dialog.target_dir = folder.to_string_lossy().to_string();
                            dialog.error = None;
                        }
                    }
                });
            });

        if dialog.error != shown_error {
            ctx.request_repaint();
        }
        if close {
            self.migrate_dialog = None;
        } else if confirm {
            self.migrate_dialog = Some(dialog);
            self.confirm_migrate_dialog();
        } else {
            self.migrate_dialog = Some(dialog);
        }
    }

    pub(crate) fn show_rename_dialog(&mut self, ctx: &Context) {
        if self.rename_dialog.is_none() {
            return;
        }
        if widgets::modal_scrim(ctx, "rename_dialog").clicked() {
            self.rename_dialog = None;
            return;
        }
        let mut dialog = self.rename_dialog.take().expect("checked above");
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let w = 420.0_f32;
        let shown_error = dialog.error.clone();
        let error_extra = if shown_error.is_some() { 42.0 } else { 0.0 };
        let buttons_y = 128.0 + error_extra;
        let height = buttons_y + 44.0;
        let mut close = false;
        let mut confirm = false;
        egui::Area::new(Id::unique("rename_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(rect, ui.scope_id().with("rename_dialog_blocker"), Sense::click());
                    painter.text(
                        origin + vec2(0.0, 14.0),
                        Align2::LEFT_CENTER,
                        "重命名任务",
                        theme::bold_font(17.0),
                        theme::TEXT(),
                    );
                    painter.text(
                        origin + vec2(0.0, 36.0),
                        Align2::LEFT_CENTER,
                        "只修改列表中的显示名称，不改动磁盘上的文件",
                        theme::font(12.0),
                        theme::TEXT_SUB(),
                    );
                    let field = Rect::from_min_size(origin + vec2(0.0, 52.0), vec2(w, 40.0));
                    let resp = widgets::text_input_at(
                        ui,
                        field,
                        &mut dialog.input,
                        "输入新的任务名称",
                        ui.scope_id().with("rename_input"),
                    );
                    if resp.changed() {
                        dialog.error = None;
                    }
                    if let Some(error) = shown_error.clone() {
                        let err_rect = Rect::from_min_size(origin + vec2(0.0, 98.0), vec2(w, 30.0));
                        painter.rect_filled(err_rect, 8, theme::RED_SOFT());
                        painter.text(
                            pos2(err_rect.left() + 10.0, err_rect.center().y),
                            Align2::LEFT_CENTER,
                            widgets::elide(&painter, &error, theme::font(12.0), w - 20.0),
                            theme::font(12.0),
                            theme::RED(),
                        );
                    }
                    painter.hline(origin.x..=(origin.x + w), origin.y + buttons_y - 12.0, Stroke::new(1.0, theme::BORDER()));
                    let confirm_rect = Rect::from_min_size(origin + vec2(w - 112.0, buttons_y), vec2(112.0, 38.0));
                    let cancel_rect = Rect::from_min_size(origin + vec2(w - 112.0 - 8.0 - 86.0, buttons_y), vec2(86.0, 38.0));
                    if widgets::button_at(ui, cancel_rect, ui.scope_id().with("rename_cancel"), "取消", None, ButtonKind::Secondary, true).clicked() {
                        close = true;
                    }
                    if widgets::button_at(ui, confirm_rect, ui.scope_id().with("rename_confirm"), "保存名称", Some(Icon::CheckCircle), ButtonKind::Primary, true).clicked() {
                        confirm = true;
                    }
                });
            });
        if dialog.error != shown_error {
            ctx.request_repaint();
        }
        if close {
            self.rename_dialog = None;
        } else if confirm || enter {
            let name = dialog.input.trim().to_string();
            if name.is_empty() {
                dialog.error = Some("任务名称不能为空".to_string());
                self.rename_dialog = Some(dialog);
            } else {
                match self.engine.rename_task(dialog.hash.clone(), name.clone()) {
                    Ok(()) => {
                        self.force_refresh = true;
                        self.toast(format!("已重命名为：{name}"), ToastKind::Success);
                    }
                    Err(err) => {
                        dialog.error = Some(format!("{err:#}"));
                        self.rename_dialog = Some(dialog);
                    }
                }
            }
        } else {
            self.rename_dialog = Some(dialog);
        }
    }

    pub(crate) fn show_speed_dialog(&mut self, ctx: &Context) {
        if self.speed_dialog.is_none() {
            return;
        }
        if widgets::modal_scrim(ctx, "speed_dialog").clicked() {
            self.speed_dialog = None;
            return;
        }
        let mut dialog = self.speed_dialog.take().expect("checked above");
        let enter = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let w = 420.0_f32;
        let shown_error = dialog.error.clone();
        let error_extra = if shown_error.is_some() { 42.0 } else { 0.0 };
        let buttons_y = 146.0 + error_extra;
        let height = buttons_y + 44.0;
        let mut close = false;
        let mut confirm = false;
        egui::Area::new(Id::unique("speed_dialog_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(rect, ui.scope_id().with("speed_dialog_blocker"), Sense::click());
                    painter.text(
                        origin + vec2(0.0, 14.0),
                        Align2::LEFT_CENTER,
                        "单任务限速",
                        theme::bold_font(17.0),
                        theme::TEXT(),
                    );
                    painter.text(
                        origin + vec2(0.0, 36.0),
                        Align2::LEFT_CENTER,
                        "仅限制这个任务的下载速度，单位 KB/s；填 0 表示跟随全局限速",
                        theme::font(12.0),
                        theme::TEXT_SUB(),
                    );
                    let field = Rect::from_min_size(origin + vec2(0.0, 52.0), vec2(w, 40.0));
                    let resp = widgets::text_input_at(
                        ui,
                        field,
                        &mut dialog.input,
                        "0（跟随全局 / 计划限速）",
                        ui.scope_id().with("speed_input"),
                    );
                    if resp.changed() {
                        dialog.error = None;
                    }
                    let hint = format!("任务：{}", widgets::elide(&painter, &dialog.name, theme::font(11.5), w));
                    painter.text(
                        origin + vec2(0.0, 108.0),
                        Align2::LEFT_CENTER,
                        hint,
                        theme::font(11.5),
                        theme::TEXT_MUTED(),
                    );
                    if let Some(error) = shown_error.clone() {
                        let err_rect = Rect::from_min_size(origin + vec2(0.0, 118.0), vec2(w, 30.0));
                        painter.rect_filled(err_rect, 8, theme::RED_SOFT());
                        painter.text(
                            pos2(err_rect.left() + 10.0, err_rect.center().y),
                            Align2::LEFT_CENTER,
                            widgets::elide(&painter, &error, theme::font(12.0), w - 20.0),
                            theme::font(12.0),
                            theme::RED(),
                        );
                    }
                    painter.hline(origin.x..=(origin.x + w), origin.y + buttons_y - 12.0, Stroke::new(1.0, theme::BORDER()));
                    let confirm_rect = Rect::from_min_size(origin + vec2(w - 112.0, buttons_y), vec2(112.0, 38.0));
                    let cancel_rect = Rect::from_min_size(origin + vec2(w - 112.0 - 8.0 - 86.0, buttons_y), vec2(86.0, 38.0));
                    if widgets::button_at(ui, cancel_rect, ui.scope_id().with("speed_cancel"), "取消", None, ButtonKind::Secondary, true).clicked() {
                        close = true;
                    }
                    if widgets::button_at(ui, confirm_rect, ui.scope_id().with("speed_confirm"), "保存限速", Some(Icon::CheckCircle), ButtonKind::Primary, true).clicked() {
                        confirm = true;
                    }
                });
            });
        if dialog.error != shown_error {
            ctx.request_repaint();
        }
        if close {
            self.speed_dialog = None;
        } else if confirm || enter {
            let raw = dialog.input.trim();
            let parsed = if raw.is_empty() {
                Ok(0u64)
            } else {
                raw.parse::<u64>().map_err(|_| "请填写不小于 0 的整数（单位 KB/s）".to_string())
            };
            match parsed {
                Ok(value) if value > bt_wind::settings::MAX_LIMIT_KIB => {
                    dialog.error = Some(format!("限速过大，最大为 {} KB/s", bt_wind::settings::MAX_LIMIT_KIB));
                    self.speed_dialog = Some(dialog);
                }
                Ok(value) => {
                    self.engine.set_task_speed_limit(dialog.hash.clone(), value);
                    self.force_refresh = true;
                    let msg = if value == 0 {
                        "已取消单任务限速，跟随全局限速".to_string()
                    } else {
                        format!("已将该任务下载限速设为 {value} KB/s")
                    };
                    self.toast(msg, ToastKind::Success);
                }
                Err(message) => {
                    dialog.error = Some(message);
                    self.speed_dialog = Some(dialog);
                }
            }
        } else {
            self.speed_dialog = Some(dialog);
        }
    }

    pub(crate) fn show_batch_delete_dialog(&mut self, ctx: &Context) {
        if !self.batch_delete_confirm {
            return;
        }
        if widgets::modal_scrim(ctx, "batch_delete_dialog").clicked() {
            self.batch_delete_confirm = false;
            return;
        }
        let count = self.multi_selected.len();
        let w = 420.0_f32;
        let buttons_y = 116.0;
        let height = buttons_y + 44.0;
        let mut close = false;
        let mut confirm = false;
        egui::Area::new(Id::unique("batch_delete_area"))
            .order(Order::Foreground)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                widgets::modal_frame().show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
                    let origin = rect.min;
                    let painter = ui.painter().clone();
                    ui.interact(rect, ui.scope_id().with("batch_delete_blocker"), Sense::click());
                    painter.text(
                        origin + vec2(0.0, 14.0),
                        Align2::LEFT_CENTER,
                        format!("删除所选 {count} 个任务？"),
                        theme::bold_font(17.0),
                        theme::TEXT(),
                    );
                    painter.text(
                        origin + vec2(0.0, 44.0),
                        Align2::LEFT_CENTER,
                        "只移除任务记录，已下载的文件会保留在磁盘。",
                        theme::font(12.5),
                        theme::TEXT_SUB(),
                    );
                    painter.hline(origin.x..=(origin.x + w), origin.y + buttons_y - 12.0, Stroke::new(1.0, theme::BORDER()));
                    let confirm_rect = Rect::from_min_size(origin + vec2(w - 116.0, buttons_y), vec2(116.0, 38.0));
                    let cancel_rect = Rect::from_min_size(origin + vec2(w - 116.0 - 8.0 - 86.0, buttons_y), vec2(86.0, 38.0));
                    if widgets::button_at(ui, cancel_rect, ui.scope_id().with("batch_delete_cancel"), "取消", None, ButtonKind::Secondary, true).clicked() {
                        close = true;
                    }
                    if widgets::button_at(ui, confirm_rect, ui.scope_id().with("batch_delete_confirm"), "确认删除", Some(Icon::Trash), ButtonKind::Danger, true).clicked() {
                        confirm = true;
                    }
                });
            });
        if close {
            self.batch_delete_confirm = false;
        } else if confirm {
            let hashes: Vec<String> = self.multi_selected.drain().collect();
            for hash in hashes {
                self.engine.delete_task(hash, false);
            }
            self.batch_delete_confirm = false;
            self.multi_select_mode = false;
            self.force_refresh = true;
            self.toast("已删除所选任务，文件保留在磁盘", ToastKind::Info);
        }
    }
}

fn paint_torrent_file_picker(
    ui: &mut Ui,
    painter: &egui::Painter,
    origin: egui::Pos2,
    w: f32,
    top: f32,
    height: f32,
    files: &[(usize, String, u64)],
    selected: &mut HashSet<usize>,
) {
    let box_rect = Rect::from_min_size(origin + vec2(0.0, top), vec2(w, height));
    painter.rect_filled(box_rect, 12, theme::SURFACE_ALT());
    painter.rect_stroke(
        box_rect,
        12,
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );
    let header_cy = box_rect.top() + 16.0;
    painter.text(
        pos2(box_rect.left() + 12.0, header_cy),
        Align2::LEFT_CENTER,
        format!("选择要下载的文件（已选 {}/{}）", selected.len(), files.len()),
        theme::bold_font(12.5),
        theme::TEXT(),
    );
    let all_rect = Rect::from_min_size(pos2(box_rect.right() - 46.0, box_rect.top() + 3.0), vec2(40.0, 24.0));
    let none_rect = Rect::from_min_size(pos2(box_rect.right() - 88.0, box_rect.top() + 3.0), vec2(40.0, 24.0));
    let all_resp = ui
        .interact(all_rect, ui.scope_id().with("add_files_all"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if all_resp.hovered() {
        painter.text(all_rect.center(), Align2::CENTER_CENTER, "全选", theme::bold_font(11.5), theme::PRIMARY());
    } else {
        painter.text(all_rect.center(), Align2::CENTER_CENTER, "全选", theme::font(11.5), theme::PRIMARY_TEXT());
    }
    if all_resp.clicked() {
        *selected = files.iter().map(|(index, _, _)| *index).collect();
    }
    let none_resp = ui
        .interact(none_rect, ui.scope_id().with("add_files_none"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    let none_color = if none_resp.hovered() { theme::TEXT() } else { theme::TEXT_SUB() };
    painter.text(none_rect.center(), Align2::CENTER_CENTER, "全不选", theme::font(11.5), none_color);
    if none_resp.clicked() {
        selected.clear();
    }

    let rows_rect = Rect::from_min_max(
        pos2(box_rect.left() + 6.0, box_rect.top() + 30.0),
        pos2(box_rect.right() - 6.0, box_rect.bottom() - 4.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("add_files_list")
            .max_rect(rows_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_width(rows_rect.width());
    child.set_height(rows_rect.height());
    egui::ScrollArea::vertical()
        .id_salt("add_files_scroll")
        .max_height(rows_rect.height())
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for (file_index, path, size) in files {
                let row_w = ui.available_width();
                let (row, resp) = ui.allocate_exact_size(vec2(row_w, 26.0), Sense::click());
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(row.shrink2(vec2(2.0, 1.0)), 6, theme::SURFACE());
                }
                let is_checked = selected.contains(file_index);
                let center = pos2(row.left() + 14.0, row.center().y);
                p.rect_filled(
                    Rect::from_center_size(center, vec2(15.0, 15.0)),
                    4,
                    if is_checked { theme::PRIMARY() } else { theme::SURFACE() },
                );
                p.rect_stroke(
                    Rect::from_center_size(center, vec2(15.0, 15.0)),
                    4,
                    Stroke::new(1.2, if is_checked { theme::PRIMARY() } else { theme::BORDER_STRONG() }),
                    StrokeKind::Inside,
                );
                if is_checked {
                    p.line_segment(
                        [center + vec2(-3.6, 0.2), center + vec2(-1.0, 2.9)],
                        Stroke::new(1.7, Color32::WHITE),
                    );
                    p.line_segment(
                        [center + vec2(-1.0, 2.9), center + vec2(3.8, -2.6)],
                        Stroke::new(1.7, Color32::WHITE),
                    );
                }
                let size_text = format_bytes(*size);
                let size_font = theme::font(11.5);
                let size_w = widgets::measure_text(p, &size_text, size_font.clone());
                let path_x = row.left() + 30.0;
                let path_w = (row.right() - 10.0 - size_w - 10.0 - path_x).max(40.0);
                p.text(
                    pos2(path_x, row.center().y),
                    Align2::LEFT_CENTER,
                    widgets::elide(p, path, theme::font(12.0), path_w),
                    theme::font(12.0),
                    theme::TEXT(),
                );
                p.text(
                    pos2(row.right() - 10.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    size_text,
                    size_font,
                    theme::TEXT_MUTED(),
                );
                if resp.clicked() {
                    if !selected.remove(file_index) {
                        selected.insert(*file_index);
                    }
                }
            }
        });
}

fn paint_torrent_batch_list(
    ui: &mut Ui,
    painter: &egui::Painter,
    origin: egui::Pos2,
    w: f32,
    top: f32,
    height: f32,
    items: &[TorrentBatchItem],
) {
    let box_rect = Rect::from_min_size(origin + vec2(0.0, top), vec2(w, height));
    painter.rect_filled(box_rect, 12, theme::SURFACE_ALT());
    painter.rect_stroke(
        box_rect,
        12,
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );
    let header_cy = box_rect.top() + 16.0;
    painter.text(
        pos2(box_rect.left() + 12.0, header_cy),
        Align2::LEFT_CENTER,
        format!("已选种子文件（{} 个）", items.len()),
        theme::bold_font(12.5),
        theme::TEXT(),
    );
    let total: u64 = items.iter().map(|item| item.size).sum();
    painter.text(
        pos2(box_rect.right() - 12.0, header_cy),
        Align2::RIGHT_CENTER,
        format!("共 {}", format_bytes(total)),
        theme::font(11.5),
        theme::TEXT_MUTED(),
    );

    let rows_rect = Rect::from_min_max(
        pos2(box_rect.left() + 6.0, box_rect.top() + 30.0),
        pos2(box_rect.right() - 6.0, box_rect.bottom() - 4.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("add_torrent_batch_list")
            .max_rect(rows_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_width(rows_rect.width());
    child.set_height(rows_rect.height());
    egui::ScrollArea::vertical()
        .id_salt("add_torrent_batch_scroll")
        .max_height(rows_rect.height())
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            for item in items {
                let row_w = ui.available_width();
                let (row, resp) = ui.allocate_exact_size(vec2(row_w, 26.0), Sense::hover());
                let resp = resp.on_hover_text(item.path.display().to_string());
                let p = ui.painter();
                if resp.hovered() {
                    p.rect_filled(row.shrink2(vec2(2.0, 1.0)), 6, theme::SURFACE());
                }
                icons::paint(
                    p,
                    Rect::from_center_size(pos2(row.left() + 15.0, row.center().y), vec2(13.0, 13.0)),
                    Icon::File,
                    theme::TEAL(),
                    1.6,
                );
                let size_text = format_bytes(item.size);
                let size_font = theme::font(11.5);
                let size_w = widgets::measure_text(p, &size_text, size_font.clone());
                let name_x = row.left() + 30.0;
                let name_w = (row.right() - 10.0 - size_w - 10.0 - name_x).max(40.0);
                p.text(
                    pos2(name_x, row.center().y),
                    Align2::LEFT_CENTER,
                    widgets::elide(p, &item.name, theme::font(12.0), name_w),
                    theme::font(12.0),
                    theme::TEXT(),
                );
                p.text(
                    pos2(row.right() - 10.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    size_text,
                    size_font,
                    theme::TEXT_MUTED(),
                );
            }
        });
}

fn paint_save_dir_row(
    ui: &mut Ui,
    painter: &egui::Painter,
    origin: eframe::egui::Pos2,
    w: f32,
    label_top: f32,
    target_dir: &mut String,
    hint: &str,
    default_dir: &Path,
    _tab: AddTab,
) {
    painter.text(
        origin + vec2(0.0, label_top + 7.0),
        Align2::LEFT_CENTER,
        "保存位置",
        theme::font(12.5),
        theme::TEXT_SUB(),
    );

    let trimmed = target_dir.trim();
    let is_default = trimmed.is_empty() || Path::new(trimmed) == default_dir;
    if !is_default {
        let link_rect = Rect::from_min_size(origin + vec2(w - 64.0, label_top - 1.0), vec2(64.0, 16.0));
        let link = ui
            .interact(link_rect, ui.scope_id().with("add_target_reset"), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!(
                "恢复为设置中的默认下载目录：{}",
                default_dir.display()
            ));
        let link_color = if link.hovered() {
            theme::PRIMARY()
        } else {
            theme::PRIMARY_TEXT()
        };
        painter.text(
            origin + vec2(w, label_top + 7.0),
            Align2::RIGHT_CENTER,
            "恢复默认",
            theme::font(11.5),
            link_color,
        );
        if link.clicked() {
            *target_dir = default_dir.to_string_lossy().to_string();
        }
    }

    let field_y = label_top + 14.0;
    let field_rect = Rect::from_min_size(origin + vec2(0.0, field_y), vec2(w - 106.0, 40.0));
    let field_id = ui.scope_id().with("add_target_dir");
    let resp = widgets::text_input_at(ui, field_rect, target_dir, hint, field_id);
    let _ = resp;

    let browse_rect = Rect::from_min_size(origin + vec2(w - 98.0, field_y), vec2(98.0, 40.0));
    if widgets::button_at(
        ui,
        browse_rect,
        ui.scope_id().with("add_target_browse"),
        "浏览…",
        Some(Icon::Folder),
        ButtonKind::Secondary,
        true,
    )
    .clicked()
    {
        let current = PathBuf::from(target_dir.trim());
        let mut picker = rfd::FileDialog::new().set_title("选择保存位置");
        if current.is_dir() {
            picker = picker.set_directory(current);
        } else if default_dir.is_dir() {
            picker = picker.set_directory(default_dir);
        }
        if let Some(folder) = picker.pick_folder() {
            *target_dir = folder.to_string_lossy().to_string();
        }
    }
}

fn paint_start_toggle_row(
    ui: &mut Ui,
    painter: &egui::Painter,
    origin: eframe::egui::Pos2,
    right: f32,
    top: f32,
    start_now: &mut bool,
) {
    let toggle_rect = Rect::from_min_size(origin + vec2(0.0, top), vec2(44.0, 24.0));
    widgets::toggle_at(ui, toggle_rect, start_now);
    let label_rect = Rect::from_min_size(origin + vec2(56.0, top - 4.0), vec2(190.0, 32.0));
    let label_resp = ui
        .interact(label_rect, ui.scope_id().with("add_start_label"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if label_resp.clicked() {
        *start_now = !*start_now;
    }
    painter.text(
        pos2(origin.x + 56.0, origin.y + top + 12.0),
        Align2::LEFT_CENTER,
        "添加后立即开始下载",
        theme::bold_font(13.5),
        theme::TEXT(),
    );
    painter.text(
        pos2(right, origin.y + top + 12.0),
        Align2::RIGHT_CENTER,
        if *start_now { "添加后自动开始下载" } else { "关闭后任务将以暂停状态添加" },
        theme::font(11.5),
        theme::TEXT_MUTED(),
    );
}