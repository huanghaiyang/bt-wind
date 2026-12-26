use anyhow::{Context, Result, bail};
use directories::{BaseDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub const APP_NAME: &str = "BT Wind";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MAX_LIMIT_KIB: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    /// 关闭窗口时弹出退出确认（与原地解释一致）。
    Ask,
    /// 关闭窗口时最小化到系统托盘。
    MinimizeToTray,
    /// 关闭窗口时直接退出。
    Exit,
}

/// 任务列表排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskSort {
    /// 手动拖拽顺序（默认）。
    Manual,
    /// 按添加时间（任务编号）排序。
    AddedTime,
    /// 按任务名称排序。
    Name,
    /// 按下载进度排序。
    Progress,
    /// 按实时下载速度排序。
    DownloadSpeed,
    /// 按文件总大小排序。
    TotalSize,
    /// 按任务状态排序：下载中 / 校验中 / 排队中 / 已暂停 / 出错 / 已完成。
    Status,
}

impl Default for TaskSort {
    fn default() -> Self {
        Self::Manual
    }
}

impl TaskSort {
    pub const ALL: [TaskSort; 7] = [
        TaskSort::Manual,
        TaskSort::AddedTime,
        TaskSort::Name,
        TaskSort::Progress,
        TaskSort::DownloadSpeed,
        TaskSort::TotalSize,
        TaskSort::Status,
    ];

    /// 下拉菜单里的完整名称。
    pub fn label(self) -> &'static str {
        match self {
            TaskSort::Manual => "手动排序",
            TaskSort::AddedTime => "添加时间",
            TaskSort::Name => "任务名称",
            TaskSort::Progress => "下载进度",
            TaskSort::DownloadSpeed => "下载速度",
            TaskSort::TotalSize => "文件大小",
            TaskSort::Status => "任务状态",
        }
    }

    /// 排序按钮上的简短名称。
    pub fn button_label(self) -> &'static str {
        match self {
            TaskSort::Manual => "手动",
            TaskSort::AddedTime => "时间",
            TaskSort::Name => "名称",
            TaskSort::Progress => "进度",
            TaskSort::DownloadSpeed => "速度",
            TaskSort::TotalSize => "大小",
            TaskSort::Status => "状态",
        }
    }

    /// 首次选择该排序方式时的默认方向（true 为降序）。
    pub fn default_desc(self) -> bool {
        match self {
            TaskSort::Manual | TaskSort::Name | TaskSort::Status => false,
            TaskSort::AddedTime | TaskSort::Progress | TaskSort::DownloadSpeed | TaskSort::TotalSize => true,
        }
    }

    /// 当前方向的中文说明。
    pub fn order_label(self, desc: bool) -> &'static str {
        match self {
            TaskSort::Manual => "",
            TaskSort::Name => {
                if desc {
                    "Z → A"
                } else {
                    "A → Z"
                }
            }
            TaskSort::Status => {
                if desc {
                    "倒序"
                } else {
                    "正序"
                }
            }
            _ => {
                if desc {
                    "从高到低"
                } else {
                    "从低到高"
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// 跟随系统 / 环境变量代理。
    System,
    /// 直连，不使用代理。
    Direct,
    /// 手动填写 HTTP / SOCKS5 地址。
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterComplete {
    None,
    Shutdown,
    Sleep,
    OpenFolder,
    OpenFile,
}

impl AfterComplete {
    pub fn label(self) -> &'static str {
        match self {
            AfterComplete::None => "不执行操作",
            AfterComplete::Shutdown => "关机",
            AfterComplete::Sleep => "休眠",
            AfterComplete::OpenFolder => "打开所在文件夹",
            AfterComplete::OpenFile => "打开下载的文件",
        }
    }
}

/// 应用设置。所有字段都有默认值，后续版本增加字段时可兼容旧配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 新任务的默认保存目录。
    pub download_dir: PathBuf,
    /// 全局限速，单位 KiB/s；0 表示不限速。
    pub download_limit_kib: u64,
    pub upload_limit_kib: u64,
    /// BT 监听端口；0 表示自动分配。修改后需重启应用。
    pub listen_port: u16,
    /// 是否启用 DHT。修改后需重启应用。
    pub dht_enabled: bool,
    /// 下载完成后自动暂停，不再上传做种。
    pub stop_seeding: bool,
    /// HTTP 多连接分段下载的连接数，1 表示单连接。
    pub http_connections: u64,
    /// 同时进行的下载任务数量上限；0 表示不限制（其余任务进入队列，自动依次开始）。
    pub max_concurrent_downloads: u64,
    /// 关闭主窗口时的行为。
    pub close_action: CloseAction,
    /// 是否显示系统托盘图标。
    pub tray_enabled: bool,
    /// HTTP 代理模式。
    pub proxy_mode: ProxyMode,
    /// 手动代理地址，例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080。
    pub proxy_url: String,
    /// 自定义 User-Agent（留空使用 BT Wind 默认 UA）。
    pub custom_user_agent: String,
    /// 自定义 Referer（留空不附加）。
    pub custom_referer: String,
    /// 自定义 Cookie（留空不附加）。
    pub custom_cookie: String,
    /// 读取超时（秒）：超过该时间没有收到新数据则判定超时并重试。
    pub timeout_secs: u64,
    /// 网络错误自动重试次数；0 表示不重试。
    pub max_retries: u64,
    /// 做种分享率上限；0 表示不限制。
    pub seed_ratio_limit: f64,
    /// 做种时长上限（分钟）；0 表示不限制。
    pub seed_time_limit_minutes: u64,
    /// 全部下载完成后的动作，默认不执行。
    pub after_complete: AfterComplete,
    /// 定时限速开关。
    pub schedule_enabled: bool,
    /// 定时限速开始时间（HH:MM）。
    pub schedule_start: String,
    /// 定时限速结束时间（HH:MM），支持跨午夜。
    pub schedule_end: String,
    pub schedule_download_limit_kib: u64,
    pub schedule_upload_limit_kib: u64,
    /// 界面主题。
    pub theme: ThemeMode,
    /// 用户拖拽排序后的任务顺序（info_hash 列表）。
    pub task_order: Vec<String>,
    /// 任务列表当前排序方式。
    pub task_sort: TaskSort,
    /// 任务列表排序方向：true 为降序。
    pub task_sort_desc: bool,
    /// 已完成任务完成后是否弹出系统通知。
    pub notify_on_complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            download_limit_kib: 0,
            upload_limit_kib: 0,
            listen_port: 0,
            dht_enabled: true,
            stop_seeding: true,
            http_connections: 4,
            max_concurrent_downloads: 3,
            close_action: CloseAction::Ask,
            tray_enabled: true,
            proxy_mode: ProxyMode::System,
            proxy_url: String::new(),
            custom_user_agent: String::new(),
            custom_referer: String::new(),
            custom_cookie: String::new(),
            timeout_secs: 90,
            max_retries: 3,
            seed_ratio_limit: 0.0,
            seed_time_limit_minutes: 0,
            after_complete: AfterComplete::None,
            schedule_enabled: false,
            schedule_start: "00:00".to_string(),
            schedule_end: "08:00".to_string(),
            schedule_download_limit_kib: 0,
            schedule_upload_limit_kib: 0,
            theme: ThemeMode::Light,
            task_order: Vec::new(),
            task_sort: TaskSort::Manual,
            task_sort_desc: false,
            notify_on_complete: true,
        }
    }
}

impl Settings {
    pub fn load(data_dir: &Path) -> Self {
        let path = settings_path(data_dir);
        let mut settings = fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
            .unwrap_or_default();
        settings.normalize();
        settings
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        fs::create_dir_all(data_dir)
            .with_context(|| format!("无法创建数据目录 {}", data_dir.display()))?;
        let text = serde_json::to_string_pretty(self).context("序列化设置失败")?;
        fs::write(settings_path(data_dir), text).context("写入设置文件失败")
    }

    pub fn normalize(&mut self) {
        self.download_limit_kib = self.download_limit_kib.min(MAX_LIMIT_KIB);
        self.upload_limit_kib = self.upload_limit_kib.min(MAX_LIMIT_KIB);
        self.http_connections = self.http_connections.clamp(1, 16);
        self.max_concurrent_downloads = self.max_concurrent_downloads.min(64);
        self.timeout_secs = self.timeout_secs.clamp(10, 600);
        self.max_retries = self.max_retries.min(10);
        if !self.seed_ratio_limit.is_finite() || self.seed_ratio_limit < 0.0 {
            self.seed_ratio_limit = 0.0;
        }
        self.seed_ratio_limit = self.seed_ratio_limit.min(1000.0);
        self.seed_time_limit_minutes = self.seed_time_limit_minutes.min(60 * 24 * 365);
        self.schedule_download_limit_kib = self.schedule_download_limit_kib.min(MAX_LIMIT_KIB);
        self.schedule_upload_limit_kib = self.schedule_upload_limit_kib.min(MAX_LIMIT_KIB);
        if !valid_clock(&self.schedule_start) {
            self.schedule_start = "00:00".to_string();
        }
        if !valid_clock(&self.schedule_end) {
            self.schedule_end = "08:00".to_string();
        }
        // 去重并限制任务排序列表长度，避免配置文件被异常写大。
        let mut seen = std::collections::HashSet::new();
        self.task_order.retain(|hash| !hash.is_empty() && seen.insert(hash.clone()));
        self.task_order.truncate(2000);
        if self.task_sort == TaskSort::Manual {
            self.task_sort_desc = false;
        }
        self.proxy_url = self.proxy_url.trim().to_string();
    }

    /// 当前时刻生效的全局限速（考虑定时限速），返回 (下载 KiB/s, 上传 KiB/s)。
    pub fn effective_limits(&self) -> (u64, u64) {
        if self.schedule_enabled && self.in_schedule_window() {
            (
                self.schedule_download_limit_kib,
                self.schedule_upload_limit_kib,
            )
        } else {
            (self.download_limit_kib, self.upload_limit_kib)
        }
    }

    pub fn in_schedule_window(&self) -> bool {
        let (Some(start), Some(end)) = (
            parse_clock_minutes(&self.schedule_start),
            parse_clock_minutes(&self.schedule_end),
        ) else {
            return false;
        };
        let now = chrono::Local::now();
        let (hour, minute) = {
            use chrono::Timelike;
            (now.hour(), now.minute())
        };
        let minutes = hour * 60 + minute;
        if start == end {
            return true;
        }
        if start < end {
            minutes >= start && minutes < end
        } else {
            minutes >= start || minutes < end
        }
    }

    /// 校验并创建下载目录；成功后返回规范化后的绝对路径。
    pub fn validate_download_dir(dir: &Path) -> Result<PathBuf> {
        let raw = dir.to_string_lossy();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("下载目录不能为空");
        }
        let mut path = PathBuf::from(trimmed);
        if path.is_relative() {
            path = env::current_dir()
                .context("无法获取当前目录")?
                .join(path);
        }
        fs::create_dir_all(&path)
            .with_context(|| format!("无法创建下载目录 {}", path.display()))?;
        let meta = fs::metadata(&path)
            .with_context(|| format!("无法访问下载目录 {}", path.display()))?;
        if !meta.is_dir() {
            bail!("下载路径不是文件夹：{}", path.display());
        }
        Ok(path)
    }
}

fn valid_clock(text: &str) -> bool {
    parse_clock_minutes(text).is_some()
}

fn parse_clock_minutes(text: &str) -> Option<u32> {
    let (hour, minute) = text.trim().split_once(':')?;
    let hour: u32 = hour.parse().ok()?;
    let minute: u32 = minute.parse().ok()?;
    if hour < 24 && minute < 60 {
        Some(hour * 60 + minute)
    } else {
        None
    }
}

/// 保存窗口位置与大小，下次启动时恢复。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    pub x: f32,
    pub y: f32,
}

impl WindowState {
    pub fn load(data_dir: &Path) -> Option<Self> {
        let text = fs::read_to_string(window_state_path(data_dir)).ok()?;
        let state: WindowState = serde_json::from_str(&text).ok()?;
        if !state.width.is_finite()
            || !state.height.is_finite()
            || !state.x.is_finite()
            || !state.y.is_finite()
        {
            return None;
        }
        Some(Self {
            width: state.width.clamp(900.0, 6000.0),
            height: state.height.clamp(600.0, 4000.0),
            x: state.x.clamp(-20000.0, 20000.0),
            y: state.y.clamp(-20000.0, 20000.0),
        })
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::write(window_state_path(data_dir), text);
        }
    }
}

/// 数据目录下的引擎持久化目录（任务列表、断点信息）。
pub fn session_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("session")
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
}

pub fn window_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window.json")
}

/// 应用数据目录。可用 `BT_WIND_DATA_DIR` 覆盖，便于便携使用或测试。
pub fn default_data_dir() -> PathBuf {
    if let Some(custom) = env::var_os("BT_WIND_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join(APP_NAME);
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(APP_NAME);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("bt-wind");
        }
        if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("bt-wind");
        }
    }

    BaseDirs::new()
        .map(|d| d.data_dir().join(APP_NAME))
        .unwrap_or_else(|| PathBuf::from(".bt-wind"))
}

/// 默认下载目录：系统“下载”目录下的 BT Wind 文件夹。
/// 可用 `BT_WIND_DOWNLOAD_DIR` 覆盖默认值（已保存的设置优先）。
pub fn default_download_dir() -> PathBuf {
    if let Some(custom) = env::var_os("BT_WIND_DOWNLOAD_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(custom);
    }
    if let Some(user_dirs) = UserDirs::new() {
        if let Some(downloads) = user_dirs.download_dir() {
            return downloads.join(APP_NAME);
        }
        return user_dirs.home_dir().join("Downloads").join(APP_NAME);
    }
    default_data_dir().join("downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(name: &str) -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn settings_round_trip() {
        let root = test_root("round-trip");
        let mut s = Settings::default();
        s.download_dir = root.join("下载");
        s.download_limit_kib = 2048;
        s.upload_limit_kib = 128;
        s.listen_port = 6881;
        s.dht_enabled = false;
        s.stop_seeding = false;
        s.http_connections = 8;
        s.max_concurrent_downloads = 2;
        s.close_action = CloseAction::MinimizeToTray;
        s.proxy_mode = ProxyMode::Manual;
        s.proxy_url = "socks5://127.0.0.1:1080".to_string();
        s.after_complete = AfterComplete::OpenFolder;
        s.schedule_enabled = true;
        s.schedule_start = "01:30".to_string();
        s.seed_ratio_limit = 1.5;
        s.theme = ThemeMode::Dark;
        s.task_order = vec!["aa".to_string(), "bb".to_string(), "aa".to_string()];
        s.task_sort = TaskSort::Progress;
        s.task_sort_desc = true;
        s.normalize();
        assert_eq!(s.task_order, vec!["aa", "bb"]);
        s.save(&root).unwrap();

        let loaded = Settings::load(&root);
        assert_eq!(loaded, s);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupted_settings_fall_back_to_defaults() {
        let root = test_root("corrupt");
        fs::write(settings_path(&root), "{ not json").unwrap();
        let loaded = Settings::load(&root);
        assert_eq!(loaded.download_limit_kib, 0);
        assert!(loaded.dht_enabled);
        assert!(loaded.stop_seeding);
        assert_eq!(loaded.http_connections, 4);
        assert_eq!(loaded.max_concurrent_downloads, 3);
        assert_eq!(loaded.after_complete, AfterComplete::None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_settings_without_new_fields_load_with_defaults() {
        let root = test_root("legacy");
        let legacy = serde_json::json!({
            "download_dir": root.join("dl"),
            "download_limit_kib": 100,
            "upload_limit_kib": 0,
            "listen_port": 0,
            "dht_enabled": true,
            "stop_seeding": true
        });
        fs::write(settings_path(&root), legacy.to_string()).unwrap();
        let loaded = Settings::load(&root);
        assert_eq!(loaded.download_limit_kib, 100);
        assert_eq!(loaded.http_connections, 4);
        assert_eq!(loaded.theme, ThemeMode::Light);
        assert_eq!(loaded.close_action, CloseAction::Ask);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn schedule_window_supports_midnight_wrap() {
        let mut s = Settings::default();
        // 构造一个一定包含当前时间的区间：开始时间取当前时刻前一分钟、结束取后一分钟。
        let now = chrono::Local::now();
        let start = now - chrono::Duration::minutes(2);
        let end = now + chrono::Duration::minutes(2);
        s.schedule_enabled = true;
        s.schedule_start = start.format("%H:%M").to_string();
        s.schedule_end = end.format("%H:%M").to_string();
        s.schedule_download_limit_kib = 123;
        s.schedule_upload_limit_kib = 45;
        assert!(s.in_schedule_window());
        assert_eq!(s.effective_limits(), (123, 45));
        s.schedule_enabled = false;
        s.download_limit_kib = 900;
        assert_eq!(s.effective_limits(), (900, 0));
        // 明显不在窗口内的区间。
        s.schedule_enabled = true;
        let opposite = (now + chrono::Duration::hours(12)).format("%H:%M").to_string();
        s.schedule_start = opposite.clone();
        s.schedule_end = opposite;
        // start == end 视为全天生效，改为一个 1 分钟窗口避开当前时刻。
        let far = (now + chrono::Duration::hours(6)).format("%H:%M").to_string();
        let far_end = (now + chrono::Duration::hours(6) + chrono::Duration::minutes(1))
            .format("%H:%M")
            .to_string();
        s.schedule_start = far;
        s.schedule_end = far_end;
        assert!(!s.in_schedule_window());
    }

    #[test]
    fn window_state_round_trip_and_clamps() {
        let root = test_root("window");
        assert!(WindowState::load(&root).is_none());
        let state = WindowState {
            width: 1280.0,
            height: 820.0,
            x: 120.0,
            y: 80.0,
        };
        state.save(&root);
        assert_eq!(WindowState::load(&root), Some(state));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_download_directory() {
        let root = test_root("validate");
        let file = root.join("not-a-dir");
        fs::write(&file, "x").unwrap();
        assert!(Settings::validate_download_dir(&file).is_err());
        assert!(Settings::validate_download_dir(Path::new("  ")).is_err());

        let dir = root.join("新建目录");
        let out = Settings::validate_download_dir(&dir).unwrap();
        assert_eq!(out, dir);
        assert!(dir.is_dir());
        let _ = fs::remove_dir_all(&root);
    }
}