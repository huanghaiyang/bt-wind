use crate::{
    http::{HttpManager, add_http_task},
    settings::{Settings, TaskSort, session_dir},
    torrent_queue::{
        ParsedTorrent, parse_torrent_bytes, parse_worker_count, read_torrent_file,
    },
    traffic::{TrafficSnapshot, TrafficStore},
    util::{
        format_error_with_busy_hint, kib_to_bps_limit, move_path_blocking,
        move_path_blocking_with_progress, remove_path_blocking, unix_now,
    },
};
use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use futures_util::FutureExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions,
    ManagedTorrent, Magnet, Session, SessionOptions, SessionPersistenceConfig, TorrentStatsState,
    api::TorrentIdOrHash, limits::LimitsConfig,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    net::{Ipv6Addr, SocketAddr},
    panic::AssertUnwindSafe,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::{Duration, Instant},
};

type ManagedTorrentHandle = Arc<ManagedTorrent>;
use tokio::{
    runtime::{Builder, Runtime},
    sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
};

/// 已完成 BT 任务的轻量缓存，用于重启时在 librqbit 快速校验完成前直接展示「已完成」。
const BT_COMPLETED_FILE: &str = "bt_completed.json";
/// 已完成 BT 任务的归档记录：完成后从 librqbit 会话移除任务以释放文件句柄，
/// 界面展示、校验、迁移与修复重新下载使用这里的元数据。
const BT_ARCHIVE_FILE: &str = "bt_archive.json";
const BT_ARCHIVE_DIR: &str = "bt_archive";
/// 会话目录中暂存待后台恢复的暂停任务列表。
const PAUSED_PENDING_FILE: &str = "paused_pending.json";

/// 磁力链接通过 DHT / Tracker 获取种子元数据的最长等待时间（本地种子建立任务不再限时）。
const ADD_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStatus {
    /// 正在通过 DHT / Tracker 获取种子元数据。
    FetchingMetadata,
    /// 已有元数据，正在校验或预分配文件。
    Checking,
    Downloading,
    /// 已全部下载完成（包括自动停止做种后的状态）。
    Completed,
    Paused,
    Error(String),
}

impl TaskStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            TaskStatus::FetchingMetadata | TaskStatus::Checking | TaskStatus::Downloading
        )
    }

    pub fn is_completed(&self) -> bool {
        matches!(self, TaskStatus::Completed)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, TaskStatus::Paused)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    Torrent,
    Http,
}

/// 已下载任务的文件校验状态（仿 Steam 的「验证文件完整性」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyState {
    NotChecked,
    Checking,
    Passed {
        checked_at: u64,
    },
    Failed {
        failed_files: Arc<Vec<String>>,
        failed_bytes: u64,
        checked_at: u64,
    },
    Repairing {
        failed_files: Arc<Vec<String>>,
        failed_bytes: u64,
    },
}

impl VerifyState {
    pub fn is_checking(&self) -> bool {
        matches!(self, VerifyState::Checking)
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, VerifyState::Failed { .. })
    }

    pub fn is_repairing(&self) -> bool {
        matches!(self, VerifyState::Repairing { .. })
    }
}

/// 已完成任务的在线更新状态（HTTP/HTTPS 直链可查询服务器版本并更新）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    /// BT 种子由特征码唯一确定内容，不支持在线更新。
    NotSupported,
    Idle,
    Checking,
    UpToDate {
        checked_at: u64,
        summary: String,
    },
    Available {
        checked_at: u64,
        old_size: u64,
        new_size: u64,
        reason: String,
    },
    Updating,
    /// 新版本已下载到临时文件，但替换旧文件时目标被占用，等待用户关闭占用程序后重试。
    PendingReplace {
        checked_at: u64,
        old_size: u64,
        new_size: u64,
        reason: String,
        message: String,
    },
    Failed {
        message: String,
    },
}

impl UpdateState {
    pub fn is_checking(&self) -> bool {
        matches!(self, UpdateState::Checking)
    }

    pub fn is_available(&self) -> bool {
        matches!(self, UpdateState::Available { .. })
    }

    pub fn is_updating(&self) -> bool {
        matches!(self, UpdateState::Updating)
    }

    pub fn is_pending_replace(&self) -> bool {
        matches!(self, UpdateState::PendingReplace { .. })
    }
}

#[derive(Debug, Clone)]
pub struct FileView {
    pub path: String,
    pub size: u64,
    pub progress_bytes: u64,
    pub padding: bool,
}

impl FileView {
    pub fn progress(&self) -> f32 {
        if self.size == 0 {
            0.0
        } else {
            (self.progress_bytes as f64 / self.size as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// 提供给界面层的一次性任务快照，不暴露引擎内部锁和句柄。
#[derive(Debug, Clone)]
pub struct TaskView {
    pub id: usize,
    /// 任务真实添加时间（Unix 毫秒）。`id` 只是 librqbit 会话内句柄编号，跨重启会复用、重复，
    /// 不能用来表示添加时间；排序与界面均使用本字段。
    pub added_at: u64,
    pub info_hash: String,
    pub name: String,
    pub status: TaskStatus,
    pub kind: TaskKind,
    /// HTTP 直链任务对应的下载地址；BT 任务为空字符串。
    pub url: String,
    pub total_bytes: u64,
    pub progress_bytes: u64,
    pub progress: f32,
    pub download_bps: u64,
    pub upload_bps: u64,
    pub uploaded_bytes: u64,
    pub peers_live: u32,
    pub peers_seen: u32,
    pub eta_secs: Option<u64>,
    /// BT 多文件任务为 true（内容为「保存目录/种子名」文件夹）；单文件 BT 与 HTTP 为 false。
    pub is_multi_file: bool,
    /// 该任务的内容根目录：单文件任务为保存目录，多文件任务为“保存目录/种子名”；
    /// HTTP 任务为最终保存的完整文件路径。
    pub content_path: PathBuf,
    /// 文件列表使用 Arc 共享，界面每帧筛选/克隆任务时不会深拷贝大文件列表。
    pub files: Arc<Vec<FileView>>,
    pub trackers: Vec<String>,
    pub error: Option<String>,
    pub finished: bool,
    pub seeding: bool,
    pub has_metadata: bool,
    /// 正在后台迁移已下载的文件到新位置。
    pub migrating: bool,
    /// 迁移进度（0.0 ~ 1.0）、已迁移字节与待迁移总字节；仅 `migrating` 为 true 时有效。
    pub migrate_progress: f32,
    pub migrate_bytes: u64,
    pub migrate_total_bytes: u64,
    /// 文件完整性校验状态。
    pub verify: VerifyState,
    /// 在线更新状态（BT 任务为 NotSupported）。
    pub update: UpdateState,
    /// 正在并发队列中等待（暂停状态是调度器为排队而设置的，可自动恢复）。
    pub queued: bool,
    /// 单任务限速（KiB/s）；0 表示跟随全局与计划限速。
    pub speed_limit_kib: u64,
}

impl TaskView {
    pub fn is_verifying(&self) -> bool {
        self.verify.is_checking()
    }

    pub fn is_updating(&self) -> bool {
        self.update.is_updating()
    }

    pub fn is_checking_update(&self) -> bool {
        self.update.is_checking()
    }

    /// 是否应展示进度条：未完成任务，或已完成任务正在迁移 / 校验 / 更新。
    pub fn shows_progress(&self) -> bool {
        !self.finished || self.migrating || self.is_verifying() || self.is_updating()
    }

    /// 正在执行不可打断的维护操作（迁移、校验、更新、修复重新下载）。
    pub fn is_operating(&self) -> bool {
        self.migrating
            || self.is_verifying()
            || self.is_updating()
            || self.is_checking_update()
            || self.verify.is_repairing()
    }

    pub fn ratio(&self) -> f64 {
        if self.progress_bytes == 0 {
            if self.uploaded_bytes > 0 {
                1.0
            } else {
                0.0
            }
        } else {
            self.uploaded_bytes as f64 / self.progress_bytes as f64
        }
    }

    pub fn file_count(&self) -> usize {
        self.files.iter().filter(|f| !f.padding).count()
    }
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    TaskAdded {
        /// 添加请求的编号，界面据此精确移除对应的后台提示，避免乱序完成时误删其他种子提示。
        job_id: u64,
        info_hash: String,
        name: String,
        already_managed: bool,
    },
    AddFailed {
        job_id: u64,
        message: String,
    },
    TaskDeleted {
        info_hash: String,
    },
    ActionFailed {
        action: String,
        message: String,
    },
    /// 启动或运行期间的提示，例如端口被占用后自动回退。
    Notice {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct SettingsOutcome {
    pub restart_required: bool,
    pub download_dir: PathBuf,
}

struct AddedTask {
    info_hash: String,
    name: String,
    already_managed: bool,
    handle: Option<ManagedTorrentHandle>,
}

/// 进入解析线程池的种子任务。路径任务在线程里读取文件，避免在界面线程同步读盘。
enum TorrentInput {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

struct TorrentParseJob {
    job_id: u64,
    input: TorrentInput,
    target_dir: PathBuf,
    paused: bool,
    /// 选择性下载的文件索引列表；None 表示全部下载。
    only_files: Option<Vec<usize>>,
}

/// 解析完成、等待写入 librqbit 会话的任务。
struct ParsedTorrentJob {
    job_id: u64,
    bytes: Vec<u8>,
    parsed: ParsedTorrent,
    target_dir: PathBuf,
    paused: bool,
    only_files: Option<Vec<usize>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedBtFile {
    path: String,
    size: u64,
    padding: bool,
}

/// 已完成 BT 任务的归档元数据。librqbit 的存储层会一直持有所有种子文件的读写句柄，
/// 导致 Windows 阻止运行已下载的 exe 等文件；任务完成后把它从会话移除并归档到这里，
/// 所有文件句柄随之释放，种子字节单独保存在 `bt_archive/<hash>.torrent`。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ArchivedBtTask {
    id: usize,
    info_hash: String,
    /// 任务最初添加时间（Unix 毫秒）；旧版归档记录为 0，启动加载时按归档种子文件时间回填。
    #[serde(default)]
    added_at: u64,
    name: String,
    is_multi_file: bool,
    output_folder: PathBuf,
    total_bytes: u64,
    uploaded_bytes: u64,
    files: Vec<ArchivedBtFile>,
    trackers: Vec<String>,
}

/// 已完成 BT 任务归档状态的共享上下文。
#[derive(Clone)]
struct ArchiveContext {
    data_dir: PathBuf,
    records: Arc<RwLock<HashMap<String, ArchivedBtTask>>>,
    completed: Arc<RwLock<HashSet<String>>>,
    /// 归档任务的只读文件视图缓存：大型种子可能有上万个文件，避免每次快照重复分配。
    file_views: Arc<RwLock<HashMap<String, Arc<Vec<FileView>>>>>,
    /// 仅影响列表显示的任务别名（不重命名磁盘文件）。
    aliases: Arc<RwLock<HashMap<String, String>>>,
    /// BT 任务真实添加时间（info_hash → Unix 毫秒），活跃、暂停与归档任务共用，
    /// 独立于 librqbit 会复用的会话句柄编号，保证跨重启排序稳定。
    added_times: Arc<RwLock<HashMap<String, u64>>>,
}

/// 并发队列与限速调度共享状态。
#[derive(Default)]
struct QueueState {
    /// 等待并发槽位的任务哈希，队首优先开始。
    queued: Mutex<Vec<String>>,
    /// 用户显式暂停的任务哈希：调度器不会自动恢复它们。
    user_paused: Mutex<HashSet<String>>,
    /// BT 单任务限速（KiB/s）；0 或不存在表示跟随全局。
    bt_limits: Mutex<HashMap<String, u64>>,
    /// 上一次应用到 librqbit 会话的全局限速（下载、上传 KiB/s）。
    applied_limits: Mutex<(u64, u64)>,
    /// 上一次已执行“全部完成”动作的任务哈希，避免重复关机/休眠。
    completed_action_done: Mutex<HashSet<String>>,
}

impl QueueState {
    fn is_queued(&self, info_hash: &str) -> bool {
        self.queued
            .lock()
            .map(|list| list.iter().any(|hash| hash == info_hash))
            .unwrap_or(false)
    }

    fn remove_from_queue(&self, info_hash: &str) {
        if let Ok(mut list) = self.queued.lock() {
            list.retain(|hash| hash != info_hash);
        }
    }

    fn mark_user_paused(&self, info_hash: &str) {
        self.remove_from_queue(info_hash);
        if let Ok(mut paused) = self.user_paused.lock() {
            paused.insert(info_hash.to_string());
        }
    }

    fn clear_user_paused(&self, info_hash: &str) {
        if let Ok(mut paused) = self.user_paused.lock() {
            paused.remove(info_hash);
        }
    }

    fn prune(&self, existing: &HashSet<String>) {
        if let Ok(mut queued) = self.queued.lock() {
            queued.retain(|hash| existing.contains(hash));
        }
        if let Ok(mut paused) = self.user_paused.lock() {
            paused.retain(|hash| existing.contains(hash));
        }
        if let Ok(mut limits) = self.bt_limits.lock() {
            limits.retain(|hash, _| existing.contains(hash));
        }
        if let Ok(mut done) = self.completed_action_done.lock() {
            done.retain(|hash| existing.contains(hash));
        }
    }
}

impl ArchiveContext {
    fn get(&self, info_hash: &str) -> Option<ArchivedBtTask> {
        self.records
            .read()
            .ok()
            .and_then(|guard| guard.get(info_hash).cloned())
    }

    fn contains(&self, info_hash: &str) -> bool {
        self.records
            .read()
            .map(|guard| guard.contains_key(info_hash))
            .unwrap_or(false)
    }

    /// 解析 BT 任务添加时间：优先归档记录，其次时间表；缺失时写入 `fallback`
    ///（旧版任务用会话/归档种子文件修改时间回填）并持久化，避免每次快照重复推断。
    fn resolve_added_at(&self, info_hash: &str, fallback: u64) -> u64 {
        if let Ok(records) = self.records.read() {
            if let Some(record) = records.get(info_hash) {
                if record.added_at > 0 {
                    return record.added_at;
                }
            }
        }
        if let Ok(guard) = self.added_times.read() {
            if let Some(&stamp) = guard.get(info_hash) {
                if stamp > 0 {
                    return stamp;
                }
            }
        }
        let stamp = if fallback > 0 {
            fallback
        } else {
            crate::util::unix_now_millis()
        };
        if let Ok(mut guard) = self.added_times.write() {
            if let Some(&existing) = guard.get(info_hash) {
                if existing > 0 {
                    return existing;
                }
            }
            guard.insert(info_hash.to_string(), stamp);
            if let Err(err) = save_added_times(&self.data_dir, &guard) {
                tracing::warn!(error = %err, "保存 BT 任务添加时间失败");
            }
        }
        stamp
    }

    /// 新任务成功加入会话后记录其添加时间；已存在的时间不覆盖（校验/修复重加时保留原值）。
    fn record_added_time(&self, info_hash: &str, added_at: u64) {
        let Ok(mut guard) = self.added_times.write() else {
            return;
        };
        if guard.contains_key(info_hash) {
            return;
        }
        guard.insert(info_hash.to_string(), added_at.max(1));
        if let Err(err) = save_added_times(&self.data_dir, &guard) {
            tracing::warn!(error = %err, "保存 BT 任务添加时间失败");
        }
    }

    fn forget_added_time(&self, info_hash: &str) {
        if let Ok(mut guard) = self.added_times.write() {
            if guard.remove(info_hash).is_some() {
                if let Err(err) = save_added_times(&self.data_dir, &guard) {
                    tracing::warn!(error = %err, "保存 BT 任务添加时间失败");
                }
            }
        }
    }

    fn torrent_path(&self, info_hash: &str) -> PathBuf {
        self.data_dir
            .join(BT_ARCHIVE_DIR)
            .join(format!("{info_hash}.torrent"))
    }

    fn file_views(&self, record: &ArchivedBtTask) -> Arc<Vec<FileView>> {
        if let Ok(cache) = self.file_views.read() {
            if let Some(files) = cache.get(&record.info_hash) {
                return files.clone();
            }
        }
        let files: Arc<Vec<FileView>> = Arc::new(
            record
                .files
                .iter()
                .map(|file| FileView {
                    path: file.path.clone(),
                    size: file.size,
                    progress_bytes: file.size,
                    padding: file.padding,
                })
                .collect::<Vec<_>>(),
        );
        if let Ok(mut cache) = self.file_views.write() {
            cache.insert(record.info_hash.clone(), files.clone());
        }
        files
    }

    fn insert_save(&self, record: ArchivedBtTask) -> Result<()> {
        let info_hash = record.info_hash.clone();
        let mut guard = self
            .records
            .write()
            .map_err(|_| anyhow!("BT 任务归档状态锁已损坏"))?;
        let previous = guard.insert(info_hash.clone(), record);
        if let Err(err) = save_bt_archive(&self.data_dir, &guard) {
            match previous {
                Some(old) => {
                    guard.insert(old.info_hash.clone(), old);
                }
                None => {
                    guard.remove(info_hash.as_str());
                }
            }
            return Err(err);
        }
        Ok(())
    }

    fn remove_save(&self, info_hash: &str) -> Result<Option<ArchivedBtTask>> {
        let mut guard = self
            .records
            .write()
            .map_err(|_| anyhow!("BT 任务归档状态锁已损坏"))?;
        let Some(removed) = guard.remove(info_hash) else {
            return Ok(None);
        };
        if let Err(err) = save_bt_archive(&self.data_dir, &guard) {
            guard.insert(info_hash.to_string(), removed.clone());
            return Err(err);
        }
        Ok(Some(removed))
    }

    fn mark_completed(&self, info_hash: &str) {
        if let Ok(mut guard) = self.completed.write() {
            if guard.insert(info_hash.to_string()) {
                save_bt_completed(&self.data_dir, &guard);
            }
        }
    }

    fn forget_completed(&self, info_hash: &str) {
        if let Ok(mut guard) = self.completed.write() {
            if guard.remove(info_hash) {
                save_bt_completed(&self.data_dir, &guard);
            }
        }
    }

    fn alias(&self, info_hash: &str) -> Option<String> {
        self.aliases
            .read()
            .ok()
            .and_then(|guard| guard.get(info_hash).cloned())
    }

    fn rename(&self, info_hash: &str, new_name: &str) -> Result<()> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            bail!("任务名称不能为空");
        }
        if trimmed.chars().count() > 200 {
            bail!("任务名称过长（最多 200 个字符）");
        }
        let mut guard = self
            .aliases
            .write()
            .map_err(|_| anyhow!("任务名称状态锁已损坏"))?;
        guard.insert(info_hash.to_string(), trimmed.to_string());
        save_aliases(&self.data_dir, &guard)?;
        Ok(())
    }

    fn remove_alias(&self, info_hash: &str) {
        if let Ok(mut guard) = self.aliases.write() {
            if guard.remove(info_hash).is_some() {
                let _ = save_aliases(&self.data_dir, &guard);
            }
        }
    }
}

const TASK_ALIASES_FILE: &str = "task_aliases.json";
const TASK_ADDED_TIMES_FILE: &str = "task_added_times.json";

fn load_added_times(data_dir: &Path) -> HashMap<String, u64> {
    fs::read_to_string(data_dir.join(TASK_ADDED_TIMES_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<HashMap<String, u64>>(&text).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, stamp)| *stamp > 0)
        .collect()
}

fn save_added_times(data_dir: &Path, times: &HashMap<String, u64>) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let text = serde_json::to_string_pretty(times).context("序列化任务添加时间失败")?;
    let path = data_dir.join(TASK_ADDED_TIMES_FILE);
    let tmp = data_dir.join("task_added_times.json.tmp");
    fs::write(&tmp, text).context("写入任务添加时间失败")?;
    if fs::rename(&tmp, &path).is_err() {
        fs::write(&path, serde_json::to_string_pretty(times)?)?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

fn load_aliases(data_dir: &Path) -> HashMap<String, String> {
    fs::read_to_string(data_dir.join(TASK_ALIASES_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<HashMap<String, String>>(&text).ok())
        .unwrap_or_default()
}

fn save_aliases(data_dir: &Path, aliases: &HashMap<String, String>) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let text = serde_json::to_string_pretty(aliases).context("序列化任务名称失败")?;
    let path = data_dir.join(TASK_ALIASES_FILE);
    let tmp = data_dir.join("task_aliases.json.tmp");
    fs::write(&tmp, text).context("写入任务名称失败")?;
    if fs::rename(&tmp, &path).is_err() {
        fs::write(&path, serde_json::to_string_pretty(aliases)?)?;
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

/// BT Wind 的下载引擎：拥有独立的 Tokio 运行时、librqbit 会话和事件通道。
/// UI 通过 `&Engine` 发送异步命令，再通过 `drain_events` 接收结果。
pub struct Engine {
    runtime: Option<Runtime>,
    session: Arc<Session>,
    settings: Arc<RwLock<Settings>>,
    events_tx: UnboundedSender<EngineEvent>,
    events_rx: UnboundedReceiver<EngineEvent>,
    data_dir: PathBuf,
    http: Arc<HttpManager>,
    /// 按天累计的本地上传/下载流量账本。
    traffic: Arc<TrafficStore>,
    /// 已完成 BT 任务归档（元数据 + 种子字节）与完成缓存，统一释放文件句柄。
    archive: ArchiveContext,
    /// BT 任务文件校验/修复状态。
    bt_verify: Arc<RwLock<HashMap<String, VerifyState>>>,
    /// 正在迁移位置或校验文件的任务占位视图；维护期间旧句柄被移除时保持界面可见。
    migrations: Arc<RwLock<HashMap<String, TaskView>>>,
    /// 后台线程维护的任务快照缓存，UI 线程只读缓存，避免被 librqbit 的会话锁阻塞。
    snapshot_cache: Arc<RwLock<Vec<TaskView>>>,
    snapshot_stop: Arc<AtomicBool>,
    snapshot_thread: Option<thread::Thread>,
    /// 种子解析线程池入口。解析任务通过无界通道排队，不会因为队列繁忙被丢弃。
    torrent_parse_tx: std_mpsc::Sender<TorrentParseJob>,
    /// 添加请求的全局递增编号，用于将完成事件与界面上的后台提示精确对应。
    job_seq: AtomicU64,
    /// 并发队列、暂停意图与单任务限速状态。
    queue: Arc<QueueState>,
}

impl Engine {
    pub fn new(data_dir: PathBuf, mut settings: Settings) -> Result<Self> {
        fs::create_dir_all(&data_dir)
            .with_context(|| format!("无法创建数据目录 {}", data_dir.display()))?;
        settings.normalize();
        settings.download_dir = Settings::validate_download_dir(&settings.download_dir)?;

        crate::util::startup_profile("engine.new.start");
        let runtime = Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("bt-wind-engine")
            .enable_all()
            .build()
            .context("创建网络运行时失败")?;
        crate::util::startup_profile("engine.new.runtime_built");

        let engine_dir = session_dir(&data_dir);
        let bt_completed_cache = load_bt_completed(&data_dir);
        // 暂停任务不需要在网络引擎启动阶段立即打开磁盘文件；先挂起，窗口创建后在后台恢复，
        // 避免外置盘或大量文件的任务拖慢启动。
        let deferred_paused =
            suspend_paused_session_torrents(&engine_dir, &bt_completed_cache);
        let (session, warning) =
            runtime.block_on(open_session(&settings, &engine_dir))?;
        crate::util::startup_profile("engine.new.session_open");

        let (events_tx, events_rx) = unbounded_channel();
        if let Some(message) = warning {
            let _ = events_tx.send(EngineEvent::Notice { message });
        }
        let settings = Arc::new(RwLock::new(settings));
        let traffic = Arc::new(TrafficStore::load(&data_dir));
        let http = HttpManager::load(
            data_dir.clone(),
            settings.clone(),
            events_tx.clone(),
            traffic.clone(),
        );
        let bt_completed = Arc::new(RwLock::new(bt_completed_cache));
        let archive = ArchiveContext {
            data_dir: data_dir.clone(),
            records: Arc::new(RwLock::new(load_bt_archive(&data_dir))),
            completed: bt_completed,
            file_views: Arc::new(RwLock::new(HashMap::new())),
            aliases: Arc::new(RwLock::new(load_aliases(&data_dir))),
            added_times: Arc::new(RwLock::new(load_added_times(&data_dir))),
        };
        let queue = Arc::new(QueueState::default());
        sync_completed_cache_with_archive(&archive);
        crate::util::startup_profile("engine.new.archive_loaded");
        // 不再阻塞等待恢复任务的初始化/校验：完成态由缓存提示与后台观察者维护，
        // 归档任务会在初始化完成后自动移出会话，避免拖慢窗口启动。
        let _ = runtime.block_on(archive_ready_completed_tasks(&session, &settings, &archive));
        crate::util::startup_profile("engine.new.archive_ready_done");
        let migrations = Arc::new(RwLock::new(HashMap::new()));
        let bt_verify = Arc::new(RwLock::new(HashMap::new()));
        let snapshot_cache = Arc::new(RwLock::new(snapshot_all(
            &session,
            &http,
            &migrations,
            &archive,
            &bt_verify,
            &traffic,
            &queue,
        )));
        crate::util::startup_profile("engine.new.initial_snapshot_done");
        let snapshot_stop = Arc::new(AtomicBool::new(false));
        let snapshot_thread = spawn_snapshot_thread(
            session.clone(),
            http.clone(),
            migrations.clone(),
            archive.clone(),
            bt_verify.clone(),
            traffic.clone(),
            snapshot_cache.clone(),
            snapshot_stop.clone(),
            queue.clone(),
        );

        // 种子解析队列：多个独立解析线程并行读取并解析 .torrent，解析结果进入单消费者的
        // 串行添加队列。librqbit 在添加大量文件的种子时会长时间持有会话写锁，串行添加可以
        // 避免多个添加任务互相阻塞/超时，也保证队列中后面的种子不会丢失解析任务。
        let (torrent_parse_tx, torrent_parse_rx) = std_mpsc::channel::<TorrentParseJob>();
        let (torrent_add_tx, torrent_add_rx) = unbounded_channel::<ParsedTorrentJob>();
        let parse_rx = Arc::new(Mutex::new(torrent_parse_rx));
        {
            let add_session = session.clone();
            let add_settings = settings.clone();
            let add_archive = archive.clone();
            let add_events = events_tx.clone();
            runtime.spawn(async move {
                run_torrent_add_worker(
                    add_session,
                    add_settings,
                    add_archive,
                    add_events,
                    torrent_add_rx,
                )
                .await;
            });
        }
        let parse_workers = parse_worker_count();
        let mut spawned_workers = 0usize;
        for idx in 0..parse_workers {
            let rx = parse_rx.clone();
            let add_tx = torrent_add_tx.clone();
            let tx = events_tx.clone();
            match thread::Builder::new()
                .name(format!("bt-wind-parse-{idx}"))
                .spawn(move || run_torrent_parse_worker(rx, add_tx, tx))
            {
                Ok(_) => spawned_workers += 1,
                Err(err) => tracing::warn!(error = %err, "创建种子解析线程失败"),
            }
        }
        if spawned_workers == 0 {
            // 极端情况下（例如系统线程数耗尽后释放）至少保留一个解析线程，避免队列永久停滞。
            let rx = parse_rx.clone();
            let add_tx = torrent_add_tx.clone();
            let tx = events_tx.clone();
            if let Err(err) = thread::Builder::new()
                .name("bt-wind-parse-fallback".to_string())
                .spawn(move || run_torrent_parse_worker(rx, add_tx, tx))
            {
                tracing::error!(error = %err, "无法创建任何种子解析线程");
            }
        }
        drop(torrent_add_tx);

        let engine = Self {
            runtime: Some(runtime),
            session,
            settings,
            events_tx,
            events_rx,
            data_dir,
            http,
            traffic,
            archive,
            bt_verify,
            migrations,
            snapshot_cache,
            snapshot_stop,
            snapshot_thread,
            torrent_parse_tx,
            job_seq: AtomicU64::new(1),
            queue,
        };
        {
            let _entered = engine.runtime().enter();
            engine.spawn_restored_watchers();
        }
        engine.spawn_queue_scheduler();
        if !deferred_paused.is_empty() {
            crate::util::startup_profile("engine.new.deferred_paused.scheduled");
            let session_for_paused = engine.session.clone();
            let archive_for_paused = engine.archive.clone();
            engine.runtime().spawn(async move {
                restore_deferred_paused_torrents(
                    session_for_paused,
                    archive_for_paused,
                    engine_dir,
                    deferred_paused,
                )
                .await;
            });
        }
        let http_for_resume = engine.http.clone();
        engine.runtime().spawn(async move {
            http_for_resume.resume_restored();
        });
        crate::util::startup_profile("engine.new.done");
        Ok(engine)
    }

    /// 给后台任务使用的运行时引用。
    fn runtime(&self) -> &Runtime {
        self.runtime
            .as_ref()
            .expect("engine runtime is unavailable after shutdown")
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .read()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn listening_port(&self) -> Option<u16> {
        self.session.listen_addr().map(|addr| addr.port())
    }

    pub fn download_dir(&self) -> PathBuf {
        self.settings()
            .download_dir
    }

    /// 针对当前默认下载目录生成任务友好的保存位置提示。
    pub fn default_save_hint(&self, name: &str, multi_file: bool) -> PathBuf {
        let base = self.download_dir();
        if multi_file {
            base.join(sanitize_folder_name(name))
        } else {
            base
        }
    }

    pub fn drain_events(&mut self) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events_rx.try_recv() {
            events.push(event);
        }
        events
    }

    pub fn snapshot(&self) -> Vec<TaskView> {
        snapshot_all(
            &self.session,
            &self.http,
            &self.migrations,
            &self.archive,
            &self.bt_verify,
            &self.traffic,
            &self.queue,
        )
    }

    /// 读取按天/按月聚合的上传与下载流量统计。
    pub fn traffic_snapshot(&self) -> TrafficSnapshot {
        self.traffic.snapshot()
    }

    /// 立即把待保存的流量账本写入磁盘（退出前调用）。
    pub fn flush_traffic(&self) {
        self.traffic.flush();
    }

    /// 导出按天聚合的流量明细 CSV 到指定路径。
    pub fn export_traffic_csv(&self, path: &Path) -> std::io::Result<()> {
        self.traffic.export_csv_to(path)
    }

    /// 清空全部流量统计记录并立即写入磁盘。
    pub fn clear_traffic(&self) {
        self.traffic.clear();
        self.traffic.flush();
    }

    /// 读取后台线程维护的任务快照，UI 线程调用不会阻塞在 librqbit 会话锁上。
    pub fn cached_snapshot(&self) -> Vec<TaskView> {
        if self.snapshot_thread.is_none() {
            return self.snapshot();
        }
        self.snapshot_cache
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 唤醒后台快照线程立即刷新任务列表。
    pub fn request_snapshot_refresh(&self) {
        if let Some(thread) = &self.snapshot_thread {
            thread.unpark();
        }
    }

    /// 校验、保存并热应用设置。
    /// - 下载目录：新任务立即使用新目录；
    /// - 全局限速：立即生效；
    /// - 端口 / DHT：保存后需重启应用生效（返回 `restart_required`）。
    pub fn apply_settings(&self, mut new_settings: Settings) -> Result<SettingsOutcome> {
        new_settings.normalize();
        new_settings.download_dir =
            Settings::validate_download_dir(&new_settings.download_dir)?;

        let old = self.settings();
        // 任务拖拽顺序与列表排序方式由任务页独立维护，设置页保存不应覆盖它们。
        new_settings.task_order = old.task_order.clone();
        new_settings.task_sort = old.task_sort;
        new_settings.task_sort_desc = old.task_sort_desc;
        let restart_required = old.listen_port != new_settings.listen_port
            || old.dht_enabled != new_settings.dht_enabled
            || old.tray_enabled != new_settings.tray_enabled;

        new_settings.save(&self.data_dir)?;

        {
            let mut guard = self
                .settings
                .write()
                .map_err(|_| anyhow!("设置状态锁已损坏"))?;
            *guard = new_settings.clone();
        }

        // 应用定时/全局限速；HTTP 客户端根据代理、UA、Referer、Cookie 等设置重建。
        let (download_kib, upload_kib) = new_settings.effective_limits();
        self.session
            .ratelimits
            .set_download_bps(kib_to_bps_limit(download_kib));
        self.session
            .ratelimits
            .set_upload_bps(kib_to_bps_limit(upload_kib));
        if let Ok(mut applied) = self.queue.applied_limits.lock() {
            *applied = (download_kib, upload_kib);
        }
        self.http.rebuild_client();
        self.request_snapshot_refresh();

        Ok(SettingsOutcome {
            restart_required,
            download_dir: new_settings.download_dir,
        })
    }

    /// 在后台启动并发队列与限速调度器（每 500ms 校正一次）。
    fn spawn_queue_scheduler(&self) {
        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let http = self.http.clone();
        let queue = self.queue.clone();
        let cache = self.snapshot_cache.clone();
        let stop = self.snapshot_stop.clone();
        let events_tx = self.events_tx.clone();
        let _guard = self.runtime().enter();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // 只有在本设置生效期间实际观察到进行中的任务，全部完成后才执行动作，
            // 避免任务早已全部完成时仅切换设置就立刻休眠或关机。
            let mut saw_active_for_action = false;
            loop {
                ticker.tick().await;
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let settings_val = settings.read().map(|s| s.clone()).unwrap_or_default();
                let views = cache.read().map(|v| v.clone()).unwrap_or_default();
                let existing: HashSet<String> =
                    views.iter().map(|t| t.info_hash.clone()).collect();
                queue.prune(&existing);

                // 1) 同步 BT 会话限速：全局/计划限速 + 单任务限速（在只有一个/少量任务时精确生效）。
                let (global_dl, global_ul) = settings_val.effective_limits();
                let bt_limits = queue.bt_limits.lock().map(|m| m.clone()).unwrap_or_default();
                let active_bt: Vec<&TaskView> = views
                    .iter()
                    .filter(|t| {
                        t.kind == TaskKind::Torrent
                            && matches!(
                                t.status,
                                TaskStatus::Downloading
                                    | TaskStatus::Checking
                                    | TaskStatus::FetchingMetadata
                            )
                    })
                    .collect();
                let any_bt_limited = active_bt
                    .iter()
                    .any(|t| bt_limits.get(&t.info_hash).copied().unwrap_or(0) > 0);
                let effective_bt_dl = if !any_bt_limited {
                    global_dl
                } else {
                    let limited_sum: u64 = active_bt
                        .iter()
                        .filter_map(|t| bt_limits.get(&t.info_hash).copied().filter(|v| *v > 0))
                        .sum();
                    let has_unlimited = active_bt.iter().any(|t| {
                        bt_limits.get(&t.info_hash).copied().unwrap_or(0) == 0
                    });
                    if has_unlimited {
                        if global_dl > 0 {
                            global_dl.min(limited_sum.max(1))
                        } else {
                            limited_sum.max(1)
                        }
                    } else {
                        limited_sum.max(1)
                    }
                };
                if let Ok(mut applied) = queue.applied_limits.lock() {
                    if *applied != (effective_bt_dl, global_ul) {
                        session
                            .ratelimits
                            .set_download_bps(kib_to_bps_limit(effective_bt_dl));
                        session
                            .ratelimits
                            .set_upload_bps(kib_to_bps_limit(global_ul));
                        *applied = (effective_bt_dl, global_ul);
                    }
                }

                // 2) 并发上限调度。
                let limit = settings_val.max_concurrent_downloads as usize;
                let active_tasks: Vec<TaskView> = views
                    .iter()
                    .filter(|t| {
                        t.status.is_active()
                            && !t.queued
                            && !t.is_operating()
                    })
                    .cloned()
                    .collect();
                let mut active = active_tasks.len();
                if limit > 0 && active > limit {
                    // 保留较早的任务，暂停最新的超额任务并放入队尾等待。
                    let mut ordered = active_tasks.clone();
                    ordered.sort_by_key(|t| t.id);
                    let excess = active - limit;
                    for task in ordered.iter().rev().take(excess) {
                        if !queue.is_queued(&task.info_hash) {
                            if let Ok(mut list) = queue.queued.lock() {
                                list.push(task.info_hash.clone());
                            }
                        }
                        let hash = task.info_hash.clone();
                        let result = if task.kind == TaskKind::Http {
                            http.pause_task(&hash).await
                        } else {
                            pause_bt_task(&session, &archive, &hash).await
                        };
                        if let Err(err) = result {
                            tracing::warn!(hash = %hash, error = %err, "并发队列暂停超额任务失败");
                            queue.remove_from_queue(&hash);
                        }
                    }
                    active = limit;
                }
                // 填充空闲并发槽位：队首优先。
                loop {
                    if limit > 0 && active >= limit {
                        break;
                    }
                    let next_hash = {
                        let mut list = match queue.queued.lock() {
                            Ok(list) => list,
                            Err(_) => break,
                        };
                        if list.is_empty() {
                            break;
                        }
                        let hash = list.remove(0);
                        hash
                    };
                    let Some(view) = views.iter().find(|t| t.info_hash == next_hash) else {
                        continue;
                    };
                    if view.finished || view.status.is_completed() {
                        continue;
                    }
                    if queue
                        .user_paused
                        .lock()
                        .map(|set| set.contains(&next_hash))
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let result = if view.kind == TaskKind::Http {
                        http.resume_task(&next_hash).await
                    } else {
                        resume_task_inner(&session, &settings, &archive, &next_hash).await
                    };
                    match result {
                        Ok(()) => active += 1,
                        Err(err) => {
                            let _ = events_tx.send(EngineEvent::ActionFailed {
                                action: "队列调度".to_string(),
                                message: format!("{err:#}"),
                            });
                        }
                    }
                }

                // 3) 全部任务完成后的一次性动作（关机/休眠/打开）。
                if settings_val.after_complete == crate::settings::AfterComplete::None {
                    saw_active_for_action = false;
                } else {
                    let active_left = views.iter().any(|t| !t.finished);
                    if active_left {
                        saw_active_for_action = true;
                    } else if saw_active_for_action && !views.is_empty() {
                        let mut done = match queue.completed_action_done.lock() {
                            Ok(done) => done,
                            Err(_) => continue,
                        };
                        let signature = format!(
                            "{}:{}:{}",
                            views.len(),
                            views.iter().map(|t| t.id).sum::<usize>(),
                            views
                                .iter()
                                .map(|t| t.finished as u8)
                                .sum::<u8>()
                        );
                        if !done.contains(&signature) {
                            done.insert(signature);
                            drop(done);
                            saw_active_for_action = false;
                            let action = settings_val.after_complete;
                            let path = views
                                .iter()
                                .find(|t| t.kind == TaskKind::Http)
                                .or_else(|| views.first())
                                .map(|t| t.content_path.clone())
                                .unwrap_or_default();
                            let tx = events_tx.clone();
                            tokio::task::spawn_blocking(move || {
                                if let Some(detail) =
                                    crate::util::perform_after_complete(action, &path)
                                {
                                    let _ = tx.send(EngineEvent::Notice { message: detail });
                                }
                            });
                        }
                    }
                }
            }
        });
    }

    /// 暂停全部未完成任务（包含排队中的任务）。
    pub fn pause_all(&self) {
        let tasks = self.cached_snapshot();
        for task in tasks {
            if task.finished || task.status.is_completed() || task.is_operating() {
                continue;
            }
            self.queue.mark_user_paused(&task.info_hash);
            if matches!(task.status, TaskStatus::Paused) {
                continue;
            }
            self.pause_task(task.info_hash.clone());
        }
        self.request_snapshot_refresh();
    }

    /// 继续全部已暂停任务；超过并发上限的任务会自动进入队列依次开始。
    pub fn resume_all(&self) {
        let tasks = self.cached_snapshot();
        for task in tasks {
            if task.finished || task.is_operating() {
                continue;
            }
            if matches!(task.status, TaskStatus::Paused | TaskStatus::Error(_)) {
                self.resume_task(task.info_hash.clone());
            }
        }
        self.request_snapshot_refresh();
    }

    /// 将队列中的某个任务置顶（若任务处于用户暂停状态，也会清除暂停并加入队首）。
    pub fn promote_task(&self, info_hash: String) {
        self.queue.clear_user_paused(&info_hash);
        if let Ok(mut list) = self.queue.queued.lock() {
            list.retain(|hash| hash != &info_hash);
            list.insert(0, info_hash);
        }
        self.request_snapshot_refresh();
    }

    /// 修改任务在列表中的显示名称（不重命名磁盘文件）。
    pub fn rename_task(&self, info_hash: String, new_name: String) -> Result<()> {
        self.archive.rename(&info_hash, &new_name)?;
        self.request_snapshot_refresh();
        Ok(())
    }

    /// 设置单任务限速（KiB/s，0 表示跟随全局/计划限速）。
    pub fn set_task_speed_limit(&self, info_hash: String, limit_kib: u64) {
        let limit_kib = limit_kib.min(crate::settings::MAX_LIMIT_KIB);
        if self.http.contains(&info_hash) {
            let http = self.http.clone();
            let tx = self.events_tx.clone();
            self.runtime().spawn(async move {
                if let Err(err) = http.set_speed_limit(&info_hash, limit_kib).await {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "设置任务限速".to_string(),
                        message: format!("{err:#}"),
                    });
                }
            });
        } else {
            if let Ok(mut limits) = self.queue.bt_limits.lock() {
                if limit_kib == 0 {
                    limits.remove(&info_hash);
                } else {
                    limits.insert(info_hash, limit_kib);
                }
            }
        }
        self.request_snapshot_refresh();
    }

    /// 保存用户拖拽后的任务顺序。
    pub fn set_task_order(&self, order: Vec<String>) {
        let mut settings = self.settings();
        settings.task_order = order;
        settings.normalize();
        settings.save(&self.data_dir).ok();
        if let Ok(mut guard) = self.settings.write() {
            guard.task_order = settings.task_order;
        }
    }

    /// 保存任务列表排序方式与方向（手动排序时忽略方向）。
    pub fn set_task_sort(&self, sort: TaskSort, desc: bool) {
        let mut settings = self.settings();
        settings.task_sort = sort;
        settings.task_sort_desc = desc;
        settings.normalize();
        settings.save(&self.data_dir).ok();
        if let Ok(mut guard) = self.settings.write() {
            guard.task_sort = settings.task_sort;
            guard.task_sort_desc = settings.task_sort_desc;
        }
    }

    /// 一键导出不含隐私内容的诊断日志（返回导出的文件路径）。
    pub fn export_diagnostics(&self) -> Result<PathBuf> {
        let settings = self.settings();
        let views = self.cached_snapshot();
        let traffic = self.traffic.snapshot();
        let now = chrono::Local::now();
        let mut text = String::new();
        text.push_str("BT Wind 诊断报告（不含链接、Cookie、代理地址等隐私内容）\n");
        text.push_str(&format!("生成时间：{}\n", now.format("%Y-%m-%d %H:%M:%S")));
        text.push_str(&format!("版本：v{}\n", crate::settings::APP_VERSION));
        text.push_str(&format!(
            "系统：{} {}\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        text.push_str(&format!(
            "监听端口：{}；DHT：{}；HTTP 连接数：{}；并发上限：{}；代理模式：{:?}\n",
            self.listening_port()
                .map(|p| p.to_string())
                .unwrap_or_else(|| "未启动".to_string()),
            settings.dht_enabled,
            settings.http_connections,
            settings.max_concurrent_downloads,
            settings.proxy_mode
        ));
        text.push_str(&format!(
            "全局限速：下载 {} KiB/s / 上传 {} KiB/s（当前生效：{} / {}）；定时限速：{}；主题：{:?}\n",
            settings.download_limit_kib,
            settings.upload_limit_kib,
            settings.effective_limits().0,
            settings.effective_limits().1,
            settings.schedule_enabled,
            settings.theme
        ));
        text.push_str(&format!(
            "任务统计：共 {} 个（下载中 {}，暂停 {}，已完成 {}，异常 {}）\n",
            views.len(),
            views
                .iter()
                .filter(|t| matches!(t.status, TaskStatus::Downloading | TaskStatus::Checking | TaskStatus::FetchingMetadata))
                .count(),
            views
                .iter()
                .filter(|t| matches!(t.status, TaskStatus::Paused))
                .count(),
            views
                .iter()
                .filter(|t| matches!(t.status, TaskStatus::Completed) && t.finished)
                .count(),
            views
                .iter()
                .filter(|t| matches!(t.status, TaskStatus::Error(_)))
                .count()
        ));
        text.push_str(&format!(
            "累计流量：下载 {} 字节 / 上传 {} 字节；HTTP {} / BT {}\n",
            traffic.total.downloaded_bytes,
            traffic.total.uploaded_bytes,
            traffic.http.total(),
            traffic.bt.total()
        ));
        for (index, task) in views.iter().enumerate() {
            let status = match &task.status {
                TaskStatus::Downloading => "下载中".to_string(),
                TaskStatus::Paused => "已暂停".to_string(),
                TaskStatus::Completed => "已完成".to_string(),
                TaskStatus::Error(_) => "异常".to_string(),
                TaskStatus::Checking => "校验中".to_string(),
                TaskStatus::FetchingMetadata => "获取元数据中".to_string(),
            };
            text.push_str(&format!(
                "  #{} {} | 协议={:?} | 状态={} | 大小={} | 进度={} | 排队={} | 上传={}\n",
                index + 1,
                crate::util::short_hash(&task.info_hash),
                task.kind,
                status,
                task.total_bytes,
                task.progress_bytes,
                task.queued,
                task.uploaded_bytes
            ));
        }
        let dir = self.data_dir.join("diagnostics");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("diagnostics-{}.txt", now.format("%Y%m%d-%H%M%S")));
        fs::write(&path, text)?;
        Ok(path)
    }

    /// 手动检查是否有新版本（仅访问 GitHub Releases，不包含任何遥测/上报）。
    pub fn check_app_update(&self) {
        let http = self.http.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            let result = check_latest_release(&http).await;
            let message = match result {
                Ok(Some(tag)) => {
                    format!(
                        "发现新版本 {tag}（当前 v{}），可前往 GitHub Releases 下载",
                        crate::settings::APP_VERSION
                    )
                }
                Ok(None) => format!(
                    "当前已是最新版本（v{}）",
                    crate::settings::APP_VERSION
                ),
                Err(err) => format!("检查更新失败：{}", format!("{err:#}")),
            };
            let _ = tx.send(EngineEvent::Notice { message });
        });
    }

    /// 添加磁力链接（或 40 位 BTv1 特征码）。解析元数据可能是耗时操作，全部在后台执行。
    pub fn add_magnet(&self, text: String, target_dir: PathBuf, paused: bool) -> u64 {
        self.add_magnet_with_files(text, target_dir, paused, None)
    }

    /// 添加磁力链接，并可在获取元数据后只下载指定的文件索引（`only_files`）。
    pub fn add_magnet_with_files(
        &self,
        text: String,
        target_dir: PathBuf,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) -> u64 {
        let job_id = self.next_job_id();
        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            match do_add_magnet(
                &session,
                &settings,
                &archive,
                &text,
                &target_dir,
                paused,
                None,
                only_files,
            )
            .await
            {
                Ok(added) => {
                    let _ = tx.send(EngineEvent::TaskAdded {
                        job_id,
                        info_hash: added.info_hash,
                        name: added.name,
                        already_managed: added.already_managed,
                    });
                }
                Err(err) => {
                    let _ = tx.send(EngineEvent::AddFailed {
                        job_id,
                        message: format!("{err:#}"),
                    });
                }
            }
        });
        job_id
    }

    /// 添加 .torrent 文件内容。实际解析和写盘都在后台队列中完成，不会阻塞调用线程。
    pub fn add_torrent(&self, bytes: Vec<u8>, target_dir: PathBuf, paused: bool) -> u64 {
        self.add_torrent_with_files(bytes, target_dir, paused, None)
    }

    /// 添加 .torrent 文件内容，`only_files` 指定只下载的文件索引（None 为全部）。
    pub fn add_torrent_with_files(
        &self,
        bytes: Vec<u8>,
        target_dir: PathBuf,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) -> u64 {
        let job_id = self.next_job_id();
        self.enqueue_torrent_job(
            job_id,
            TorrentInput::Bytes(bytes),
            target_dir,
            paused,
            only_files,
        );
        job_id
    }

    /// 添加本地 `.torrent` 文件路径。文件读取与元数据解析由多线程解析池异步完成，
    /// 界面线程无需等待大种子的读盘/解码，也不会漏掉同一批拖入的后续种子。
    pub fn add_torrent_file(&self, path: PathBuf, target_dir: PathBuf, paused: bool) -> u64 {
        self.add_torrent_file_with_files(path, target_dir, paused, None)
    }

    pub fn add_torrent_file_with_files(
        &self,
        path: PathBuf,
        target_dir: PathBuf,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) -> u64 {
        let job_id = self.next_job_id();
        self.enqueue_torrent_job(
            job_id,
            TorrentInput::Path(path),
            target_dir,
            paused,
            only_files,
        );
        job_id
    }

    fn next_job_id(&self) -> u64 {
        self.job_seq.fetch_add(1, Ordering::Relaxed)
    }

    fn enqueue_torrent_job(
        &self,
        job_id: u64,
        input: TorrentInput,
        target_dir: PathBuf,
        paused: bool,
        only_files: Option<Vec<usize>>,
    ) {
        let job = TorrentParseJob {
            job_id,
            input,
            target_dir,
            paused,
            only_files,
        };
        if self.torrent_parse_tx.send(job).is_err() {
            let _ = self.events_tx.send(EngineEvent::AddFailed {
                job_id,
                message: "后台种子解析线程不可用，请重启应用".to_string(),
            });
        }
    }

    /// 添加 HTTP/HTTPS 普通下载直链。
    pub fn add_http(&self, url: String, target_dir: PathBuf, paused: bool) -> u64 {
        let job_id = self.next_job_id();
        let manager = self.http.clone();
        let settings = self.settings.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            match add_http_task(manager, settings, &url, &target_dir, paused).await {
                Ok((info_hash, name, already_managed)) => {
                    let _ = tx.send(EngineEvent::TaskAdded {
                        job_id,
                        info_hash,
                        name,
                        already_managed,
                    });
                }
                Err(err) => {
                    let _ = tx.send(EngineEvent::AddFailed {
                        job_id,
                        message: format!("{err:#}"),
                    });
                }
            }
        });
        job_id
    }

    fn is_migrating(&self, info_hash: &str) -> bool {
        self.migrations
            .read()
            .map(|guard| guard.contains_key(info_hash))
            .unwrap_or(false)
    }

    fn reject_if_migrating(&self, info_hash: &str, action: &str) -> bool {
        if self.is_migrating(info_hash) {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: action.to_string(),
                message: "任务正在迁移或校验，请稍候".to_string(),
            });
            self.request_snapshot_refresh();
            true
        } else {
            false
        }
    }

    pub fn pause_task(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "暂停任务") {
            return;
        }
        self.queue.mark_user_paused(&info_hash);
        self.request_snapshot_refresh();
        if self.http.contains(&info_hash) {
            let http = self.http.clone();
            let tx = self.events_tx.clone();
            self.runtime().spawn(async move {
                if let Err(err) = http.pause_task(&info_hash).await {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "暂停任务".to_string(),
                        message: format!("{err:#}"),
                    });
                }
            });
            return;
        }
        let session = self.session.clone();
        let archive = self.archive.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            if let Err(err) = pause_bt_task(&session, &archive, &info_hash).await {
                let _ = tx.send(EngineEvent::ActionFailed {
                    action: "暂停任务".to_string(),
                    message: format!("{err:#}"),
                });
            }
        });
    }

    pub fn resume_task(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "继续下载") {
            return;
        }
        self.queue.clear_user_paused(&info_hash);
        let limit = self
            .settings
            .read()
            .map(|s| s.max_concurrent_downloads as usize)
            .unwrap_or(0);
        let already_queued = self.queue.is_queued(&info_hash);
        if limit > 0 {
            let active = self
                .cached_snapshot()
                .iter()
                .filter(|task| {
                    task.status.is_active()
                        && !task.queued
                        && !task.is_operating()
                        && task.info_hash != info_hash
                })
                .count();
            if already_queued || active >= limit {
                if let Ok(mut list) = self.queue.queued.lock() {
                    list.retain(|hash| hash != &info_hash);
                    list.insert(0, info_hash);
                }
                self.request_snapshot_refresh();
                return;
            }
        }
        self.queue.remove_from_queue(&info_hash);
        if self.http.contains(&info_hash) {
            let http = self.http.clone();
            let tx = self.events_tx.clone();
            self.runtime().spawn(async move {
                if let Err(err) = http.resume_task(&info_hash).await {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "继续下载".to_string(),
                        message: format!("{err:#}"),
                    });
                }
            });
            return;
        }
        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            if let Err(err) = resume_task_inner(&session, &settings, &archive, &info_hash).await {
                let _ = tx.send(EngineEvent::ActionFailed {
                    action: "继续下载".to_string(),
                    message: format!("{err:#}"),
                });
            }
        });
    }

    pub fn delete_task(&self, info_hash: String, delete_files: bool) {
        if self.reject_if_migrating(&info_hash, "删除任务") {
            return;
        }
        if self.http.contains(&info_hash) {
            let http = self.http.clone();
            let tx = self.events_tx.clone();
            self.runtime().spawn(async move {
                match http.delete_task(&info_hash, delete_files).await {
                    Ok(()) => {
                        let _ = tx.send(EngineEvent::TaskDeleted { info_hash });
                    }
                    Err(err) => {
                        let _ = tx.send(EngineEvent::ActionFailed {
                            action: "删除任务".to_string(),
                            message: format!("{err:#}"),
                        });
                    }
                }
            });
            return;
        }
        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let bt_verify = self.bt_verify.clone();
        let tx = self.events_tx.clone();
        self.runtime().spawn(async move {
            match delete_bt_task_inner(&session, &settings, &archive, &info_hash, delete_files).await {
                Ok(()) => {
                    archive.forget_completed(&info_hash);
                    if let Ok(mut states) = bt_verify.write() {
                        states.remove(&info_hash);
                    }
                    let _ = tx.send(EngineEvent::TaskDeleted { info_hash });
                }
                Err(err) => {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "删除任务".to_string(),
                        message: format!("{err:#}"),
                    });
                }
            }
        });
    }

    /// 将已下载完成的任务迁移到新的保存位置（后台执行，完成后通过事件通知）。
    pub fn migrate_task(&self, info_hash: String, target_dir: PathBuf) {
        if self.is_migrating(&info_hash) {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "迁移位置".to_string(),
                message: "任务正在迁移或校验，请稍候".to_string(),
            });
            return;
        }
        let Some(view) = self
            .snapshot()
            .into_iter()
            .find(|task| task.info_hash == info_hash)
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "迁移位置".to_string(),
                message: "任务不存在或已被删除".to_string(),
            });
            return;
        };
        if view.is_verifying() || view.is_updating() || view.is_checking_update() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "迁移位置".to_string(),
                message: "任务正在校验或更新，请稍候".to_string(),
            });
            return;
        }
        if view.update.is_pending_replace() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "迁移位置".to_string(),
                message: "任务有待替换的新版本，请先重试替换或重新检查更新".to_string(),
            });
            return;
        }
        if !view.status.is_completed() && !view.finished {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "迁移位置".to_string(),
                message: "仅支持迁移已下载完成的任务".to_string(),
            });
            return;
        }

        let mut placeholder = view.clone();
        placeholder.migrating = true;
        placeholder.migrate_progress = 0.0;
        placeholder.migrate_bytes = 0;
        placeholder.migrate_total_bytes = 0;
        {
            let Ok(mut guard) = self.migrations.write() else {
                let _ = self.events_tx.send(EngineEvent::ActionFailed {
                    action: "迁移位置".to_string(),
                    message: "迁移状态锁已损坏".to_string(),
                });
                return;
            };
            if guard.contains_key(&info_hash) {
                let _ = self.events_tx.send(EngineEvent::ActionFailed {
                    action: "迁移位置".to_string(),
                    message: "任务正在迁移位置，请稍候".to_string(),
                });
                return;
            }
            guard.insert(info_hash.clone(), placeholder);
        }
        self.request_snapshot_refresh();

        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let http = self.http.clone();
        let migrations = self.migrations.clone();
        let tx = self.events_tx.clone();
        let refresh_thread = self.snapshot_thread.clone();
        let refresh_for_progress = refresh_thread.clone();
        let kind = view.kind;
        let hash_for_task = info_hash.clone();
        let progress_hash = info_hash.clone();
        let progress_migrations = migrations.clone();
        self.runtime().spawn(async move {
            // 迁移阻塞线程汇报实际已移动字节数，写入占位视图并唤醒快照线程，
            // 界面上的进度条、百分比与已迁移字节随之实时更新。
            let mut emitted = false;
            let mut last_emit = Instant::now();
            let on_progress = move |moved: u64, total: u64| {
                let finished = total > 0 && moved >= total;
                if emitted && !finished && last_emit.elapsed() < Duration::from_millis(80) {
                    return;
                }
                emitted = true;
                last_emit = Instant::now();
                if let Ok(mut guard) = progress_migrations.write() {
                    if let Some(view) = guard.get_mut(&progress_hash) {
                        view.migrate_bytes = moved;
                        view.migrate_total_bytes = total.max(moved);
                        view.migrate_progress = if total > 0 {
                            (moved as f64 / total as f64).clamp(0.0, 1.0) as f32
                        } else if moved > 0 {
                            1.0
                        } else {
                            0.0
                        };
                    }
                }
                if let Some(thread) = &refresh_for_progress {
                    thread.unpark();
                }
            };
            let result = if kind == TaskKind::Http {
                migrate_http_task(&http, &hash_for_task, &target_dir, on_progress).await
            } else if archive.contains(&hash_for_task) && find_handle(&session, &hash_for_task).is_none() {
                migrate_archived_bt_task(&archive, &hash_for_task, &target_dir, on_progress).await
            } else {
                migrate_bt_task(
                    &session,
                    &settings,
                    &archive,
                    &hash_for_task,
                    &target_dir,
                    on_progress,
                )
                .await
            };
            if let Ok(mut guard) = migrations.write() {
                guard.remove(&hash_for_task);
            }
            if let Some(thread) = refresh_thread {
                thread.unpark();
            }
            match result {
                Ok(message) => {
                    let _ = tx.send(EngineEvent::Notice { message });
                }
                Err(err) => {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "迁移位置".to_string(),
                        message: format_error_with_busy_hint(&err),
                    });
                }
            }
        });
    }

    /// 仿 Steam 的「验证文件完整性」：BT 任务触发 librqbit 重新哈希校验，直链任务比对 SHA-256。
    pub fn verify_task(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "校验文件") {
            return;
        }
        let Some(view) = self
            .snapshot()
            .into_iter()
            .find(|task| task.info_hash == info_hash)
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "校验文件".to_string(),
                message: "任务不存在或已被删除".to_string(),
            });
            return;
        };
        if view.is_verifying() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "校验文件".to_string(),
                message: "任务正在校验文件，请稍候".to_string(),
            });
            return;
        }
        if view.is_updating() || view.is_checking_update() || view.verify.is_repairing() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "校验文件".to_string(),
                message: "任务正在更新或修复文件，请稍候".to_string(),
            });
            return;
        }
        if view.update.is_pending_replace() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "校验文件".to_string(),
                message: "任务有待替换的新版本，请先重试替换或重新检查更新".to_string(),
            });
            return;
        }
        if !view.status.is_completed() && !view.finished {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "校验文件".to_string(),
                message: "仅支持校验已下载完成的任务".to_string(),
            });
            return;
        }

        match view.kind {
            TaskKind::Http => {
                let http = self.http.clone();
                let tx = self.events_tx.clone();
                let refresh_thread = self.snapshot_thread.clone();
                let hash = info_hash.clone();
                self.runtime().spawn(async move {
                    let result = http.verify_task(&hash).await;
                    if let Some(thread) = refresh_thread {
                        thread.unpark();
                    }
                    match result {
                        Ok(outcome) => {
                            let name = http
                                .snapshot()
                                .into_iter()
                                .find(|task| task.info_hash == hash)
                                .map(|task| task.name)
                                .unwrap_or_else(|| "文件".to_string());
                            let message = if outcome.passed {
                                if outcome.baseline_recorded {
                                    format!("校验完成：{name} 已记录文件校验值，文件完整")
                                } else {
                                    format!("校验完成：{name} 文件校验通过")
                                }
                            } else {
                                format!(
                                    "校验完成：{name} 文件校验失败，可重新下载修复"
                                )
                            };
                            let _ = tx.send(EngineEvent::Notice { message });
                        }
                        Err(err) => {
                            let _ = tx.send(EngineEvent::ActionFailed {
                                action: "校验文件".to_string(),
                                message: format_error_with_busy_hint(&err),
                            });
                        }
                    }
                });
            }
            TaskKind::Torrent => {
                let previously_failed = view.verify.is_failed();
                let mut placeholder = view.clone();
                placeholder.migrating = false;
                placeholder.status = TaskStatus::Completed;
                placeholder.finished = false;
                placeholder.progress = 0.0;
                placeholder.progress_bytes = 0;
                placeholder.verify = VerifyState::Checking;
                {
                    let Ok(mut states) = self.bt_verify.write() else {
                        let _ = self.events_tx.send(EngineEvent::ActionFailed {
                            action: "校验文件".to_string(),
                            message: "校验状态锁已损坏".to_string(),
                        });
                        return;
                    };
                    let Ok(mut placeholders) = self.migrations.write() else {
                        let _ = self.events_tx.send(EngineEvent::ActionFailed {
                            action: "校验文件".to_string(),
                            message: "任务状态锁已损坏".to_string(),
                        });
                        return;
                    };
                    if placeholders.contains_key(&info_hash) {
                        let _ = self.events_tx.send(EngineEvent::ActionFailed {
                            action: "校验文件".to_string(),
                            message: "任务正在执行其他操作，请稍候".to_string(),
                        });
                        return;
                    }
                    states.insert(info_hash.clone(), VerifyState::Checking);
                    placeholders.insert(info_hash.clone(), placeholder);
                }
                self.request_snapshot_refresh();

                let session = self.session.clone();
                let settings = self.settings.clone();
                let archive = self.archive.clone();
                let bt_verify = self.bt_verify.clone();
                let migrations = self.migrations.clone();
                let tx = self.events_tx.clone();
                let refresh_thread = self.snapshot_thread.clone();
                let hash = info_hash.clone();
                self.runtime().spawn(async move {
                    let result =
                        verify_bt_task(&session, &settings, &archive, &hash, previously_failed)
                            .await;
                    if let Ok(mut guard) = migrations.write() {
                        guard.remove(&hash);
                    }
                    match result {
                        Ok(outcome) => {
                            let (state, message) = if outcome.passed {
                                (
                                    VerifyState::Passed {
                                        checked_at: unix_now(),
                                    },
                                    format!(
                                        "校验完成：{} 全部 {} 个文件校验通过",
                                        outcome.name, outcome.total_files
                                    ),
                                )
                            } else {
                                let count = outcome.failed_files.len();
                                (
                                    VerifyState::Failed {
                                        failed_files: Arc::new(outcome.failed_files),
                                        failed_bytes: outcome.failed_bytes,
                                        checked_at: unix_now(),
                                    },
                                    format!(
                                        "校验完成：{} 有 {count} 个文件未通过校验，可重新下载修复",
                                        outcome.name
                                    ),
                                )
                            };
                            if let Ok(mut states) = bt_verify.write() {
                                states.insert(hash.clone(), state);
                            }
                            let _ = tx.send(EngineEvent::Notice { message });
                        }
                        Err(err) => {
                            if let Ok(mut states) = bt_verify.write() {
                                states.remove(&hash);
                            }
                            let _ = tx.send(EngineEvent::ActionFailed {
                                action: "校验文件".to_string(),
                                message: format_error_with_busy_hint(&err),
                            });
                        }
                    }
                    if let Some(thread) = refresh_thread {
                        thread.unpark();
                    }
                });
            }
        }
    }

    /// 重新下载校验失败的文件：BT 任务只补下缺失/损坏的分片，直链任务重新下载完整文件。
    pub fn redownload_failed(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "重新下载失败文件") {
            return;
        }
        let Some(view) = self
            .snapshot()
            .into_iter()
            .find(|task| task.info_hash == info_hash)
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "重新下载失败文件".to_string(),
                message: "任务不存在或已被删除".to_string(),
            });
            return;
        };
        let VerifyState::Failed {
            failed_files,
            failed_bytes,
            ..
        } = view.verify.clone()
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "重新下载失败文件".to_string(),
                message: "当前没有校验失败的文件".to_string(),
            });
            return;
        };
        if view.kind == TaskKind::Http && view.update.is_pending_replace() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "重新下载失败文件".to_string(),
                message: "任务有待替换的新版本，请先重试替换或重新检查更新".to_string(),
            });
            return;
        }
        if view.kind == TaskKind::Http {
            let http = self.http.clone();
            let tx = self.events_tx.clone();
            let refresh_thread = self.snapshot_thread.clone();
            let hash = info_hash.clone();
            self.runtime().spawn(async move {
                let result = http.redownload_task(&hash).await;
                if let Some(thread) = refresh_thread {
                    thread.unpark();
                }
                if let Err(err) = result {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "重新下载失败文件".to_string(),
                        message: format_error_with_busy_hint(&err),
                    });
                }
            });
            return;
        }

        let repair_archived =
            find_handle(&self.session, &info_hash).is_none() && self.archive.contains(&info_hash);
        if let Ok(mut states) = self.bt_verify.write() {
            states.insert(
                info_hash.clone(),
                VerifyState::Repairing {
                    failed_files: failed_files.clone(),
                    failed_bytes,
                },
            );
        }
        self.request_snapshot_refresh();

        let session = self.session.clone();
        let settings = self.settings.clone();
        let archive = self.archive.clone();
        let bt_verify = self.bt_verify.clone();
        let tx = self.events_tx.clone();
        let refresh_thread = self.snapshot_thread.clone();
        let hash = info_hash.clone();
        let name = view.name.clone();
        self.runtime().spawn(async move {
            if repair_archived {
                match repair_archived_bt_task(&session, &settings, &archive, &hash).await {
                    Ok(()) => {
                        if let Ok(mut states) = bt_verify.write() {
                            states.insert(
                                hash.clone(),
                                VerifyState::Passed {
                                    checked_at: unix_now(),
                                },
                            );
                        }
                        let _ = tx.send(EngineEvent::Notice {
                            message: format!("重新下载完成：{name}，损坏文件已修复"),
                        });
                    }
                    Err(err) => {
                        if let Ok(mut states) = bt_verify.write() {
                            states.insert(
                                hash.clone(),
                                VerifyState::Failed {
                                    failed_files,
                                    failed_bytes,
                                    checked_at: unix_now(),
                                },
                            );
                        }
                        let _ = tx.send(EngineEvent::ActionFailed {
                            action: "重新下载失败文件".to_string(),
                            message: format_error_with_busy_hint(&err),
                        });
                    }
                }
                if let Some(thread) = refresh_thread {
                    thread.unpark();
                }
                return;
            }
            if let Err(err) = resume_task_inner(&session, &settings, &archive, &hash).await {
                if let Ok(mut states) = bt_verify.write() {
                    states.insert(
                        hash.clone(),
                        VerifyState::Failed {
                            failed_files: failed_files.clone(),
                            failed_bytes,
                            checked_at: unix_now(),
                        },
                    );
                }
                let _ = tx.send(EngineEvent::ActionFailed {
                    action: "重新下载失败文件".to_string(),
                    message: format_error_with_busy_hint(&err),
                });
                if let Some(thread) = refresh_thread {
                    thread.unpark();
                }
                return;
            }
            let mut failure: Option<String> = None;
            loop {
                let Some(handle) = find_handle(&session, &hash) else {
                    if archive.contains(&hash) {
                        break;
                    }
                    return;
                };
                let stats = handle.stats();
                if stats.finished {
                    break;
                }
                if matches!(stats.state, TorrentStatsState::Error) {
                    failure = Some(
                        stats
                            .error
                            .clone()
                            .unwrap_or_else(|| "重新下载发生错误".to_string()),
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            if let Some(message) = failure {
                if let Ok(mut states) = bt_verify.write() {
                    states.insert(
                        hash.clone(),
                        VerifyState::Failed {
                            failed_files,
                            failed_bytes,
                            checked_at: unix_now(),
                        },
                    );
                }
                let formatted = format_error_with_busy_hint(&anyhow!(message));
                let _ = tx.send(EngineEvent::ActionFailed {
                    action: "重新下载失败文件".to_string(),
                    message: formatted,
                });
            } else {
                if let Ok(mut states) = bt_verify.write() {
                    states.insert(
                        hash.clone(),
                        VerifyState::Passed {
                            checked_at: unix_now(),
                        },
                    );
                }
                let _ = tx.send(EngineEvent::Notice {
                    message: format!("重新下载完成：{name}，损坏文件已修复"),
                });
            }
            if let Some(thread) = refresh_thread {
                thread.unpark();
            }
        });
    }

    /// 查询已完成直链任务在服务器上是否有新版本。
    pub fn check_update(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "检查更新") {
            return;
        }
        let Some(view) = self
            .snapshot()
            .into_iter()
            .find(|task| task.info_hash == info_hash)
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "检查更新".to_string(),
                message: "任务不存在或已被删除".to_string(),
            });
            return;
        };
        if view.kind != TaskKind::Http {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "检查更新".to_string(),
                message: "BT 种子内容由特征码唯一确定，不支持在线检查更新".to_string(),
            });
            return;
        }
        if !view.status.is_completed() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "检查更新".to_string(),
                message: "仅支持检查已下载完成任务的更新".to_string(),
            });
            return;
        }
        if view.is_checking_update() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "检查更新".to_string(),
                message: "任务正在检查更新，请稍候".to_string(),
            });
            return;
        }
        if view.is_verifying() || view.is_updating() || view.verify.is_repairing() {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "检查更新".to_string(),
                message: "任务正在校验、更新或修复文件，请稍候".to_string(),
            });
            return;
        }
        let http = self.http.clone();
        let tx = self.events_tx.clone();
        let refresh_thread = self.snapshot_thread.clone();
        let hash = info_hash.clone();
        self.runtime().spawn(async move {
            let result = http.check_update_task(&hash).await;
            if let Some(thread) = refresh_thread {
                thread.unpark();
            }
            match result {
                Ok(outcome) => {
                    let message = if outcome.available {
                        format!("发现新版本：{}（{}）", outcome.name, outcome.reason)
                    } else {
                        format!("“{}” 已是最新版本（{}）", outcome.name, outcome.reason)
                    };
                    let _ = tx.send(EngineEvent::Notice { message });
                }
                Err(err) => {
                    let _ = tx.send(EngineEvent::ActionFailed {
                        action: "检查更新".to_string(),
                        message: format_error_with_busy_hint(&err),
                    });
                }
            }
        });
    }

    /// 下载已发现的新版本；完成前保留旧文件，失败时旧文件不受影响。
    pub fn update_task(&self, info_hash: String) {
        if self.reject_if_migrating(&info_hash, "更新下载") {
            return;
        }
        let Some(view) = self
            .snapshot()
            .into_iter()
            .find(|task| task.info_hash == info_hash)
        else {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "更新下载".to_string(),
                message: "任务不存在或已被删除".to_string(),
            });
            return;
        };
        if view.kind != TaskKind::Http {
            let _ = self.events_tx.send(EngineEvent::ActionFailed {
                action: "更新下载".to_string(),
                message: "BT 种子内容由特征码唯一确定，不支持在线更新".to_string(),
            });
            return;
        }
        let http = self.http.clone();
        let tx = self.events_tx.clone();
        let refresh_thread = self.snapshot_thread.clone();
        let hash = info_hash.clone();
        self.runtime().spawn(async move {
            let result = http.start_update_task(&hash).await;
            if let Some(thread) = refresh_thread {
                thread.unpark();
            }
            if let Err(err) = result {
                let _ = tx.send(EngineEvent::ActionFailed {
                    action: "更新下载".to_string(),
                    message: format_error_with_busy_hint(&err),
                });
            }
        });
    }

    fn spawn_restored_watchers(&self) {
        let handles: Vec<ManagedTorrentHandle> = self.session.with_torrents(|iter| {
            iter.map(|(_, handle)| handle.clone()).collect()
        });
        for handle in handles {
            if handle.is_paused() {
                let session = self.session.clone();
                let archive = self.archive.clone();
                let restored = handle.clone();
                self.runtime().spawn(async move {
                    if restored.wait_until_initialized().await.is_ok() && restored.stats().finished {
                        let _ = archive_completed_handle(&session, &restored, &archive).await;
                    }
                });
            } else {
                spawn_completion_watcher(
                    self.session.clone(),
                    self.settings.clone(),
                    self.archive.clone(),
                    handle,
                );
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // 退出前采样一次最后累计的 BT 流量，并同步落盘，最多只丢失最后一次采样以来的 HTTP 块。
        sample_bt_traffic(&self.session, &self.traffic);
        self.traffic.flush();
        self.snapshot_stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.snapshot_thread.take() {
            thread.unpark();
        }
        // 通知引擎任务退出，并在后台回收运行时，避免关闭窗口时卡住界面线程。
        self.session.cancellation_token().cancel();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// 启动任务快照线程：librqbit 在添加种子（尤其是文件数很多或磁盘较慢时）会持有会话写锁
/// 做文件初始化，直接把 `snapshot()` 放在 UI 线程会导致窗口「未响应」。这里把读取会话的
/// 工作移到独立线程，UI 只读取缓存。
fn spawn_snapshot_thread(
    session: Arc<Session>,
    http: Arc<HttpManager>,
    migrations: Arc<RwLock<HashMap<String, TaskView>>>,
    archive: ArchiveContext,
    bt_verify: Arc<RwLock<HashMap<String, VerifyState>>>,
    traffic: Arc<TrafficStore>,
    cache: Arc<RwLock<Vec<TaskView>>>,
    stop: Arc<AtomicBool>,
    queue: Arc<QueueState>,
) -> Option<thread::Thread> {
    thread::Builder::new()
        .name("bt-wind-snapshot".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let snapshot = snapshot_all(
                    &session,
                    &http,
                    &migrations,
                    &archive,
                    &bt_verify,
                    &traffic,
                    &queue,
                );
                if let Ok(mut guard) = cache.write() {
                    *guard = snapshot;
                }
                traffic.save_if_due();
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let migrating = migrations
                    .read()
                    .map(|guard| !guard.is_empty())
                    .unwrap_or(false);
                thread::park_timeout(Duration::from_millis(if migrating { 80 } else { 200 }));
            }
            // 线程即将退出时再把最后的采样与待保存账本落盘。
            sample_bt_traffic(&session, &traffic);
            traffic.flush();
        })
        .ok()
        .map(|handle| handle.thread().clone())
}

/// 采样 librqbit 会话级累计流量并写入本地账本。
fn sample_bt_traffic(session: &Session, traffic: &TrafficStore) {
    let stats = session.stats_snapshot();
    traffic.observe_bt_session(stats.counters.fetched_bytes, stats.counters.uploaded_bytes);
}

fn snapshot_all(
    session: &Session,
    http: &Arc<HttpManager>,
    migrations: &Arc<RwLock<HashMap<String, TaskView>>>,
    archive: &ArchiveContext,
    bt_verify: &Arc<RwLock<HashMap<String, VerifyState>>>,
    traffic: &TrafficStore,
    queue: &QueueState,
) -> Vec<TaskView> {
    let mut tasks = snapshot_from_session(session, archive, bt_verify);
    let mut present: HashSet<String> = tasks.iter().map(|task| task.info_hash.clone()).collect();
    let verify_states = bt_verify.read().map(|map| map.clone()).unwrap_or_default();
    if let Ok(records) = archive.records.read() {
        for record in records.values() {
            if !present.insert(record.info_hash.clone()) {
                continue;
            }
            let verify = verify_states
                .get(&record.info_hash)
                .cloned()
                .unwrap_or(VerifyState::NotChecked);
            tasks.push(archived_task_view(
                record,
                verify,
                archive.file_views(record),
            ));
        }
    }
    tasks.extend(http.snapshot());
    if let Ok(guard) = migrations.read() {
        for (hash, placeholder) in guard.iter() {
            if let Some(existing) = tasks.iter_mut().find(|task| &task.info_hash == hash) {
                // 迁移占位会替换旧视图；校验占位只用于旧句柄被移除的短暂空档。
                if placeholder.migrating {
                    *existing = placeholder.clone();
                }
            } else {
                tasks.push(placeholder.clone());
            }
        }
    }
    // 应用显示别名、排队标记与 BT 单任务限速。
    let bt_limits = queue.bt_limits.lock().map(|m| m.clone()).unwrap_or_default();
    for task in &mut tasks {
        if let Some(alias) = archive.alias(&task.info_hash) {
            task.name = alias;
        }
        task.queued = queue.is_queued(&task.info_hash);
        if task.kind == TaskKind::Torrent {
            task.speed_limit_kib = bt_limits.get(&task.info_hash).copied().unwrap_or(0);
        }
    }
    tasks.sort_by_key(|task| task.id);
    // 把 BT 任务的进度/上传增量归因到任务 Top 榜（HTTP 在收到数据时已经按任务名记账）。
    let bt_entries: Vec<(String, String, u64, u64)> = tasks
        .iter()
        .filter(|task| task.kind == TaskKind::Torrent)
        .map(|task| {
            (
                task.info_hash.clone(),
                task.name.clone(),
                task.progress_bytes,
                task.uploaded_bytes,
            )
        })
        .collect();
    traffic.observe_bt_task_totals(&bt_entries);
    sample_bt_traffic(session, traffic);
    tasks
}

fn archived_task_view(
    record: &ArchivedBtTask,
    verify: VerifyState,
    files: Arc<Vec<FileView>>,
) -> TaskView {
    let mut view = TaskView {
        id: record.id,
        added_at: record.added_at,
        info_hash: record.info_hash.clone(),
        name: record.name.clone(),
        status: TaskStatus::Completed,
        kind: TaskKind::Torrent,
        url: String::new(),
        total_bytes: record.total_bytes,
        progress_bytes: record.total_bytes,
        progress: 1.0,
        download_bps: 0,
        upload_bps: 0,
        uploaded_bytes: record.uploaded_bytes,
        peers_live: 0,
        peers_seen: 0,
        eta_secs: None,
        is_multi_file: record.is_multi_file,
        content_path: record.output_folder.clone(),
        files,
        trackers: record.trackers.clone(),
        error: None,
        finished: true,
        seeding: false,
        has_metadata: true,
        migrating: false,
        migrate_progress: 0.0,
        migrate_bytes: 0,
        migrate_total_bytes: 0,
        verify: verify.clone(),
        update: UpdateState::NotSupported,
        queued: false,
        speed_limit_kib: 0,
    };
    match verify {
        VerifyState::Checking => {
            view.status = TaskStatus::Completed;
            view.finished = false;
            view.progress = 0.0;
            view.progress_bytes = 0;
        }
        VerifyState::Repairing { .. } => {
            view.status = TaskStatus::Downloading;
            view.finished = false;
            view.progress = 0.0;
            view.progress_bytes = 0;
        }
        VerifyState::Passed { .. } | VerifyState::Failed { .. } => {
            view.status = TaskStatus::Completed;
            view.finished = true;
            view.progress = 1.0;
            view.progress_bytes = view.total_bytes;
        }
        VerifyState::NotChecked => {}
    }
    view
}

fn snapshot_from_session(
    session: &Session,
    archive: &ArchiveContext,
    bt_verify: &Arc<RwLock<HashMap<String, VerifyState>>>,
) -> Vec<TaskView> {
    let mut handles: Vec<(usize, ManagedTorrentHandle)> = session.with_torrents(|iter| {
        iter.map(|(id, handle)| (id, handle.clone())).collect()
    });
    handles.sort_by_key(|(id, _)| *id);
    let cached = archive
        .completed
        .read()
        .map(|set| set.clone())
        .unwrap_or_default();
    let verify_states = bt_verify.read().map(|map| map.clone()).unwrap_or_default();
    let mut next = cached.clone();
    let mut views = Vec::with_capacity(handles.len());
    for (_, handle) in handles {
        let hash = handle.info_hash().as_string();
        let verify_state = verify_states
            .get(&hash)
            .cloned()
            .unwrap_or(VerifyState::NotChecked);
        let checking = verify_state.is_checking();
        let observation = observe_task_view(&handle, cached.contains(&hash) && !checking);
        if !observation.initializing && !checking {
            // 初始化结束后以 librqbit 的真实状态为准，并更新完成缓存。
            if observation.actual_finished {
                next.insert(hash.clone());
            } else {
                next.remove(&hash);
            }
        }
        let mut view = observation.view;
        let fallback = bt_task_fallback_added_at(&archive.data_dir, &hash);
        view.added_at = archive.resolve_added_at(&hash, fallback);
        match &verify_state {
            VerifyState::Checking => {
                // 校验期间保持任务停留在已完成列表，进度使用 librqbit 初始化的已校验字节数。
                view.status = TaskStatus::Completed;
                view.finished = false;
            }
            VerifyState::Passed { .. } | VerifyState::Failed { .. } => {
                view.status = TaskStatus::Completed;
                view.finished = true;
                view.progress = 1.0;
                view.progress_bytes = view.total_bytes;
            }
            VerifyState::Repairing { .. } | VerifyState::NotChecked => {}
        }
        view.verify = verify_state;
        view.update = UpdateState::NotSupported;
        views.push(view);
    }
    if next != cached {
        if let Ok(mut guard) = archive.completed.write() {
            if *guard != next {
                *guard = next.clone();
                save_bt_completed(&archive.data_dir, &next);
            }
        }
    }
    views
}


fn load_bt_completed(data_dir: &Path) -> HashSet<String> {
    let path = data_dir.join(BT_COMPLETED_FILE);
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .map(|list| list.into_iter().collect())
        .unwrap_or_default()
}

/// 启动时从会话文件里暂时摘出的暂停任务记录；窗口就绪后再在后台重新加入 librqbit 会话。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeferredPausedTorrent {
    id: usize,
    info_hash: String,
    #[serde(default)]
    trackers: Vec<String>,
    output_folder: String,
    #[serde(default)]
    only_files: Option<Vec<usize>>,
}

fn session_entry_info_hash(entry: &serde_json::Value) -> Option<String> {
    entry
        .get("info_hash")
        .and_then(|value| value.as_str())
        .map(|hash| hash.to_ascii_lowercase())
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let json = serde_json::to_vec(value).context("序列化 JSON 失败")?;
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(".bw.tmp");
    let tmp = PathBuf::from(tmp_name);
    fs::write(&tmp, &json)
        .with_context(|| format!("写入临时文件失败：{}", tmp.display()))?;
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("替换文件失败：{}", path.display()));
    }
    Ok(())
}

/// 把会话中暂停且未完成的任务从 session.json 摘出，避免 librqbit 在启动时同步打开其全部文件。
/// 原记录与种子文件保留在会话目录，后台恢复成功后再写回；完成缓存中的旧任务维持原恢复链路。
fn suspend_paused_session_torrents(
    engine_dir: &Path,
    completed: &HashSet<String>,
) -> Vec<DeferredPausedTorrent> {
    let pending_path = engine_dir.join(PAUSED_PENDING_FILE);
    let previous_pending: Vec<DeferredPausedTorrent> = fs::read_to_string(&pending_path)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<DeferredPausedTorrent>>(&text).ok())
        .unwrap_or_default();
    let session_path = engine_dir.join("session.json");
    let Ok(text) = fs::read_to_string(&session_path) else {
        return Vec::new();
    };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(torrents) = root
        .get_mut("torrents")
        .and_then(|value| value.as_object_mut())
    else {
        return Vec::new();
    };
    let all_session_hashes: HashSet<String> = torrents
        .values()
        .filter_map(session_entry_info_hash)
        .collect();
    let mut suspended = Vec::new();
    let mut suspended_hashes = HashSet::new();
    let mut remove_ids = Vec::new();
    for (id_text, entry) in torrents.iter() {
        let paused = entry
            .get("is_paused")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        if !paused {
            continue;
        }
        let Some(hash) = session_entry_info_hash(entry) else {
            continue;
        };
        // 旧版本遗留的已完成暂停任务仍需恢复后归档，继续交给 librqbit 正常恢复。
        if completed.contains(&hash) {
            continue;
        }
        let Ok(id) = id_text.parse::<usize>() else {
            continue;
        };
        let Some(output_folder) = entry
            .get("output_folder")
            .and_then(|value| value.as_str())
        else {
            continue;
        };
        let trackers = entry
            .get("trackers")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let only_files = entry
            .get("only_files")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_u64().map(|n| n as usize))
                    .collect()
            });
        if !suspended_hashes.insert(hash.clone()) {
            continue;
        }
        remove_ids.push(id_text.clone());
        suspended.push(DeferredPausedTorrent {
            id,
            info_hash: hash,
            trackers,
            output_folder: output_folder.to_owned(),
            only_files,
        });
    }
    // 合并上次崩溃前未恢复完的条目，防止暂停任务丢失。
    let mut seen_hashes = suspended_hashes;
    for entry in previous_pending {
        if all_session_hashes.contains(&entry.info_hash)
            || !seen_hashes.insert(entry.info_hash.clone())
        {
            continue;
        }
        suspended.push(entry);
    }
    if suspended.is_empty() {
        let _ = fs::remove_file(&pending_path);
        return Vec::new();
    }
    suspended.sort_by_key(|entry| entry.id);
    if write_json_atomic(&pending_path, &suspended).is_err() {
        let _ = fs::remove_file(&pending_path);
        return Vec::new();
    }
    for id_text in remove_ids {
        torrents.remove(&id_text);
    }
    // session.json 写入失败时继续正常恢复；后台去重逻辑会跳过已在会话中的任务。
    let _ = write_json_atomic(&session_path, &root);
    suspended
}

fn persist_paused_pending(path: &Path, pending: &[DeferredPausedTorrent]) {
    if pending.is_empty() {
        let _ = fs::remove_file(path);
    } else if let Err(err) = write_json_atomic(path, &pending) {
        tracing::warn!(error = %format!("{err:#}"), "保存后台恢复列表失败");
    }
}

async fn restore_deferred_paused_torrents(
    session: Arc<Session>,
    archive: ArchiveContext,
    engine_dir: PathBuf,
    pending: Vec<DeferredPausedTorrent>,
) {
    let pending_path = engine_dir.join(PAUSED_PENDING_FILE);
    let mut failed: Vec<DeferredPausedTorrent> = Vec::new();
    for (idx, entry) in pending.iter().enumerate() {
        crate::util::startup_profile("deferred_paused.restore.start");
        match restore_deferred_paused_torrent(&session, &archive, &engine_dir, entry).await {
            Ok(()) => {
                crate::util::startup_profile("deferred_paused.restore.done");
            }
            Err(err) => {
                tracing::warn!(
                    info_hash = %entry.info_hash,
                    error = %format!("{err:#}"),
                    "后台恢复暂停任务失败"
                );
                failed.push(entry.clone());
            }
        }
        let mut remaining = failed.clone();
        remaining.extend(pending[idx + 1..].iter().cloned());
        persist_paused_pending(&pending_path, &remaining);
    }
}

async fn restore_deferred_paused_torrent(
    session: &Arc<Session>,
    archive: &ArchiveContext,
    engine_dir: &Path,
    entry: &DeferredPausedTorrent,
) -> Result<()> {
    let (already_managed, id_used) = session.with_torrents(|iter| {
        let mut already_managed = false;
        let mut id_used = false;
        for (id, handle) in iter {
            if handle.info_hash().as_string() == entry.info_hash {
                already_managed = true;
            }
            if id == entry.id {
                id_used = true;
            }
        }
        (already_managed, id_used)
    });
    if already_managed {
        return Ok(());
    }
    let torrent_path = engine_dir.join(format!("{}.torrent", entry.info_hash));
    let torrent_bytes = fs::read(&torrent_path)
        .with_context(|| format!("无法读取暂停任务的种子数据：{}", torrent_path.display()))?;
    if torrent_bytes.is_empty() {
        bail!("暂停任务的种子数据为空");
    }
    let options = AddTorrentOptions {
        paused: true,
        output_folder: Some(entry.output_folder.clone()),
        only_files: entry.only_files.clone(),
        overwrite: true,
        preferred_id: if id_used { None } else { Some(entry.id) },
        trackers: if entry.trackers.is_empty() {
            None
        } else {
            Some(entry.trackers.clone())
        },
        ..Default::default()
    };
    let response = session
        .add_torrent(
            AddTorrent::TorrentFileBytes(Bytes::from(torrent_bytes)),
            Some(options),
        )
        .await
        .with_context(|| "无法把暂停任务重新加入下载会话")?;
    if let Some(handle) = response.into_handle() {
        tracing::info!(info_hash = %entry.info_hash, "后台恢复暂停任务");
        if handle.is_paused() {
            let session = session.clone();
            let archive = archive.clone();
            let restored = handle;
            tokio::spawn(async move {
                if restored.wait_until_initialized().await.is_ok() && restored.stats().finished {
                    let _ = archive_completed_handle(&session, &restored, &archive).await;
                }
            });
        }
    }
    Ok(())
}

fn save_bt_completed(data_dir: &Path, completed: &HashSet<String>) {
    let path = data_dir.join(BT_COMPLETED_FILE);
    let mut list: Vec<&String> = completed.iter().collect();
    list.sort();
    let Ok(json) = serde_json::to_vec_pretty(&list) else {
        return;
    };
    let tmp = data_dir.join(format!("{BT_COMPLETED_FILE}.tmp"));
    if fs::write(&tmp, &json).is_ok() {
        if fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
            let _ = fs::write(&path, &json);
        }
    } else {
        let _ = fs::write(&path, &json);
    }
}

fn load_bt_archive(data_dir: &Path) -> HashMap<String, ArchivedBtTask> {
    let path = data_dir.join(BT_ARCHIVE_FILE);
    let mut records = HashMap::new();
    let Ok(text) = fs::read_to_string(&path) else {
        return records;
    };
    let Ok(list) = serde_json::from_str::<Vec<ArchivedBtTask>>(&text) else {
        return records;
    };
    let mut list = list;
    let mut changed = false;
    let archive_json_mtime = crate::util::file_mtime_millis(&path);
    for record in &mut list {
        if record.added_at == 0 {
            let torrent_mtime =
                crate::util::file_mtime_millis(&data_dir.join(BT_ARCHIVE_DIR).join(format!("{}.torrent", record.info_hash)));
            record.added_at = torrent_mtime
                .or(archive_json_mtime)
                .unwrap_or_else(crate::util::unix_now_millis)
                .max(1);
            changed = true;
        }
        records.insert(record.info_hash.clone(), record.clone());
    }
    if changed {
        let _ = save_bt_archive(data_dir, &records);
    }
    records
}

/// 旧版 BT 任务缺少添加时间时的回填依据：优先取会话种子文件修改时间，其次归档种子文件/归档索引时间。
fn bt_task_fallback_added_at(data_dir: &Path, info_hash: &str) -> u64 {
    crate::util::file_mtime_millis(&session_dir(data_dir).join(format!("{info_hash}.torrent")))
        .or_else(|| {
            crate::util::file_mtime_millis(
                &data_dir.join(BT_ARCHIVE_DIR).join(format!("{info_hash}.torrent")),
            )
        })
        .or_else(|| crate::util::file_mtime_millis(&data_dir.join(BT_ARCHIVE_FILE)))
        .unwrap_or_else(crate::util::unix_now_millis)
}

fn save_bt_archive(data_dir: &Path, records: &HashMap<String, ArchivedBtTask>) -> Result<()> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("无法创建数据目录 {}", data_dir.display()))?;
    let mut list: Vec<&ArchivedBtTask> = records.values().collect();
    list.sort_by_key(|record| (record.id, record.info_hash.clone()));
    let json = serde_json::to_vec_pretty(&list).context("序列化已归档 BT 任务失败")?;
    let path = data_dir.join(BT_ARCHIVE_FILE);
    let tmp = data_dir.join(format!("{BT_ARCHIVE_FILE}.tmp"));
    if fs::write(&tmp, &json).is_ok() {
        if fs::rename(&tmp, &path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(&path, &json)
        .with_context(|| format!("写入 BT 任务归档失败：{}", path.display()))
}

fn write_archive_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("无法创建归档目录 {}", parent.display()))?;
    }
    let tmp = path.with_file_name(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("archive")
    ));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, bytes).with_context(|| format!("写入归档种子数据失败：{}", path.display()))
}

fn sync_completed_cache_with_archive(archive: &ArchiveContext) {
    let hashes: Vec<String> = archive
        .records
        .read()
        .map(|guard| guard.keys().cloned().collect())
        .unwrap_or_default();
    if hashes.is_empty() {
        return;
    }
    if let Ok(mut guard) = archive.completed.write() {
        let mut changed = false;
        for hash in hashes {
            changed |= guard.insert(hash);
        }
        if changed {
            save_bt_completed(&archive.data_dir, &guard);
        }
    }
}

/// 归档已完成并已暂停的 BT 任务，或按设置停止做种后归档，释放 Windows 文件句柄。
async fn archive_ready_completed_tasks(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
) {
    let handles: Vec<ManagedTorrentHandle> = session
        .with_torrents(|iter| iter.map(|(_, handle)| handle.clone()).collect());
    let stop_seeding = settings
        .read()
        .map(|settings| settings.stop_seeding)
        .unwrap_or(true);
    for handle in handles {
        let stats = handle.stats();
        if matches!(stats.state, TorrentStatsState::Initializing { .. }) {
            continue;
        }
        let paused = handle.is_paused() || matches!(stats.state, TorrentStatsState::Paused);
        if stats.finished && (stop_seeding || paused) {
            let _ = archive_completed_handle(session, &handle, archive).await;
        }
    }
}

/// 把已完成 BT 任务从 librqbit 会话归档并移除：先持久化元数据与种子字节，
/// 再从会话删除任务（不删除文件），从而 drop 存储层持有的全部读写句柄。
async fn archive_completed_handle(
    session: &Arc<Session>,
    handle: &ManagedTorrentHandle,
    archive: &ArchiveContext,
) -> Result<ArchivedBtTask> {
    let _ = pause_handle(session, handle).await;
    let stats = handle.stats();
    if !stats.finished {
        bail!("任务尚未下载完成，无法归档");
    }
    let info_hash = handle.info_hash().as_string();
    let output_folder = handle.output_folder().to_path_buf();
    let name = display_name(handle);
    let mut files = Vec::new();
    let mut is_multi_file = false;
    let torrent_bytes = handle
        .with_metadata(|meta| {
            is_multi_file = meta.file_infos.len() > 1;
            for file in &meta.file_infos {
                files.push(ArchivedBtFile {
                    path: file.relative_filename.to_string_lossy().replace('\\', "/"),
                    size: file.len,
                    padding: file.attrs.padding,
                });
            }
            meta.torrent_bytes.clone()
        })
        .map_err(|_| anyhow!("无法读取种子元数据"))?;
    if torrent_bytes.is_empty() {
        bail!("种子元数据为空，无法归档已完成任务");
    }
    let mut trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|url| url.to_string())
        .filter(|url| {
            url.starts_with("http://")
                || url.starts_with("https://")
                || url.starts_with("udp://")
        })
        .collect();
    trackers.sort();

    let added_at = archive.resolve_added_at(&info_hash, 0);
    let record = ArchivedBtTask {
        id: handle.id(),
        info_hash: info_hash.clone(),
        added_at,
        name,
        is_multi_file,
        output_folder,
        total_bytes: stats.total_bytes,
        uploaded_bytes: stats.uploaded_bytes,
        files,
        trackers,
    };
    let archive_dir = archive.data_dir.join(BT_ARCHIVE_DIR);
    fs::create_dir_all(&archive_dir)
        .with_context(|| format!("无法创建归档目录 {}", archive_dir.display()))?;
    write_archive_file(&archive.torrent_path(&info_hash), &torrent_bytes)?;
    archive.insert_save(record.clone())?;

    // 此时归档已落盘，再从会话移除任务以释放存储层文件句柄。
    session
        .delete(TorrentIdOrHash::Id(handle.id()), false)
        .await
        .map_err(|err| anyhow!("从下载会话移除已完成任务失败：{err:#}"))?;
    archive.mark_completed(&info_hash);
    Ok(record)
}

/// 迁移 HTTP 直链任务的文件。
async fn migrate_http_task<F>(
    http: &Arc<HttpManager>,
    info_hash: &str,
    target_dir: &Path,
    on_progress: F,
) -> Result<String>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    let (name, destination, moved) = http.migrate_task(info_hash, target_dir, on_progress).await?;
    let target_display = destination
        .parent()
        .unwrap_or(target_dir)
        .display()
        .to_string();
    if moved {
        Ok(format!("已迁移“{name}”到 {target_display}"))
    } else {
        Ok(format!("“{name}” 已在所选位置：{target_display}"))
    }
}

/// 迁移 BT 任务：从 librqbit 会话移除旧记录（不删文件），移动文件后以新的
/// output_folder 重新加入会话，使 fastresume 与重启后的保存位置同步更新。
async fn migrate_bt_task<F>(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    info_hash: &str,
    target_dir: &Path,
    on_progress: F,
) -> Result<String>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    let target_dir = Settings::validate_download_dir(target_dir)?;
    let handle = find_handle(session, info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    let view = task_view(&handle, false);
    if !view.finished {
        bail!("仅支持迁移已下载完成的任务");
    }
    let old_output_folder = handle.output_folder().to_path_buf();
    let torrent_bytes = handle
        .with_metadata(|meta| meta.torrent_bytes.clone())
        .map_err(|_| anyhow!("无法读取种子元数据"))?;
    let trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|url| url.to_string())
        .filter(|url| {
            url.starts_with("http://")
                || url.starts_with("https://")
                || url.starts_with("udp://")
        })
        .collect();
    let name = view.name.clone();

    let (source, destination, new_output_folder) = if view.is_multi_file {
        let folder_name = old_output_folder
            .file_name()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("无法确定任务保存目录"))?;
        let old_parent = old_output_folder
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if same_dir(&old_parent, &target_dir) {
            return Ok(format!("“{name}” 已在所选位置：{}", old_parent.display()));
        }
        let destination = target_dir.join(&folder_name);
        if destination.exists() {
            bail!("目标位置已存在同名文件夹：{}", destination.display());
        }
        (
            old_output_folder.clone(),
            destination.clone(),
            destination,
        )
    } else {
        let relative_name = handle
            .with_metadata(|meta| {
                meta.file_infos
                    .iter()
                    .find(|file| !file.attrs.padding)
                    .map(|file| file.relative_filename.clone())
            })
            .map_err(|_| anyhow!("无法读取种子元数据"))?
            .ok_or_else(|| anyhow!("无法确定任务文件名"))?;
        if same_dir(&old_output_folder, &target_dir) {
            return Ok(format!(
                "“{name}” 已在所选位置：{}",
                old_output_folder.display()
            ));
        }
        let source = old_output_folder.join(&relative_name);
        let destination = target_dir.join(&relative_name);
        if destination.exists() {
            bail!("目标位置已存在同名文件：{}", destination.display());
        }
        (source, destination, target_dir.clone())
    };
    if !source.exists() {
        bail!("本地文件不存在或已被移动：{}", source.display());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("无法创建目标目录 {}", parent.display()))?;
    }

    // 先停止并移除旧会话记录（不删除磁盘文件），释放文件句柄后再移动。
    session
        .delete(TorrentIdOrHash::Id(handle.id()), false)
        .await
        .map_err(|err| anyhow!("移除旧任务记录失败：{err:#}"))?;

    let source_owned = source.clone();
    let dest_owned = destination.clone();
    let move_result = tokio::task::spawn_blocking(move || {
        move_path_blocking_with_progress(&source_owned, &dest_owned, on_progress)
    })
    .await
    .map_err(|err| anyhow!("迁移线程异常：{err}"))?;
    if let Err(err) = move_result {
        // 文件没有成功移动：以原位置恢复任务记录，避免界面上的任务消失。
        let _ = readd_torrent(
            session,
            settings,
            &torrent_bytes,
            &old_output_folder,
            &trackers,
            false,
        )
        .await;
        return Err(err);
    }

    match readd_torrent(
        session,
        settings,
        &torrent_bytes,
        &new_output_folder,
        &trackers,
        false,
    )
    .await
    {
        Ok(new_handle) => {
            spawn_completion_watcher(
                session.clone(),
                settings.clone(),
                archive.clone(),
                new_handle,
            );
            Ok(format!("已迁移“{name}”到 {}", target_dir.display()))
        }
        Err(err) => {
            // 新位置恢复失败：把文件搬回原处，并重新以旧位置加入会话。
            let source_back = destination.clone();
            let dest_back = source.clone();
            let rollback_move = tokio::task::spawn_blocking(move || {
                move_path_blocking(&source_back, &dest_back)
            })
            .await;
            let restore_result = readd_torrent(
                session,
                settings,
                &torrent_bytes,
                &old_output_folder,
                &trackers,
                false,
            )
            .await;
            match (rollback_move, restore_result) {
                (Ok(Ok(())), Ok(_)) => {
                    Err(anyhow!("更新任务位置失败，已恢复原位置：{err:#}"))
                }
                _ => Err(anyhow!(
                    "更新任务位置失败，且恢复原位置未完全成功，请检查文件：{err:#}"
                )),
            }
        }
    }
}

/// 迁移已归档的 BT 任务：归档任务已没有活动的 librqbit 会话句柄，
/// 直接移动磁盘文件并更新归档中的保存位置，继续保持文件句柄释放状态。
async fn migrate_archived_bt_task<F>(
    archive: &ArchiveContext,
    info_hash: &str,
    target_dir: &Path,
    on_progress: F,
) -> Result<String>
where
    F: FnMut(u64, u64) + Send + 'static,
{
    let target_dir = Settings::validate_download_dir(target_dir)?;
    let record = archive
        .get(info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    let name = record.name.clone();
    let old_output_folder = record.output_folder.clone();

    let (source, destination, new_output_folder) = if record.is_multi_file {
        let folder_name = old_output_folder
            .file_name()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("无法确定任务保存目录"))?;
        let old_parent = old_output_folder
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        if same_dir(&old_parent, &target_dir) {
            return Ok(format!("“{name}” 已在所选位置：{}", old_parent.display()));
        }
        let destination = target_dir.join(&folder_name);
        if destination.exists() {
            bail!("目标位置已存在同名文件夹：{}", destination.display());
        }
        (
            old_output_folder.clone(),
            destination.clone(),
            destination,
        )
    } else {
        let relative_name = record
            .files
            .iter()
            .find(|file| !file.padding)
            .map(|file| PathBuf::from(&file.path))
            .ok_or_else(|| anyhow!("无法确定任务文件名"))?;
        if same_dir(&old_output_folder, &target_dir) {
            return Ok(format!(
                "“{name}” 已在所选位置：{}",
                old_output_folder.display()
            ));
        }
        let source = old_output_folder.join(&relative_name);
        let destination = target_dir.join(&relative_name);
        if destination.exists() {
            bail!("目标位置已存在同名文件：{}", destination.display());
        }
        (source, destination, target_dir.clone())
    };
    if !source.exists() {
        bail!("本地文件不存在或已被移动：{}", source.display());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("无法创建目标目录 {}", parent.display()))?;
    }

    let source_owned = source.clone();
    let dest_owned = destination.clone();
    tokio::task::spawn_blocking(move || {
        move_path_blocking_with_progress(&source_owned, &dest_owned, on_progress)
    })
    .await
    .map_err(|err| anyhow!("迁移线程异常：{err}"))??;

    let mut updated = archive
        .get(info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    updated.output_folder = new_output_folder;
    archive.insert_save(updated)?;
    Ok(format!("已迁移“{name}”到 {}", target_dir.display()))
}

async fn readd_torrent(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    torrent_bytes: &[u8],
    output_folder: &Path,
    trackers: &[String],
    paused: bool,
) -> Result<ManagedTorrentHandle> {
    let _ = settings;
    fs::create_dir_all(output_folder)
        .with_context(|| format!("无法创建目录 {}", output_folder.display()))?;
    let options = AddTorrentOptions {
        paused,
        overwrite: true,
        output_folder: Some(path_to_string(output_folder)?),
        trackers: if trackers.is_empty() {
            None
        } else {
            Some(trackers.to_vec())
        },
        ..Default::default()
    };
    let response = session
        .add_torrent(
            AddTorrent::from_bytes(Bytes::copy_from_slice(torrent_bytes)),
            Some(options),
        )
        .await
        .map_err(|err| anyhow!("恢复任务失败：{err:#}"))?;
    match response {
        AddTorrentResponse::Added(_, handle) | AddTorrentResponse::AlreadyManaged(_, handle) => {
            Ok(handle)
        }
        AddTorrentResponse::ListOnly(_) => bail!("意外的仅解析结果，任务未恢复"),
    }
}

struct BtVerifyOutcome {
    name: String,
    passed: bool,
    total_files: usize,
    failed_files: Vec<String>,
    failed_bytes: u64,
}

/// 重新检查已完成 BT 任务的所有文件：
/// 移除旧会话记录（保留文件与种子字节），清除断点后以暂停状态重新加入，
/// 让 librqbit 的初始化阶段按种子 SHA-1 分片重新哈希全部文件；
/// 损坏或缺失的分片会被记为未完成，最终未完成的文件即为校验失败文件。
async fn verify_bt_task(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    info_hash: &str,
    previously_failed: bool,
) -> Result<BtVerifyOutcome> {
    let existing_handle = find_handle(session, info_hash);
    let (old_output_folder, torrent_bytes, trackers, name, was_paused, from_archive) =
        if let Some(handle) = existing_handle.as_ref() {
            let view = task_view(handle, false);
            if !view.finished && !previously_failed {
                bail!("仅支持校验已下载完成的任务");
            }
            let torrent_bytes = handle
                .with_metadata(|meta| meta.torrent_bytes.to_vec())
                .map_err(|_| anyhow!("无法读取种子元数据"))?;
            let trackers: Vec<String> = handle
                .shared()
                .trackers
                .iter()
                .map(|url| url.to_string())
                .filter(|url| {
                    url.starts_with("http://")
                        || url.starts_with("https://")
                        || url.starts_with("udp://")
                })
                .collect();
            (
                handle.output_folder().to_path_buf(),
                torrent_bytes,
                trackers,
                view.name,
                handle.is_paused(),
                false,
            )
        } else {
            let record = archive
                .get(info_hash)
                .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
            let torrent_path = archive.torrent_path(info_hash);
            let torrent_bytes = fs::read(&torrent_path).with_context(|| {
                format!("无法读取归档种子数据：{}", torrent_path.display())
            })?;
            (
                record.output_folder,
                torrent_bytes,
                record.trackers,
                record.name,
                true,
                true,
            )
        };

    if let Some(handle) = existing_handle.as_ref() {
        session
            .delete(TorrentIdOrHash::Id(handle.id()), false)
            .await
            .map_err(|err| anyhow!("移除旧任务记录失败：{err:#}"))?;
    }

    let restore_original = || async {
        if from_archive {
            // 归档记录仍然保留，磁盘文件未被校验改动，无需恢复会话句柄。
            return true;
        }
        match readd_torrent(
            session,
            settings,
            &torrent_bytes,
            &old_output_folder,
            &trackers,
            was_paused,
        )
        .await
        {
            Ok(handle) => {
                if !was_paused {
                    spawn_completion_watcher(
                        session.clone(),
                        settings.clone(),
                        archive.clone(),
                        handle,
                    );
                }
                true
            }
            Err(_) => false,
        }
    };

    let new_handle = match readd_torrent(
        session,
        settings,
        &torrent_bytes,
        &old_output_folder,
        &trackers,
        true,
    )
    .await
    {
        Ok(handle) => handle,
        Err(err) => {
            if from_archive {
                return Err(anyhow!("重新加载种子校验失败：{err:#}"));
            }
            let restored = restore_original().await;
            if restored {
                return Err(anyhow!("重新加载种子校验失败，已恢复原任务：{err:#}"));
            }
            return Err(anyhow!(
                "重新加载种子校验失败，且恢复原任务失败：{err:#}"
            ));
        }
    };

    if let Err(err) = new_handle.wait_until_initialized().await {
        let _ = session
            .delete(TorrentIdOrHash::Id(new_handle.id()), false)
            .await;
        if !from_archive {
            let _ = restore_original().await;
        }
        return Err(anyhow!("等待文件校验失败：{err:#}"));
    }

    let stats = new_handle.stats();
    let mut file_rows: Vec<(usize, String, u64, bool)> = Vec::new();
    let metadata_result = new_handle
        .with_metadata(|meta| {
            for (idx, file) in meta.file_infos.iter().enumerate() {
                file_rows.push((
                    idx,
                    file.relative_filename.to_string_lossy().replace('\\', "/"),
                    file.len,
                    file.attrs.padding,
                ));
            }
        })
        .map_err(|_| anyhow!("无法读取种子文件列表"));
    if let Err(err) = metadata_result {
        let _ = session
            .delete(TorrentIdOrHash::Id(new_handle.id()), false)
            .await;
        if !from_archive {
            let _ = restore_original().await;
        }
        return Err(err);
    }
    let mut total_files = 0usize;
    let mut failed_files = Vec::new();
    let mut failed_bytes = 0u64;
    for (idx, path, len, padding) in file_rows {
        if padding {
            continue;
        }
        total_files += 1;
        let have = stats
            .file_progress
            .get(idx)
            .copied()
            .unwrap_or(0)
            .min(len);
        if have < len {
            failed_files.push(path);
            failed_bytes += len.saturating_sub(have);
        }
    }
    let passed = stats.finished && failed_files.is_empty();
    if from_archive {
        // 归档任务校验结束后再次从会话移除，继续保持文件句柄释放。
        session
            .delete(TorrentIdOrHash::Id(new_handle.id()), false)
            .await
            .map_err(|err| anyhow!("文件校验完成，但释放文件句柄失败：{err:#}"))?;
    } else if passed && !was_paused {
        // 原本在继续做种的任务校验通过后恢复做种；启用「完成后停止做种」时仍由观察者自动暂停。
        let _ = resume_task_inner(session, settings, archive, info_hash).await;
    }
    Ok(BtVerifyOutcome {
        name,
        passed,
        total_files,
        failed_files,
        failed_bytes,
    })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

async fn open_session(
    settings: &Settings,
    engine_dir: &Path,
) -> Result<(Arc<Session>, Option<String>)> {
    match create_session(settings, engine_dir, settings.listen_port).await {
        Ok(session) => Ok((session, None)),
        Err(first_error) if settings.listen_port != 0 => {
            // 端口冲突时自动退回随机端口，保证应用一定可以启动。
            match create_session(settings, engine_dir, 0).await {
                Ok(session) => Ok((
                    session,
                    Some(format!(
                        "监听端口 {} 不可用，已自动改用其他端口。",
                        settings.listen_port
                    )),
                )),
                Err(_) => Err(first_error),
            }
        }
        Err(err) => Err(err),
    }
}

async fn create_session(
    settings: &Settings,
    engine_dir: &Path,
    listen_port: u16,
) -> Result<Arc<Session>> {
    fs::create_dir_all(engine_dir)
        .with_context(|| format!("无法创建会话目录 {}", engine_dir.display()))?;

    let dht = if settings.dht_enabled {
        Some(DhtSessionConfig {
            bootstrap_addrs: None,
            port: None,
            // 不向系统目录写入 DHT 状态，所有持久化数据都留在应用数据目录。
            persistence: None,
        })
    } else {
        None
    };

    let listen = ListenerOptions {
        listen_addr: SocketAddr::from((Ipv6Addr::UNSPECIFIED, listen_port)),
        enable_upnp_port_forwarding: false,
        ..Default::default()
    };

    let options = SessionOptions {
        dht,
        disable_trackers: false,
        fastresume: true,
        persistence: Some(SessionPersistenceConfig::Json {
            folder: Some(engine_dir.to_path_buf()),
        }),
        listen: Some(listen),
        ratelimits: LimitsConfig {
            download_bps: kib_to_bps_limit(settings.download_limit_kib),
            upload_bps: kib_to_bps_limit(settings.upload_limit_kib),
        },
        concurrent_init_limit: Some(4),
        ..Default::default()
    };

    Session::new_with_opts(settings.download_dir.clone(), options)
        .await
        .map_err(|err| anyhow!("启动下载引擎失败：{err:#}"))
}

async fn pause_handle(session: &Arc<Session>, handle: &ManagedTorrentHandle) -> Result<()> {
    if handle.is_paused() || matches!(handle.stats().state, TorrentStatsState::Paused) {
        return Ok(());
    }
    match session.pause(handle).await {
        Ok(()) => Ok(()),
        Err(err) => {
            // 极短的时间窗口内，初始化检查可能刚结束并落入 Paused 状态。
            if matches!(handle.stats().state, TorrentStatsState::Paused) {
                Ok(())
            } else {
                Err(anyhow!("暂停失败：{err:#}"))
            }
        }
    }
}

/// 暂停任务；若暂停的是一个已完成任务（例如关闭了完成后停止做种、正在做种），
/// 则同时归档并移出会话以释放文件句柄。
async fn pause_bt_task(
    session: &Arc<Session>,
    archive: &ArchiveContext,
    info_hash: &str,
) -> Result<()> {
    let handle = find_handle(session, info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    pause_handle(session, &handle).await?;
    if handle.stats().finished {
        archive_completed_handle(session, &handle, archive).await?;
    }
    Ok(())
}

async fn resume_task_inner(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    info_hash: &str,
) -> Result<()> {
    let handle = find_handle(session, info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    resume_handle(session, &handle).await?;
    spawn_completion_watcher(session.clone(), settings.clone(), archive.clone(), handle);
    Ok(())
}

async fn resume_handle(session: &Arc<Session>, handle: &ManagedTorrentHandle) -> Result<()> {
    match &handle.stats().state {
        TorrentStatsState::Live => Ok(()),
        TorrentStatsState::Paused => session
            .unpause(handle)
            .await
            .map_err(|err| anyhow!("继续下载失败：{err:#}")),
        TorrentStatsState::Initializing { paused } if *paused || handle.is_paused() => {
            // 初始化/校验阶段请求继续：unpause 会清除暂停请求并把 paused 标志置回 false。
            // 如果校验任务本身是以 start_paused=true 启动的（例如重启后恢复的暂停任务），
            // 它结束时会落入 Paused 状态，因此这里再补一个小观察者，等初始化完成后真正启动。
            session
                .unpause(handle)
                .await
                .map_err(|err| anyhow!("继续下载失败：{err:#}"))?;
            let session = session.clone();
            let handle = handle.clone();
            tokio::spawn(async move {
                loop {
                    match handle.stats().state {
                        TorrentStatsState::Paused => {
                            // 只有用户没有再次暂停（paused 标志为 false）时才继续启动。
                            if !handle.is_paused() {
                                let _ = session.unpause(&handle).await;
                            }
                            break;
                        }
                        TorrentStatsState::Initializing { paused } => {
                            if paused {
                                // 用户再次点击了暂停，保持暂停状态。
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(80)).await;
                        }
                        TorrentStatsState::Live | TorrentStatsState::Error => break,
                    }
                }
            });
            Ok(())
        }
        TorrentStatsState::Initializing { .. } => Ok(()),
        TorrentStatsState::Error => bail!("任务处于错误状态，无法继续下载"),
    }
}

/// 手动检查 GitHub 最新 Release；不发送任何设备/任务信息。
async fn check_latest_release(http: &HttpManager) -> Result<Option<String>> {
    let response = tokio::time::timeout(
        Duration::from_secs(15),
        http.client_handle()
            .get("https://api.github.com/repos/huanghaiyang/bt-wind/releases/latest")
            .header("Accept", "application/vnd.github+json")
            .send(),
    )
    .await
    .map_err(|_| anyhow!("连接 GitHub 超时"))?
    .map_err(|err| anyhow!("请求 GitHub 失败：{err}"))?;
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        bail!("GitHub 返回 HTTP {}", status.as_u16());
    }
    let value: serde_json::Value = response.json().await.context("解析 Release 信息失败")?;
    let Some(tag) = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
    else {
        return Ok(None);
    };
    let latest = tag.trim_start_matches(['v', 'V']);
    if latest == crate::settings::APP_VERSION {
        Ok(None)
    } else {
        Ok(Some(tag))
    }
}

fn remove_archive_metadata(archive: &ArchiveContext, info_hash: &str) -> Result<()> {
    archive.remove_save(info_hash)?;
    archive.forget_added_time(info_hash);
    let torrent_path = archive.torrent_path(info_hash);
    if torrent_path.exists() {
        let _ = fs::remove_file(&torrent_path);
    }
    Ok(())
}

async fn delete_archive_files(record: &ArchivedBtTask) -> Result<()> {
    let output_folder = record.output_folder.clone();
    let file_paths: Vec<PathBuf> = record
        .files
        .iter()
        .filter(|file| !file.padding)
        .map(|file| output_folder.join(&file.path))
        .collect();
    delete_downloaded_paths(file_paths, output_folder, record.is_multi_file).await
}

/// 删除已下载文件并清理空目录。所有文件都会尝试删除；即使个别文件被占用，
/// 也把错误返回给调用方，而不是静默忽略并让任务记录直接消失。
async fn delete_downloaded_paths(
    file_paths: Vec<PathBuf>,
    output_folder: PathBuf,
    is_multi_file: bool,
) -> Result<()> {
    tokio::task::spawn_blocking(move || -> Result<()> {
        let mut first_error: Option<anyhow::Error> = None;
        for path in &file_paths {
            if let Err(err) = remove_path_blocking(path) {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
        let mut dirs: Vec<PathBuf> = Vec::new();
        for path in &file_paths {
            let Some(mut current) = path.parent() else {
                continue;
            };
            loop {
                if current == output_folder && !is_multi_file {
                    break;
                }
                if !current.starts_with(&output_folder) {
                    break;
                }
                dirs.push(current.to_path_buf());
                if current == output_folder {
                    break;
                }
                match current.parent() {
                    Some(parent) => current = parent,
                    None => break,
                }
            }
        }
        dirs.sort_by(|a, b| {
            b.components()
                .count()
                .cmp(&a.components().count())
                .then_with(|| a.cmp(b))
        });
        dirs.dedup();
        for dir in dirs {
            let _ = fs::remove_dir(&dir);
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(())
    })
    .await
    .map_err(|err| anyhow!("删除线程异常：{err}"))?
}

async fn delete_bt_task_inner(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    info_hash: &str,
    delete_files: bool,
) -> Result<()> {
    if let Some(handle) = find_handle(session, info_hash) {
        if delete_files {
            // 先记录种子元数据与待删除文件，再只从会话移除任务以释放 librqbit 存储层持有的全部文件句柄。
            // 随后由本程序显式删除文件：librqbit 自带的 delete_files 会吞掉删除错误，
            // 文件被占用时任务已经消失但文件仍留在磁盘，造成“同时删除已下载的文件”失效。
            let output_folder = handle.output_folder().to_path_buf();
            let mut file_paths: Vec<PathBuf> = Vec::new();
            let mut is_multi_file = false;
            let torrent_bytes = handle
                .with_metadata(|meta| {
                    is_multi_file = meta.file_infos.len() > 1;
                    for file in &meta.file_infos {
                        if !file.attrs.padding {
                            file_paths.push(output_folder.join(&file.relative_filename));
                        }
                    }
                    meta.torrent_bytes.clone()
                })
                .map_err(|_| anyhow!("无法读取种子元数据，未删除任务"))?;
            let trackers: Vec<String> = handle
                .shared()
                .trackers
                .iter()
                .map(|url| url.to_string())
                .filter(|url| {
                    url.starts_with("http://")
                        || url.starts_with("https://")
                        || url.starts_with("udp://")
                })
                .collect();
            session
                .delete(TorrentIdOrHash::Id(handle.id()), false)
                .await
                .map_err(|err| anyhow!("删除失败：{err:#}"))?;
            if let Err(err) = delete_downloaded_paths(file_paths, output_folder.clone(), is_multi_file).await {
                // 文件删除失败（最常见原因是文件正被其他程序占用）：按原位置以暂停状态恢复任务，
                // 避免任务记录消失但文件残留在磁盘上；用户关闭占用程序后可再次删除。
                let restored = readd_torrent(
                    session,
                    settings,
                    &torrent_bytes,
                    &output_folder,
                    &trackers,
                    true,
                )
                .await;
                let detail = format_error_with_busy_hint(&err);
                return match restored {
                    Ok(_) => Err(anyhow!("{detail}；任务已保留，请关闭占用文件的程序后重试")),
                    Err(restore_err) => Err(anyhow!(
                        "{detail}；且恢复任务失败：{restore_err:#}"
                    )),
                };
            }
            // 迁移/校验期间可能同时保留归档占位，这里只清理归档元数据（文件已显式删除）。
            remove_archive_metadata(archive, info_hash)?;
            return Ok(());
        }
        session
            .delete(TorrentIdOrHash::Id(handle.id()), false)
            .await
            .map_err(|err| anyhow!("删除失败：{err:#}"))?;
        // 迁移/校验期间可能同时保留归档占位，这里只清理归档元数据。
        remove_archive_metadata(archive, info_hash)?;
        return Ok(());
    }
    let Some(record) = archive.get(info_hash) else {
        bail!("任务不存在或已被删除");
    };
    if delete_files {
        delete_archive_files(&record).await?;
    }
    remove_archive_metadata(archive, info_hash)?;
    Ok(())
}

/// 修复已归档任务中校验失败的文件：按归档种子重新加入会话并只下载缺失/损坏分片，
/// 完成后重新归档并释放文件句柄。
async fn repair_archived_bt_task(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    info_hash: &str,
) -> Result<()> {
    let record = archive
        .get(info_hash)
        .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
    let torrent_path = archive.torrent_path(info_hash);
    let torrent_bytes = fs::read(&torrent_path)
        .with_context(|| format!("无法读取归档种子数据：{}", torrent_path.display()))?;
    let handle = readd_torrent(
        session,
        settings,
        &torrent_bytes,
        &record.output_folder,
        &record.trackers,
        false,
    )
    .await
    .map_err(|err| anyhow!("重新加载种子失败：{err:#}"))?;
    let mut failure: Option<String> = None;
    loop {
        let stats = handle.stats();
        if stats.finished {
            break;
        }
        if matches!(stats.state, TorrentStatsState::Error) {
            failure = Some(
                stats
                    .error
                    .clone()
                    .unwrap_or_else(|| "重新下载发生错误".to_string()),
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    if let Some(message) = failure {
        let _ = session
            .delete(TorrentIdOrHash::Id(handle.id()), false)
            .await;
        return Err(anyhow!(message));
    }
    if let Err(err) = archive_completed_handle(session, &handle, archive).await {
        let _ = session
            .delete(TorrentIdOrHash::Id(handle.id()), false)
            .await;
        return Err(err);
    }
    Ok(())
}

async fn do_add_magnet(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    raw: &str,
    target_dir: &Path,
    paused: bool,
    initial_peers: Option<Vec<SocketAddr>>,
    only_files: Option<Vec<usize>>,
) -> Result<AddedTask> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("磁力链接不能为空");
    }

    let normalized = if trimmed.len() == 40
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        format!("magnet:?xt=urn:btih:{trimmed}")
    } else {
        trimmed.to_string()
    };

    let magnet = Magnet::parse(&normalized)
        .map_err(|err| anyhow!("磁力链接格式不正确：{err}"))?;
    let info_hash = magnet
        .as_id20()
        .ok_or_else(|| anyhow!("该磁力链接缺少 BTv1 特征码，暂不支持纯 BTv2 种子"))?;
    let info_hash_string = info_hash.as_string();

    if let Some(existing) = session.with_torrents(|iter| {
        let mut found = None;
        for (_, handle) in iter {
            if handle.info_hash() == info_hash {
                found = Some(handle.clone());
                break;
            }
        }
        found
    }) {
        return Ok(AddedTask {
            info_hash: info_hash_string,
            name: display_name(&existing),
            already_managed: true,
            handle: Some(existing),
        });
    }
    if let Some(record) = archive.get(&info_hash_string) {
        return Ok(AddedTask {
            info_hash: info_hash_string,
            name: record.name,
            already_managed: true,
            handle: None,
        });
    }

    fs::create_dir_all(target_dir)
        .with_context(|| format!("无法创建下载目录 {}", target_dir.display()))?;

    // 第一步只解析元数据：既能拿到种子名来创建多文件根目录，也避免无用的磁盘预分配。
    let list_options = AddTorrentOptions {
        paused: true,
        list_only: true,
        overwrite: false,
        initial_peers: initial_peers.clone(),
        ..Default::default()
    };
    let selected_files = only_files.map(|list| {
        let mut list = list;
        list.sort_unstable();
        list.dedup();
        list
    });
    let list_response = tokio::time::timeout(
        ADD_TIMEOUT,
        session.add_torrent(AddTorrent::from_url(normalized.clone()), Some(list_options)),
    )
    .await
    .map_err(|_| {
        anyhow!("获取种子信息超时：2 分钟内没有连接到可用节点。请检查磁力链接、网络或 Tracker。")
    })?
    .map_err(|err| anyhow!("解析磁力链接失败：{err:#}"))?;

    let list = match list_response {
        AddTorrentResponse::ListOnly(list) => list,
        AddTorrentResponse::AlreadyManaged(_, handle) => {
            return Ok(AddedTask {
                info_hash: info_hash_string,
                name: display_name(&handle),
                already_managed: true,
                handle: Some(handle),
            });
        }
        AddTorrentResponse::Added(_, handle) => {
            if paused {
                pause_handle(session, &handle).await?;
            }
            archive.record_added_time(&info_hash_string, crate::util::unix_now_millis());
            spawn_completion_watcher(
                session.clone(),
                settings.clone(),
                archive.clone(),
                handle.clone(),
            );
            return Ok(AddedTask {
                info_hash: info_hash_string,
                name: display_name(&handle),
                already_managed: false,
                handle: Some(handle),
            });
        }
    };

    let name = list
        .info
        .name()
        .map(|n| n.into_owned())
        .filter(|n| !n.is_empty());
    let is_multi = list.info.iter_file_lengths().count() > 1;
    let output_dir = destination_root(target_dir, name.as_deref(), is_multi);
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("无法创建下载目录 {}", output_dir.display()))?;

    // 始终以运行态创建任务，如需暂停则在创建后立刻请求暂停。
    // librqbit 的“以暂停态初始化”在初始化期间被继续时存在状态机竞态，
    // 采用“先开始、再暂停/继续”的路径更稳妥。
    let add_options = AddTorrentOptions {
        paused: false,
        overwrite: true,
        output_folder: Some(path_to_string(&output_dir)?),
        initial_peers,
        only_files: selected_files,
        ..Default::default()
    };
    let response = session
        .add_torrent(
            AddTorrent::from_bytes(list.torrent_bytes),
            Some(add_options),
        )
        .await
        .map_err(|err| anyhow!("创建下载任务失败：{err:#}"))?;

    let added = added_from_response(response)?;
    if let Some(handle) = added.handle.as_ref() {
        if paused && !added.already_managed {
            pause_handle(session, handle).await?;
        }
        if !added.already_managed {
            archive.record_added_time(&added.info_hash, crate::util::unix_now_millis());
        }
        spawn_completion_watcher(
            session.clone(),
            settings.clone(),
            archive.clone(),
            handle.clone(),
        );
    }
    Ok(added)
}

#[cfg(test)]
async fn do_add_torrent(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    bytes: &[u8],
    target_dir: &Path,
    paused: bool,
    initial_peers: Option<Vec<SocketAddr>>,
) -> Result<AddedTask> {
    let parsed = parse_torrent_bytes(bytes)?;
    do_add_parsed_torrent(
        session,
        settings,
        archive,
        bytes,
        &parsed,
        target_dir,
        paused,
        initial_peers,
        None,
    )
    .await
}

/// 使用已经解析校验过的元数据把本地种子加入 librqbit 会话。
/// 本地种子建立任务不再设置总超时：大量文件在慢盘上初始化可能超过两分钟，
/// 旧实现会在等待会话写锁时超时并丢弃队列后面的添加任务。
async fn do_add_parsed_torrent(
    session: &Arc<Session>,
    settings: &Arc<RwLock<Settings>>,
    archive: &ArchiveContext,
    bytes: &[u8],
    parsed: &ParsedTorrent,
    target_dir: &Path,
    paused: bool,
    initial_peers: Option<Vec<SocketAddr>>,
    only_files: Option<Vec<usize>>,
) -> Result<AddedTask> {
    if bytes.is_empty() {
        bail!("种子文件为空");
    }

    let info_hash_string = parsed.info_hash.clone();
    if let Some(existing) = session.with_torrents(|iter| {
        let mut found = None;
        for (_, handle) in iter {
            if handle.info_hash().as_string() == info_hash_string {
                found = Some(handle.clone());
                break;
            }
        }
        found
    }) {
        return Ok(AddedTask {
            info_hash: info_hash_string,
            name: display_name(&existing),
            already_managed: true,
            handle: Some(existing),
        });
    }
    if let Some(record) = archive.get(&info_hash_string) {
        return Ok(AddedTask {
            info_hash: info_hash_string,
            name: record.name,
            already_managed: true,
            handle: None,
        });
    }

    let output_dir = destination_root(target_dir, parsed.name.as_deref(), parsed.is_multi_file);
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("无法创建下载目录 {}", output_dir.display()))?;

    let selected_files = only_files.and_then(|list| {
        let mut list = list;
        list.sort_unstable();
        list.dedup();
        (!list.is_empty()).then_some(list)
    });
    let options = AddTorrentOptions {
        paused: false,
        overwrite: true,
        output_folder: Some(path_to_string(&output_dir)?),
        initial_peers,
        only_files: selected_files,
        ..Default::default()
    };
    let response = session
        .add_torrent(
            AddTorrent::from_bytes(Bytes::copy_from_slice(bytes)),
            Some(options),
        )
        .await
        .map_err(|err| anyhow!("创建下载任务失败：{err:#}"))?;

    let added = added_from_response(response)?;
    if let Some(handle) = added.handle.as_ref() {
        if paused && !added.already_managed {
            pause_handle(session, handle).await?;
        }
        if !added.already_managed {
            // 放在暂停请求之后记录，避免落盘耗时让“以暂停状态添加”的任务先下载部分分片。
            archive.record_added_time(&added.info_hash, crate::util::unix_now_millis());
        }
        spawn_completion_watcher(
            session.clone(),
            settings.clone(),
            archive.clone(),
            handle.clone(),
        );
    }
    Ok(added)
}

/// 解析线程：读取 `.torrent` 并在独立线程中完成完整元数据解析。
/// 单个任务失败或解析线程内 panic 都只影响该任务，线程继续处理队列中的后续种子。
fn run_torrent_parse_worker(
    rx: Arc<Mutex<std_mpsc::Receiver<TorrentParseJob>>>,
    add_tx: UnboundedSender<ParsedTorrentJob>,
    events_tx: UnboundedSender<EngineEvent>,
) {
    loop {
        let job = {
            let guard = match rx.lock() {
                Ok(guard) => guard,
                Err(_) => break,
            };
            match guard.recv() {
                Ok(job) => job,
                Err(_) => break,
            }
        };
        let TorrentParseJob {
            job_id,
            input,
            target_dir,
            paused,
            only_files,
        } = job;

        let outcome = std::panic::catch_unwind(AssertUnwindSafe(
            move || -> Result<(Vec<u8>, ParsedTorrent), String> {
                let bytes = match input {
                    TorrentInput::Path(path) => {
                        let (_, bytes) = read_torrent_file(&path)?;
                        bytes
                    }
                    TorrentInput::Bytes(bytes) => bytes,
                };
                let parsed = parse_torrent_bytes(&bytes).map_err(|err| format!("{err:#}"))?;
                Ok((bytes, parsed))
            },
        ));

        match outcome {
            Ok(Ok((bytes, parsed))) => {
                if add_tx
                    .send(ParsedTorrentJob {
                        job_id,
                        bytes,
                        parsed,
                        target_dir,
                        paused,
                        only_files,
                    })
                    .is_err()
                {
                    break;
                }
            }
            Ok(Err(message)) => {
                let _ = events_tx.send(EngineEvent::AddFailed { job_id, message });
            }
            Err(_) => {
                let _ = events_tx.send(EngineEvent::AddFailed {
                    job_id,
                    message: "解析种子时发生内部错误".to_string(),
                });
            }
        }
    }
}

/// 串行添加线程：librqbit 添加大量文件种子时会持有会话写锁并同步打开所有文件，
/// 这里保证同一时间只有一个添加任务访问会话，且某个种子失败不会中断后续队列。
async fn run_torrent_add_worker(
    session: Arc<Session>,
    settings: Arc<RwLock<Settings>>,
    archive: ArchiveContext,
    events_tx: UnboundedSender<EngineEvent>,
    mut rx: UnboundedReceiver<ParsedTorrentJob>,
) {
    while let Some(job) = rx.recv().await {
        let ParsedTorrentJob {
            job_id,
            bytes,
            parsed,
            target_dir,
            paused,
            only_files,
        } = job;
        let outcome = AssertUnwindSafe(do_add_parsed_torrent(
            &session,
            &settings,
            &archive,
            &bytes,
            &parsed,
            &target_dir,
            paused,
            None,
            only_files,
        ))
        .catch_unwind()
        .await;

        let event = match outcome {
            Ok(Ok(added)) => EngineEvent::TaskAdded {
                job_id,
                info_hash: added.info_hash,
                name: added.name,
                already_managed: added.already_managed,
            },
            Ok(Err(err)) => EngineEvent::AddFailed {
                job_id,
                message: format!("{err:#}"),
            },
            Err(_) => EngineEvent::AddFailed {
                job_id,
                message: "添加种子时发生内部错误".to_string(),
            },
        };
        if events_tx.send(event).is_err() {
            break;
        }
    }
}

fn added_from_response(response: AddTorrentResponse) -> Result<AddedTask> {
    match response {
        AddTorrentResponse::Added(_, handle) => Ok(AddedTask {
            info_hash: handle.info_hash().as_string(),
            name: display_name(&handle),
            already_managed: false,
            handle: Some(handle),
        }),
        AddTorrentResponse::AlreadyManaged(_, handle) => Ok(AddedTask {
            info_hash: handle.info_hash().as_string(),
            name: display_name(&handle),
            already_managed: true,
            handle: Some(handle),
        }),
        AddTorrentResponse::ListOnly(_) => bail!("意外的仅解析结果，任务未创建"),
    }
}

fn spawn_completion_watcher(
    session: Arc<Session>,
    settings: Arc<RwLock<Settings>>,
    archive: ArchiveContext,
    handle: ManagedTorrentHandle,
) {
    if handle.is_paused() {
        return;
    }
    tokio::spawn(async move {
        if handle.wait_until_completed().await.is_err() {
            return;
        }
        // 下载完成后的动作只执行一次（默认 None 不执行任何操作）。
        let action = settings
            .read()
            .map(|s| s.after_complete)
            .unwrap_or(crate::settings::AfterComplete::None);
        if action != crate::settings::AfterComplete::None {
            let path = handle.output_folder().to_path_buf();
            tokio::task::spawn_blocking(move || {
                let _ = crate::util::perform_after_complete(action, &path);
            });
        }
        let seeding_started = Instant::now();
        let hash = handle.info_hash().as_string();
        loop {
            let (stop_seeding, ratio_limit, time_limit_minutes) = settings
                .read()
                .map(|s| (s.stop_seeding, s.seed_ratio_limit, s.seed_time_limit_minutes))
                .unwrap_or((true, 0.0, 0));
            let stats = handle.stats();
            let ratio = if stats.progress_bytes > 0 {
                stats.uploaded_bytes as f64 / stats.progress_bytes as f64
            } else {
                0.0
            };
            let ratio_reached = ratio_limit > 0.0 && ratio >= ratio_limit;
            let time_reached = time_limit_minutes > 0
                && seeding_started.elapsed().as_secs() >= time_limit_minutes.saturating_mul(60);
            if stop_seeding || ratio_reached || time_reached {
                if archive_completed_handle(&session, &handle, &archive)
                    .await
                    .is_err()
                {
                    // 归档失败时保持旧行为：至少暂停做种，避免继续上传。
                    let _ = session.pause(&handle).await;
                }
                break;
            }
            // 任务可能已被用户删除/归档；会话里不存在时停止观察。
            if find_handle(&session, &hash).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

fn find_handle(session: &Arc<Session>, info_hash: &str) -> Option<ManagedTorrentHandle> {
    session.with_torrents(|iter| {
        let mut found = None;
        for (_, handle) in iter {
            if handle.info_hash().as_string() == info_hash {
                found = Some(handle.clone());
                break;
            }
        }
        found
    })
}

fn display_name(handle: &ManagedTorrentHandle) -> String {
    handle
        .name()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("任务 {}", handle.id()))
}

struct TaskViewObservation {
    view: TaskView,
    initializing: bool,
    actual_finished: bool,
}

fn task_view(handle: &ManagedTorrentHandle, completed_hint: bool) -> TaskView {
    observe_task_view(handle, completed_hint).view
}

fn observe_task_view(handle: &ManagedTorrentHandle, completed_hint: bool) -> TaskViewObservation {
    let stats = handle.stats();
    let initializing = matches!(stats.state, TorrentStatsState::Initializing { .. });
    let actual_finished = stats.finished;
    let has_metadata = handle.with_metadata(|_| ()).is_ok();
    let name = display_name(handle);
    let content_path = handle.output_folder().to_path_buf();
    let info_hash = handle.info_hash().as_string();

    let mut files = Vec::new();
    let mut is_multi_file = false;
    let _ = handle.with_metadata(|meta| {
        is_multi_file = meta.file_infos.len() > 1;
        for (idx, file) in meta.file_infos.iter().enumerate() {
            let have = stats
                .file_progress
                .get(idx)
                .copied()
                .unwrap_or(0)
                .min(file.len);
            files.push(FileView {
                path: file.relative_filename.to_string_lossy().replace('\\', "/"),
                size: file.len,
                progress_bytes: have,
                padding: file.attrs.padding,
            });
        }
    });

    let mut trackers: Vec<String> = handle
        .shared()
        .trackers
        .iter()
        .map(|url| url.to_string())
        .collect();
    trackers.sort();

    let total_bytes = stats.total_bytes;
    let mut progress_bytes = stats.progress_bytes.min(total_bytes.max(stats.progress_bytes));
    let mut finished = stats.finished;
    let mut progress = if finished {
        1.0
    } else if total_bytes > 0 {
        (progress_bytes as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    // 已确认完成的 BT 任务在重启后的快速校验/初始化阶段仍按「已完成」展示，
    // 避免进度条从 0 重新出现或短暂显示成「已暂停」。
    if completed_hint && initializing {
        finished = true;
        progress_bytes = total_bytes.max(stats.progress_bytes);
        progress = 1.0;
        for file in &mut files {
            file.progress_bytes = file.size;
        }
    }

    let (download_bps, upload_bps, peers_live, peers_seen) = match stats.live.as_ref() {
        Some(live) => (
            (live.download_speed.mbps * 1024.0 * 1024.0).max(0.0) as u64,
            (live.upload_speed.mbps * 1024.0 * 1024.0).max(0.0) as u64,
            live.snapshot.peer_stats.live,
            live.snapshot.peer_stats.seen,
        ),
        None => (0, 0, 0, 0),
    };

    let eta_secs = if !finished && download_bps > 0 {
        Some(total_bytes.saturating_sub(progress_bytes) / download_bps)
    } else {
        None
    };

    let is_paused = handle.is_paused();
    let seeding = finished && matches!(stats.state, TorrentStatsState::Live);
    let status = match &stats.state {
        TorrentStatsState::Error => TaskStatus::Error(
            stats
                .error
                .clone()
                .unwrap_or_else(|| "任务发生未知错误".to_string()),
        ),
        _ if finished => TaskStatus::Completed,
        TorrentStatsState::Initializing { paused } => {
            // librqbit 允许在初始化/校验阶段请求暂停，此时底层状态仍标记为 Initializing，
            // 但 `paused == true` 表示任务已经停止推进。界面与调度统一显示为“已暂停”。
            if *paused || is_paused {
                TaskStatus::Paused
            } else if has_metadata {
                TaskStatus::Checking
            } else {
                TaskStatus::FetchingMetadata
            }
        }
        TorrentStatsState::Live => {
            if has_metadata {
                TaskStatus::Downloading
            } else {
                TaskStatus::FetchingMetadata
            }
        }
        TorrentStatsState::Paused => TaskStatus::Paused,
    };

    TaskViewObservation {
        view: TaskView {
            id: handle.id(),
            added_at: 0,
            info_hash,
            name,
            status,
            kind: TaskKind::Torrent,
            url: String::new(),
            total_bytes,
            progress_bytes,
            progress,
            download_bps,
            upload_bps,
            uploaded_bytes: stats.uploaded_bytes,
            peers_live,
            peers_seen,
            eta_secs,
            is_multi_file,
            content_path,
            files: Arc::new(files),
            trackers,
            error: stats.error,
            finished,
            seeding,
            has_metadata,
            migrating: false,
            migrate_progress: 0.0,
            migrate_bytes: 0,
            migrate_total_bytes: 0,
            verify: VerifyState::NotChecked,
            update: UpdateState::NotSupported,
            queued: false,
            speed_limit_kib: 0,
        },
        initializing,
        actual_finished,
    }
}

pub fn sanitize_folder_name(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "BT Wind 下载".to_string();
    }

    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved { format!("_{cleaned}") } else { cleaned }
}

fn destination_root(base: &Path, name: Option<&str>, is_multi: bool) -> PathBuf {
    if is_multi {
        let folder = name
            .map(sanitize_folder_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "BT Wind 下载".to_string());
        base.join(folder)
    } else {
        base.to_path_buf()
    }
}

fn path_to_string(path: &Path) -> Result<String> {
    path.to_str()
        .map(|s| s.to_owned())
        .ok_or_else(|| anyhow!("保存路径包含无法识别的字符"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use librqbit::{CreateTorrentOptions, ListenerOptions};
    use std::{
        io::{Read, Write},
        sync::{Mutex, atomic::AtomicU64},
        time::{Instant, SystemTime, UNIX_EPOCH},
    };

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new(tag: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("test-tmp")
                .join(format!("{tag}-{}-{stamp}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_settings(root: &Path) -> Settings {
        Settings {
            download_dir: root.join("downloads"),
            download_limit_kib: 0,
            upload_limit_kib: 0,
            listen_port: 0,
            dht_enabled: false,
            stop_seeding: true,
            ..Settings::default()
        }
    }

    struct Seed {
        session: Arc<Session>,
        torrent_bytes: Vec<u8>,
        magnet: String,
        addr: SocketAddr,
        big: Vec<u8>,
        small: Vec<u8>,
        _tracker: TestTracker,
    }

    /// 测试用极简 HTTP Tracker：返回测试种子的地址，便于任务重新加入会话后仍能找回节点。
    struct TestTracker {
        addr: SocketAddr,
        peer: Arc<Mutex<Option<SocketAddr>>>,
        stop: Arc<AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl TestTracker {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let peer: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
            let thread_peer = peer.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let thread_stop = stop.clone();
            let join = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf);
                            let peer_addr = *thread_peer.lock().unwrap();
                            let mut peers = Vec::new();
                            if let Some(SocketAddr::V4(v4)) = peer_addr {
                                peers.extend_from_slice(&v4.ip().octets());
                                peers.extend_from_slice(&v4.port().to_be_bytes());
                            }
                            let mut body = format!("d8:intervali30e5:peers{}:", peers.len()).into_bytes();
                            body.extend_from_slice(&peers);
                            body.push(b'e');
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                peer,
                stop,
                join: Some(join),
            }
        }

        fn announce_url(&self) -> String {
            format!("http://{}/announce", self.addr)
        }

        fn set_peer(&self, addr: SocketAddr) {
            *self.peer.lock().unwrap() = Some(addr);
        }
    }

    impl Drop for TestTracker {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn seed_local(rt: &Runtime, root: &Path) -> Seed {
        let tracker = TestTracker::start();
        let seed_out = root.join("seed");
        let content_dir = seed_out.join("sample-release");
        fs::create_dir_all(content_dir.join("sub")).unwrap();

        let big: Vec<u8> = (0..(2 * 1024 * 1024))
            .map(|i: usize| ((i * 31 + i / 251) % 251) as u8)
            .collect();
        let small = b"BT Wind end-to-end test data\n".repeat(400);
        fs::write(content_dir.join("hello.txt"), &big).unwrap();
        fs::write(content_dir.join("sub").join("notes.txt"), &small).unwrap();

        rt.block_on(async {
            let options = SessionOptions {
                dht: None,
                disable_trackers: false,
                listen: Some(ListenerOptions {
                    listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                    ipv4_only: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let session = Session::new_with_opts(seed_out.clone(), options)
                .await
                .unwrap();
            let (torrent, handle) = session
                .create_and_serve_torrent(
                    &content_dir,
                    CreateTorrentOptions {
                        name: None,
                        trackers: vec![tracker.announce_url()],
                        piece_length: Some(32 * 1024),
                    },
                )
                .await
                .unwrap();
            handle.wait_until_initialized().await.unwrap();

            let addr = SocketAddr::from(([127, 0, 0, 1], session.listen_addr().unwrap().port()));
            tracker.set_peer(addr);
            Seed {
                session,
                torrent_bytes: torrent.as_bytes().unwrap().to_vec(),
                magnet: torrent.as_magnet().to_string(),
                addr,
                big,
                small,
                _tracker: tracker,
            }
        })
    }

    fn wait_for(
        engine: &Engine,
        seconds: u64,
        predicate: impl Fn(&[TaskView]) -> bool,
    ) -> Vec<TaskView> {
        let started = Instant::now();
        loop {
            let snapshot = engine.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!("等待任务状态超时: {snapshot:#?}");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn wait_archived(engine: &Engine, hash: &str) -> ArchivedBtTask {
        let started = Instant::now();
        loop {
            if find_handle(&engine.session, hash).is_none() && engine.archive.contains(hash) {
                return engine.archive.get(hash).expect("归档记录应存在");
            }
            if started.elapsed() > Duration::from_secs(10) {
                panic!(
                    "等待任务归档超时：handle_exists={} archived={}",
                    find_handle(&engine.session, hash).is_some(),
                    engine.archive.contains(hash)
                );
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    fn assert_downloaded(root: &Path, seed: &Seed) {
        let content = root.join("downloads").join("sample-release");
        assert_eq!(fs::read(content.join("hello.txt")).unwrap(), seed.big);
        assert_eq!(fs::read(content.join("sub").join("notes.txt")).unwrap(), seed.small);
    }

    /// 测试用 HTTP 文件服务器：支持 HEAD、GET、Range 续传，可选择让第一次 GET 中途断开。
    struct TestHttpServer {
        addr: SocketAddr,
        filename: String,
        payload: Arc<Mutex<Vec<u8>>>,
        version: Arc<AtomicU64>,
        cut_first_get: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl TestHttpServer {
        fn start(payload: Vec<u8>, filename: &str, cut_first_get: bool) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let payload = Arc::new(Mutex::new(payload));
            let version = Arc::new(AtomicU64::new(1));
            let stop = Arc::new(AtomicBool::new(false));
            let cut = Arc::new(AtomicBool::new(cut_first_get));
            let filename = filename.to_string();
            let thread_payload = payload.clone();
            let thread_version = version.clone();
            let thread_stop = stop.clone();
            let thread_cut = cut.clone();
            let thread_name = filename.clone();
            let join = std::thread::spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 8192];
                            let n = stream.read(&mut buf).unwrap_or(0);
                            let request = String::from_utf8_lossy(&buf[..n]);
                            let mut lines = request.lines();
                            let first = lines.next().unwrap_or("");
                            let mut range_start: Option<usize> = None;
                            for line in lines {
                                if let Some((name, value)) = line.split_once(':') {
                                    if name.trim().eq_ignore_ascii_case("range") {
                                        if let Some(rest) = value.trim().strip_prefix("bytes=") {
                                            range_start = rest
                                                .split('-')
                                                .next()
                                                .and_then(|s| s.parse::<usize>().ok());
                                        }
                                    }
                                }
                            }
                            let head = first.starts_with("HEAD ");
                            let get = first.starts_with("GET ");
                            if !head && !get {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                continue;
                            }
                            let current_payload = thread_payload.lock().unwrap().clone();
                            let total = current_payload.len();
                            let version = thread_version.load(Ordering::SeqCst);
                            let start = range_start.unwrap_or(0).min(total);
                            let partial = range_start.is_some() && start > 0;
                            let status = if partial { "206 Partial Content" } else { "200 OK" };
                            let mut header = format!(
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{thread_name}\"\r\nAccept-Ranges: bytes\r\nETag: \"v{version}-{total}\"\r\nConnection: close\r\n",
                                total - start
                            );
                            if partial {
                                header.push_str(&format!(
                                    "Content-Range: bytes {start}-{}/{total}\r\n",
                                    total.saturating_sub(1)
                                ));
                            }
                            header.push_str("\r\n");
                            let _ = stream.write_all(header.as_bytes());
                            if get && start < total {
                                let body = &current_payload[start..];
                                if !partial && thread_cut.swap(false, Ordering::SeqCst) {
                                    let cut_len = (body.len() / 2).max(1);
                                    let _ = stream.write_all(&body[..cut_len]);
                                } else {
                                    let _ = stream.write_all(body);
                                }
                                let _ = stream.flush();
                            }
                        }
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                filename,
                payload,
                version,
                cut_first_get: cut,
                stop,
                join: Some(join),
            }
        }

        fn url(&self) -> String {
            format!("http://{}/{}", self.addr, self.filename)
        }

        fn set_payload(&self, payload: Vec<u8>) {
            *self.payload.lock().unwrap() = payload;
            self.version.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Drop for TestHttpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            let _ = &self.cut_first_get;
        }
    }

    fn wait_for_notice(engine: &mut Engine, seconds: u64, needle: &str) -> String {
        let started = Instant::now();
        loop {
            for event in engine.drain_events() {
                if let EngineEvent::Notice { message } = event {
                    if message.contains(needle) {
                        return message;
                    }
                }
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!("等待提示事件超时：{needle}");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn wait_for_action_failed(engine: &mut Engine, seconds: u64, action: &str) -> String {
        let started = Instant::now();
        loop {
            for event in engine.drain_events() {
                if let EngineEvent::ActionFailed {
                    action: failed_action,
                    message,
                } = event
                {
                    if failed_action == action {
                        return message;
                    }
                }
            }
            if started.elapsed() > Duration::from_secs(seconds) {
                panic!("等待失败事件超时：{action}");
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    fn http_test_payload(len: usize) -> Vec<u8> {
        (0..len)
            .map(|i: usize| ((i * 17 + i / 97) % 251) as u8)
            .collect()
    }

    #[test]
    fn sanitizes_folder_names() {
        assert_eq!(sanitize_folder_name("正常 名称"), "正常 名称");
        assert_eq!(sanitize_folder_name("a/b:c*d?. "), "a_b_c_d_");
        assert_eq!(sanitize_folder_name(".."), "BT Wind 下载");
        assert_eq!(sanitize_folder_name("CON"), "_CON");
        assert_eq!(sanitize_folder_name("nul.txt"), "_nul.txt");
    }

    #[test]
    fn magnet_download_end_to_end() {
        let dir = TestDir::new("magnet");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);

        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        assert!(!added.already_managed);
        let hash = added.info_hash.clone();

        let snapshot = wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| t.info_hash == hash && t.status.is_completed())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert_eq!(task.name, "sample-release");
        assert_eq!(task.files.len(), 2);
        assert_eq!(task.progress_bytes, task.total_bytes);
        assert_eq!(task.file_count(), 2);
        assert_downloaded(&dir.path, &seed);

        // 下载完成后自动停止做种（默认设置），并归档移出会话以释放文件句柄。
        wait_archived(&engine, &hash);
        assert!(find_handle(&engine.session, &hash).is_none());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let downloaded = dir.path.join("downloads").join("sample-release").join("hello.txt");
            let started = Instant::now();
            loop {
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0x1 | 0x4)
                    .open(&downloaded)
                {
                    Ok(_) => break,
                    Err(err) if started.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(80));
                        let _ = err;
                    }
                    Err(err) => panic!("应用运行期间已完成文件不应被读写句柄占用: {err}"),
                }
            }
        }

        // 重复添加不会创建第二个任务。
        let duplicate = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        assert!(duplicate.already_managed);
        assert!(duplicate.handle.is_none());
        assert_eq!(engine.snapshot().len(), 1);

        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn torrent_pause_resume_and_delete_end_to_end() {
        let dir = TestDir::new("torrent");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);

        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                true,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();

        // 以暂停状态添加：应停在“已暂停”，不应开始下载。
        let snapshot = wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert_eq!(task.progress_bytes, 0);
        assert_eq!(task.name, "sample-release");

        engine
            .runtime()
            .block_on(resume_task_inner(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &hash,
            ))
            .unwrap();

        wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| t.info_hash == hash && t.status.is_completed())
        });
        assert_downloaded(&dir.path, &seed);

        wait_archived(&engine, &hash);

        engine
            .runtime()
            .block_on(delete_bt_task_inner(&engine.session, &engine.settings, &engine.archive, &hash, true))
            .unwrap();
        assert!(engine.snapshot().is_empty());
        let content = dir.path.join("downloads").join("sample-release");
        assert!(!content.join("hello.txt").exists());

        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn deleting_completed_seeding_bt_task_with_files_removes_downloaded_files() {
        let dir = TestDir::new("torrent-delete-seeding");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut settings = test_settings(&dir.path);
        settings.stop_seeding = false;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        assert_downloaded(&dir.path, &seed);
        assert!(
            find_handle(&engine.session, &hash).is_some(),
            "关闭停止做种后完成任务应留在会话中做种"
        );
        let content = dir.path.join("downloads").join("sample-release");
        engine.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted && engine.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "应收到任务删除事件");
        assert!(
            !content.join("hello.txt").exists()
                && !content.join("sub").join("notes.txt").exists(),
            "做种中的已完成 BT 任务勾选删除文件时，已下载文件应被删除"
        );
        assert!(!content.exists(), "多文件 BT 任务的内容目录应一并清理");
        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn deleting_single_file_bt_task_with_files_removes_downloaded_file() {
        let dir = TestDir::new("torrent-delete-single");
        let seed_rt = Runtime::new().unwrap();
        let tracker = TestTracker::start();
        let seed_out = dir.path.join("seed-single");
        fs::create_dir_all(&seed_out).unwrap();
        let seed_file = seed_out.join("single-movie.bin");
        let payload: Vec<u8> = (0..300_000usize).map(|i| ((i * 17 + 3) % 251) as u8).collect();
        fs::write(&seed_file, &payload).unwrap();
        let (seed_session, torrent_bytes, addr) = seed_rt.block_on(async {
            let options = SessionOptions {
                dht: None,
                disable_trackers: false,
                listen: Some(ListenerOptions {
                    listen_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
                    ipv4_only: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let session = Session::new_with_opts(seed_out.clone(), options)
                .await
                .unwrap();
            let (torrent, handle) = session
                .create_and_serve_torrent(
                    &seed_file,
                    CreateTorrentOptions {
                        name: None,
                        trackers: vec![tracker.announce_url()],
                        piece_length: Some(32 * 1024),
                    },
                )
                .await
                .unwrap();
            handle.wait_until_initialized().await.unwrap();
            let addr = SocketAddr::from(([127, 0, 0, 1], session.listen_addr().unwrap().port()));
            tracker.set_peer(addr);
            (session, torrent.as_bytes().unwrap().to_vec(), addr)
        });

        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &torrent_bytes,
                &engine.download_dir(),
                false,
                Some(vec![addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_archived(&engine, &hash);
        let downloaded = dir.path.join("downloads").join("single-movie.bin");
        assert_eq!(fs::read(&downloaded).unwrap(), payload, "单文件种子应下载到默认保存目录");

        engine.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted && engine.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "应收到任务删除事件");
        assert!(
            !downloaded.exists(),
            "单文件 BT 任务勾选删除文件时，已下载文件应被删除"
        );
        drop(engine);
        seed_rt.block_on(seed_session.stop());
    }

    #[test]
    fn deleting_active_bt_task_with_files_removes_downloaded_files() {
        let dir = TestDir::new("torrent-delete-active");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut settings = test_settings(&dir.path);
        settings.download_limit_kib = 32;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 20, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.progress_bytes > 0)
        });
        engine.pause_task(hash.clone());
        wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        let content = dir.path.join("downloads").join("sample-release");
        assert!(
            content.join("hello.txt").exists() || content.join("sub").join("notes.txt").exists(),
            "暂停后应存在已下载的部分文件"
        );

        engine.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted && engine.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "应收到任务删除事件");
        assert!(
            !content.join("hello.txt").exists()
                && !content.join("sub").join("notes.txt").exists(),
            "同时删除已下载文件时，暂停中的 BT 任务文件应被删除"
        );
        assert!(!content.exists(), "多文件 BT 任务的内容目录应一并清理");
        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[cfg(windows)]
    #[test]
    fn deleting_bt_task_with_locked_file_keeps_task_and_retries() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = TestDir::new("torrent-delete-locked");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut settings = test_settings(&dir.path);
        settings.download_limit_kib = 32;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 20, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.progress_bytes > 0)
        });
        engine
            .runtime()
            .block_on(pause_bt_task(&engine.session, &engine.archive, &hash))
            .unwrap();
        wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        let content = dir.path.join("downloads").join("sample-release");
        let locked_path = content.join("hello.txt");
        assert!(locked_path.is_file(), "暂停后应存在已下载的部分文件");

        // 模拟正在运行的 exe / 播放器：允许读写共享，但不允许删除。
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(&locked_path)
            .unwrap();

        engine.delete_task(hash.clone(), true);
        let message = wait_for_action_failed(&mut engine, 8, "删除任务");
        assert!(
            message.contains("占用") || message.contains("使用") || message.contains("重试"),
            "文件被占用时应返回明确提示，实际：{message}"
        );
        let snapshot = wait_for(&engine, 8, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused() && !t.is_operating())
        });
        assert_eq!(snapshot.len(), 1, "删除文件失败后任务应保留而不是静默消失");
        assert!(locked_path.exists(), "被占用的文件不应被误删或丢失");

        // 关闭占用程序后重试：任务应正常删除，文件与内容目录一并清理。
        drop(lock);
        engine.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted && engine.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "解除占用后应能成功删除任务");
        assert!(!locked_path.exists(), "解除占用后已下载文件应被删除");
        assert!(!content.exists(), "解除占用后任务内容目录应一并清理");
        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn pause_before_completion_then_resume() {
        let dir = TestDir::new("pause");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);

        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();

        // 立即暂停，任务应进入暂停状态（无论当时是否刚开始校验）。
        engine
            .runtime()
            .block_on(pause_bt_task(&engine.session, &engine.archive, &hash))
            .unwrap();
        wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });

        engine
            .runtime()
            .block_on(resume_task_inner(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &hash,
            ))
            .unwrap();
        wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| t.info_hash == hash && t.status.is_completed())
        });
        assert_downloaded(&dir.path, &seed);

        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn suspend_extracts_paused_session_tasks_without_losing_completed_cache() {
        let dir = TestDir::new("defer-paused-json");
        let session_dir = session_dir(&dir.path.join("data"));
        fs::create_dir_all(&session_dir).unwrap();
        let paused_hash = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let done_hash = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let active_hash = "cccccccccccccccccccccccccccccccccccccccc";
        let root = serde_json::json!({
            "torrents": {
                "0": {
                    "info_hash": done_hash,
                    "trackers": [],
                    "output_folder": "D:\\done",
                    "only_files": null,
                    "is_paused": true
                },
                "3": {
                    "info_hash": paused_hash,
                    "trackers": ["udp://tracker.example:6969/announce"],
                    "output_folder": "D:\\paused",
                    "only_files": [1, 2],
                    "is_paused": true
                },
                "4": {
                    "info_hash": active_hash,
                    "trackers": [],
                    "output_folder": "D:\\active",
                    "only_files": null,
                    "is_paused": false
                }
            }
        });
        fs::write(
            session_dir.join("session.json"),
            serde_json::to_vec(&root).unwrap(),
        )
        .unwrap();
        let completed: HashSet<String> = [done_hash.to_string()].into_iter().collect();

        let pending = suspend_paused_session_torrents(&session_dir, &completed);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, 3);
        assert_eq!(pending[0].info_hash, paused_hash);
        assert_eq!(pending[0].output_folder, "D:\\paused");
        assert_eq!(pending[0].only_files, Some(vec![1, 2]));

        let after: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(session_dir.join("session.json")).unwrap())
                .unwrap();
        let torrents = after["torrents"].as_object().unwrap();
        assert!(torrents.contains_key("0"), "已完成缓存的旧任务应保留在会话中");
        assert!(torrents.contains_key("4"), "正在运行的任务应保留在会话中");
        assert!(!torrents.contains_key("3"), "暂停任务应被暂时摘出会话");
        let saved: Vec<DeferredPausedTorrent> = serde_json::from_str(
            &fs::read_to_string(session_dir.join(PAUSED_PENDING_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].info_hash, paused_hash);

        // 模拟上次崩溃前尚未恢复：再次启动时应从待恢复文件找回该暂停任务。
        let pending_again = suspend_paused_session_torrents(&session_dir, &completed);
        assert_eq!(pending_again.len(), 1);
        assert_eq!(pending_again[0].info_hash, paused_hash);
    }

    #[test]
    fn paused_bt_task_restores_in_background_and_resumes() {
        let dir = TestDir::new("defer-paused-resume");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let data = dir.path.join("data");

        let engine = Engine::new(data.clone(), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &engine.download_dir(),
                true,
                Some(vec![seed.addr]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        drop(engine);

        let engine2 = Engine::new(data.clone(), test_settings(&dir.path)).unwrap();
        wait_for(&engine2, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        let pending_path = session_dir(&data).join(PAUSED_PENDING_FILE);
        let started = Instant::now();
        while pending_path.exists() && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!pending_path.exists(), "暂停任务恢复后待恢复记录应清理");

        engine2
            .runtime()
            .block_on(resume_task_inner(
                &engine2.session,
                &engine2.settings,
                &engine2.archive,
                &hash,
            ))
            .unwrap();
        wait_for(&engine2, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        assert_downloaded(&dir.path, &seed);
        wait_archived(&engine2, &hash);
        drop(engine2);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn invalid_magnet_reports_failure_event() {
        let dir = TestDir::new("invalid");
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_magnet("not-a-magnet".to_string(), engine.download_dir(), false);

        let started = Instant::now();
        let mut failure = None;
        while started.elapsed() < Duration::from_secs(5) {
            for event in engine.drain_events() {
                if let EngineEvent::AddFailed { message, .. } = event {
                    failure = Some(message);
                }
            }
            if failure.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let message = failure.expect("应当收到添加失败事件");
        assert!(message.contains("磁力链接格式不正确"), "{message}");
    }

    #[test]
    fn empty_torrent_file_is_rejected() {
        let dir = TestDir::new("empty-torrent");
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let err = match engine.runtime().block_on(do_add_torrent(
            &engine.session,
            &engine.settings,
            &engine.archive,
            &[],
            &engine.download_dir(),
            false,
            None,
        )) {
            Ok(_) => panic!("空种子文件不应添加成功"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("种子文件为空"));
    }

    #[test]
    fn writes_settings_through_engine() {
        let dir = TestDir::new("apply-settings");
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();

        let mut next = engine.settings();
        next.download_limit_kib = 512;
        next.upload_limit_kib = 64;
        next.download_dir = dir.path.join("第二个目录");
        let outcome = engine.apply_settings(next.clone()).unwrap();
        assert!(!outcome.restart_required);
        assert_eq!(outcome.download_dir, next.download_dir);
        assert!(next.download_dir.is_dir());

        let current = engine.settings();
        assert_eq!(current.download_limit_kib, 512);
        assert_eq!(
            engine.session.ratelimits.get_download_bps().unwrap().get(),
            512 * 1024
        );
        assert_eq!(
            engine.session.ratelimits.get_upload_bps().unwrap().get(),
            64 * 1024
        );
        assert_eq!(Settings::load(&dir.path.join("data")), current);

        next.listen_port = 59999;
        let outcome = engine.apply_settings(next).unwrap();
        assert!(outcome.restart_required);
    }

    #[test]
    fn bt_migration_moves_files_and_updates_location() {
        let dir = TestDir::new("bt-migrate");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        assert_downloaded(&dir.path, &seed);
        wait_archived(&engine, &hash);

        let old_root = dir.path.join("downloads").join("sample-release");
        let new_dir = dir.path.join("moved-downloads");

        // 目标位置已有同名文件夹：迁移应失败并保留原位置数据。
        fs::create_dir_all(new_dir.join("sample-release")).unwrap();
        let conflict_file = new_dir.join("sample-release").join("keep.txt");
        fs::write(&conflict_file, b"existing").unwrap();
        engine.migrate_task(hash.clone(), new_dir.clone());
        let message = wait_for_action_failed(&mut engine, 10, "迁移位置");
        assert!(
            message.contains("同名文件夹") || message.contains("已存在"),
            "{message}"
        );
        assert!(old_root.join("hello.txt").is_file());
        assert_eq!(fs::read(&conflict_file).unwrap(), b"existing");
        let snapshot = engine.snapshot();
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert!(!task.migrating);
        assert_eq!(task.content_path, old_root);
        assert!(task.status.is_completed());

        // 清理冲突后重新迁移成功。
        fs::remove_dir_all(new_dir.join("sample-release")).unwrap();
        engine.migrate_task(hash.clone(), new_dir.clone());
        let notice = wait_for_notice(&mut engine, 15, "已迁移");
        assert!(notice.contains("sample-release"), "{notice}");
        let moved_root = new_dir.join("sample-release");
        wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && t.content_path == moved_root
                    && !t.migrating
            })
        });
        assert_eq!(
            fs::read(moved_root.join("hello.txt")).unwrap(),
            seed.big
        );
        assert_eq!(
            fs::read(moved_root.join("sub").join("notes.txt")).unwrap(),
            seed.small
        );
        assert!(!old_root.exists());
        assert!(
            find_handle(&engine.session, &hash).is_none(),
            "迁移后归档任务不应重新打开文件句柄"
        );
        let archived = wait_archived(&engine, &hash);
        assert_eq!(archived.output_folder, moved_root);
        drop(engine);

        // 重启后仍保持新的保存位置。
        let engine2 = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        wait_for(&engine2, 30, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && t.content_path == moved_root
            })
        });
        assert_eq!(
            fs::read(moved_root.join("hello.txt")).unwrap(),
            seed.big
        );
        engine2
            .runtime()
            .block_on(delete_bt_task_inner(
                &engine2.session,
                &engine2.settings,
                &engine2.archive,
                &hash,
                true,
            ))
            .unwrap();
        assert!(
            !moved_root.exists(),
            "重启后删除已迁移的归档任务并勾选删除文件时，迁移后的目录应被清理"
        );
        drop(engine2);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn http_download_pause_migrate_and_delete_end_to_end() {
        let dir = TestDir::new("http-e2e");
        let payload = http_test_payload(400 * 1024);
        let server = TestHttpServer::start(payload.clone(), "http-test-file.bin", false);
        let mut settings = test_settings(&dir.path);
        settings.download_limit_kib = 128;
        // 本用例验证的是单连接下载中途暂停的断点一致性；多连接分段另有独立用例覆盖。
        settings.http_connections = 1;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let url = server.url();
        let target = engine.download_dir();
        engine.add_http(url.clone(), target.clone(), true);

        let snapshot = wait_for(&engine, 10, |tasks| {
            tasks.len() == 1 && tasks[0].status.is_paused()
        });
        let task = snapshot[0].clone();
        assert_eq!(task.kind, TaskKind::Http);
        assert_eq!(task.name, "http-test-file.bin");
        assert_eq!(task.url, url);
        assert_eq!(task.total_bytes, payload.len() as u64);
        let hash = task.info_hash.clone();
        let file_path = target.join("http-test-file.bin");
        assert!(!file_path.exists(), "暂停添加时不应创建文件");

        // 开始下载，等到已有部分数据后暂停。
        engine.resume_task(hash.clone());
        wait_for(&engine, 10, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && matches!(t.status, TaskStatus::Downloading)
                    && t.progress_bytes > 0
            })
        });
        engine.pause_task(hash.clone());
        let paused = wait_for(&engine, 10, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_paused())
        });
        let paused_task = paused.iter().find(|t| t.info_hash == hash).unwrap();
        let paused_bytes = paused_task.progress_bytes;
        assert!(
            paused_bytes > 0 && paused_bytes < payload.len() as u64,
            "暂停时应处于半途：{paused_bytes}"
        );
        assert_eq!(
            fs::metadata(&file_path).unwrap().len(),
            paused_bytes,
            "暂停后文件长度应与进度一致"
        );

        // 取消限速后继续下载，应通过 Range 从断点续传完成。
        let mut next = engine.settings();
        next.download_limit_kib = 0;
        engine.apply_settings(next).unwrap();
        engine.resume_task(hash.clone());
        wait_for(&engine, 20, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && t.progress_bytes == payload.len() as u64
            })
        });
        assert_eq!(fs::read(&file_path).unwrap(), payload);
        let _ = wait_for_notice(&mut engine, 5, "下载完成");

        // 迁移目标存在同名文件：应失败且不覆盖、不移动。
        let new_dir = dir.path.join("http-moved");
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(new_dir.join("http-test-file.bin"), b"occupied").unwrap();
        engine.migrate_task(hash.clone(), new_dir.clone());
        let message = wait_for_action_failed(&mut engine, 10, "迁移位置");
        assert!(message.contains("同名文件"), "{message}");
        assert_eq!(fs::read(&file_path).unwrap(), payload);
        assert_eq!(
            fs::read(new_dir.join("http-test-file.bin")).unwrap(),
            b"occupied"
        );
        let snapshot = engine.snapshot();
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert!(!task.migrating);
        assert_eq!(task.content_path, file_path);

        // 清理冲突后迁移成功。
        fs::remove_file(new_dir.join("http-test-file.bin")).unwrap();
        engine.migrate_task(hash.clone(), new_dir.clone());
        let _ = wait_for_notice(&mut engine, 10, "已迁移");
        let moved_path = new_dir.join("http-test-file.bin");
        wait_for(&engine, 10, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.content_path == moved_path
                    && !t.migrating
                    && t.status.is_completed()
            })
        });
        assert!(!file_path.exists());
        assert_eq!(fs::read(&moved_path).unwrap(), payload);
        drop(engine);

        // 重启后 HTTP 记录的迁移位置仍然保留。
        let mut engine2 = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        wait_for(&engine2, 10, |tasks| {
            tasks.len() == 1
                && tasks[0].info_hash == hash
                && tasks[0].content_path == moved_path
                && tasks[0].status.is_completed()
        });

        // 删除任务并同时删除文件。
        engine2.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine2.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted && engine2.snapshot().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "应收到任务删除事件");
        assert!(engine2.snapshot().is_empty());
        assert!(!moved_path.exists(), "删除任务并勾选删除文件后文件应移除");
    }

    #[test]
    fn restart_shows_completed_task_immediately_without_progress_bar_state() {
        let dir = TestDir::new("restart-completed");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_archived(&engine, &hash);
        drop(engine);

        // 模拟旧版本数据：删除完成缓存后首次启动也不应把已完成任务显示成进度条状态。
        let cache_path = dir.path.join("data").join(BT_COMPLETED_FILE);
        let _ = fs::remove_file(&cache_path);
        let engine2 = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let first = engine2.snapshot();
        let task = first
            .iter()
            .find(|t| t.info_hash == hash)
            .expect("重启后应恢复任务");
        assert_eq!(task.status, TaskStatus::Completed, "重启后首次快照应直接为已完成");
        assert!(task.finished);
        assert_eq!(task.progress, 1.0);
        assert_eq!(task.progress_bytes, task.total_bytes);
        assert!(
            cache_path.exists(),
            "快照线程应写入 BT 完成缓存：{}",
            cache_path.display()
        );
        drop(engine2);

        // 再次启动时直接读取完成缓存，任务仍立即显示为已完成。
        let mut engine3 = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let again = engine3.snapshot();
        let task = again
            .iter()
            .find(|t| t.info_hash == hash)
            .expect("第二次重启应恢复任务");
        assert_eq!(task.status, TaskStatus::Completed);
        assert_eq!(task.progress, 1.0);
        let cached: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&cache_path).unwrap()).unwrap();
        assert!(cached.iter().any(|entry| entry == &hash));

        // 删除任务后完成缓存应同步清理，避免以后重新添加同一任务时误显示已完成。
        engine3.delete_task(hash.clone(), true);
        let started = Instant::now();
        let mut deleted = false;
        while started.elapsed() < Duration::from_secs(8) {
            for event in engine3.drain_events() {
                if let EngineEvent::TaskDeleted { info_hash } = event {
                    if info_hash == hash {
                        deleted = true;
                    }
                }
            }
            if deleted {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(deleted, "应收到任务删除事件");
        let cached: Vec<String> =
            serde_json::from_str(&fs::read_to_string(&cache_path).unwrap_or_default()).unwrap_or_default();
        assert!(!cached.iter().any(|entry| entry == &hash));
        drop(engine3);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn startup_archives_restored_completed_bt_task_and_releases_files() {
        let dir = TestDir::new("startup-archive");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut settings = test_settings(&dir.path);
        // 关闭「完成后停止做种」，任务完成后会继续做种并留在 librqbit 会话中。
        settings.stop_seeding = false;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        drop(added);
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_for(&engine, 10, |_| {
            find_handle(&engine.session, &hash)
                .map(|handle| handle.stats().finished)
                .unwrap_or(false)
        });
        assert!(find_handle(&engine.session, &hash).is_some());
        assert!(engine.archive.get(&hash).is_none());

        // 模拟旧版本数据：任务已完成并暂停，但仍留在会话中（文件句柄未释放）。
        let handle = find_handle(&engine.session, &hash).unwrap();
        engine
            .runtime()
            .block_on(pause_handle(&engine.session, &handle))
            .unwrap();
        drop(handle);
        drop(engine);

        // 新版本首次启动应自动归档旧的已完成任务，并立即以已完成状态展示。
        let engine2 = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let first = engine2.snapshot();
        let task = first
            .iter()
            .find(|t| t.info_hash == hash)
            .expect("应恢复已完成任务");
        assert_eq!(task.status, TaskStatus::Completed);
        assert!(task.finished);
        assert_eq!(task.progress, 1.0);
        wait_archived(&engine2, &hash);
        assert!(find_handle(&engine2.session, &hash).is_none());
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let downloaded = dir.path.join("downloads").join("sample-release").join("hello.txt");
            let started = Instant::now();
            loop {
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .share_mode(0x1 | 0x4)
                    .open(&downloaded)
                {
                    Ok(_) => break,
                    Err(err) if started.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(80));
                        let _ = err;
                    }
                    Err(err) => panic!("启动归档后已完成文件不应被占用: {err}"),
                }
            }
        }
        drop(engine2);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn http_resume_after_connection_drop() {
        let dir = TestDir::new("http-resume");
        let payload = http_test_payload(300 * 1024);
        let server = TestHttpServer::start(payload.clone(), "resume-test.bin", true);
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);

        let snapshot = wait_for(&engine, 20, |tasks| {
            tasks.iter().any(|t| {
                t.kind == TaskKind::Http
                    && t.status.is_completed()
                    && t.progress_bytes == payload.len() as u64
            })
        });
        let task = snapshot
            .iter()
            .find(|t| t.kind == TaskKind::Http)
            .unwrap();
        assert_eq!(task.progress_bytes, payload.len() as u64);
        assert!(task.error.is_none());
        let file_path = engine.download_dir().join("resume-test.bin");
        assert_eq!(fs::read(&file_path).unwrap(), payload);
    }

    #[test]
    fn bt_verify_detects_corruption_and_redownloads_failed_file() {
        let dir = TestDir::new("bt-verify");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_archived(&engine, &hash);
        assert_downloaded(&dir.path, &seed);

        // 破坏其中一个文件：模拟磁盘损坏 / 被外部修改。
        let content = dir.path.join("downloads").join("sample-release");
        let hello_path = content.join("hello.txt");
        let notes_path = content.join("sub").join("notes.txt");
        let corrupted = vec![0u8; seed.big.len()];
        fs::write(&hello_path, &corrupted).unwrap();

        engine.verify_task(hash.clone());
        let snapshot = wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.verify.is_failed())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        let VerifyState::Failed {
            failed_files,
            failed_bytes,
            ..
        } = &task.verify
        else {
            panic!("应处于校验失败状态：{:?}", task.verify);
        };
        assert_eq!(failed_files.as_slice(), ["hello.txt"]);
        assert!(*failed_bytes > 0);
        assert_eq!(task.status, TaskStatus::Completed);
        let notice = wait_for_notice(&mut engine, 5, "未通过校验");
        assert!(notice.contains("1 个文件"), "{notice}");

        // 只重新下载校验失败的分片，完成后文件应恢复一致。
        engine.redownload_failed(hash.clone());
        wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && matches!(t.verify, VerifyState::Passed { .. })
                    && t.status.is_completed()
            })
        });
        let notice = wait_for_notice(&mut engine, 5, "重新下载完成");
        assert!(notice.contains("损坏文件已修复"), "{notice}");
        assert_eq!(fs::read(&hello_path).unwrap(), seed.big);
        assert_eq!(fs::read(&notes_path).unwrap(), seed.small);

        // 修复后再次校验应通过。
        engine.verify_task(hash.clone());
        let snapshot = wait_for(&engine, 30, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && matches!(t.verify, VerifyState::Passed { .. })
                    && t.status.is_completed()
            })
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert!(matches!(task.verify, VerifyState::Passed { .. }));
        assert!(
            find_handle(&engine.session, &hash).is_none(),
            "校验完成后应再次释放文件句柄"
        );
        assert!(engine.archive.contains(&hash));

        drop(engine);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn http_verify_detects_tampering_and_redownloads() {
        let dir = TestDir::new("http-verify");
        let payload = http_test_payload(200 * 1024);
        let server = TestHttpServer::start(payload.clone(), "verify-http.bin", false);
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);
        let file_path = engine.download_dir().join("verify-http.bin");
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.kind == TaskKind::Http && t.status.is_completed())
        });
        let _ = wait_for_notice(&mut engine, 5, "下载完成");
        let hash = engine.snapshot()[0].info_hash.clone();
        assert_eq!(fs::read(&file_path).unwrap(), payload);

        // 篡改本地文件内容，校验应检测出来。
        let mut tampered = payload.clone();
        tampered[1234] ^= 0xff;
        fs::write(&file_path, &tampered).unwrap();
        engine.verify_task(hash.clone());
        let snapshot = wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.verify.is_failed())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        let VerifyState::Failed {
            failed_files,
            failed_bytes,
            ..
        } = &task.verify
        else {
            panic!("应校验失败：{:?}", task.verify);
        };
        assert_eq!(failed_files.as_slice(), ["verify-http.bin"]);
        assert_eq!(*failed_bytes, payload.len() as u64);
        assert_eq!(task.status, TaskStatus::Completed);
        let notice = wait_for_notice(&mut engine, 5, "校验失败");
        assert!(notice.contains("重新下载修复"), "{notice}");

        // 重新下载完整文件后应恢复并再次通过校验。
        engine.redownload_failed(hash.clone());
        wait_for(&engine, 20, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && matches!(t.verify, VerifyState::Passed { .. })
                    && t.progress_bytes == payload.len() as u64
            })
        });
        let notice = wait_for_notice(&mut engine, 5, "重新下载完成");
        assert!(notice.contains("损坏文件已修复"), "{notice}");
        assert_eq!(fs::read(&file_path).unwrap(), payload);

        // 首次下载与修复重新下载都应计入流量统计。
        assert_eq!(
            engine.traffic_snapshot().total,
            crate::traffic::TrafficTotals {
                downloaded_bytes: (payload.len() * 2) as u64,
                uploaded_bytes: 0,
            },
            "重新下载修复应累计真实下载字节"
        );

        engine.verify_task(hash.clone());
        wait_for(&engine, 15, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && matches!(t.verify, VerifyState::Passed { .. })
                    && t.status.is_completed()
            })
        });
        let _ = wait_for_notice(&mut engine, 5, "校验通过");
    }

    #[test]
    fn http_check_update_and_apply_update() {
        let dir = TestDir::new("http-update");
        let payload_v1 = http_test_payload(180 * 1024);
        let mut payload_v2 = http_test_payload(240 * 1024);
        for (idx, byte) in payload_v2.iter_mut().enumerate() {
            *byte ^= (idx % 7) as u8;
        }
        let server = TestHttpServer::start(payload_v1.clone(), "update-http.bin", false);
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);
        let file_path = engine.download_dir().join("update-http.bin");
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.kind == TaskKind::Http && t.status.is_completed())
        });
        let _ = wait_for_notice(&mut engine, 5, "下载完成");
        let hash = engine.snapshot()[0].info_hash.clone();
        assert_eq!(fs::read(&file_path).unwrap(), payload_v1);

        // 服务器发布新版本后，检查更新应发现 ETag 与大小变化。
        server.set_payload(payload_v2.clone());
        engine.check_update(hash.clone());
        let snapshot = wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.update.is_available())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        let UpdateState::Available {
            old_size,
            new_size,
            reason,
            ..
        } = &task.update
        else {
            panic!("应发现新版本：{:?}", task.update);
        };
        assert_eq!(*old_size, payload_v1.len() as u64);
        assert_eq!(*new_size, payload_v2.len() as u64);
        assert!(reason.contains("ETag"), "{reason}");
        let notice = wait_for_notice(&mut engine, 5, "发现新版本");
        assert!(notice.contains("update-http.bin"), "{notice}");

        // 校验期间应拒绝检查更新 / 校验等并发操作由界面禁用；此处直接更新下载。
        engine.update_task(hash.clone());
        wait_for(&engine, 20, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && matches!(t.update, UpdateState::UpToDate { .. })
                    && t.progress_bytes == payload_v2.len() as u64
                    && matches!(t.verify, VerifyState::Passed { .. })
            })
        });
        let notice = wait_for_notice(&mut engine, 5, "更新完成");
        assert!(notice.contains("已更新到最新版本"), "{notice}");
        assert_eq!(fs::read(&file_path).unwrap(), payload_v2);
        assert!(!file_path.with_file_name(".update-http.bin.btwind-update").exists());
        assert!(!file_path.with_file_name(".update-http.bin.btwind-old").exists());
        assert_eq!(
            engine.traffic_snapshot().total,
            crate::traffic::TrafficTotals {
                downloaded_bytes: (payload_v1.len() + payload_v2.len()) as u64,
                uploaded_bytes: 0,
            },
            "更新下载应累计版本 1 + 版本 2 的真实下载字节"
        );

        // 再次检查更新应为最新版本。
        engine.check_update(hash.clone());
        wait_for(&engine, 15, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && matches!(t.update, UpdateState::UpToDate { .. })
            })
        });
        let notice = wait_for_notice(&mut engine, 5, "已是最新版本");
        assert!(notice.contains("update-http.bin"), "{notice}");
    }

    #[cfg(windows)]
    #[test]
    fn http_update_waits_for_occupied_file_and_retries_replace() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = TestDir::new("http-update-locked");
        let payload_v1 = http_test_payload(150 * 1024);
        let mut payload_v2 = http_test_payload(210 * 1024);
        for (idx, byte) in payload_v2.iter_mut().enumerate() {
            *byte ^= (idx % 5) as u8;
        }
        let server = TestHttpServer::start(payload_v1.clone(), "occupied-update.bin", false);
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);
        let file_path = engine.download_dir().join("occupied-update.bin");
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.kind == TaskKind::Http && t.status.is_completed())
        });
        let _ = wait_for_notice(&mut engine, 5, "下载完成");
        let hash = engine.snapshot()[0].info_hash.clone();
        assert_eq!(fs::read(&file_path).unwrap(), payload_v1);

        server.set_payload(payload_v2.clone());
        engine.check_update(hash.clone());
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.update.is_available())
        });
        let _ = wait_for_notice(&mut engine, 5, "发现新版本");

        // 模拟外部程序独占打开旧文件：更新应先完整下载到临时文件，替换失败后进入待替换状态。
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&file_path)
            .unwrap();
        engine.update_task(hash.clone());
        let snapshot = wait_for(&engine, 20, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.update.is_pending_replace())
        });
        let task = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert_eq!(task.status, TaskStatus::Completed);
        assert!(!task.shows_progress(), "等待替换时不应显示进度条");
        assert_eq!(task.total_bytes, payload_v1.len() as u64, "界面仍展示旧文件大小");
        assert_eq!(task.progress_bytes, payload_v1.len() as u64);
        let UpdateState::PendingReplace {
            old_size,
            new_size,
            message,
            ..
        } = &task.update
        else {
            panic!("应处于待替换状态：{:?}", task.update);
        };
        assert_eq!(*old_size, payload_v1.len() as u64);
        assert_eq!(*new_size, payload_v2.len() as u64);
        assert!(message.contains("占用") && message.contains("重试替换"), "{message}");
        let temp_path = file_path.with_file_name(".occupied-update.bin.btwind-update");
        assert!(temp_path.is_file(), "替换失败后应保留已下载的更新临时文件");
        assert_eq!(fs::read(&temp_path).unwrap(), payload_v2);
        let failed = wait_for_action_failed(&mut engine, 5, "更新下载");
        assert!(failed.contains("占用"), "{failed}");

        // 关闭占用程序后无需重新下载，直接重试替换即可完成更新。
        drop(handle);
        assert_eq!(fs::read(&file_path).unwrap(), payload_v1, "旧文件应保持完整");
        engine.update_task(hash.clone());
        wait_for(&engine, 20, |tasks| {
            tasks.iter().any(|t| {
                t.info_hash == hash
                    && t.status.is_completed()
                    && matches!(t.update, UpdateState::UpToDate { .. })
                    && matches!(t.verify, VerifyState::Passed { .. })
                    && t.progress_bytes == payload_v2.len() as u64
            })
        });
        let notice = wait_for_notice(&mut engine, 5, "更新完成");
        assert!(notice.contains("已更新到最新版本"), "{notice}");
        assert_eq!(fs::read(&file_path).unwrap(), payload_v2);
        assert!(!temp_path.exists(), "替换成功后应清理临时文件");
    }

    fn bencode_text(out: &mut Vec<u8>, value: &str) {
        out.extend_from_slice(value.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(value.as_bytes());
    }

    fn single_file_torrent_bytes(name: &str, length: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(b'd');
        bencode_text(&mut out, "info");
        out.push(b'd');
        bencode_text(&mut out, "length");
        out.extend_from_slice(format!("i{length}e").as_bytes());
        bencode_text(&mut out, "name");
        bencode_text(&mut out, name);
        bencode_text(&mut out, "piece length");
        out.extend_from_slice(b"i16384e");
        bencode_text(&mut out, "pieces");
        let piece_count = length.div_ceil(16_384).max(1) as usize;
        bencode_text(&mut out, &"a".repeat(piece_count * 20));
        out.push(b'e');
        out.push(b'e');
        out
    }

    fn many_file_torrent_bytes(name: &str, file_count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(b'd');
        bencode_text(&mut out, "info");
        out.push(b'd');
        bencode_text(&mut out, "files");
        out.push(b'l');
        for idx in 0..file_count {
            out.push(b'd');
            bencode_text(&mut out, "length");
            out.extend_from_slice(b"i1e");
            bencode_text(&mut out, "path");
            out.push(b'l');
            bencode_text(&mut out, "files");
            bencode_text(&mut out, &format!("item-{idx:05}.bin"));
            out.push(b'e');
            out.push(b'e');
        }
        out.push(b'e');
        bencode_text(&mut out, "name");
        bencode_text(&mut out, name);
        bencode_text(&mut out, "piece length");
        out.extend_from_slice(b"i16384e");
        bencode_text(&mut out, "pieces");
        let pieces = file_count.div_ceil(16_384).max(1);
        bencode_text(&mut out, &"b".repeat(pieces * 20));
        out.push(b'e');
        out.push(b'e');
        out
    }

    #[test]
    fn torrent_parse_queue_keeps_processing_jobs_after_failures() {
        let dir = TestDir::new("torrent-queue-resilience");
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let target = engine.download_dir();
        let first = single_file_torrent_bytes("first.bin", 1024);
        let second = single_file_torrent_bytes("second.bin", 2048);
        let third = single_file_torrent_bytes("third.bin", 3072);

        let job1 = engine.add_torrent(first, target.clone(), true);
        let job_bad = engine.add_torrent(b"this is not bencode".to_vec(), target.clone(), true);
        let missing = dir.path.join("missing.torrent");
        let job_missing = engine.add_torrent_file(missing, target.clone(), true);
        let job2 = engine.add_torrent(second, target.clone(), true);
        let job3 = engine.add_torrent(third, target, true);
        assert_eq!(
            [job1, job_bad, job_missing, job2, job3],
            [1, 2, 3, 4, 5],
            "同一批入队的解析任务应拿到连续且唯一的编号"
        );

        let mut added = HashMap::new();
        let mut failed = HashMap::new();
        let started = Instant::now();
        while added.len() + failed.len() < 5 && started.elapsed() < Duration::from_secs(20) {
            for event in engine.drain_events() {
                match event {
                    EngineEvent::TaskAdded {
                        job_id, name, ..
                    } => {
                        added.insert(job_id, name);
                    }
                    EngineEvent::AddFailed { job_id, message } => {
                        failed.insert(job_id, message);
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        assert_eq!(added.len(), 3, "失败的种子不应阻断后面的种子，added={added:?}, failed={failed:?}");
        assert!(failed.contains_key(&job_bad), "无效种子应报告失败：{failed:?}");
        assert!(failed.contains_key(&job_missing), "缺失种子应报告失败：{failed:?}");
        assert!(added.values().any(|name| name == "first.bin"), "{added:?}");
        assert!(added.values().any(|name| name == "second.bin"), "{added:?}");
        assert!(added.values().any(|name| name == "third.bin"), "{added:?}");
        let snapshot = wait_for(&engine, 10, |tasks| tasks.len() == 3);
        assert_eq!(snapshot.len(), 3);
    }

    #[test]
    fn many_file_torrent_in_queue_does_not_drop_later_seeds() {
        let dir = TestDir::new("torrent-queue-many-files");
        let mut engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let target = engine.download_dir();
        let big = many_file_torrent_bytes("many-files-release", 1200);
        let small_a = single_file_torrent_bytes("after-big-a.bin", 512);
        let small_b = single_file_torrent_bytes("after-big-b.bin", 512);

        // 同一个种子队列里先放大文件数种子，紧接着放多个小种子；
        // 大种子初始化耗时较长时，后面的小种子也必须全部完成解析和添加。
        let jobs = [
            engine.add_torrent(big, target.clone(), true),
            engine.add_torrent(small_a, target.clone(), true),
            engine.add_torrent(small_b, target.clone(), true),
        ];
        assert_eq!(jobs, [1, 2, 3]);

        let started = Instant::now();
        let mut added = HashSet::new();
        let mut failures = Vec::new();
        while added.len() + failures.len() < jobs.len() && started.elapsed() < Duration::from_secs(45) {
            for event in engine.drain_events() {
                match event {
                    EngineEvent::TaskAdded {
                        job_id, name, ..
                    } => {
                        assert!(jobs.contains(&job_id));
                        added.insert(name);
                    }
                    EngineEvent::AddFailed { job_id, message } => {
                        failures.push((job_id, message));
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(failures.is_empty(), "队列中的种子不应失败：{failures:?}");
        assert_eq!(added.len(), 3, "队列后面的种子丢失：{added:?}");
        for expected in ["many-files-release", "after-big-a.bin", "after-big-b.bin"] {
            assert!(added.contains(expected), "缺少任务 {expected}: {added:?}");
        }
        let snapshot = wait_for(&engine, 15, |tasks| tasks.len() == 3);
        let big_task = snapshot
            .iter()
            .find(|task| task.name == "many-files-release")
            .expect("大种子任务应出现在任务列表");
        assert!(
            big_task.files.len() >= 1200,
            "大种子文件列表应完整解析，实际 {} 项",
            big_task.files.len()
        );
    }

    #[test]
    fn http_download_counts_and_persists_traffic() {
        let dir = TestDir::new("traffic-http-engine");
        let payload = http_test_payload(96 * 1024);
        let server = TestHttpServer::start(payload.clone(), "traffic-http.bin", false);
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.kind == TaskKind::Http && t.status.is_completed())
        });

        let traffic = engine.traffic_snapshot();
        assert_eq!(
            traffic.total,
            crate::traffic::TrafficTotals {
                downloaded_bytes: payload.len() as u64,
                uploaded_bytes: 0,
            }
        );
        assert_eq!(traffic.today, traffic.total);
        assert_eq!(traffic.days.len(), 1);
        assert_eq!(traffic.months.len(), 1);

        engine.flush_traffic();
        drop(engine);
        let reloaded = TrafficStore::load(&dir.path.join("data")).snapshot();
        assert_eq!(
            reloaded.total,
            crate::traffic::TrafficTotals {
                downloaded_bytes: payload.len() as u64,
                uploaded_bytes: 0,
            },
            "退出后流量账本应持久化到数据目录"
        );
    }

    #[test]
    fn bt_download_counts_traffic_into_ledger() {
        let dir = TestDir::new("traffic-bt-engine");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let downloaded_total = (seed.big.len() + seed.small.len()) as u64;
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let added = engine
            .runtime()
            .block_on(do_add_magnet(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.magnet,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                None,
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_archived(&engine, &hash);
        // 即使任务已从会话归档，会话级计数器仍保留完整字节数。
        let _ = engine.snapshot();
        let traffic = engine.traffic_snapshot();
        assert!(
            traffic.total.downloaded_bytes >= downloaded_total,
            "BT 下载流量应不少于任务数据量：{} < {downloaded_total}",
            traffic.total.downloaded_bytes
        );
        assert_eq!(traffic.total.uploaded_bytes, 0);
        assert_eq!(traffic.today, traffic.total);

        engine.flush_traffic();
        drop(engine);
        let reloaded = TrafficStore::load(&dir.path.join("data")).snapshot();
        assert_eq!(reloaded.total, traffic.total);
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn queue_limits_concurrency_and_promote_moves_task_to_front() {
        let dir = TestDir::new("queue-concurrency");
        let payload = http_test_payload(96 * 1024);
        let servers: Vec<TestHttpServer> = (0..3)
            .map(|i| TestHttpServer::start(payload.clone(), &format!("queue-{i}.bin"), false))
            .collect();
        let mut settings = test_settings(&dir.path);
        settings.max_concurrent_downloads = 1;
        settings.download_limit_kib = 1;
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        for server in &servers {
            engine.add_http(server.url(), engine.download_dir(), false);
        }
        let snapshot = wait_for(&engine, 20, |tasks| {
            let http: Vec<&TaskView> = tasks.iter().filter(|t| t.kind == TaskKind::Http).collect();
            http.len() == 3
                && http
                    .iter()
                    .filter(|t| matches!(t.status, TaskStatus::Downloading) && !t.queued)
                    .count()
                    == 1
                && http.iter().filter(|t| t.queued).count() == 2
        });
        let active = snapshot
            .iter()
            .find(|t| t.kind == TaskKind::Http && matches!(t.status, TaskStatus::Downloading) && !t.queued)
            .unwrap()
            .info_hash
            .clone();
        let promoted = snapshot
            .iter()
            .filter(|t| t.kind == TaskKind::Http)
            .max_by_key(|t| t.id)
            .unwrap()
            .info_hash
            .clone();
        engine.promote_task(promoted.clone());
        assert_eq!(
            engine.queue.queued.lock().unwrap().first().cloned(),
            Some(promoted.clone()),
            "置顶后该任务应排在队首"
        );
        engine.pause_task(active);
        let after = wait_for(&engine, 20, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == promoted && matches!(t.status, TaskStatus::Downloading) && !t.queued)
        });
        assert!(
            after
                .iter()
                .any(|t| t.info_hash == promoted && matches!(t.status, TaskStatus::Downloading) && !t.queued),
            "暂停正在下载的任务后，队首的置顶任务应自动开始"
        );
        engine.pause_all();
    }

    #[test]
    fn bt_only_files_downloads_selected_and_rename_updates_display_name() {
        let dir = TestDir::new("bt-only-files");
        let seed_rt = Runtime::new().unwrap();
        let seed = seed_local(&seed_rt, &dir.path);
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        let parsed = parse_torrent_bytes(&seed.torrent_bytes).unwrap();
        let notes_index = parsed
            .files
            .iter()
            .position(|f| f.path.ends_with("notes.txt"))
            .expect("种子中应包含 notes.txt");
        let added = engine
            .runtime()
            .block_on(do_add_parsed_torrent(
                &engine.session,
                &engine.settings,
                &engine.archive,
                &seed.torrent_bytes,
                &parsed,
                &engine.download_dir(),
                false,
                Some(vec![seed.addr]),
                Some(vec![notes_index]),
            ))
            .unwrap();
        let hash = added.info_hash.clone();
        wait_for(&engine, 30, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.status.is_completed())
        });
        wait_archived(&engine, &hash);
        let content = dir.path.join("downloads").join("sample-release");
        assert_eq!(
            fs::read(content.join("sub").join("notes.txt")).unwrap(),
            seed.small,
            "被勾选的文件应完整下载"
        );
        let hello = content.join("hello.txt");
        if hello.exists() {
            assert_eq!(
                fs::metadata(&hello).unwrap().len(),
                0,
                "未勾选的大文件不应下载任何数据"
            );
        }
        engine
            .rename_task(hash.clone(), "只下说明文件".to_string())
            .unwrap();
        let snapshot = wait_for(&engine, 5, |tasks| {
            tasks
                .iter()
                .any(|t| t.info_hash == hash && t.name == "只下说明文件")
        });
        let renamed = snapshot.iter().find(|t| t.info_hash == hash).unwrap();
        assert_eq!(renamed.name, "只下说明文件");
        assert_eq!(
            fs::read(content.join("sub").join("notes.txt")).unwrap(),
            seed.small,
            "重命名不应改动磁盘文件"
        );
        seed_rt.block_on(seed.session.stop());
    }

    #[test]
    fn diagnostics_export_omits_private_network_settings() {
        let dir = TestDir::new("diagnostics");
        let mut settings = test_settings(&dir.path);
        settings.proxy_mode = crate::settings::ProxyMode::Manual;
        settings.proxy_url = "http://secret-proxy.local:7890".to_string();
        settings.custom_cookie = "SESSION=supersecret-cookie".to_string();
        settings.custom_referer = "https://private.example/ref".to_string();
        settings.custom_user_agent = "SecretAgent/9.9".to_string();
        let mut engine = Engine::new(dir.path.join("data"), settings).unwrap();
        let path = engine.export_diagnostics().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("BT Wind 诊断报告"));
        assert!(text.contains("并发上限"));
        for secret in [
            "secret-proxy.local",
            "supersecret-cookie",
            "private.example",
            "SecretAgent",
        ] {
            assert!(
                !text.contains(secret),
                "诊断日志不应包含隐私内容：{secret}"
            );
        }
    }

    #[test]
    fn traffic_csv_export_and_clear_reset_snapshot() {
        let dir = TestDir::new("traffic-csv");
        let payload = http_test_payload(32 * 1024);
        let server = TestHttpServer::start(payload.clone(), "traffic-csv.bin", false);
        let engine = Engine::new(dir.path.join("data"), test_settings(&dir.path)).unwrap();
        engine.add_http(server.url(), engine.download_dir(), false);
        wait_for(&engine, 15, |tasks| {
            tasks
                .iter()
                .any(|t| t.kind == TaskKind::Http && t.status.is_completed())
        });
        let snapshot = engine.traffic_snapshot();
        assert_eq!(snapshot.total.downloaded_bytes, payload.len() as u64);
        let csv_path = dir.path.join("traffic-export.csv");
        engine.export_traffic_csv(&csv_path).unwrap();
        let csv = fs::read_to_string(&csv_path).unwrap();
        assert!(csv.contains("date,downloaded_bytes,uploaded_bytes"), "CSV 应包含表头：{csv}");
        assert!(csv.contains(&payload.len().to_string()), "CSV 应包含当日下载字节数");
        engine.clear_traffic();
        let cleared = engine.traffic_snapshot();
        assert_eq!(cleared.total.downloaded_bytes, 0);
        assert!(cleared.days.is_empty());
        let reloaded = TrafficStore::load(&dir.path.join("data")).snapshot();
        assert!(reloaded.days.is_empty(), "清空统计应立即写入磁盘");
    }

    #[test]
    fn legacy_bt_archive_backfills_added_time_and_timestamp_map_persists() {
        let dir = TestDir::new("archive-added-at");
        let data = dir.path.join("data");
        let archive_dir = data.join(BT_ARCHIVE_DIR);
        fs::create_dir_all(&archive_dir).unwrap();
        let old_hash = "a".repeat(40);
        let new_hash = "b".repeat(40);
        fs::write(archive_dir.join(format!("{old_hash}.torrent")), b"old").unwrap();
        std::thread::sleep(Duration::from_millis(40));
        fs::write(archive_dir.join(format!("{new_hash}.torrent")), b"new").unwrap();
        let make_record = |hash: &str, name: &str| ArchivedBtTask {
            id: 0,
            info_hash: hash.to_string(),
            added_at: 0,
            name: name.to_string(),
            is_multi_file: false,
            output_folder: dir.path.join("downloads"),
            total_bytes: 1,
            uploaded_bytes: 0,
            files: Vec::new(),
            trackers: Vec::new(),
        };
        let mut legacy = serde_json::to_value(vec![
            make_record(&old_hash, "old"),
            make_record(&new_hash, "new"),
        ])
        .unwrap();
        // 模拟旧版本归档文件：记录里没有 added_at 字段。
        for item in legacy.as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("added_at");
        }
        fs::write(data.join(BT_ARCHIVE_FILE), serde_json::to_vec(&legacy).unwrap()).unwrap();

        let loaded = load_bt_archive(&data);
        let old = loaded.get(&old_hash).unwrap();
        let new = loaded.get(&new_hash).unwrap();
        assert!(old.added_at > 0, "旧归档应根据种子文件时间回填添加时间");
        assert!(new.added_at > old.added_at, "回填后的时间应能区分新旧任务");
        let persisted: Vec<ArchivedBtTask> =
            serde_json::from_str(&fs::read_to_string(data.join(BT_ARCHIVE_FILE)).unwrap()).unwrap();
        assert!(persisted.iter().all(|record| record.added_at > 0));
        assert_eq!(persisted.len(), 2, "回填不应改变归档任务数量");

        let archive = ArchiveContext {
            data_dir: data.clone(),
            records: Arc::new(RwLock::new(loaded)),
            completed: Arc::new(RwLock::new(HashSet::new())),
            file_views: Arc::new(RwLock::new(HashMap::new())),
            aliases: Arc::new(RwLock::new(HashMap::new())),
            added_times: Arc::new(RwLock::new(load_added_times(&data))),
        };
        let hash = "c".repeat(40);
        assert_eq!(archive.resolve_added_at(&hash, 12_345_678), 12_345_678);
        assert_eq!(archive.resolve_added_at(&hash, 999), 12_345_678, "已有时间不应被后续回填覆盖");
        assert_eq!(load_added_times(&data).get(&hash), Some(&12_345_678));
        archive.record_added_time(&hash, 777);
        assert_eq!(archive.resolve_added_at(&hash, 0), 12_345_678, "记录添加时间不应覆盖已有时间");
        archive.forget_added_time(&hash);
        assert!(load_added_times(&data).get(&hash).is_none(), "删除任务后应清理添加时间");
    }
}