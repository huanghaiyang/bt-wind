use eframe::egui::{self, Color32, Context, Frame, Key, Margin, Ui};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use bt_wind::{
    CloseAction, Engine, EngineEvent, TaskSort, TaskView, TrafficSnapshot,
};

use super::{
    dialogs::{AddDialog, AddTab, DeleteDialog, MigrateDialog, RenameDialog, SpeedDialog},
    settings::SettingsForm,
    theme,
    traffic::TrafficRange,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    All,
    Downloading,
    Completed,
    Paused,
    Traffic,
    Settings,
}

impl Page {
    pub fn title(self) -> &'static str {
        match self {
            Page::All => "全部任务",
            Page::Downloading => "正在下载",
            Page::Completed => "已完成",
            Page::Paused => "已暂停",
            Page::Traffic => "流量统计",
            Page::Settings => "设置",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Page::All => "所有下载任务都在这里，干净、专注、不打扰",
            Page::Downloading => "实时查看下载速度、进度与连接节点",
            Page::Completed => "已经下载完成的文件，随时打开所在文件夹",
            Page::Paused => "暂停中的任务可以随时继续",
            Page::Traffic => "按天、按月查看上传与下载流量，数据仅保存在本地",
            Page::Settings => "下载位置、全局限速与网络连接",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
    Info,
}

pub struct Toast {
    pub message: String,
    pub kind: ToastKind,
    pub created: Instant,
    pub duration: Duration,
}

pub struct BtWindApp {
    pub(crate) engine: Engine,
    pub(crate) tasks: Vec<TaskView>,
    pub(crate) page: Page,
    pub(crate) search: String,
    pub(crate) quick_add: String,
    /// 快捷新建任务时临时覆盖的保存位置；为 None 时跟随设置中的下载目录。
    pub(crate) quick_target_dir: Option<PathBuf>,
    pub(crate) selected_hash: Option<String>,
    pub(crate) add_dialog: Option<AddDialog>,
    pub(crate) delete_dialog: Option<DeleteDialog>,
    pub(crate) migrate_dialog: Option<MigrateDialog>,
    pub(crate) settings_form: SettingsForm,
    /// 最近一次读取的按天/按月流量统计。
    pub(crate) traffic_snapshot: TrafficSnapshot,
    /// 流量统计页当前查看维度：按天或按月。
    pub(crate) traffic_range: TrafficRange,
    /// 是否正在展示退出确认弹窗。
    pub(crate) exit_confirm: bool,
    /// 用户已确认退出；此后收到的窗口关闭请求直接放行。
    pub(crate) exit_confirmed: bool,
    pub(crate) pending_labels: Vec<String>,
    /// 与 pending_labels 一一对应的引擎添加任务编号，完成事件按编号移除，避免乱序时误删。
    pub(crate) pending_job_ids: Vec<u64>,
    pub(crate) toast: Option<Toast>,
    pub(crate) last_refresh: Instant,
    pub(crate) force_refresh: bool,
    pub(crate) active_listen_port: Option<u16>,
    /// 启动时保存的网络配置，用于判断端口 / DHT 修改是否需要重启。
    pub(crate) boot_listen_port: u16,
    pub(crate) boot_dht_enabled: bool,
    /// 仅用于界面预览和视觉走查：为 true 时不再从引擎同步任务和事件。
    pub(crate) preview_static: bool,
    /// 仅用于预览拖放遮罩：强制显示拖放提示层。
    #[cfg(debug_assertions)]
    pub(crate) preview_drop_overlay: bool,
    /// 任务重命名 / 单任务限速弹窗。
    pub(crate) rename_dialog: Option<RenameDialog>,
    pub(crate) speed_dialog: Option<SpeedDialog>,
    /// 批量管理模式与已选任务。
    pub(crate) multi_select_mode: bool,
    pub(crate) multi_selected: HashSet<String>,
    pub(crate) batch_delete_confirm: bool,
    /// 拖拽排序状态。
    pub(crate) dragging_task: Option<String>,
    pub(crate) drag_target: Option<String>,
    /// 与引擎设置同步的任务排序列表。
    pub(crate) task_order: Vec<String>,
    /// 任务列表排序方式与方向（默认手动拖拽排序）。
    pub(crate) task_sort: TaskSort,
    pub(crate) task_sort_desc: bool,
    /// 当前界面主题是否为深色。
    pub(crate) dark_mode: bool,
    /// 设置保存后待应用的界面主题。
    pub(crate) pending_theme: Option<bool>,
    /// Windows 托盘图标与任务栏进度。
    pub(crate) tray: Option<bt_wind::win_shell::TrayHandle>,
    pub(crate) taskbar: Option<bt_wind::win_shell::TaskbarProgress>,
    pub(crate) taskbar_attached: bool,
    /// 窗口已最小化到系统托盘。
    pub(crate) hidden_to_tray: bool,
    /// 流量统计页清空统计的二次确认状态。
    pub(crate) traffic_clear_armed: bool,
    /// 仅用于预览：设置页初始滚动偏移。
    pub(crate) preview_settings_scroll: f32,
    /// 仅用于预览：打开任务排序下拉菜单。
    #[cfg(debug_assertions)]
    pub(crate) preview_sort_menu: bool,
}

impl BtWindApp {
    pub fn new(cc: &eframe::CreationContext<'_>, engine: Engine) -> Self {
        let mut app = Self::from_engine(&cc.egui_ctx, engine);
        let settings = app.engine.settings();
        app.tray = bt_wind::win_shell::TrayHandle::start(settings.tray_enabled);
        app
    }

    pub(crate) fn from_engine(ctx: &Context, engine: Engine) -> Self {
        let settings = engine.settings();
        let dark_mode = settings.theme.is_dark();
        theme::install(ctx, dark_mode);
        bt_wind::util::startup_profile("ui.from_engine.theme_installed");
        let active_listen_port = engine.listening_port();
        let tasks = engine.cached_snapshot();
        let traffic_snapshot = engine.traffic_snapshot();
        bt_wind::util::startup_profile("ui.from_engine.snapshot_taken");
        Self {
            boot_listen_port: settings.listen_port,
            boot_dht_enabled: settings.dht_enabled,
            task_sort: settings.task_sort,
            task_sort_desc: settings.task_sort_desc,
            settings_form: SettingsForm::from_settings(&settings),
            task_order: settings.task_order.clone(),
            dark_mode,
            engine,
            tasks,
            page: Page::All,
            search: String::new(),
            quick_add: String::new(),
            quick_target_dir: None,
            selected_hash: None,
            add_dialog: None,
            delete_dialog: None,
            migrate_dialog: None,
            rename_dialog: None,
            speed_dialog: None,
            multi_select_mode: false,
            multi_selected: HashSet::new(),
            batch_delete_confirm: false,
            dragging_task: None,
            drag_target: None,
            pending_theme: None,
            tray: None,
            taskbar: None,
            taskbar_attached: false,
            hidden_to_tray: false,
            traffic_clear_armed: false,
            preview_settings_scroll: 0.0,
            #[cfg(debug_assertions)]
            preview_sort_menu: false,
            traffic_snapshot,
            traffic_range: TrafficRange::Day,
            exit_confirm: false,
            exit_confirmed: false,
            pending_labels: Vec::new(),
            pending_job_ids: Vec::new(),
            toast: None,
            last_refresh: Instant::now(),
            force_refresh: false,
            active_listen_port,
            preview_static: false,
            #[cfg(debug_assertions)]
            preview_drop_overlay: false,
        }
    }

    pub(crate) fn toast(&mut self, message: impl Into<String>, kind: ToastKind) {
        let duration = match kind {
            ToastKind::Error => Duration::from_secs(6),
            _ => Duration::from_millis(3600),
        };
        self.toast = Some(Toast {
            message: message.into(),
            kind,
            created: Instant::now(),
            duration,
        });
    }

    pub(crate) fn navigate_to(&mut self, page: Page) {
        if self.page == Page::Traffic && page != Page::Traffic {
            self.traffic_clear_armed = false;
        }
        if page == Page::Settings && self.page != Page::Settings {
            self.settings_form = SettingsForm::from_settings(&self.engine.settings());
        }
        if page == Page::Traffic {
            self.traffic_snapshot = self.engine.traffic_snapshot();
        }
        self.page = page;
    }

    pub(crate) fn active_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.status.is_active()).count()
    }

    pub(crate) fn completed_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.status.is_completed()).count()
    }

    pub(crate) fn paused_count(&self) -> usize {
        self.tasks.iter().filter(|t| t.status.is_paused()).count()
    }

    pub(crate) fn total_download_bps(&self) -> u64 {
        self.tasks.iter().map(|t| t.download_bps).sum()
    }

    pub(crate) fn total_upload_bps(&self) -> u64 {
        self.tasks.iter().map(|t| t.upload_bps).sum()
    }

    /// 切换任务列表排序方式与方向，并持久化到设置。
    pub(crate) fn apply_task_sort(&mut self, sort: TaskSort, desc: bool) {
        let desc = if sort == TaskSort::Manual { false } else { desc };
        if self.task_sort == sort && self.task_sort_desc == desc {
            return;
        }
        self.task_sort = sort;
        self.task_sort_desc = desc;
        self.dragging_task = None;
        self.drag_target = None;
        self.engine.set_task_sort(sort, desc);
        let message = if sort == TaskSort::Manual {
            "已切换为手动排序，可拖拽任务卡片调整顺序".to_string()
        } else {
            format!("已按「{}」排序（{}）", sort.label(), sort.order_label(desc))
        };
        self.toast(message, ToastKind::Info);
    }

    pub(crate) fn manual_task_sort(&self) -> bool {
        self.task_sort == TaskSort::Manual
    }

    pub(crate) fn selected_task(&self) -> Option<TaskView> {
        let hash = self.selected_hash.as_deref()?;
        self.tasks.iter().find(|t| t.info_hash == hash).cloned()
    }

    pub(crate) fn filtered_tasks(&self) -> Vec<TaskView> {
        let query = self.search.trim().to_lowercase();
        self.ordered_tasks()
            .into_iter()
            .filter(|task| match self.page {
                Page::All | Page::Settings | Page::Traffic => true,
                Page::Downloading => task.status.is_active(),
                Page::Completed => task.status.is_completed(),
                Page::Paused => task.status.is_paused(),
            })
            .filter(|task| {
                if query.is_empty() {
                    true
                } else {
                    task.name.to_lowercase().contains(&query)
                        || task.info_hash.to_lowercase().contains(&query)
                        || task.url.to_lowercase().contains(&query)
                }
            })
            .collect()
    }

    fn update_taskbar(&self) {
        let Some(taskbar) = &self.taskbar else {
            return;
        };
        use bt_wind::win_shell::{
            TASKBAR_INDETERMINATE, TASKBAR_NOPROGRESS, TASKBAR_NORMAL, TASKBAR_PAUSED,
        };
        let active: Vec<&TaskView> = self
            .tasks
            .iter()
            .filter(|t| {
                !t.finished
                    && !t.queued
                    && matches!(
                        t.status,
                        bt_wind::TaskStatus::Downloading
                            | bt_wind::TaskStatus::Checking
                            | bt_wind::TaskStatus::FetchingMetadata
                    )
            })
            .collect();
        if active.is_empty() {
            let has_paused = self
                .tasks
                .iter()
                .any(|t| !t.finished && !t.queued && t.status.is_paused());
            taskbar.set_state(if has_paused {
                TASKBAR_PAUSED
            } else {
                TASKBAR_NOPROGRESS
            });
            return;
        }
        let total: u64 = active.iter().map(|t| t.total_bytes).sum();
        let done: u64 = active.iter().map(|t| t.progress_bytes).sum();
        if total > 0 {
            taskbar.set_state(TASKBAR_NORMAL);
            taskbar.set_progress(done.min(total), total);
        } else {
            taskbar.set_state(TASKBAR_INDETERMINATE);
        }
    }

    /// 把窗口位置与大小写入数据目录，供下次启动恢复。
    pub(crate) fn save_window_state(&self, ctx: &Context) {
        if self.preview_static {
            return;
        }
        let info = ctx.input(|i| i.viewport().clone());
        let (rect, inner) = (info.outer_rect, info.inner_rect);
        if let (Some(outer), Some(inner)) = (rect, inner) {
            if inner.width() >= 400.0
                && inner.height() >= 300.0
                && outer.min.x > -10000.0
                && outer.min.y > -10000.0
            {
                let state = bt_wind::WindowState {
                    width: inner.width(),
                    height: inner.height(),
                    x: outer.min.x,
                    y: outer.min.y,
                };
                state.save(self.engine.data_dir());
            }
        }
    }

    fn refresh_tasks(&mut self, force: bool) {
        let refresh_ms = if self.tasks.iter().any(|task| task.migrating) {
            80
        } else {
            300
        };
        if force || self.force_refresh || self.last_refresh.elapsed() >= Duration::from_millis(refresh_ms) {
            if force || self.force_refresh {
                self.engine.request_snapshot_refresh();
            }
            self.tasks = self.engine.cached_snapshot();
            self.traffic_snapshot = self.engine.traffic_snapshot();
            self.last_refresh = Instant::now();
            self.force_refresh = false;
            let existing: HashSet<String> =
                self.tasks.iter().map(|t| t.info_hash.clone()).collect();
            self.multi_selected.retain(|hash| existing.contains(hash));
            if let Some(hash) = self.selected_hash.as_deref() {
                if !existing.contains(hash) {
                    self.selected_hash = None;
                }
            }
            if let Some(target) = self.delete_dialog.as_ref() {
                if !existing.contains(&target.hash) {
                    self.delete_dialog = None;
                }
            }
            if let Some(target) = self.migrate_dialog.as_ref() {
                if !existing.contains(&target.hash) {
                    self.migrate_dialog = None;
                }
            }
            if let Some(target) = self.rename_dialog.as_ref() {
                if !existing.contains(&target.hash) {
                    self.rename_dialog = None;
                }
            }
            if let Some(target) = self.speed_dialog.as_ref() {
                if !existing.contains(&target.hash) {
                    self.speed_dialog = None;
                }
            }
            self.update_taskbar();
        }
    }

    /// 记录一个后台添加请求，并保存它对应的引擎任务编号。
    pub(crate) fn push_pending_job(&mut self, job_id: u64, label: impl Into<String>) {
        self.pending_job_ids.push(job_id);
        self.pending_labels.push(label.into());
    }

    /// 只移除与完成事件编号对应的提示；其它并发解析中的种子提示保持不动。
    pub(crate) fn complete_pending_job(&mut self, job_id: u64) {
        if let Some(index) = self.pending_job_ids.iter().position(|id| *id == job_id) {
            self.pending_job_ids.remove(index);
            if index < self.pending_labels.len() {
                self.pending_labels.remove(index);
            }
        }
    }

    pub(crate) fn handle_events(&mut self) {
        let events = self.engine.drain_events();
        for event in events {
            match event {
                EngineEvent::TaskAdded {
                    job_id,
                    info_hash,
                    name,
                    already_managed,
                } => {
                    self.complete_pending_job(job_id);
                    if already_managed {
                        self.toast(format!("“{name}” 已经在任务列表中"), ToastKind::Info);
                        self.selected_hash = Some(info_hash);
                    } else {
                        self.toast(format!("已添加任务：{name}"), ToastKind::Success);
                    }
                    self.force_refresh = true;
                }
                EngineEvent::AddFailed { job_id, message } => {
                    self.complete_pending_job(job_id);
                    self.toast(message, ToastKind::Error);
                }
                EngineEvent::TaskDeleted { info_hash } => {
                    if self.selected_hash.as_deref() == Some(info_hash.as_str()) {
                        self.selected_hash = None;
                    }
                    self.toast("任务已删除", ToastKind::Info);
                    self.force_refresh = true;
                }
                EngineEvent::ActionFailed { action, message } => {
                    self.toast(format!("{action}失败：{message}"), ToastKind::Error);
                }
                EngineEvent::Notice { message } => {
                    let completed_notice = message.starts_with("下载完成")
                        || message.starts_with("重新下载完成")
                        || message.starts_with("更新完成");
                    if completed_notice && self.engine.settings().notify_on_complete {
                        if let Some(tray) = &self.tray {
                            tray.notify("BT Wind · 下载完成", &message);
                        }
                    }
                    let kind = if message.starts_with("下载完成")
                        || message.starts_with("已迁移")
                        || message.starts_with("重新下载完成")
                        || message.starts_with("更新完成")
                        || (message.starts_with("校验完成")
                            && !message.contains("未通过")
                            && !message.contains("失败"))
                        || message.contains("已在所选位置")
                    {
                        ToastKind::Success
                    } else if message.contains("未通过校验")
                        || message.contains("校验失败")
                    {
                        ToastKind::Error
                    } else {
                        ToastKind::Info
                    };
                    self.toast(message, kind);
                    self.force_refresh = true;
                }
            }
        }
    }

    /// 拦截窗口关闭请求：按设置弹出退出确认、最小化到托盘或直接退出。
    fn handle_close_request(&mut self, ctx: &Context) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if !close_requested || self.exit_confirmed {
            return;
        }
        let settings = self.engine.settings();
        match settings.close_action {
            CloseAction::Exit => {
                self.save_window_state(ctx);
                self.engine.flush_traffic();
                if let Some(tray) = &self.tray {
                    tray.set_enabled(false);
                }
                self.tray = None;
                self.exit_confirmed = true;
            }
            CloseAction::MinimizeToTray if settings.tray_enabled && self.tray.is_some() => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.save_window_state(ctx);
                self.hidden_to_tray = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                ctx.request_repaint();
            }
            _ => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.exit_confirm = true;
                ctx.request_repaint();
            }
        }
    }

    /// 处理托盘图标点击“显示主窗口”与菜单“退出 BT Wind”。
    fn handle_tray_requests(&mut self, ctx: &Context) {
        if self.preview_static {
            return;
        }
        if self.tray.is_some() {
            // 托盘菜单的“显示主窗口 / 退出”通过原子标志传递，需要周期性唤醒事件循环。
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if bt_wind::win_shell::take_show_request() {
            self.hidden_to_tray = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if bt_wind::win_shell::take_exit_request() && !self.exit_confirmed {
            self.hidden_to_tray = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            self.exit_confirm = true;
        }
    }

    /// 用户取消退出：关闭确认框，应用继续运行。
    pub(crate) fn cancel_exit(&mut self) {
        self.exit_confirm = false;
    }

    /// 用户确认退出：保存窗口状态并落盘流量账本，再通知窗口关闭。
    pub(crate) fn confirm_exit(&mut self, ctx: &Context) {
        if self.exit_confirmed {
            return;
        }
        self.save_window_state(ctx);
        self.engine.flush_traffic();
        if let Some(tray) = &self.tray {
            tray.set_enabled(false);
        }
        self.exit_confirm = false;
        self.exit_confirmed = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// 本次新建任务实际使用的保存位置：未手动选择时跟随设置中的下载目录。
    pub(crate) fn effective_download_dir(&self) -> PathBuf {
        self.quick_target_dir
            .clone()
            .unwrap_or_else(|| self.engine.download_dir())
    }

    /// 打开目录选择器，设置快捷新建任务的保存位置；选回默认目录时恢复跟随设置。
    pub(crate) fn pick_quick_target_dir(&mut self) {
        let current = self.effective_download_dir();
        let mut picker = rfd::FileDialog::new().set_title("选择保存位置");
        if current.is_dir() {
            picker = picker.set_directory(&current);
        } else {
            let fallback = self.engine.download_dir();
            if fallback.is_dir() {
                picker = picker.set_directory(fallback);
            }
        }
        if let Some(folder) = picker.pick_folder() {
            if folder == self.engine.download_dir() {
                self.quick_target_dir = None;
            } else {
                self.quick_target_dir = Some(folder);
            }
        }
    }

    pub(crate) fn submit_quick_add(&mut self) {
        let text = self.quick_add.trim().to_string();
        if text.is_empty() {
            self.toast(
                "请先粘贴下载直链、磁力链接或输入 40 位特征码",
                ToastKind::Info,
            );
            return;
        }
        let is_http = is_http_link(&text);
        let is_magnet = text.starts_with("magnet:")
            || (text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()));
        if !is_http && !is_magnet {
            self.toast(
                "链接格式不正确：请输入 HTTP/HTTPS 下载直链、magnet 磁力链接或 40 位 BTv1 特征码",
                ToastKind::Error,
            );
            return;
        }

        let target = self.effective_download_dir();
        if let Err(err) = bt_wind::Settings::validate_download_dir(&target) {
            self.toast(format!("保存位置不可用：{err:#}"), ToastKind::Error);
            return;
        }

        self.quick_add.clear();
        self.page = Page::All;
        if is_http {
            let job_id = self.engine.add_http(text, target, false);
            self.push_pending_job(job_id, "正在获取下载信息");
        } else {
            let job_id = self.engine.add_magnet(text, target, false);
            self.push_pending_job(job_id, "正在解析磁力链接");
        }
        self.force_refresh = true;
    }

    pub(crate) fn pick_and_add_torrent(&mut self) {
        let target = self.effective_download_dir();
        if let Err(err) = bt_wind::Settings::validate_download_dir(&target) {
            self.toast(format!("保存位置不可用：{err:#}"), ToastKind::Error);
            return;
        }
        let start_dir = self.engine.download_dir();
        let picked = rfd::FileDialog::new()
            .set_title("选择 .torrent 种子文件（可多选）")
            .set_directory(&start_dir)
            .add_filter("BitTorrent 种子文件", &["torrent"])
            .pick_files();
        if let Some(paths) = picked {
            if !paths.is_empty() {
                self.enqueue_torrent_paths(&paths, target, false);
            }
        }
    }

    /// 把一批本地 `.torrent` 文件加入后台解析队列；非种子文件会被跳过并提示。
    pub(crate) fn enqueue_torrent_paths(
        &mut self,
        paths: &[PathBuf],
        target_dir: PathBuf,
        paused: bool,
    ) {
        let mut queued = 0usize;
        let mut skipped = 0usize;
        for path in paths {
            if !is_torrent_path(path) {
                skipped += 1;
                continue;
            }
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("未命名.torrent")
                .to_string();
            // 不在界面线程同步读盘/解析；交给引擎的多线程解析队列，批量选择时逐个入队。
            let job_id = self
                .engine
                .add_torrent_file(path.to_path_buf(), target_dir.clone(), paused);
            self.push_pending_job(job_id, format!("正在解析种子：{name}"));
            queued += 1;
        }
        if queued == 0 {
            self.toast(
                "仅支持 .torrent 种子文件；下载直链或磁力链接请粘贴到输入框",
                ToastKind::Error,
            );
            return;
        }
        if skipped > 0 {
            self.toast(
                format!("已加入 {queued} 个种子，忽略 {skipped} 个非 .torrent 文件"),
                ToastKind::Info,
            );
        }
        self.force_refresh = true;
    }

    pub(crate) fn enqueue_torrent_file(&mut self, path: &Path, target_dir: PathBuf, paused: bool) {
        self.enqueue_torrent_paths(std::slice::from_ref(&path.to_path_buf()), target_dir, paused);
    }

    pub(crate) fn open_add_dialog(&mut self, torrent_path: Option<PathBuf>) {
        match torrent_path {
            Some(path) => self.open_add_dialog_with_torrents(&[path]),
            None => self.open_add_dialog_with_torrents(&[]),
        }
    }

    pub(crate) fn open_add_dialog_with_torrents(&mut self, torrent_paths: &[PathBuf]) {
        let default_dir = self.engine.download_dir();
        let mut dialog = AddDialog::new(&default_dir);
        if let Some(custom) = self.quick_target_dir.as_ref() {
            dialog.target_dir = custom.to_string_lossy().to_string();
        }
        if !torrent_paths.is_empty() {
            if let Err(message) = dialog.set_torrent_files(torrent_paths) {
                self.toast(message, ToastKind::Error);
            }
        }
        self.add_dialog = Some(dialog);
    }

    pub(crate) fn confirm_add_dialog(&mut self) {
        let Some(mut dialog) = self.add_dialog.take() else {
            return;
        };

        let target_raw = dialog.target_dir.trim().to_string();
        let target_dir = if target_raw.is_empty() {
            self.engine.download_dir()
        } else {
            PathBuf::from(&target_raw)
        };
        if let Err(err) = bt_wind::Settings::validate_download_dir(&target_dir) {
            dialog.error = Some(format!("{err:#}"));
            self.add_dialog = Some(dialog);
            return;
        }

        match dialog.tab {
            AddTab::Magnet => {
                let text = dialog.magnet_text.trim().to_string();
                if text.is_empty() {
                    dialog.error = Some("请粘贴下载直链、磁力链接或输入 40 位特征码".to_string());
                    self.add_dialog = Some(dialog);
                    return;
                }
                let is_http = is_http_link(&text);
                let is_magnet = text.starts_with("magnet:")
                    || (text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit()));
                if !is_http && !is_magnet {
                    dialog.error = Some(
                        "请输入 HTTP/HTTPS 下载链接、magnet 磁力链接或 40 位 BTv1 特征码"
                            .to_string(),
                    );
                    self.add_dialog = Some(dialog);
                    return;
                }
                self.page = Page::All;
                if is_http {
                    let job_id = self.engine.add_http(text, target_dir, !dialog.start_now);
                    self.push_pending_job(job_id, "正在获取下载信息");
                } else {
                    let job_id = self.engine.add_magnet(text, target_dir, !dialog.start_now);
                    self.push_pending_job(job_id, "正在解析磁力链接");
                }
            }
            AddTab::Torrent => {
                if dialog.torrent_batch.len() > 1 {
                    // 一次选择多个种子：按文件路径全部交给后台解析队列，并沿用统一的保存位置与开始方式。
                    let paths: Vec<PathBuf> = dialog.torrent_batch.drain(..).map(|item| item.path).collect();
                    self.page = Page::All;
                    self.enqueue_torrent_paths(&paths, target_dir, !dialog.start_now);
                } else {
                    let only_files = match dialog.only_files() {
                        Ok(list) => list,
                        Err(message) => {
                            dialog.error = Some(message);
                            self.add_dialog = Some(dialog);
                            return;
                        }
                    };
                    let Some(bytes) = dialog.torrent_bytes.take() else {
                        dialog.error = Some("请先选择一个 .torrent 种子文件".to_string());
                        self.add_dialog = Some(dialog);
                        return;
                    };
                    let name = dialog
                        .torrent_name
                        .clone()
                        .unwrap_or_else(|| "种子文件".to_string());
                    self.page = Page::All;
                    let job_id = self.engine.add_torrent_with_files(bytes, target_dir, !dialog.start_now, only_files);
                    self.push_pending_job(job_id, format!("正在解析种子：{name}"));
                }
            }
        }
        self.force_refresh = true;
    }

    pub(crate) fn request_delete(&mut self, task: &TaskView) {
        self.delete_dialog = Some(DeleteDialog {
            hash: task.info_hash.clone(),
            name: task.name.clone(),
            delete_files: false,
        });
    }

    pub(crate) fn confirm_delete_dialog(&mut self) {
        let Some(dialog) = self.delete_dialog.take() else {
            return;
        };
        self.engine.delete_task(dialog.hash, dialog.delete_files);
    }

    pub(crate) fn open_migrate_dialog(&mut self, task: &TaskView) {
        let default_dir = self.engine.download_dir();
        self.migrate_dialog = Some(MigrateDialog {
            hash: task.info_hash.clone(),
            name: task.name.clone(),
            source_path: task.content_path.clone(),
            target_dir: default_dir.to_string_lossy().to_string(),
            default_dir,
            error: None,
        });
    }

    pub(crate) fn confirm_migrate_dialog(&mut self) {
        let Some(mut dialog) = self.migrate_dialog.take() else {
            return;
        };
        let target_raw = dialog.target_dir.trim().to_string();
        let target_dir = if target_raw.is_empty() {
            dialog.default_dir.clone()
        } else {
            PathBuf::from(&target_raw)
        };
        if let Err(err) = bt_wind::Settings::validate_download_dir(&target_dir) {
            dialog.error = Some(format!("{err:#}"));
            self.migrate_dialog = Some(dialog);
            return;
        }
        self.engine.migrate_task(dialog.hash, target_dir);
        self.force_refresh = true;
        self.toast("已开始迁移位置，请稍候…", ToastKind::Info);
    }

    pub(crate) fn open_task_folder(&mut self, task: &TaskView) {
        if task.migrating {
            self.toast("正在迁移位置，请稍候…", ToastKind::Info);
            return;
        }
        let target = if task.content_path.exists() {
            task.content_path.clone()
        } else {
            let mut fallback = task.content_path.parent();
            let mut chosen = None;
            while let Some(path) = fallback {
                if path.exists() {
                    chosen = Some(path.to_path_buf());
                    break;
                }
                fallback = path.parent();
            }
            chosen.unwrap_or_else(|| self.engine.download_dir())
        };
        if target.is_file() {
            reveal_in_file_manager(&target);
        } else {
            open_in_file_manager(&target);
        }
    }

    pub(crate) fn handle_shortcuts(&mut self, ctx: &Context) {
        let (new_task, escape) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(Key::N),
                i.key_pressed(Key::Escape),
            )
        });
        if new_task
            && !self.exit_confirm
            && self.add_dialog.is_none()
            && self.delete_dialog.is_none()
            && self.migrate_dialog.is_none()
            && self.rename_dialog.is_none()
            && self.speed_dialog.is_none()
            && !self.batch_delete_confirm
        {
            self.open_add_dialog(None);
        }
        if escape {
            if self.exit_confirm {
                self.cancel_exit();
            } else if self.rename_dialog.is_some() {
                self.rename_dialog = None;
            } else if self.speed_dialog.is_some() {
                self.speed_dialog = None;
            } else if self.batch_delete_confirm {
                self.batch_delete_confirm = false;
            } else if self.add_dialog.is_some() {
                self.add_dialog = None;
            } else if self.delete_dialog.is_some() {
                self.delete_dialog = None;
            } else if self.migrate_dialog.is_some() {
                self.migrate_dialog = None;
            } else if self.multi_select_mode {
                self.multi_select_mode = false;
                self.multi_selected.clear();
            } else if self.selected_hash.is_some() {
                self.selected_hash = None;
            } else if matches!(self.page, Page::Settings | Page::Traffic) {
                self.navigate_to(Page::All);
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &Context) {
        let dropped: Vec<egui::DroppedFileHandle> = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty()
            || self.exit_confirm
            || self.delete_dialog.is_some()
            || self.migrate_dialog.is_some()
            || self.rename_dialog.is_some()
            || self.speed_dialog.is_some()
            || self.batch_delete_confirm
        {
            return;
        }
        let mut torrents: Vec<PathBuf> = Vec::new();
        let mut has_non_torrent = false;
        for file in dropped {
            let path = file.path().to_path_buf();
            if is_torrent_path(&path) {
                torrents.push(path);
            } else {
                has_non_torrent = true;
            }
        }
        if has_non_torrent {
            self.toast(
                "仅支持拖入 .torrent 种子文件；下载直链或磁力链接请粘贴到输入框",
                ToastKind::Info,
            );
        }
        if torrents.is_empty() {
            return;
        }
        if let Some(dialog) = self.add_dialog.as_mut() {
            if let Err(message) = dialog.set_torrent_files(&torrents) {
                self.toast(message, ToastKind::Error);
            }
            return;
        }
        let target = self.effective_download_dir();
        if let Err(err) = bt_wind::Settings::validate_download_dir(&target) {
            self.toast(format!("保存位置不可用：{err:#}"), ToastKind::Error);
            return;
        }
        self.enqueue_torrent_paths(&torrents, target, false);
    }

    /// 处理单个被拖入窗口的文件路径。
    pub(crate) fn handle_dropped_path(&mut self, path: &Path) {
        if is_torrent_path(path) {
            if let Some(dialog) = self.add_dialog.as_mut() {
                if let Err(message) = dialog.set_torrent_files(std::slice::from_ref(&path.to_path_buf())) {
                    self.toast(message, ToastKind::Error);
                }
            } else {
                let target = self.effective_download_dir();
                if let Err(err) = bt_wind::Settings::validate_download_dir(&target) {
                    self.toast(format!("保存位置不可用：{err:#}"), ToastKind::Error);
                    return;
                }
                self.enqueue_torrent_file(path, target, false);
            }
        } else {
            self.toast(
                "仅支持拖入 .torrent 种子文件；下载直链或磁力链接请粘贴到输入框",
                ToastKind::Info,
            );
        }
    }

    fn show_drop_overlay(&self, ctx: &Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        #[cfg(debug_assertions)]
        let hovering = hovering || self.preview_drop_overlay;
        if !hovering {
            return;
        }
        let screen = ctx.content_rect();
        egui::Area::new(egui::Id::unique("drop_overlay"))
            .order(egui::Order::Tooltip)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_clip_rect(screen);
                let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(rect, 0, Color32::from_rgba_unmultiplied(11, 20, 38, 190));
                let inset = rect.shrink(34.0);
                painter.rect_filled(inset, 24, Color32::from_rgba_unmultiplied(43, 110, 255, 28));
                painter.rect_stroke(
                    inset,
                    24,
                    egui::Stroke::new(2.0, theme::SIDEBAR_ACCENT()),
                    egui::StrokeKind::Inside,
                );
                let icon_rect = egui::Rect::from_center_size(
                    egui::pos2(inset.center().x, inset.center().y - 44.0),
                    egui::vec2(56.0, 56.0),
                );
                painter.rect_filled(icon_rect, 18, theme::PRIMARY());
                super::icons::paint(
                    painter,
                    icon_rect.shrink(15.0),
                    super::icons::Icon::Upload,
                    Color32::WHITE,
                    2.0,
                );
                painter.text(
                    egui::pos2(inset.center().x, inset.center().y + 34.0),
                    egui::Align2::CENTER_CENTER,
                    "松开鼠标，添加 .torrent 种子",
                    theme::bold_font(22.0),
                    Color32::WHITE,
                );
                painter.text(
                    egui::pos2(inset.center().x, inset.center().y + 68.0),
                    egui::Align2::CENTER_CENTER,
                    "支持一次拖入多个种子文件，将保存到当前保存位置并立即开始",
                    theme::font(14.0),
                    Color32::from_rgb(196, 209, 232),
                );
            });
    }

    /// 顶栏：标题、搜索框与“新建下载”。
    pub(crate) fn show_page_header(&mut self, ui: &mut Ui) {
        let page = self.page;
        let title = page.title();
        let subtitle = page.subtitle();
        let width = ui.available_width();

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 3.0);
                ui.label(theme::bold(title, 26.0, theme::TEXT()));
                // 详情面板打开或窗口较窄时隐藏副标题，避免挤压搜索框与操作按钮。
                if width >= 640.0 {
                    ui.label(theme::text(subtitle, 13.0, theme::TEXT_SUB()));
                }
            });

            if !matches!(page, Page::Settings | Page::Traffic) {
                let search_w = if width >= 860.0 { 206.0 } else { 156.0 };
                let new_w = 122.0;
                let needed = search_w + new_w + 12.0;
                let spacer = (ui.available_width() - needed).max(8.0);
                ui.add_space(spacer);

                // 搜索框（图标 + 透明输入框）
                let (search_rect, _) =
                    ui.allocate_exact_size(egui::vec2(search_w, 38.0), egui::Sense::hover());
                ui.painter().rect_filled(search_rect, 10, theme::SURFACE());
                ui.painter().rect_stroke(
                    search_rect,
                    10,
                    egui::Stroke::new(1.0, theme::BORDER()),
                    egui::StrokeKind::Inside,
                );
                super::icons::paint(
                    ui.painter(),
                    egui::Rect::from_center_size(
                        egui::pos2(search_rect.left() + 19.0, search_rect.center().y),
                        egui::vec2(15.0, 15.0),
                    ),
                    super::icons::Icon::Search,
                    theme::TEXT_MUTED(),
                    1.7,
                );
                let search_id = ui.scope_id().with("header_search");
                let search_area = egui::Rect::from_min_max(
                    egui::pos2(search_rect.left() + 32.0, search_rect.top()),
                    egui::pos2(search_rect.right() - 10.0, search_rect.bottom()),
                );
                let resp = super::widgets::singleline_at(
                    ui,
                    search_area,
                    &mut self.search,
                    "搜索任务",
                    search_id,
                    13.5,
                );
                if resp.has_focus() {
                    ui.painter().rect_stroke(
                        search_rect,
                        10,
                        egui::Stroke::new(1.5, theme::PRIMARY()),
                        egui::StrokeKind::Inside,
                    );
                }

                ui.add_space(4.0);
                let (btn_rect, _) =
                    ui.allocate_exact_size(egui::vec2(new_w, 38.0), egui::Sense::hover());
                let btn_id = ui.scope_id().with("header_new_task");
                let clicked = super::widgets::button_at(
                    ui,
                    btn_rect,
                    btn_id,
                    "新建下载",
                    Some(super::icons::Icon::Plus),
                    super::widgets::ButtonKind::Primary,
                    true,
                )
                .on_hover_text("添加下载直链、磁力链接或 .torrent 文件（Ctrl+N）")
                .clicked();
                if clicked {
                    self.open_add_dialog(None);
                }
            }
        });
    }

    /// 在窗口最上层绘制 Toast。
    pub(crate) fn show_toast(&mut self, ctx: &Context) {
        let Some(toast) = self.toast.as_ref() else {
            return;
        };
        let (accent, icon) = match toast.kind {
            ToastKind::Success => (theme::TEAL(), super::icons::Icon::CheckCircle),
            ToastKind::Error => (Color32::from_rgb(255, 122, 126), super::icons::Icon::Alert),
            ToastKind::Info => (Color32::from_rgb(122, 170, 255), super::icons::Icon::Info),
        };
        let message = toast.message.clone();
        egui::Area::new(egui::Id::unique("toast_area"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-22.0, -20.0])
            .interactable(false)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(18, 30, 52, 246))
                    .corner_radius(12)
                    .inner_margin(Margin::symmetric(14, 11))
                    .shadow(egui::Shadow {
                        offset: [0, 8],
                        blur: 28,
                        spread: 0,
                        color: Color32::from_black_alpha(55),
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(430.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 9.0;
                            let (icon_rect, _) =
                                ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                            super::icons::paint(ui.painter(), icon_rect, icon, accent, 1.8);
                            ui.add(
                                egui::Label::new(theme::text(message, 13.5, Color32::WHITE))
                                    .wrap(),
                            );
                        });
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

impl BtWindApp {
    /// 绘制整个应用界面（一帧）。脱离 eframe 也能在测试中直接驱动。
    pub(crate) fn show_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        static PROFILE_FIRST_FRAME: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        let first_frame = !PROFILE_FIRST_FRAME.swap(true, std::sync::atomic::Ordering::Relaxed);
        if first_frame {
            bt_wind::util::startup_profile("ui.first_frame.start");
        }

        if let Some(dark) = self.pending_theme.take() {
            theme::apply(&ctx, dark);
        }
        self.handle_close_request(&ctx);
        self.handle_tray_requests(&ctx);
        self.handle_shortcuts(&ctx);
        self.handle_dropped_files(&ctx);
        if !self.preview_static {
            self.handle_events();
            self.refresh_tasks(false);
            if self
                .toast
                .as_ref()
                .is_some_and(|toast| toast.created.elapsed() >= toast.duration)
            {
                self.toast = None;
            }
        }

        egui::Panel::left("sidebar")
            .exact_size(theme::SIDEBAR_W)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(theme::SIDEBAR_BG())
                    .inner_margin(Margin::same(0)),
            )
            .show(ui, |ui| {
                self.show_sidebar(ui);
            });

        let show_details = !matches!(self.page, Page::Settings | Page::Traffic)
            && self.selected_task().is_some();
        if show_details {
            egui::Panel::right("details_panel")
                .exact_size(theme::DETAILS_W)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(theme::SURFACE())
                        .inner_margin(Margin::same(0)),
                )
                .show(ui, |ui| {
                    self.show_details_panel(ui);
                });
        }

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(theme::BG())
                    .inner_margin(Margin::same(0)),
            )
            .show(ui, |ui| {
                match self.page {
                    Page::Settings => self.show_settings_page(ui),
                    Page::Traffic => self.show_traffic_page(ui),
                    _ => self.show_tasks_page(ui),
                }
            });

        self.show_add_dialog(&ctx);
        self.show_delete_dialog(&ctx);
        self.show_migrate_dialog(&ctx);
        self.show_rename_dialog(&ctx);
        self.show_speed_dialog(&ctx);
        self.show_batch_delete_dialog(&ctx);
        self.show_exit_dialog(&ctx);
        self.show_toast(&ctx);
        self.show_drop_overlay(&ctx);

        // 有任务在下载、迁移或后台解析时提高刷新率，让进度高光与旋转图标更顺滑。
        let busy = self.active_count() > 0
            || !self.pending_labels.is_empty()
            || self.tasks.iter().any(|task| task.migrating);
        let interval = if busy { 80 } else { 250 };
        ctx.request_repaint_after(Duration::from_millis(interval));
        if first_frame {
            bt_wind::util::startup_profile("ui.first_frame.end");
        }
    }
}

impl eframe::App for BtWindApp {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if !self.taskbar_attached {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = frame.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    self.taskbar = bt_wind::win_shell::TaskbarProgress::attach(win32.hwnd.get() as isize);
                    self.taskbar_attached = true;
                }
            }
        }
        #[cfg(not(windows))]
        {
            self.taskbar_attached = true;
        }
        let _ = frame;
        self.show_ui(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG().to_normalized_gamma_f32()
    }
}

impl Drop for BtWindApp {
    fn drop(&mut self) {
        if let Some(tray) = &self.tray {
            tray.set_enabled(false);
        }
    }
}

pub fn is_torrent_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"))
}

/// 判断输入是否为 HTTP/HTTPS 普通下载直链（忽略大小写与首尾空白）。
pub fn is_http_link(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub fn read_torrent_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    bt_wind::torrent_queue::read_torrent_file(path)
}

pub fn open_in_file_manager(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

/// 打开所在文件夹并选中指定文件（用于 HTTP 直链的单个文件）。
pub fn reveal_in_file_manager(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut select_arg = std::ffi::OsString::from("/select,");
        select_arg.push(path.as_os_str());
        let _ = std::process::Command::new("explorer")
            .arg(select_arg)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(parent) = path.parent() {
            open_in_file_manager(parent);
        }
    }
}