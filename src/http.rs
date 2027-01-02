use crate::{
    engine::{EngineEvent, FileView, TaskKind, TaskStatus, TaskView, UpdateState, VerifyState},
    settings::{APP_VERSION, AfterComplete, ProxyMode, Settings},
    traffic::TrafficStore,
    util::{
        FILE_BUSY_HINT, file_io_error, format_bytes, is_file_busy_chain, is_file_busy_error,
        move_path_blocking_with_progress, perform_after_complete, retry_file_io,
        sha256_file_blocking,
        unique_file_path, unix_now,
    },
};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use reqwest::{
    Client, Proxy, StatusCode,
    header::{
        CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, COOKIE, HeaderMap, HeaderValue, RANGE,
        REFERER, USER_AGENT,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncSeekExt, AsyncWriteExt, SeekFrom},
    sync::mpsc::UnboundedSender,
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;
use url::Url;

/// HTTP 任务的 id 从 100 万起，保证不会与 librqbit 分配的 BT 任务 id 冲突。
const HTTP_TASK_ID_BASE: usize = 1_000_000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(90);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// 读取系统代理（环境变量优先，其次 Windows 注册表中的 Internet Settings）。
fn system_proxy_url() -> Option<String> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let output = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
                "/v",
                "ProxyServer",
            ])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let raw = text
            .lines()
            .find(|line| line.contains("ProxyServer"))?
            .split("REG_SZ")
            .nth(1)?
            .trim();
        if raw.is_empty() {
            return None;
        }
        // 可能是 `host:port`，也可能是 `http=host:port;https=host:port` 形式。
        if raw.contains('=') {
            let mut http = None;
            let mut https = None;
            for part in raw.split(';') {
                let Some((scheme, addr)) = part.split_once('=') else {
                    continue;
                };
                if scheme.eq_ignore_ascii_case("https") {
                    https = Some(addr.trim().to_string());
                } else if scheme.eq_ignore_ascii_case("http") {
                    http = Some(addr.trim().to_string());
                }
            }
            let addr = https.or(http)?;
            if addr.starts_with("http://") || addr.starts_with("socks") {
                return Some(addr);
            }
            return Some(format!("http://{addr}"));
        }
        if raw.starts_with("http://") || raw.starts_with("socks") {
            return Some(raw.to_string());
        }
        return Some(format!("http://{raw}"));
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

fn build_client(settings: &Settings) -> Client {
    let mut headers = HeaderMap::new();
    let ua = if settings.custom_user_agent.trim().is_empty() {
        format!("BT Wind/{APP_VERSION}")
    } else {
        settings.custom_user_agent.trim().to_string()
    };
    if let Ok(value) = HeaderValue::from_str(&ua) {
        headers.insert(USER_AGENT, value);
    }
    if !settings.custom_referer.trim().is_empty() {
        if let Ok(value) = HeaderValue::from_str(settings.custom_referer.trim()) {
            headers.insert(REFERER, value);
        }
    }
    if !settings.custom_cookie.trim().is_empty() {
        if let Ok(value) = HeaderValue::from_str(settings.custom_cookie.trim()) {
            headers.insert(COOKIE, value);
        }
    }
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .default_headers(headers);
    match settings.proxy_mode {
        ProxyMode::Direct => {
            builder = builder.no_proxy();
        }
        ProxyMode::Manual => {
            let url = settings.proxy_url.trim();
            if !url.is_empty() {
                match Proxy::all(url) {
                    Ok(proxy) => builder = builder.proxy(proxy),
                    Err(err) => {
                        tracing::warn!(error = %err, "手动代理地址无效，已回退直连");
                        builder = builder.no_proxy();
                    }
                }
            }
        }
        ProxyMode::System => {
            if let Some(url) = system_proxy_url() {
                match Proxy::all(&url) {
                    Ok(proxy) => builder = builder.proxy(proxy),
                    Err(err) => {
                        tracing::warn!(error = %err, proxy = %url, "系统代理地址无效，已忽略");
                    }
                }
            }
        }
    }
    builder.build().unwrap_or_else(|_| Client::new())
}

fn read_timeout_for(manager: &HttpManager) -> Duration {
    let secs = manager
        .settings
        .read()
        .map(|s| s.timeout_secs.clamp(10, 600))
        .unwrap_or(90);
    Duration::from_secs(secs)
}

fn max_retries_for(manager: &HttpManager) -> u64 {
    manager
        .settings
        .read()
        .map(|s| s.max_retries.min(10))
        .unwrap_or(3)
}

/// 当前对该任务生效的下载限速（KiB/s，0 表示不限）。
fn effective_download_limit_kib(manager: &HttpManager, task: &HttpTask) -> u64 {
    let per_task = lock(&task.record).speed_limit_kib;
    if per_task > 0 {
        per_task
    } else {
        manager
            .settings
            .read()
            .map(|s| s.effective_limits().0)
            .unwrap_or(0)
    }
}

const FILE_RETRY_DELAYS_MS: [u64; 7] = [50, 100, 150, 250, 350, 500, 700];

/// 异步删除文件；遇到短暂占用时退避重试，文件本来就不存在视为成功。
async fn remove_file_with_retry(path: &Path) -> io::Result<()> {
    let mut attempt = 0usize;
    loop {
        match tokio::fs::remove_file(path).await {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) if is_file_busy_error(&err) && attempt < FILE_RETRY_DELAYS_MS.len() => {
                tokio::time::sleep(Duration::from_millis(FILE_RETRY_DELAYS_MS[attempt])).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// 异步打开（创建/追加/截断）文件；遇到短暂占用时退避重试。
async fn open_file_with_retry(path: &Path, append: bool) -> io::Result<tokio::fs::File> {
    let mut attempt = 0usize;
    loop {
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true);
        if append {
            options.append(true);
        } else {
            options.create(true).truncate(true);
        }
        match options.open(path).await {
            Ok(file) => return Ok(file),
            Err(err) if is_file_busy_error(&err) && attempt < FILE_RETRY_DELAYS_MS.len() => {
                tokio::time::sleep(Duration::from_millis(FILE_RETRY_DELAYS_MS[attempt])).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(crate) struct SegmentRecord {
    /// 分段起始偏移（含）。
    pub start: u64,
    /// 分段结束偏移（不含）。
    pub end: u64,
    /// 已按顺序写入该分段的字节数。
    pub downloaded: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HttpRecord {
    pub id: usize,
    /// 任务添加时间（Unix 毫秒）；旧版记录为 0，加载时按文件/记录时间回填。
    #[serde(default)]
    pub added_at: u64,
    /// 用户输入的原始下载地址。
    pub url: String,
    pub name: String,
    pub target_dir: PathBuf,
    pub file_path: PathBuf,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub paused: bool,
    pub completed: bool,
    pub error: Option<String>,
    /// 下载完成时记录的 SHA-256，用于后续校验文件是否损坏。
    #[serde(default)]
    pub sha256: Option<String>,
    /// 服务器版本标识，用于检查直链是否有更新。
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    /// 单任务限速（KiB/s）；0 表示跟随全局/计划限速。
    #[serde(default)]
    pub speed_limit_kib: u64,
    /// 多连接分段下载的断点信息；为空表示未使用分段或单连接续传。
    #[serde(default)]
    pub segments: Vec<SegmentRecord>,
}

#[derive(Debug, Clone)]
enum HttpPhase {
    Downloading,
    Paused,
    Completed,
    Verifying,
    Updating,
    Error(String),
}

pub(crate) struct HttpVerifyOutcome {
    pub passed: bool,
    pub baseline_recorded: bool,
}

pub(crate) struct HttpUpdateOutcome {
    pub available: bool,
    pub name: String,
    pub reason: String,
}

/// 更新文件已下载完成、但旧文件被其他程序占用时的待替换信息。
#[derive(Debug, Clone)]
struct PendingUpdate {
    temp_path: PathBuf,
    downloaded: u64,
    total: u64,
    old_size: u64,
    reason: String,
    sha256: Option<String>,
    etag: Option<String>,
    last_modified: Option<String>,
}

struct HttpTask {
    id: usize,
    record: Mutex<HttpRecord>,
    downloaded: AtomicU64,
    total: AtomicU64,
    speed_bps: AtomicU64,
    phase: Mutex<HttpPhase>,
    verify: Mutex<VerifyState>,
    update: Mutex<UpdateState>,
    /// 检查更新发现新版本时的状态快照，更新失败后恢复以便用户重试。
    last_available_update: Mutex<Option<UpdateState>>,
    /// 新版本已完整下载到临时文件，等待替换被占用的旧文件。
    pending_update: Mutex<Option<PendingUpdate>>,
    cancel: Mutex<Option<CancellationToken>>,
    join: Mutex<Option<JoinHandle<()>>>,
    /// 每次启动下载循环递增；旧循环发现序号变化后不再写状态。
    run_seq: AtomicU64,
}

impl HttpTask {
    fn from_record(record: HttpRecord) -> Self {
        let id = record.id;
        let downloaded = record.downloaded_bytes;
        let total = record.total_bytes;
        let phase = if record.completed {
            HttpPhase::Completed
        } else if let Some(err) = &record.error {
            HttpPhase::Error(err.clone())
        } else if record.paused {
            HttpPhase::Paused
        } else {
            HttpPhase::Downloading
        };
        Self {
            id,
            record: Mutex::new(record),
            downloaded: AtomicU64::new(downloaded),
            total: AtomicU64::new(total),
            speed_bps: AtomicU64::new(0),
            phase: Mutex::new(phase),
            verify: Mutex::new(VerifyState::NotChecked),
            update: Mutex::new(UpdateState::Idle),
            last_available_update: Mutex::new(None),
            pending_update: Mutex::new(None),
            cancel: Mutex::new(None),
            join: Mutex::new(None),
            run_seq: AtomicU64::new(0),
        }
    }

    fn info_hash(&self) -> String {
        format!("http-{}", self.id)
    }

    fn view(&self) -> TaskView {
        let (rec, phase, downloaded, total, speed, verify, update) = {
            let rec = lock(&self.record).clone();
            let phase = lock(&self.phase).clone();
            let verify = lock(&self.verify).clone();
            let update = lock(&self.update).clone();
            let downloaded = self.downloaded.load(Ordering::Relaxed);
            let total = self.total.load(Ordering::Relaxed);
            let speed = self.speed_bps.load(Ordering::Relaxed);
            (rec, phase, downloaded, total, speed, verify, update)
        };
        let finished = matches!(phase, HttpPhase::Completed) && rec.completed;
        let progress_bytes = if total > 0 {
            downloaded.min(total)
        } else {
            downloaded
        };
        let progress = if finished {
            1.0
        } else if total > 0 {
            (downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let status = match &phase {
            HttpPhase::Downloading => TaskStatus::Downloading,
            HttpPhase::Paused => TaskStatus::Paused,
            HttpPhase::Completed => TaskStatus::Completed,
            HttpPhase::Verifying | HttpPhase::Updating => TaskStatus::Completed,
            HttpPhase::Error(message) => TaskStatus::Error(message.clone()),
        };
        let error = match &phase {
            HttpPhase::Error(message) => Some(message.clone()),
            _ => rec.error.clone(),
        };
        let download_bps = if matches!(phase, HttpPhase::Downloading | HttpPhase::Updating) {
            speed
        } else {
            0
        };
        let eta_secs = if matches!(phase, HttpPhase::Downloading | HttpPhase::Updating)
            && total > downloaded
            && download_bps > 0
        {
            Some((total - downloaded) / download_bps)
        } else {
            None
        };
        let file_name = rec
            .file_path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| rec.name.clone());
        let files = Arc::new(vec![FileView {
            path: file_name,
            size: total,
            progress_bytes,
            padding: false,
        }]);
        TaskView {
            id: rec.id,
            added_at: rec.added_at,
            info_hash: self.info_hash(),
            name: rec.name.clone(),
            status,
            kind: TaskKind::Http,
            total_bytes: total,
            progress_bytes,
            progress,
            download_bps,
            upload_bps: 0,
            uploaded_bytes: 0,
            peers_live: 0,
            peers_seen: 0,
            eta_secs,
            content_path: rec.file_path.clone(),
            files,
            trackers: Vec::new(),
            error,
            finished,
            seeding: false,
            has_metadata: true,
            url: rec.url.clone(),
            is_multi_file: false,
            migrating: false,
            migrate_progress: 0.0,
            migrate_bytes: 0,
            migrate_total_bytes: 0,
            verify,
            update,
            queued: false,
            speed_limit_kib: rec.speed_limit_kib,
        }
    }
}

pub(crate) struct HttpManager {
    data_dir: PathBuf,
    records_path: PathBuf,
    client: RwLock<Client>,
    tasks: Mutex<Vec<Arc<HttpTask>>>,
    next_id: AtomicUsize,
    settings: Arc<RwLock<Settings>>,
    events_tx: UnboundedSender<EngineEvent>,
    /// 与引擎共享的本地流量账本：每收到一个 HTTP 数据块就累加实际下载量。
    traffic: Arc<TrafficStore>,
}

impl HttpManager {
    pub(crate) fn load(
        data_dir: PathBuf,
        settings: Arc<RwLock<Settings>>,
        events_tx: UnboundedSender<EngineEvent>,
        traffic: Arc<TrafficStore>,
    ) -> Arc<Self> {
        let records_path = data_dir.join("http_tasks.json");
        let mut records: Vec<HttpRecord> = Vec::new();
        let mut warning = None;
        match fs::read_to_string(&records_path) {
            Ok(text) => match serde_json::from_str::<Vec<HttpRecord>>(&text) {
                Ok(parsed) => records = parsed,
                Err(err) => {
                    warning = Some(format!(
                        "HTTP 任务记录文件损坏，已忽略旧记录：{err}"
                    ));
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                warning = Some(format!("读取 HTTP 任务记录失败：{err}"));
            }
        }
        if let Some(message) = warning {
            let _ = events_tx.send(EngineEvent::Notice { message });
        }

        // 旧版记录缺少添加时间时，按下载文件（不存在则按记录文件）的修改时间回填并落盘。
        let records_mtime = crate::util::file_mtime_millis(&records_path);
        let now_millis = crate::util::unix_now_millis();
        let mut backfilled = false;
        for record in &mut records {
            if record.added_at == 0 {
                record.added_at = crate::util::file_mtime_millis(&record.file_path)
                    .or(records_mtime)
                    .unwrap_or(now_millis)
                    .max(1);
                backfilled = true;
            }
        }

        let mut max_id = HTTP_TASK_ID_BASE;
        for record in &records {
            max_id = max_id.max(record.id);
        }
        let tasks = records
            .into_iter()
            .map(|record| Arc::new(HttpTask::from_record(record)))
            .collect::<Vec<_>>();
        // 启动时清理上次异常退出遗留的更新临时文件（待替换状态不跨重启保留）。
        for task in &tasks {
            let record = lock(&task.record);
            if record.completed {
                let _ = fs::remove_file(update_temp_path(&record.file_path));
            }
        }

        let initial_settings = settings.read().map(|s| s.clone()).unwrap_or_default();
        let client = build_client(&initial_settings);

        let manager = Arc::new(Self {
            data_dir,
            records_path,
            client: RwLock::new(client),
            tasks: Mutex::new(tasks),
            next_id: AtomicUsize::new(max_id.saturating_add(1)),
            settings,
            events_tx,
            traffic,
        });
        if backfilled {
            manager.persist();
        }
        manager
    }

    /// 当前 HTTP 客户端（内部为 Arc，克隆开销很低）。
    fn client(&self) -> Client {
        self.client
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|err| err.into_inner().clone())
    }

    pub(crate) fn client_handle(&self) -> Client {
        self.client()
    }

    /// 设置变更后重建 HTTP 客户端（代理、UA、Referer、Cookie、连接设置）。
    pub(crate) fn rebuild_client(&self) {
        let settings = self.settings.read().map(|s| s.clone()).unwrap_or_default();
        let client = build_client(&settings);
        if let Ok(mut guard) = self.client.write() {
            *guard = client;
        }
    }

    /// 设置单个 HTTP 任务的限速（KiB/s，0 表示跟随全局）。
    pub(crate) async fn set_speed_limit(&self, info_hash: &str, limit_kib: u64) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        let limit_kib = limit_kib.min(crate::settings::MAX_LIMIT_KIB);
        {
            let mut rec = lock(&task.record);
            rec.speed_limit_kib = limit_kib;
        }
        self.persist();
        Ok(())
    }

    /// 读取某个任务的当前限速（KiB/s）。
    pub(crate) fn task_speed_limit(&self, info_hash: &str) -> Option<u64> {
        let task = self.find(info_hash)?;
        Some(lock(&task.record).speed_limit_kib)
    }

    /// 统计当前处于下载中的 HTTP 任务数量（用于并发队列调度）。
    pub(crate) fn active_count(&self) -> usize {
        let tasks: Vec<Arc<HttpTask>> = lock(&self.tasks).clone();
        tasks
            .iter()
            .filter(|task| matches!(&*lock(&task.phase), HttpPhase::Downloading))
            .count()
    }

    /// 列出所有未完成且未暂停的 HTTP 任务（用于调度器）。
    pub(crate) fn active_hashes(&self) -> Vec<String> {
        let tasks: Vec<Arc<HttpTask>> = lock(&self.tasks).clone();
        tasks
            .iter()
            .filter(|task| matches!(&*lock(&task.phase), HttpPhase::Downloading))
            .map(|task| task.info_hash())
            .collect()
    }

    pub(crate) fn contains(&self, info_hash: &str) -> bool {
        parse_http_id(info_hash)
            .map(|id| lock(&self.tasks).iter().any(|task| task.id == id))
            .unwrap_or(false)
    }

    fn find(&self, info_hash: &str) -> Option<Arc<HttpTask>> {
        let id = parse_http_id(info_hash)?;
        lock(&self.tasks)
            .iter()
            .find(|task| task.id == id)
            .cloned()
    }

    pub(crate) fn snapshot(&self) -> Vec<TaskView> {
        let tasks: Vec<Arc<HttpTask>> = lock(&self.tasks).clone();
        tasks.iter().map(|task| task.view()).collect()
    }

    fn persist(&self) {
        let mut records: Vec<HttpRecord> = {
            let tasks = lock(&self.tasks);
            tasks.iter().map(|task| lock(&task.record).clone()).collect()
        };
        records.sort_by_key(|record| record.id);
        let Ok(text) = serde_json::to_string_pretty(&records) else {
            return;
        };
        if let Err(err) = fs::create_dir_all(&self.data_dir) {
            tracing::warn!("无法创建 HTTP 任务数据目录：{err}");
            return;
        }
        let tmp_path = self.records_path.with_extension("json.tmp");
        if let Err(err) = fs::write(&tmp_path, text.as_bytes()) {
            tracing::warn!("写入 HTTP 任务记录失败：{err}");
            return;
        }
        if fs::rename(&tmp_path, &self.records_path).is_err() {
            if let Err(err) = fs::write(&self.records_path, text.as_bytes()) {
                tracing::warn!("保存 HTTP 任务记录失败：{err}");
            }
            let _ = fs::remove_file(&tmp_path);
        }
    }

    /// 启动时恢复未完成且未暂停的 HTTP 任务（必须已在 Tokio 运行时上下文中调用）。
    pub(crate) fn resume_restored(self: &Arc<Self>) {
        let tasks: Vec<Arc<HttpTask>> = lock(&self.tasks).clone();
        for task in tasks {
            let should_resume = {
                let rec = lock(&task.record);
                !rec.completed && !rec.paused && rec.error.is_none()
            };
            let phase = lock(&task.phase).clone();
            if should_resume && matches!(phase, HttpPhase::Downloading) {
                start_download(self, &task);
            }
        }
    }

    pub(crate) async fn pause_task(&self, info_hash: &str) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        {
            let phase = lock(&task.phase).clone();
            match phase {
                HttpPhase::Paused => return Ok(()),
                HttpPhase::Completed => bail!("任务已完成，无需暂停"),
                HttpPhase::Error(_) => return Ok(()),
                HttpPhase::Verifying | HttpPhase::Updating => {
                    bail!("任务正在校验或更新，请稍候")
                }
                HttpPhase::Downloading => {}
            }
        }
        stop_task_loop(&task).await;
        task.speed_bps.store(0, Ordering::Relaxed);
        {
            let mut phase = lock(&task.phase);
            *phase = HttpPhase::Paused;
        }
        let downloaded = task.downloaded.load(Ordering::Relaxed);
        {
            let mut rec = lock(&task.record);
            rec.paused = true;
            rec.error = None;
            rec.completed = false;
            rec.downloaded_bytes = downloaded;
        }
        self.persist();
        Ok(())
    }

    pub(crate) async fn resume_task(self: &Arc<Self>, info_hash: &str) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        {
            let phase = lock(&task.phase).clone();
            match phase {
                HttpPhase::Completed => bail!("任务已完成"),
                HttpPhase::Downloading => return Ok(()),
                HttpPhase::Verifying | HttpPhase::Updating => {
                    bail!("任务正在校验或更新，请稍候")
                }
                HttpPhase::Paused | HttpPhase::Error(_) => {}
            }
        }
        // 校验失败后的重新下载：恢复「修复中」状态，成功后会自动转为校验通过。
        {
            let mut verify = lock(&task.verify);
            if let VerifyState::Failed {
                failed_files,
                failed_bytes,
                ..
            } = verify.clone()
            {
                *verify = VerifyState::Repairing {
                    failed_files,
                    failed_bytes,
                };
            }
        }
        {
            let mut phase = lock(&task.phase);
            *phase = HttpPhase::Downloading;
        }
        {
            let mut rec = lock(&task.record);
            rec.paused = false;
            rec.error = None;
            rec.completed = false;
        }
        self.persist();
        start_download(self, &task);
        Ok(())
    }

    pub(crate) async fn delete_task(&self, info_hash: &str, delete_files: bool) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if matches!(
            lock(&task.phase).clone(),
            HttpPhase::Verifying | HttpPhase::Updating
        ) {
            bail!("任务正在校验或更新，请稍候");
        }
        stop_task_loop(&task).await;
        let was_running = !task.record_is_completed();
        if delete_files {
            let file_path = lock(&task.record).file_path.clone();
            if file_path.exists() {
                let remove_result = remove_file_with_retry(&file_path).await;
                if let Err(err) = remove_result {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        // 删除失败时保留任务并回到可恢复状态，避免状态丢失。
                        {
                            let mut phase = lock(&task.phase);
                            *phase = if was_running {
                                HttpPhase::Paused
                            } else {
                                HttpPhase::Completed
                            };
                        }
                        if was_running {
                            let mut rec = lock(&task.record);
                            rec.paused = true;
                        }
                        self.persist();
                        bail!("{}", file_io_error("删除文件失败", &file_path, &err));
                    }
                }
            }
        }
        let pending_temp = lock(&task.pending_update).take().map(|p| p.temp_path);
        if let Some(path) = pending_temp {
            let _ = remove_file_with_retry(&path).await;
        }
        lock(&self.tasks).retain(|item| item.id != task.id);
        self.persist();
        Ok(())
    }

    /// 将已完成的 HTTP 任务文件迁移到新的目标目录，更新记录并返回 (名称, 新文件路径, 是否发生移动)。
    /// `on_progress(已迁移字节, 总字节)` 用于向界面汇报实时迁移进度。
    pub(crate) async fn migrate_task<F>(
        &self,
        info_hash: &str,
        target_dir: &Path,
        on_progress: F,
    ) -> Result<(String, PathBuf, bool)>
    where
        F: FnMut(u64, u64) + Send + 'static,
    {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if !matches!(lock(&task.phase).clone(), HttpPhase::Completed) {
            bail!("仅支持迁移已下载完成的任务");
        }
        if lock(&task.update).is_pending_replace() {
            bail!("任务有待替换的新版本，请先重试替换或重新检查更新");
        }
        let (name, source) = {
            let rec = lock(&task.record);
            if !rec.completed {
                bail!("仅支持迁移已下载完成的任务");
            }
            (rec.name.clone(), rec.file_path.clone())
        };
        if !source.is_file() {
            bail!("本地文件不存在或已被移动：{}", source.display());
        }
        let target_dir = Settings::validate_download_dir(target_dir)?;
        let source_parent = source.parent().map(Path::to_path_buf);
        if let Some(parent) = &source_parent {
            if same_directory(parent, &target_dir) {
                return Ok((name, source, false));
            }
        }
        let file_name = source
            .file_name()
            .ok_or_else(|| anyhow!("无法确定文件名"))?
            .to_os_string();
        let destination = target_dir.join(&file_name);
        if destination.exists() {
            bail!("目标位置已存在同名文件：{}", destination.display());
        }
        let source_owned = source.clone();
        let dest_owned = destination.clone();
        tokio::task::spawn_blocking(move || {
            move_path_blocking_with_progress(&source_owned, &dest_owned, on_progress)
        })
        .await
        .map_err(|err| anyhow!("迁移线程异常：{err}"))??;
        {
            let mut rec = lock(&task.record);
            rec.file_path = destination.clone();
            rec.target_dir = target_dir;
        }
        self.persist();
        Ok((name, destination, true))
    }

    /// 校验已完成直链文件的 SHA-256。首次校验若没有历史摘要，则记录当前文件摘要作为基线。
    pub(crate) async fn verify_task(&self, info_hash: &str) -> Result<HttpVerifyOutcome> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if !matches!(lock(&task.phase).clone(), HttpPhase::Completed) {
            bail!("仅支持校验已下载完成的任务");
        }
        let previous_verify = lock(&task.verify).clone();
        if previous_verify.is_checking() || previous_verify.is_repairing() {
            bail!("任务正在校验或修复，请稍候");
        }
        let update_busy = {
            let state = lock(&task.update);
            state.is_checking() || state.is_updating() || state.is_pending_replace()
        };
        if update_busy {
            bail!("任务正在检查更新、下载更新或等待重试替换，请稍候");
        }
        let (file_path, name, expected_sha, recorded_total) = {
            let rec = lock(&task.record);
            if !rec.completed {
                bail!("仅支持校验已下载完成的任务");
            }
            (
                rec.file_path.clone(),
                rec.name.clone(),
                rec.sha256.clone(),
                rec.total_bytes,
            )
        };
        let file_name = file_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let meta = tokio::fs::metadata(&file_path).await.ok().filter(|m| m.is_file());
        let file_len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let display_total = if file_len > 0 { file_len } else { recorded_total };
        {
            *lock(&task.verify) = VerifyState::Checking;
            *lock(&task.phase) = HttpPhase::Verifying;
            task.speed_bps.store(0, Ordering::Relaxed);
            task.total.store(display_total, Ordering::Relaxed);
            task.downloaded.store(0, Ordering::Relaxed);
        }
        if meta.is_none() {
            let state = VerifyState::Failed {
                failed_files: Arc::new(vec![file_name.clone()]),
                failed_bytes: recorded_total,
                checked_at: unix_now(),
            };
            *lock(&task.verify) = state;
            *lock(&task.phase) = HttpPhase::Completed;
            task.total.store(recorded_total, Ordering::Relaxed);
            task.downloaded.store(recorded_total, Ordering::Relaxed);
            return Ok(HttpVerifyOutcome {
                passed: false,
                baseline_recorded: false,
            });
        }

        let task_for_hash = task.clone();
        let path_for_hash = file_path.clone();
        let hash_result = tokio::task::spawn_blocking(move || {
            let task_ref = task_for_hash;
            sha256_file_blocking(&path_for_hash, move |done| {
                let shown = if display_total > 0 {
                    done.min(display_total)
                } else {
                    done
                };
                task_ref.downloaded.store(shown, Ordering::Relaxed);
            })
        })
        .await;
        let digest = match hash_result {
            Ok(Ok(digest)) => digest,
            Ok(Err(err)) => {
                *lock(&task.verify) = previous_verify;
                *lock(&task.phase) = HttpPhase::Completed;
                task.total.store(recorded_total, Ordering::Relaxed);
                task.downloaded.store(recorded_total, Ordering::Relaxed);
                return Err(err);
            }
            Err(err) => {
                *lock(&task.verify) = previous_verify;
                *lock(&task.phase) = HttpPhase::Completed;
                task.total.store(recorded_total, Ordering::Relaxed);
                task.downloaded.store(recorded_total, Ordering::Relaxed);
                bail!("校验线程异常：{err}");
            }
        };

        let baseline_recorded = expected_sha.is_none();
        let passed = expected_sha
            .as_deref()
            .map(|expected| expected.eq_ignore_ascii_case(&digest))
            .unwrap_or(true);
        let now = unix_now();
        let failed_files = if passed {
            Vec::new()
        } else {
            vec![file_name]
        };
        let failed_bytes = if passed { 0 } else { file_len };
        let state = if passed {
            VerifyState::Passed { checked_at: now }
        } else {
            VerifyState::Failed {
                failed_files: Arc::new(failed_files.clone()),
                failed_bytes,
                checked_at: now,
            }
        };
        {
            let mut rec = lock(&task.record);
            if baseline_recorded {
                rec.sha256 = Some(digest);
            }
            if rec.total_bytes != file_len {
                rec.total_bytes = file_len;
                rec.downloaded_bytes = file_len;
            }
        }
        {
            *lock(&task.verify) = state;
            *lock(&task.phase) = HttpPhase::Completed;
            task.total.store(file_len, Ordering::Relaxed);
            task.downloaded.store(file_len, Ordering::Relaxed);
        }
        self.persist();
        Ok(HttpVerifyOutcome {
            passed,
            baseline_recorded,
        })
    }

    /// 对校验失败的直链任务重新下载完整文件。
    pub(crate) async fn redownload_task(self: &Arc<Self>, info_hash: &str) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if !matches!(lock(&task.phase).clone(), HttpPhase::Completed) {
            bail!("仅支持重新下载已完成任务中校验失败的文件");
        }
        let (failed_files, failed_bytes) = match lock(&task.verify).clone() {
            VerifyState::Failed {
                failed_files,
                failed_bytes,
                ..
            } => (failed_files, failed_bytes),
            _ => bail!("文件校验通过，无需重新下载"),
        };
        let (file_path, total) = {
            let rec = lock(&task.record);
            if !rec.completed {
                bail!("仅支持重新下载已完成任务中校验失败的文件");
            }
            (rec.file_path.clone(), rec.total_bytes)
        };
        truncate_file(&file_path).await?;
        *lock(&task.verify) = VerifyState::Repairing {
            failed_files,
            failed_bytes,
        };
        *lock(&task.phase) = HttpPhase::Downloading;
        task.downloaded.store(0, Ordering::Relaxed);
        task.total.store(total, Ordering::Relaxed);
        task.speed_bps.store(0, Ordering::Relaxed);
        {
            let mut rec = lock(&task.record);
            rec.completed = false;
            rec.paused = false;
            rec.error = None;
            rec.downloaded_bytes = 0;
            rec.total_bytes = total;
            rec.segments.clear();
        }
        self.persist();
        start_download(self, &task);
        Ok(())
    }

    /// 向服务器探测已完成直链任务是否有新版本。
    pub(crate) async fn check_update_task(&self, info_hash: &str) -> Result<HttpUpdateOutcome> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if !matches!(lock(&task.phase).clone(), HttpPhase::Completed) {
            bail!("仅支持检查已下载完成任务的更新");
        }
        if lock(&task.update).is_updating() {
            bail!("任务正在下载更新，请稍候");
        }
        if lock(&task.update).is_checking() {
            bail!("任务正在检查更新，请稍候");
        }
        let pending_temp = lock(&task.pending_update).take().map(|p| p.temp_path);
        if let Some(path) = pending_temp {
            let _ = remove_file_with_retry(&path).await;
        }
        *lock(&task.update) = UpdateState::Checking;
        *lock(&task.last_available_update) = None;
        let (url, name, old_total, old_etag, old_last_modified, file_path) = {
            let rec = lock(&task.record);
            (
                rec.url.clone(),
                rec.name.clone(),
                rec.total_bytes,
                rec.etag.clone(),
                rec.last_modified.clone(),
                rec.file_path.clone(),
            )
        };
        let probe = match probe_url(self, &url).await {
            Ok(probe) => probe,
            Err(err) => {
                let message = format!("{err:#}");
                *lock(&task.update) = UpdateState::Failed {
                    message: message.clone(),
                };
                return Err(anyhow!(message));
            }
        };
        let disk_len = tokio::fs::metadata(&file_path)
            .await
            .map(|meta| meta.len())
            .unwrap_or(0);
        let old_size = if old_total > 0 { old_total } else { disk_len };
        let new_size = probe.total_bytes;
        let etag_changed = match (&old_etag, &probe.etag) {
            (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let lm_changed = match (&old_last_modified, &probe.last_modified) {
            (Some(a), Some(b)) => !a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let size_changed = old_size > 0 && new_size > 0 && old_size != new_size;
        let (available, reason) = if etag_changed {
            (true, "服务器文件版本标识（ETag）已变化".to_string())
        } else if lm_changed {
            (true, "服务器文件修改时间已变化".to_string())
        } else if size_changed {
            (
                true,
                format!(
                    "文件大小已变化：{} → {}",
                    format_bytes(old_size),
                    format_bytes(new_size)
                ),
            )
        } else if old_size > 0 && new_size > 0 {
            let detail = if old_etag.is_some() && probe.etag.is_some() {
                "ETag 与文件大小均未变化"
            } else if old_last_modified.is_some() && probe.last_modified.is_some() {
                "修改时间与文件大小均未变化"
            } else {
                "文件大小未变化（服务器未提供 ETag / 修改时间）"
            };
            (false, detail.to_string())
        } else {
            (false, "服务器未提供可用于比较的文件信息".to_string())
        };
        let now = unix_now();
        if available {
            let state = UpdateState::Available {
                checked_at: now,
                old_size,
                new_size,
                reason: reason.clone(),
            };
            *lock(&task.last_available_update) = Some(state.clone());
            *lock(&task.update) = state;
        } else {
            {
                let mut rec = lock(&task.record);
                if rec.etag.is_none() && probe.etag.is_some() {
                    rec.etag = probe.etag.clone();
                }
                if rec.last_modified.is_none() && probe.last_modified.is_some() {
                    rec.last_modified = probe.last_modified.clone();
                }
            }
            *lock(&task.update) = UpdateState::UpToDate {
                checked_at: now,
                summary: reason.clone(),
            };
            self.persist();
        }
        Ok(HttpUpdateOutcome {
            available,
            name,
            reason,
        })
    }

    /// 启动已发现新版本的直链更新下载（旧文件在更新完成前保持不动）。
    /// 若上次更新已下载完成但旧文件被占用，则直接重试替换临时文件，无需重新下载。
    pub(crate) async fn start_update_task(self: &Arc<Self>, info_hash: &str) -> Result<()> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
        if !matches!(lock(&task.phase).clone(), HttpPhase::Completed) {
            bail!("仅支持更新已下载完成的任务");
        }
        let current_update = lock(&task.update).clone();
        match current_update {
            UpdateState::Available { new_size, .. } => {
                *lock(&task.update) = UpdateState::Updating;
                *lock(&task.phase) = HttpPhase::Updating;
                task.downloaded.store(0, Ordering::Relaxed);
                task.total.store(new_size, Ordering::Relaxed);
                task.speed_bps.store(0, Ordering::Relaxed);
                start_update(self, &task, false);
                Ok(())
            }
            UpdateState::PendingReplace {
                checked_at,
                old_size,
                new_size,
                reason,
                ..
            } => {
                let pending = lock(&task.pending_update).clone();
                let Some(pending) = pending.filter(|p| p.temp_path.is_file()) else {
                    *lock(&task.pending_update) = None;
                    let available = UpdateState::Available {
                        checked_at,
                        old_size,
                        new_size,
                        reason,
                    };
                    *lock(&task.last_available_update) = Some(available.clone());
                    *lock(&task.update) = available;
                    bail!("待替换的更新临时文件已丢失，请重新点击「更新下载」");
                };
                *lock(&task.update) = UpdateState::Updating;
                *lock(&task.phase) = HttpPhase::Updating;
                task.downloaded.store(pending.downloaded, Ordering::Relaxed);
                task.total.store(pending.total, Ordering::Relaxed);
                task.speed_bps.store(0, Ordering::Relaxed);
                start_update(self, &task, true);
                Ok(())
            }
            UpdateState::Updating => bail!("任务正在下载更新，请稍候"),
            _ => bail!("请先检查更新并确认存在新版本"),
        }
    }
}

impl HttpTask {
    fn record_is_completed(&self) -> bool {
        lock(&self.record).completed
    }
}

fn parse_http_id(info_hash: &str) -> Option<usize> {
    info_hash.strip_prefix("http-")?.parse::<usize>().ok()
}

fn same_directory(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

async fn stop_task_loop(task: &Arc<HttpTask>) {
    task.run_seq.fetch_add(1, Ordering::SeqCst);
    let token = lock(&task.cancel).take();
    if let Some(token) = token {
        token.cancel();
    }
    let handle = lock(&task.join).take();
    if let Some(handle) = handle {
        let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    }
}

fn start_download(manager: &Arc<HttpManager>, task: &Arc<HttpTask>) {
    let token = CancellationToken::new();
    {
        let mut cancel = lock(&task.cancel);
        if let Some(old) = cancel.take() {
            old.cancel();
        }
        *cancel = Some(token.clone());
    }
    let seq = task.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let manager = manager.clone();
    let run_task = task.clone();
    let run_token = token.clone();
    let handle = tokio::spawn(async move {
        run_download(manager, run_task, run_token, seq).await;
    });
    *lock(&task.join) = Some(handle);
}

async fn run_download(
    manager: Arc<HttpManager>,
    task: Arc<HttpTask>,
    token: CancellationToken,
    seq: u64,
) {
    let mut result = transfer_loop(&manager, &task, &token, seq).await;
    let mut retry = 0u64;
    while let Err(err) = &result {
        if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
            break;
        }
        let text = format!("{err:#}");
        let retryable = !text.contains("HTTP 4")
            && !text.contains("已取消")
            && !text.contains("磁盘")
            && !text.contains("写入下载文件失败");
        if !retryable || retry >= max_retries_for(&manager) {
            break;
        }
        retry += 1;
        tracing::warn!(attempt = retry, error = %text, "HTTP 下载失败，准备自动重试");
        *lock(&task.phase) = HttpPhase::Downloading;
        let delay = Duration::from_secs(retry.min(5));
        tokio::select! {
            _ = token.cancelled() => break,
            _ = tokio::time::sleep(delay) => {}
        }
        result = transfer_loop(&manager, &task, &token, seq).await;
    }
    if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    match result {
        Ok(()) => {
            let downloaded = task.downloaded.load(Ordering::Relaxed);
            let mut total = task.total.load(Ordering::Relaxed);
            if total == 0 {
                total = downloaded;
                task.total.store(total, Ordering::Relaxed);
            }
            task.speed_bps.store(0, Ordering::Relaxed);
            let was_repairing = matches!(&*lock(&task.verify), VerifyState::Repairing { .. });
            let file_path = lock(&task.record).file_path.clone();
            let sha256 = compute_sha256(file_path.clone()).await.ok();
            let name = {
                let mut rec = lock(&task.record);
                rec.total_bytes = total;
                rec.downloaded_bytes = downloaded;
                rec.completed = true;
                rec.paused = false;
                rec.error = None;
                rec.segments.clear();
                if let Some(sha) = sha256 {
                    rec.sha256 = Some(sha);
                }
                rec.name.clone()
            };
            {
                let mut phase = lock(&task.phase);
                *phase = HttpPhase::Completed;
            }
            *lock(&task.verify) = VerifyState::Passed {
                checked_at: unix_now(),
            };
            manager.persist();
            let message = if was_repairing {
                format!("重新下载完成：{name}，损坏文件已修复")
            } else {
                format!("下载完成：{name}")
            };
            let _ = manager.events_tx.send(EngineEvent::Notice { message });
            if !was_repairing {
                let action = manager
                    .settings
                    .read()
                    .map(|s| s.after_complete)
                    .unwrap_or(AfterComplete::None);
                let path_for_action = file_path.clone();
                let action_manager = manager.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(detail) = perform_after_complete(action, &path_for_action) {
                        let _ = action_manager
                            .events_tx
                            .send(EngineEvent::Notice { message: detail });
                    }
                });
            }
        }
        Err(err) => {
            task.speed_bps.store(0, Ordering::Relaxed);
            let message = format!("{err:#}");
            let downloaded = task.downloaded.load(Ordering::Relaxed);
            {
                let mut rec = lock(&task.record);
                rec.downloaded_bytes = downloaded;
                rec.error = Some(message.clone());
                rec.paused = false;
                rec.completed = false;
            }
            {
                let mut verify = lock(&task.verify);
                if let VerifyState::Repairing {
                    failed_files,
                    failed_bytes,
                } = verify.clone()
                {
                    *verify = VerifyState::Failed {
                        failed_files,
                        failed_bytes,
                        checked_at: unix_now(),
                    };
                }
            }
            {
                let mut phase = lock(&task.phase);
                *phase = HttpPhase::Error(message);
            }
            manager.persist();
        }
    }
}

async fn compute_sha256(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || sha256_file_blocking(&path, |_| {}))
        .await
        .map_err(|err| anyhow!("校验线程异常：{err}"))?
}

fn start_update(manager: &Arc<HttpManager>, task: &Arc<HttpTask>, retry_replace: bool) {
    let token = CancellationToken::new();
    {
        let mut cancel = lock(&task.cancel);
        if let Some(old) = cancel.take() {
            old.cancel();
        }
        *cancel = Some(token.clone());
    }
    let seq = task.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let manager = manager.clone();
    let run_task = task.clone();
    let run_token = token.clone();
    let handle = tokio::spawn(async move {
        if retry_replace {
            run_update_replace(manager, run_task, run_token, seq).await;
        } else {
            run_update(manager, run_task, run_token, seq).await;
        }
    });
    *lock(&task.join) = Some(handle);
}

fn update_temp_path(file_path: &Path) -> PathBuf {
    let parent = file_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = file_path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".to_string());
    parent.join(format!(".{file_name}.btwind-update"))
}

fn fail_update(manager: &HttpManager, task: &HttpTask, message: String) {
    let (old_downloaded, old_total) = {
        let rec = lock(&task.record);
        (rec.downloaded_bytes, rec.total_bytes)
    };
    task.downloaded.store(old_downloaded, Ordering::Relaxed);
    task.total.store(old_total, Ordering::Relaxed);
    task.speed_bps.store(0, Ordering::Relaxed);
    *lock(&task.phase) = HttpPhase::Completed;
    let restored = lock(&task.last_available_update).clone();
    *lock(&task.update) = restored.unwrap_or(UpdateState::Failed {
        message: message.clone(),
    });
    let _ = manager.events_tx.send(EngineEvent::ActionFailed {
        action: "更新下载".to_string(),
        message,
    });
}

fn replace_file_blocking(temp: &Path, dest: &Path) -> Result<()> {
    // Windows 在目标文件被其他程序打开时，MoveFileEx 常返回「拒绝访问」或共享冲突；
    // 先做短时间退避重试（杀毒/索引等短暂占用可自动恢复），仍失败则由调用方保留临时文件等待重试替换。
    match retry_file_io(|| fs::rename(temp, dest)) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            if is_file_busy_error(&first_err) {
                return Err(anyhow::Error::new(first_err).context(format!(
                    "替换旧文件失败：{FILE_BUSY_HINT}（目标文件：{}；如已关闭占用程序，请检查文件写入权限）",
                    dest.display()
                )));
            }
            let backup = dest.with_file_name(format!(
                ".{}.btwind-old",
                dest.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "download".to_string())
            ));
            let _ = fs::remove_file(&backup);
            let moved_old = dest.exists() && retry_file_io(|| fs::rename(dest, &backup)).is_ok();
            match retry_file_io(|| fs::rename(temp, dest)) {
                Ok(()) => {
                    let _ = fs::remove_file(&backup);
                    Ok(())
                }
                Err(err) => {
                    if moved_old {
                        let _ = retry_file_io(|| fs::rename(&backup, dest));
                    }
                    if is_file_busy_error(&err) {
                        Err(anyhow::Error::new(err).context(format!(
                            "替换旧文件失败：{FILE_BUSY_HINT}（目标文件：{}）",
                            dest.display()
                        )))
                    } else {
                        Err(anyhow::Error::new(err).context(format!(
                            "替换旧文件失败（直接覆盖失败：{first_err}）"
                        )))
                    }
                }
            }
        }
    }
}

fn fail_pending_replace(
    manager: &HttpManager,
    task: &HttpTask,
    pending: PendingUpdate,
    err: &anyhow::Error,
    action: &str,
) {
    let busy = is_file_busy_chain(err) || err.to_string().contains(FILE_BUSY_HINT);
    let message = if busy {
        "新版本已下载，但旧文件正被其他程序占用，请关闭占用该文件的程序后点击「重试替换」".to_string()
    } else {
        format!(
            "新版本已下载，但替换旧文件失败：{}。请检查文件权限后点击「重试替换」",
            format!("{err:#}")
        )
    };
    let (old_downloaded, old_total) = {
        let rec = lock(&task.record);
        (rec.downloaded_bytes, rec.total_bytes)
    };
    task.downloaded.store(old_downloaded, Ordering::Relaxed);
    task.total.store(old_total, Ordering::Relaxed);
    task.speed_bps.store(0, Ordering::Relaxed);
    *lock(&task.phase) = HttpPhase::Completed;
    *lock(&task.pending_update) = Some(pending.clone());
    *lock(&task.update) = UpdateState::PendingReplace {
        checked_at: unix_now(),
        old_size: pending.old_size,
        new_size: pending.total,
        reason: pending.reason.clone(),
        message: message.clone(),
    };
    manager.persist();
    let _ = manager.events_tx.send(EngineEvent::ActionFailed {
        action: action.to_string(),
        message,
    });
}

fn finish_update_success(manager: &HttpManager, task: &HttpTask, pending: PendingUpdate) {
    let now = unix_now();
    let name = {
        let mut rec = lock(&task.record);
        rec.total_bytes = pending.total;
        rec.downloaded_bytes = pending.downloaded;
        rec.completed = true;
        rec.paused = false;
        rec.error = None;
        if let Some(sha) = pending.sha256.clone() {
            rec.sha256 = Some(sha);
        }
        if pending.etag.is_some() {
            rec.etag = pending.etag.clone();
        }
        if pending.last_modified.is_some() {
            rec.last_modified = pending.last_modified.clone();
        }
        rec.name.clone()
    };
    task.total.store(pending.total, Ordering::Relaxed);
    task.downloaded.store(pending.downloaded, Ordering::Relaxed);
    task.speed_bps.store(0, Ordering::Relaxed);
    *lock(&task.phase) = HttpPhase::Completed;
    *lock(&task.verify) = VerifyState::Passed { checked_at: now };
    *lock(&task.update) = UpdateState::UpToDate {
        checked_at: now,
        summary: "已更新到最新版本".to_string(),
    };
    *lock(&task.last_available_update) = None;
    *lock(&task.pending_update) = None;
    manager.persist();
    let _ = manager.events_tx.send(EngineEvent::Notice {
        message: format!("更新完成：{name} 已更新到最新版本"),
    });
}

async fn run_update(
    manager: Arc<HttpManager>,
    task: Arc<HttpTask>,
    token: CancellationToken,
    seq: u64,
) {
    let (url, file_path) = {
        let rec = lock(&task.record);
        (rec.url.clone(), rec.file_path.clone())
    };
    let temp_path = update_temp_path(&file_path);
    let result = update_transfer_loop(&manager, &task, &token, seq, &url, &temp_path).await;
    if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
        let _ = remove_file_with_retry(&temp_path).await;
        return;
    }
    let (downloaded, total, etag, last_modified) = match result {
        Ok(done) => done,
        Err(err) => {
            let _ = remove_file_with_retry(&temp_path).await;
            fail_update(&manager, &task, format!("{err:#}"));
            return;
        }
    };
    let sha256 = compute_sha256(temp_path.clone()).await.ok();
    let (old_size, reason) = match lock(&task.last_available_update).clone() {
        Some(UpdateState::Available {
            old_size, reason, ..
        }) => (old_size, reason),
        _ => {
            let old_total = lock(&task.record).total_bytes;
            (old_total, "服务器文件已更新".to_string())
        }
    };
    let pending = PendingUpdate {
        temp_path: temp_path.clone(),
        downloaded,
        total,
        old_size,
        reason,
        sha256,
        etag,
        last_modified,
    };
    let temp_for_replace = temp_path.clone();
    let dest_for_replace = file_path.clone();
    let replaced = tokio::task::spawn_blocking(move || {
        replace_file_blocking(&temp_for_replace, &dest_for_replace)
    })
    .await;
    let replaced = match replaced {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(anyhow!("更新文件替换线程异常：{err}")),
    };
    if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    match replaced {
        Ok(()) => finish_update_success(&manager, &task, pending),
        Err(err) => {
            // 保留已下载的临时文件，用户关闭占用程序后可直接重试替换，无需重新下载。
            fail_pending_replace(&manager, &task, pending, &err, "更新下载");
        }
    }
}

async fn run_update_replace(
    manager: Arc<HttpManager>,
    task: Arc<HttpTask>,
    token: CancellationToken,
    seq: u64,
) {
    let Some(pending) = lock(&task.pending_update).clone() else {
        let message = "待替换的更新临时文件不存在，请重新检查更新".to_string();
        *lock(&task.phase) = HttpPhase::Completed;
        *lock(&task.update) = UpdateState::Failed {
            message: message.clone(),
        };
        let _ = manager.events_tx.send(EngineEvent::ActionFailed {
            action: "重试替换".to_string(),
            message,
        });
        return;
    };
    let dest = lock(&task.record).file_path.clone();
    let temp = pending.temp_path.clone();
    let replaced = tokio::task::spawn_blocking(move || replace_file_blocking(&temp, &dest)).await;
    let replaced = match replaced {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(err) => Err(anyhow!("更新文件替换线程异常：{err}")),
    };
    if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    match replaced {
        Ok(()) => finish_update_success(&manager, &task, pending),
        Err(err) => fail_pending_replace(&manager, &task, pending, &err, "重试替换"),
    }
}

async fn update_transfer_loop(
    manager: &Arc<HttpManager>,
    task: &Arc<HttpTask>,
    token: &CancellationToken,
    seq: u64,
    url: &str,
    temp_path: &Path,
) -> Result<(u64, u64, Option<String>, Option<String>)> {
    if let Some(parent) = temp_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("无法创建保存目录 {}", parent.display()))?;
    }
    let _ = remove_file_with_retry(temp_path).await;
    let response = tokio::select! {
        _ = token.cancelled() => bail!("已取消"),
        res = tokio::time::timeout(RESPONSE_TIMEOUT, manager.client().get(url).send()) => match res {
            Err(_) => bail!("连接更新服务器超时"),
            Ok(Err(err)) => bail!("请求更新地址失败：{err}"),
            Ok(Ok(resp)) => resp,
        },
    };
    let status = response.status();
    if !status.is_success() {
        bail!(
            "更新服务器返回错误：HTTP {}{}",
            status.as_u16(),
            status
                .canonical_reason()
                .map(|reason| format!(" {reason}"))
                .unwrap_or_default()
        );
    }
    let headers = response.headers().clone();
    let etag = header_string(&headers, "etag");
    let last_modified = header_string(&headers, "last-modified");
    let header_total = header_u64(&headers, CONTENT_LENGTH).unwrap_or(0);
    let pending_total = task.total.load(Ordering::Relaxed);
    let total = if header_total > 0 {
        header_total
    } else {
        pending_total
    };
    task.total.store(total, Ordering::Relaxed);
    task.downloaded.store(0, Ordering::Relaxed);

    let mut file = open_file_with_retry(temp_path, false)
        .await
        .map_err(|err| anyhow!(file_io_error("无法创建更新临时文件", temp_path, &err)))?;
    let mut stream = response.bytes_stream();
    let mut downloaded = 0u64;
    let task_name = lock(&task.record).name.clone();
    let read_timeout = read_timeout_for(manager);
    let mut window_start = Instant::now();
    let mut window_bytes = 0u64;
    let mut speed_start = Instant::now();
    let mut speed_bytes = 0u64;
    loop {
        let next = tokio::select! {
            _ = token.cancelled() => bail!("已取消"),
            res = tokio::time::timeout(read_timeout, stream.next()) => res,
        };
        let data = match next {
            Err(_) => bail!(
                "读取更新数据超时（{} 秒没有收到新数据）",
                read_timeout.as_secs()
            ),
            Ok(None) => break,
            Ok(Some(Err(err))) => bail!("更新连接中断：{err}"),
            Ok(Some(Ok(bytes))) => bytes,
        };
        if token.is_cancelled() || task.run_seq.load(Ordering::SeqCst) != seq {
            bail!("已取消");
        }
        if data.is_empty() {
            continue;
        }
        // 按实际从网络收到的字节计流量：即使随后写入失败或重试，这段流量也真实发生了。
        manager
            .traffic
            .record_http_download(&task_name, data.len() as u64);
        file.write_all(&data)
            .await
            .context("写入更新临时文件失败（磁盘空间不足或文件被占用）")?;
        downloaded += data.len() as u64;
        task.downloaded.store(downloaded, Ordering::Relaxed);
        let now = Instant::now();
        if now.duration_since(speed_start) >= Duration::from_millis(500) {
            let secs = now.duration_since(speed_start).as_secs_f64().max(0.001);
            let bps = (downloaded.saturating_sub(speed_bytes) as f64 / secs) as u64;
            task.speed_bps.store(bps, Ordering::Relaxed);
            speed_start = now;
            speed_bytes = downloaded;
        }
        let limit_kib = effective_download_limit_kib(manager, task);
        if limit_kib > 0 {
            if window_start.elapsed() >= Duration::from_secs(1) {
                window_start = Instant::now();
                window_bytes = 0;
            }
            window_bytes += data.len() as u64;
            let limit_bps = (limit_kib.saturating_mul(1024)).max(1) as f64;
            let expected = Duration::from_secs_f64(window_bytes as f64 / limit_bps);
            let elapsed = window_start.elapsed();
            if expected > elapsed {
                let wait = expected - elapsed;
                tokio::select! {
                    _ = token.cancelled() => bail!("已取消"),
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
    }
    file.flush()
        .await
        .context("保存更新临时文件失败（磁盘空间不足或文件被占用）")?;
    drop(file);
    if total > 0 && downloaded < total {
        bail!(
            "更新下载未完成：连接提前关闭（已下载 {} / {} 字节）",
            downloaded,
            total
        );
    }
    let total = if total == 0 { downloaded } else { total };
    task.downloaded.store(downloaded, Ordering::Relaxed);
    task.total.store(total, Ordering::Relaxed);
    Ok((downloaded, total, etag, last_modified))
}

/// 启用多连接分段下载的最小文件大小。
const MIN_SEGMENTED_BYTES: u64 = 256 * 1024;
/// 每个分段的最小字节数，避免小文件被切得过碎。
const MIN_SEGMENT_SIZE: u64 = 64 * 1024;

async fn open_rw_with_retry(path: &Path) -> io::Result<tokio::fs::File> {
    let mut attempt = 0usize;
    loop {
        match tokio::fs::OpenOptions::new()
            .write(true)
            .read(true)
            .open(path)
            .await
        {
            Ok(file) => return Ok(file),
            Err(err) if is_file_busy_error(&err) && attempt < FILE_RETRY_DELAYS_MS.len() => {
                tokio::time::sleep(Duration::from_millis(FILE_RETRY_DELAYS_MS[attempt])).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// 多连接共享的令牌桶式限速器：各分段在写入数据块前预约发送时间。
struct SharedThrottle {
    limit_bps: AtomicU64,
    next_at: Mutex<Instant>,
}

impl SharedThrottle {
    fn new(limit_kib: u64) -> Self {
        Self {
            limit_bps: AtomicU64::new(limit_kib.saturating_mul(1024)),
            next_at: Mutex::new(Instant::now()),
        }
    }

    fn set_limit_kib(&self, limit_kib: u64) {
        self.limit_bps
            .store(limit_kib.saturating_mul(1024), Ordering::Relaxed);
    }

    async fn consume(&self, token: &CancellationToken, bytes: u64) -> Result<()> {
        let bps = self.limit_bps.load(Ordering::Relaxed);
        if bps == 0 || bytes == 0 {
            return Ok(());
        }
        let wait = {
            let mut next = lock(&self.next_at);
            let now = Instant::now();
            let start = if *next > now { *next } else { now };
            let cost = Duration::from_secs_f64(bytes as f64 / bps as f64);
            *next = start + cost;
            start.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::select! {
                _ = token.cancelled() => bail!("已取消"),
                _ = tokio::time::sleep(wait) => {}
            }
        }
        Ok(())
    }
}

fn plan_segments(total: u64, connections: u64) -> Vec<SegmentRecord> {
    let count = connections
        .clamp(1, 16)
        .min((total / MIN_SEGMENT_SIZE).max(1)) as usize;
    let chunk = total / count as u64;
    let extra = total % count as u64;
    let mut segments = Vec::with_capacity(count);
    let mut start = 0u64;
    for index in 0..count {
        let len = chunk + u64::from((index as u64) < extra);
        let end = start + len;
        segments.push(SegmentRecord {
            start,
            end,
            downloaded: 0,
        });
        start = end;
    }
    segments
}

fn segments_valid(segments: &[SegmentRecord], total: u64) -> bool {
    if segments.is_empty() {
        return false;
    }
    let mut cursor = 0u64;
    for segment in segments {
        if segment.start != cursor || segment.end <= segment.start || segment.end > total {
            return false;
        }
        if segment.downloaded > segment.end - segment.start {
            return false;
        }
        cursor = segment.end;
    }
    cursor == total
}

fn collect_segments(plan: &[SegmentRecord], progress: &[AtomicU64]) -> Vec<SegmentRecord> {
    plan.iter()
        .enumerate()
        .map(|(index, seg)| SegmentRecord {
            start: seg.start,
            end: seg.end,
            downloaded: progress[index].load(Ordering::Relaxed).min(seg.end - seg.start),
        })
        .collect()
}

fn save_segment_progress(
    manager: &HttpManager,
    task: &HttpTask,
    seq: u64,
    plan: &[SegmentRecord],
    progress: &[AtomicU64],
) {
    if task.run_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    let segments = collect_segments(plan, progress);
    let done: u64 = segments.iter().map(|s| s.downloaded).sum();
    {
        let mut rec = lock(&task.record);
        rec.total_bytes = task.total.load(Ordering::Relaxed);
        rec.downloaded_bytes = done;
        rec.segments = segments;
    }
    task.downloaded.store(done, Ordering::Relaxed);
    manager.persist();
}

enum WorkerResult {
    Done,
    Fallback,
    Cancelled,
    Failed(String),
}

#[allow(clippy::too_many_arguments)]
async fn segment_worker(
    manager: Arc<HttpManager>,
    task: Arc<HttpTask>,
    token: CancellationToken,
    url: String,
    file_path: PathBuf,
    index: usize,
    start: u64,
    end: u64,
    initial_done: u64,
    progress: Arc<Vec<AtomicU64>>,
    throttle: Arc<SharedThrottle>,
    task_name: String,
    max_retries: u64,
) -> WorkerResult {
    let len = end.saturating_sub(start);
    let mut done = initial_done.min(len);
    if done >= len {
        return WorkerResult::Done;
    }
    let mut file = match open_rw_with_retry(&file_path).await {
        Ok(file) => file,
        Err(err) => {
            return WorkerResult::Failed(format!(
                "{}",
                file_io_error("无法打开下载文件", &file_path, &err)
            ));
        }
    };
    if let Err(err) = file.seek(SeekFrom::Start(start + done)).await {
        return WorkerResult::Failed(format!("定位下载文件写入位置失败：{err}"));
    }
    let read_timeout = read_timeout_for(&manager);
    let mut failure_streak = 0u64;
    let mut last_error = String::new();
    loop {
        if token.is_cancelled() {
            return WorkerResult::Cancelled;
        }
        if done >= len {
            break;
        }
        let from = start + done;
        let to = end - 1;
        let request = manager
            .client()
            .get(&url)
            .header(RANGE, format!("bytes={from}-{to}"));
        let response = tokio::select! {
            _ = token.cancelled() => return WorkerResult::Cancelled,
            res = tokio::time::timeout(RESPONSE_TIMEOUT, request.send()) => match res {
                Err(_) => {
                    last_error = "连接下载服务器超时".to_string();
                    failure_streak += 1;
                    if failure_streak > max_retries {
                        return WorkerResult::Failed(format!("分段下载失败：{last_error}"));
                    }
                    let delay = Duration::from_secs(failure_streak.min(5));
                    tokio::select! {
                        _ = token.cancelled() => return WorkerResult::Cancelled,
                        _ = tokio::time::sleep(delay) => {}
                    }
                    continue;
                }
                Ok(Err(err)) => {
                    last_error = format!("请求下载地址失败：{err}");
                    failure_streak += 1;
                    if failure_streak > max_retries {
                        return WorkerResult::Failed(format!("分段下载失败：{last_error}"));
                    }
                    let delay = Duration::from_secs(failure_streak.min(5));
                    tokio::select! {
                        _ = token.cancelled() => return WorkerResult::Cancelled,
                        _ = tokio::time::sleep(delay) => {}
                    }
                    continue;
                }
                Ok(Ok(resp)) => resp,
            },
        };
        let status = response.status();
        if status == StatusCode::PARTIAL_CONTENT {
            let Some((resp_start, _)) = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_content_range)
            else {
                return WorkerResult::Failed(
                    "服务器返回 206 但缺少有效的 Content-Range 响应头".to_string(),
                );
            };
            if resp_start != from {
                return WorkerResult::Failed(format!(
                    "服务器返回的分段起始位置不一致（期望 {from}，实际 {resp_start}）"
                ));
            }
            let mut stream = response.bytes_stream();
            let mut stream_error: Option<String> = None;
            loop {
                let next = tokio::select! {
                    _ = token.cancelled() => return WorkerResult::Cancelled,
                    res = tokio::time::timeout(read_timeout, stream.next()) => res,
                };
                let data = match next {
                    Err(_) => {
                        stream_error = Some(format!(
                            "读取下载数据超时（{} 秒没有收到新数据）",
                            read_timeout.as_secs()
                        ));
                        break;
                    }
                    Ok(None) => break,
                    Ok(Some(Err(err))) => {
                        stream_error = Some(format!("下载连接中断：{err}"));
                        break;
                    }
                    Ok(Some(Ok(bytes))) => bytes,
                };
                if token.is_cancelled() {
                    return WorkerResult::Cancelled;
                }
                if data.is_empty() {
                    continue;
                }
                manager
                    .traffic
                    .record_http_download(&task_name, data.len() as u64);
                if let Err(err) = throttle.consume(&token, data.len() as u64).await {
                    if token.is_cancelled() {
                        return WorkerResult::Cancelled;
                    }
                    return WorkerResult::Failed(format!("{err:#}"));
                }
                let remaining = (len - done) as usize;
                let take = data.len().min(remaining);
                if let Err(err) = file.write_all(&data[..take]).await {
                    return WorkerResult::Failed(format!(
                        "写入下载文件失败（磁盘空间不足或文件被占用）：{err}"
                    ));
                }
                done += take as u64;
                progress[index].store(done, Ordering::Relaxed);
                task.downloaded.fetch_add(take as u64, Ordering::Relaxed);
                failure_streak = 0;
                if take < data.len() || done >= len {
                    break;
                }
            }
            if done >= len {
                break;
            }
            last_error = stream_error.unwrap_or_else(|| {
                format!(
                    "连接提前关闭（该分段已下载 {done} / {len} 字节）"
                )
            });
            failure_streak += 1;
            if failure_streak > max_retries {
                return WorkerResult::Failed(format!("分段下载失败：{last_error}"));
            }
            let delay = Duration::from_secs(failure_streak.min(5));
            tokio::select! {
                _ = token.cancelled() => return WorkerResult::Cancelled,
                _ = tokio::time::sleep(delay) => {}
            }
            if let Err(err) = file.seek(SeekFrom::Start(start + done)).await {
                return WorkerResult::Failed(format!("定位下载文件写入位置失败：{err}"));
            }
            continue;
        }
        if status == StatusCode::OK {
            // 服务器不支持 Range，通知协调器回退单连接。
            return WorkerResult::Fallback;
        }
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if done >= len {
                break;
            }
            return WorkerResult::Failed("下载服务器拒绝了分段续传请求（HTTP 416）".to_string());
        }
        if status.is_client_error() && status != StatusCode::REQUEST_TIMEOUT && status != StatusCode::TOO_MANY_REQUESTS {
            return WorkerResult::Failed(format!(
                "下载服务器返回错误：HTTP {}{}",
                status.as_u16(),
                status
                    .canonical_reason()
                    .map(|reason| format!(" {reason}"))
                    .unwrap_or_default()
            ));
        }
        last_error = format!(
            "下载服务器返回错误：HTTP {}{}",
            status.as_u16(),
            status
                .canonical_reason()
                .map(|reason| format!(" {reason}"))
                .unwrap_or_default()
        );
        failure_streak += 1;
        if failure_streak > max_retries {
            return WorkerResult::Failed(format!("分段下载失败：{last_error}"));
        }
        let delay = Duration::from_secs(failure_streak.min(5));
        tokio::select! {
            _ = token.cancelled() => return WorkerResult::Cancelled,
            _ = tokio::time::sleep(delay) => {}
        }
    }
    if let Err(err) = file.flush().await {
        return WorkerResult::Failed(format!("保存下载文件失败：{err}"));
    }
    WorkerResult::Done
}

/// 多连接分段下载。返回 `Ok(true)` 表示全部完成；`Ok(false)` 表示服务器
/// 不支持 Range，需要回退到单连接；`Err` 表示失败或取消。
async fn segmented_transfer_loop(
    manager: &Arc<HttpManager>,
    task: &Arc<HttpTask>,
    token: &CancellationToken,
    seq: u64,
    url: &str,
    file_path: &Path,
    total: u64,
) -> Result<bool> {
    if let Some(parent) = file_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("无法创建保存目录 {}", parent.display()))?;
    }
    let connections = manager
        .settings
        .read()
        .map(|s| s.http_connections.clamp(1, 16))
        .unwrap_or(1);
    let existing = lock(&task.record).segments.clone();
    let (plan, fresh) = if segments_valid(&existing, total) {
        (existing, false)
    } else {
        (plan_segments(total, connections), true)
    };
    {
        let mut file = if fresh {
            open_file_with_retry(file_path, false)
                .await
                .map_err(|err| anyhow!(file_io_error("无法创建下载文件", file_path, &err)))?
        } else {
            open_rw_with_retry(file_path)
                .await
                .map_err(|err| anyhow!(file_io_error("无法打开下载文件", file_path, &err)))?
        };
        file.set_len(total)
            .await
            .map_err(|err| anyhow!(file_io_error("预分配下载文件失败", file_path, &err)))?;
        let _ = file.flush().await;
    }
    let progress: Arc<Vec<AtomicU64>> = Arc::new(
        plan.iter()
            .map(|seg| AtomicU64::new(seg.downloaded))
            .collect(),
    );
    let initial_done: u64 = plan.iter().map(|s| s.downloaded).sum();
    task.total.store(total, Ordering::Relaxed);
    task.downloaded.store(initial_done, Ordering::Relaxed);
    {
        let mut rec = lock(&task.record);
        rec.total_bytes = total;
        rec.downloaded_bytes = initial_done;
        rec.paused = false;
        rec.completed = false;
        rec.error = None;
        rec.segments = plan.clone();
    }
    {
        let mut phase = lock(&task.phase);
        if task.run_seq.load(Ordering::SeqCst) == seq {
            *phase = HttpPhase::Downloading;
        }
    }
    manager.persist();

    let limit_kib = effective_download_limit_kib(manager, task.as_ref());
    let throttle = Arc::new(SharedThrottle::new(limit_kib));
    let task_name = lock(&task.record).name.clone();
    let max_retries = max_retries_for(manager);
    let child = token.child_token();
    let mut set = JoinSet::new();
    for (index, segment) in plan.iter().enumerate() {
        let len = segment.end - segment.start;
        if segment.downloaded >= len {
            continue;
        }
        let worker_manager = manager.clone();
        let worker_task = task.clone();
        let worker_token = child.clone();
        let worker_url = url.to_string();
        let worker_path = file_path.to_path_buf();
        let worker_progress = progress.clone();
        let worker_throttle = throttle.clone();
        let worker_name = task_name.clone();
        let start = segment.start;
        let end = segment.end;
        let done = segment.downloaded;
        set.spawn(async move {
            segment_worker(
                worker_manager,
                worker_task,
                worker_token,
                worker_url,
                worker_path,
                index,
                start,
                end,
                done,
                worker_progress,
                worker_throttle,
                worker_name,
                max_retries,
            )
            .await
        });
    }
    if set.is_empty() {
        return Ok(true);
    }

    let mut ticker = tokio::time::interval(Duration::from_millis(400));
    let mut last_bytes = initial_done;
    let mut last_time = Instant::now();
    let mut fallback = false;
    loop {
        tokio::select! {
            _ = token.cancelled() => {
                child.cancel();
                set.abort_all();
                save_segment_progress(manager, task, seq, &plan, &progress);
                task.speed_bps.store(0, Ordering::Relaxed);
                bail!("已取消");
            }
            joined = set.join_next() => {
                match joined {
                    None => break,
                    Some(Ok(WorkerResult::Done)) => {}
                    Some(Ok(WorkerResult::Fallback)) => {
                        child.cancel();
                        set.abort_all();
                        fallback = true;
                        save_segment_progress(manager, task, seq, &plan, &progress);
                        break;
                    }
                    Some(Ok(WorkerResult::Cancelled)) => {
                        if token.is_cancelled() {
                            set.abort_all();
                            save_segment_progress(manager, task, seq, &plan, &progress);
                            task.speed_bps.store(0, Ordering::Relaxed);
                            bail!("已取消");
                        }
                    }
                    Some(Ok(WorkerResult::Failed(message))) => {
                        child.cancel();
                        set.abort_all();
                        save_segment_progress(manager, task, seq, &plan, &progress);
                        task.speed_bps.store(0, Ordering::Relaxed);
                        if token.is_cancelled() {
                            bail!("已取消");
                        }
                        bail!("{message}");
                    }
                    Some(Err(join_error)) => {
                        child.cancel();
                        set.abort_all();
                        save_segment_progress(manager, task, seq, &plan, &progress);
                        task.speed_bps.store(0, Ordering::Relaxed);
                        bail!("分段下载线程异常：{join_error}");
                    }
                }
            }
            _ = ticker.tick() => {
                if token.is_cancelled() {
                    continue;
                }
                if task.run_seq.load(Ordering::SeqCst) != seq {
                    child.cancel();
                    set.abort_all();
                    bail!("已取消");
                }
                let done_now: u64 = progress
                    .iter()
                    .map(|p| p.load(Ordering::Relaxed))
                    .sum();
                let now = Instant::now();
                let secs = now.duration_since(last_time).as_secs_f64().max(0.001);
                let bps = (done_now.saturating_sub(last_bytes) as f64 / secs) as u64;
                task.speed_bps.store(bps, Ordering::Relaxed);
                last_bytes = done_now;
                last_time = now;
                throttle.set_limit_kib(effective_download_limit_kib(manager, task.as_ref()));
                save_segment_progress(manager, task, seq, &plan, &progress);
            }
        }
    }
    task.speed_bps.store(0, Ordering::Relaxed);
    if fallback {
        return Ok(false);
    }
    let done_total: u64 = progress
        .iter()
        .map(|p| p.load(Ordering::Relaxed))
        .sum();
    task.downloaded.store(done_total, Ordering::Relaxed);
    if done_total < total {
        save_segment_progress(manager, task, seq, &plan, &progress);
        bail!(
            "下载未完成：分段连接提前关闭（已下载 {} / {} 字节）",
            done_total,
            total
        );
    }
    Ok(true)
}

async fn transfer_loop(
    manager: &Arc<HttpManager>,
    task: &Arc<HttpTask>,
    token: &CancellationToken,
    seq: u64,
) -> Result<()> {
    let (url, file_path, mut total) = {
        let rec = lock(&task.record);
        (rec.url.clone(), rec.file_path.clone(), rec.total_bytes)
    };
    if let Some(parent) = file_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("无法创建保存目录 {}", parent.display()))?;
    }
    let task_name = lock(&task.record).name.clone();
    let connections = manager
        .settings
        .read()
        .map(|s| s.http_connections.clamp(1, 16))
        .unwrap_or(1);
    let existing_segments = lock(&task.record).segments.clone();
    let has_segments = segments_valid(&existing_segments, total);
    // 已有分段断点：文件可能已按总大小预分配，必须先按分段进度续传，不能按磁盘大小判断完成。
    if total >= MIN_SEGMENTED_BYTES && has_segments {
        if segmented_transfer_loop(manager, task, token, seq, &url, &file_path, total).await? {
            return Ok(());
        }
        // 服务器忽略 Range：回退单连接，清空分段状态从头下载。
        truncate_file(&file_path).await?;
        task.downloaded.store(0, Ordering::Relaxed);
        {
            let mut rec = lock(&task.record);
            rec.segments.clear();
            rec.downloaded_bytes = 0;
        }
        manager.persist();
        total = 0;
    }
    // 以磁盘上的实际大小为准，避免上次异常退出时记录落后。
    let disk_len = tokio::fs::metadata(&file_path)
        .await
        .map(|meta| meta.len())
        .unwrap_or(0);
    let mut resume_from = disk_len;
    task.downloaded.store(resume_from, Ordering::Relaxed);
    if total > 0 && resume_from >= total {
        task.total.store(total, Ordering::Relaxed);
        return Ok(());
    }
    // HTTP 多连接分段下载：服务器支持 Range 时并行下载多个分段；
    // 若服务器忽略 Range 返回 200，则自动回退到单连接从头下载。
    if connections > 1 && total >= MIN_SEGMENTED_BYTES && resume_from == 0 {
        if segmented_transfer_loop(manager, task, token, seq, &url, &file_path, total).await? {
            return Ok(());
        }
        // 回退到单连接：清空分段状态从头开始。
        truncate_file(&file_path).await?;
        resume_from = 0;
        task.downloaded.store(0, Ordering::Relaxed);
        {
            let mut rec = lock(&task.record);
            rec.segments.clear();
            rec.downloaded_bytes = 0;
        }
        manager.persist();
    }

    let mut attempt = 0u32;
    let (response, status, append, rest_total) = loop {
        attempt += 1;
        let mut request = manager.client().get(&url);
        if resume_from > 0 {
            request = request.header(RANGE, format!("bytes={resume_from}-"));
        }
        let response = tokio::select! {
            _ = token.cancelled() => bail!("已取消"),
            res = tokio::time::timeout(RESPONSE_TIMEOUT, request.send()) => match res {
                Err(_) => bail!("连接下载服务器超时"),
                Ok(Err(err)) => bail!("请求下载地址失败：{err}"),
                Ok(Ok(resp)) => resp,
            },
        };
        let status = response.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            if total > 0 && resume_from >= total {
                return Ok(());
            }
            if attempt == 1 && resume_from > 0 {
                // 本地记录的进度与服务器不一致：清空临时文件从头下载。
                truncate_file(&file_path).await?;
                resume_from = 0;
                total = 0;
                task.downloaded.store(0, Ordering::Relaxed);
                task.total.store(0, Ordering::Relaxed);
                {
                    let mut rec = lock(&task.record);
                    rec.downloaded_bytes = 0;
                }
                continue;
            }
            bail!("下载服务器拒绝了断点续传请求（HTTP 416）");
        }
        if !status.is_success() {
            bail!(
                "下载服务器返回错误：HTTP {}{}",
                status.as_u16(),
                status
                    .canonical_reason()
                    .map(|reason| format!(" {reason}"))
                    .unwrap_or_default()
            );
        }

        let header_total = header_u64(response.headers(), CONTENT_LENGTH);
        if status == StatusCode::PARTIAL_CONTENT {
            let Some((start, range_total)) = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(parse_content_range)
            else {
                bail!("服务器返回 206 但缺少有效的 Content-Range 响应头");
            };
            if start != resume_from {
                bail!(
                    "服务器返回的续传起始位置不一致（期望 {}，实际 {}）",
                    resume_from,
                    start
                );
            }
            let mut resolved_total = range_total.unwrap_or(0);
            if resolved_total == 0 {
                if total > 0 {
                    resolved_total = total;
                } else if let Some(length) = header_total {
                    resolved_total = resume_from.saturating_add(length);
                }
            }
            break (
                response,
                status,
                resume_from > 0,
                resolved_total,
            );
        }

        if status == StatusCode::NO_CONTENT {
            truncate_file(&file_path).await?;
            task.downloaded.store(0, Ordering::Relaxed);
            task.total.store(0, Ordering::Relaxed);
            return Ok(());
        }

        // 200 或其他 2xx：服务器没有按 Range 返回，只能从头开始。
        if resume_from > 0 || attempt == 1 {
            truncate_file(&file_path).await?;
            resume_from = 0;
            task.downloaded.store(0, Ordering::Relaxed);
        }
        break (response, status, false, header_total.unwrap_or(0));
    };

    total = rest_total;
    task.total.store(total, Ordering::Relaxed);
    task.downloaded.store(resume_from, Ordering::Relaxed);
    {
        let mut rec = lock(&task.record);
        rec.total_bytes = total;
        rec.downloaded_bytes = resume_from;
        rec.paused = false;
        rec.completed = false;
        rec.error = None;
    }
    {
        let mut phase = lock(&task.phase);
        if task.run_seq.load(Ordering::SeqCst) == seq {
            *phase = HttpPhase::Downloading;
        }
    }
    manager.persist();

    let mut file = open_file_with_retry(&file_path, append)
        .await
        .map_err(|err| {
            anyhow!(file_io_error(
                if append {
                    "无法打开下载文件"
                } else {
                    "无法创建下载文件"
                },
                &file_path,
                &err
            ))
        })?;

    let mut stream = response.bytes_stream();
    let _ = status;
    let mut downloaded = resume_from;
    let mut window_start = Instant::now();
    let mut window_bytes = 0u64;
    let mut speed_start = Instant::now();
    let mut speed_bytes = downloaded;
    let mut last_persist = Instant::now();

    let read_timeout = read_timeout_for(manager);
    loop {
        let next = tokio::select! {
            _ = token.cancelled() => bail!("已取消"),
            res = tokio::time::timeout(read_timeout, stream.next()) => res,
        };
        let data = match next {
            Err(_) => bail!(
                "读取下载数据超时（{} 秒没有收到新数据）",
                read_timeout.as_secs()
            ),
            Ok(None) => break,
            Ok(Some(Err(err))) => bail!("下载连接中断：{err}"),
            Ok(Some(Ok(bytes))) => bytes,
        };
        if token.is_cancelled() {
            bail!("已取消");
        }
        if data.is_empty() {
            continue;
        }
        // 按实际从网络收到的字节计流量：即使随后写入失败或重试，这段流量也真实发生了。
        manager
            .traffic
            .record_http_download(&task_name, data.len() as u64);
        file.write_all(&data)
            .await
            .context("写入下载文件失败（磁盘空间不足或文件被占用）")?;
        downloaded += data.len() as u64;
        task.downloaded.store(downloaded, Ordering::Relaxed);

        let now = Instant::now();
        if now.duration_since(speed_start) >= Duration::from_millis(500) {
            let secs = now.duration_since(speed_start).as_secs_f64().max(0.001);
            let bps = (downloaded.saturating_sub(speed_bytes) as f64 / secs) as u64;
            task.speed_bps.store(bps, Ordering::Relaxed);
            speed_start = now;
            speed_bytes = downloaded;
        }
        if now.duration_since(last_persist) >= Duration::from_secs(1) {
            if task.run_seq.load(Ordering::SeqCst) == seq {
                {
                    let mut rec = lock(&task.record);
                    rec.downloaded_bytes = downloaded;
                    rec.total_bytes = total;
                }
                manager.persist();
            }
            last_persist = now;
        }

        let limit_kib = effective_download_limit_kib(manager, task);
        if limit_kib > 0 {
            if window_start.elapsed() >= Duration::from_secs(1) {
                window_start = Instant::now();
                window_bytes = 0;
            }
            window_bytes += data.len() as u64;
            let limit_bps = (limit_kib.saturating_mul(1024)).max(1) as f64;
            let expected = Duration::from_secs_f64(window_bytes as f64 / limit_bps);
            let elapsed = window_start.elapsed();
            if expected > elapsed {
                let wait = expected - elapsed;
                tokio::select! {
                    _ = token.cancelled() => bail!("已取消"),
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
    }

    file.flush()
        .await
        .context("保存下载文件失败（磁盘空间不足或文件被占用）")?;
    drop(file);

    if total > 0 && downloaded < total {
        bail!(
            "下载未完成：连接提前关闭（已下载 {} / {} 字节）",
            downloaded,
            total
        );
    }
    if total == 0 {
        total = downloaded;
    }
    task.downloaded.store(downloaded, Ordering::Relaxed);
    task.total.store(total, Ordering::Relaxed);
    Ok(())
}

async fn truncate_file(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    open_file_with_retry(path, false)
        .await
        .map_err(|err| anyhow!(file_io_error("无法重置下载文件", path, &err)))?;
    Ok(())
}

fn header_u64(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<u64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 解析 `bytes start-end/total` 中的起始位置与总大小。
fn parse_content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let start = range.split('-').next()?.trim().parse::<u64>().ok()?;
    let total = total.trim();
    let total = if total == "*" {
        None
    } else {
        Some(total.parse::<u64>().ok()?)
    };
    Some((start, total))
}

struct ProbeInfo {
    file_name: String,
    total_bytes: u64,
    etag: Option<String>,
    last_modified: Option<String>,
}

async fn probe_url(manager: &HttpManager, url: &str) -> Result<ProbeInfo> {
    // 先尝试 HEAD，部分服务器不允许 HEAD 时再用带 Range 的 GET 探测。
    let head_result = tokio::time::timeout(
        PROBE_TIMEOUT,
        manager.client().head(url).send(),
    )
    .await;
    let last_err = match head_result {
        Err(_) => "连接超时".to_string(),
        Ok(Err(err)) => format!("{err}"),
        Ok(Ok(response)) if response.status().is_success() => {
            if response.status() == StatusCode::PARTIAL_CONTENT {
                let headers = response.headers().clone();
                let final_url = response.url().clone();
                let total = headers
                    .get(CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok())
                    .and_then(parse_content_range)
                    .and_then(|(_, total)| total)
                    .or_else(|| header_u64(&headers, CONTENT_LENGTH))
                    .unwrap_or(0);
                return Ok(ProbeInfo {
                    file_name: filename_from_headers(&headers, &final_url),
                    total_bytes: total,
                    etag: header_string(&headers, "etag"),
                    last_modified: header_string(&headers, "last-modified"),
                });
            }
            let headers = response.headers().clone();
            let final_url = response.url().clone();
            let total = header_u64(&headers, CONTENT_LENGTH).unwrap_or(0);
            return Ok(ProbeInfo {
                file_name: filename_from_headers(&headers, &final_url),
                total_bytes: total,
                etag: header_string(&headers, "etag"),
                last_modified: header_string(&headers, "last-modified"),
            });
        }
        Ok(Ok(response)) => {
            format!(
                "服务器返回 HTTP {}{}",
                response.status().as_u16(),
                response
                    .status()
                    .canonical_reason()
                    .map(|reason| format!(" {reason}"))
                    .unwrap_or_default()
            )
        }
    };

    let range_result = tokio::time::timeout(
        PROBE_TIMEOUT,
        manager
            .client()
            .get(url)
            .header(RANGE, "bytes=0-0")
            .send(),
    )
    .await;
    let response = match range_result {
        Err(_) => bail!(
            "无法访问下载链接：{}",
            if last_err.is_empty() {
                "连接超时".to_string()
            } else {
                last_err
            }
        ),
        Ok(Err(err)) => bail!("无法访问下载链接：{err}"),
        Ok(Ok(response)) => response,
    };
    let status = response.status();
    if !status.is_success() {
        bail!(
            "无法访问下载链接：HTTP {}{}",
            status.as_u16(),
            status
                .canonical_reason()
                .map(|reason| format!(" {reason}"))
                .unwrap_or_default()
        );
    }
    let headers = response.headers().clone();
    let final_url = response.url().clone();
    drop(response);
    let total = if status == StatusCode::PARTIAL_CONTENT {
        headers
            .get(CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_content_range)
            .and_then(|(_, total)| total)
            .or_else(|| {
                header_u64(&headers, CONTENT_LENGTH).map(|length| length.saturating_sub(1))
            })
            .unwrap_or(0)
    } else {
        header_u64(&headers, CONTENT_LENGTH).unwrap_or(0)
    };
    Ok(ProbeInfo {
        file_name: filename_from_headers(&headers, &final_url),
        total_bytes: total,
        etag: header_string(&headers, "etag"),
        last_modified: header_string(&headers, "last-modified"),
    })
}

/// 添加 HTTP/HTTPS 直链下载任务，返回 `(info_hash, 名称, 是否已存在)`。
pub(crate) async fn add_http_task(
    manager: Arc<HttpManager>,
    settings: Arc<RwLock<Settings>>,
    raw_url: &str,
    target_dir: &Path,
    paused: bool,
) -> Result<(String, String, bool)> {
    let _ = settings;
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        bail!("下载链接不能为空");
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| anyhow!("下载链接格式不正确：{err}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => bail!("不支持的链接协议：{other}（仅支持 HTTP / HTTPS）"),
    }
    if parsed.host_str().is_none() {
        bail!("下载链接格式不正确：缺少主机地址");
    }

    // 同一个链接已有未完成任务时直接复用，避免重复下载同一文件。
    {
        let tasks = lock(&manager.tasks);
        for task in tasks.iter() {
            let (same_url, completed, has_error, name) = {
                let rec = lock(&task.record);
                (
                    rec.url == trimmed,
                    rec.completed,
                    rec.error.is_some(),
                    rec.name.clone(),
                )
            };
            if same_url && !completed && !has_error {
                let phase = lock(&task.phase).clone();
                if !matches!(phase, HttpPhase::Completed | HttpPhase::Error(_)) {
                    return Ok((task.info_hash(), name, true));
                }
            }
        }
    }

    let target_dir = Settings::validate_download_dir(target_dir)?;
    let probe = probe_url(&manager, trimmed).await?;
    let file_name = sanitize_file_name(&probe.file_name);
    let file_path = unique_file_path(&target_dir, &file_name);
    let final_name = file_path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or(file_name);
    let id = manager.next_id.fetch_add(1, Ordering::SeqCst);
    let record = HttpRecord {
        id,
        added_at: crate::util::unix_now_millis().max(1),
        url: trimmed.to_string(),
        name: final_name.clone(),
        target_dir,
        file_path,
        total_bytes: probe.total_bytes,
        downloaded_bytes: 0,
        paused,
        completed: false,
        error: None,
        sha256: None,
        etag: probe.etag,
        last_modified: probe.last_modified,
        speed_limit_kib: 0,
        segments: Vec::new(),
    };
    let task = Arc::new(HttpTask::from_record(record));
    lock(&manager.tasks).push(task.clone());
    manager.persist();
    if !paused {
        start_download(&manager, &task);
    }
    Ok((task.info_hash(), final_name, false))
}

fn filename_from_headers(headers: &HeaderMap, final_url: &Url) -> String {
    if let Some(value) = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
    {
        if let Some(name) = parse_content_disposition(value) {
            let name = name.trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    if let Some(segment) = final_url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|segment| !segment.is_empty())
    {
        let decoded = percent_decode_str(segment).decode_utf8_lossy().to_string();
        let decoded = decoded.trim().to_string();
        if !decoded.is_empty() {
            return decoded;
        }
    }
    "download.bin".to_string()
}

fn parse_content_disposition(value: &str) -> Option<String> {
    let mut plain: Option<String> = None;
    for part in value.split(';') {
        let part = part.trim();
        let lower = part.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let raw = part["filename*=".len()..].trim().trim_matches('"');
            if let Some(decoded) = decode_rfc5987(raw) {
                let decoded = decoded.trim().to_string();
                if !decoded.is_empty() {
                    return Some(decoded);
                }
            }
        } else if lower.starts_with("filename=") {
            let raw = part["filename=".len()..].trim();
            let unquoted = raw.trim_matches('"').replace("\\\"", "\"").replace("\\\\", "\\");
            if !unquoted.trim().is_empty() {
                plain = Some(unquoted);
            }
        }
    }
    plain
}

fn decode_rfc5987(raw: &str) -> Option<String> {
    let mut parts = raw.splitn(3, '\'');
    let _charset = parts.next()?;
    let _lang = parts.next()?;
    let encoded = parts.next()?;
    Some(percent_decode_str(encoded).decode_utf8_lossy().to_string())
}

pub(crate) fn sanitize_file_name(name: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return "download.bin".to_string();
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
    if reserved {
        cleaned = format!("_{cleaned}");
    }
    if cleaned.chars().count() > 180 {
        let path = Path::new(&cleaned);
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| format!(".{}", ext.chars().take(16).collect::<String>()))
            .unwrap_or_default();
        let max_stem = 180usize.saturating_sub(ext.chars().count()).max(1);
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&cleaned);
        let truncated: String = stem.chars().take(max_stem).collect();
        cleaned = format!("{truncated}{ext}");
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_disposition_and_range() {
        assert_eq!(
            parse_content_disposition("attachment; filename=\"report.pdf\""),
            Some("report.pdf".to_string())
        );
        assert_eq!(
            parse_content_disposition(
                "attachment; filename*=UTF-8''%E4%B8%AD%E6%96%87%20%E6%96%87%E4%BB%B6.zip"
            ),
            Some("中文 文件.zip".to_string())
        );
        assert_eq!(
            parse_content_range("bytes 1024-2047/4096"),
            Some((1024, Some(4096)))
        );
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
    }

    #[test]
    fn sanitizes_file_names() {
        assert_eq!(sanitize_file_name("a/b:c*d?. "), "a_b_c_d_");
        assert_eq!(sanitize_file_name(".."), "download.bin");
        assert_eq!(sanitize_file_name("CON.txt"), "_CON.txt");
        let long = format!("{}.tar.gz", "a".repeat(300));
        let cleaned = sanitize_file_name(&long);
        assert!(cleaned.chars().count() <= 180);
        assert!(cleaned.ends_with(".gz"));
    }

    #[test]
    fn legacy_http_record_backfills_added_at_and_persists() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("http-added-at-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        let file_path = root.join("video.mp4");
        fs::write(&file_path, b"x").unwrap();
        let legacy = serde_json::json!([{
            "id": 1_000_000,
            "url": "http://example.com/video.mp4",
            "name": "video.mp4",
            "target_dir": root,
            "file_path": file_path,
            "total_bytes": 1,
            "downloaded_bytes": 1,
            "paused": false,
            "completed": true,
            "error": null
        }]);
        fs::write(data_dir.join("http_tasks.json"), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let settings = Arc::new(RwLock::new(Settings {
            download_dir: root.join("downloads"),
            ..Settings::default()
        }));
        let (events_tx, _events_rx) = tokio::sync::mpsc::unbounded_channel();
        let traffic = Arc::new(TrafficStore::load(&data_dir));
        let manager = HttpManager::load(data_dir.clone(), settings, events_tx, traffic);
        let tasks = manager.snapshot();
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].added_at > 0, "旧 HTTP 任务应回填添加时间");
        let saved: Vec<HttpRecord> =
            serde_json::from_str(&fs::read_to_string(data_dir.join("http_tasks.json")).unwrap()).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].added_at, tasks[0].added_at, "回填后的添加时间应落盘");
        let _ = fs::remove_dir_all(&root);
    }
}