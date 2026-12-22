use crate::{
    engine::{EngineEvent, FileView, TaskKind, TaskStatus, TaskView},
    settings::{APP_VERSION, Settings},
    util::{move_path_blocking, unique_file_path},
};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use percent_encoding::percent_decode_str;
use reqwest::{
    Client, StatusCode,
    header::{CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, HeaderMap, RANGE},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncWriteExt,
    sync::mpsc::UnboundedSender,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use url::Url;

/// HTTP 任务的 id 从 100 万起，保证在「按 id 倒序」的任务列表里新任务靠前，
/// 也不会与 librqbit 分配的从小到大的 BT 任务 id 冲突。
const HTTP_TASK_ID_BASE: usize = 1_000_000;
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(90);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HttpRecord {
    pub id: usize,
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
}

#[derive(Debug, Clone)]
enum HttpPhase {
    Downloading,
    Paused,
    Completed,
    Error(String),
}

struct HttpTask {
    id: usize,
    record: Mutex<HttpRecord>,
    downloaded: AtomicU64,
    total: AtomicU64,
    speed_bps: AtomicU64,
    phase: Mutex<HttpPhase>,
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
            cancel: Mutex::new(None),
            join: Mutex::new(None),
            run_seq: AtomicU64::new(0),
        }
    }

    fn info_hash(&self) -> String {
        format!("http-{}", self.id)
    }

    fn view(&self) -> TaskView {
        let (rec, phase, downloaded, total, speed) = {
            let rec = lock(&self.record).clone();
            let phase = lock(&self.phase).clone();
            let downloaded = self.downloaded.load(Ordering::Relaxed);
            let total = self.total.load(Ordering::Relaxed);
            let speed = self.speed_bps.load(Ordering::Relaxed);
            (rec, phase, downloaded, total, speed)
        };
        let finished = rec.completed || matches!(phase, HttpPhase::Completed);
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
            HttpPhase::Error(message) => TaskStatus::Error(message.clone()),
        };
        let error = match &phase {
            HttpPhase::Error(message) => Some(message.clone()),
            _ => rec.error.clone(),
        };
        let download_bps = if matches!(phase, HttpPhase::Downloading) {
            speed
        } else {
            0
        };
        let eta_secs = if matches!(phase, HttpPhase::Downloading)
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
        }
    }
}

pub(crate) struct HttpManager {
    data_dir: PathBuf,
    records_path: PathBuf,
    client: Client,
    tasks: Mutex<Vec<Arc<HttpTask>>>,
    next_id: AtomicUsize,
    settings: Arc<RwLock<Settings>>,
    events_tx: UnboundedSender<EngineEvent>,
}

impl HttpManager {
    pub(crate) fn load(
        data_dir: PathBuf,
        settings: Arc<RwLock<Settings>>,
        events_tx: UnboundedSender<EngineEvent>,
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

        let mut max_id = HTTP_TASK_ID_BASE;
        for record in &records {
            max_id = max_id.max(record.id);
        }
        let tasks = records
            .into_iter()
            .map(|record| Arc::new(HttpTask::from_record(record)))
            .collect::<Vec<_>>();

        let client = Client::builder()
            .user_agent(format!("BT Wind/{APP_VERSION}"))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());

        Arc::new(Self {
            data_dir,
            records_path,
            client,
            tasks: Mutex::new(tasks),
            next_id: AtomicUsize::new(max_id.saturating_add(1)),
            settings,
            events_tx,
        })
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
                HttpPhase::Paused | HttpPhase::Error(_) => {}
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
        stop_task_loop(&task).await;
        let was_running = !task.record_is_completed();
        if delete_files {
            let file_path = lock(&task.record).file_path.clone();
            if file_path.exists() {
                if let Err(err) = tokio::fs::remove_file(&file_path).await {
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
                        bail!("删除文件失败：{err}");
                    }
                }
            }
        }
        lock(&self.tasks).retain(|item| item.id != task.id);
        self.persist();
        Ok(())
    }

    /// 将已完成的 HTTP 任务文件迁移到新的目标目录，更新记录并返回 (名称, 新文件路径, 是否发生移动)。
    pub(crate) async fn migrate_task(
        &self,
        info_hash: &str,
        target_dir: &Path,
    ) -> Result<(String, PathBuf, bool)> {
        let task = self
            .find(info_hash)
            .ok_or_else(|| anyhow!("任务不存在或已被删除"))?;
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
        tokio::task::spawn_blocking(move || move_path_blocking(&source_owned, &dest_owned))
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
    let result = transfer_loop(&manager, &task, &token, seq).await;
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
            let name = {
                let mut rec = lock(&task.record);
                rec.total_bytes = total;
                rec.downloaded_bytes = downloaded;
                rec.completed = true;
                rec.paused = false;
                rec.error = None;
                rec.name.clone()
            };
            {
                let mut phase = lock(&task.phase);
                *phase = HttpPhase::Completed;
            }
            manager.persist();
            let _ = manager.events_tx.send(EngineEvent::Notice {
                message: format!("下载完成：{name}"),
            });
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
                let mut phase = lock(&task.phase);
                *phase = HttpPhase::Error(message);
            }
            manager.persist();
        }
    }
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

    let mut attempt = 0u32;
    let (response, status, append, rest_total) = loop {
        attempt += 1;
        let mut request = manager.client.get(&url);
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

    let mut file = if append {
        tokio::fs::OpenOptions::new()
            .write(true)
            .append(true)
            .open(&file_path)
            .await
            .with_context(|| format!("无法打开下载文件 {}", file_path.display()))?
    } else {
        tokio::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&file_path)
            .await
            .with_context(|| format!("无法创建下载文件 {}", file_path.display()))?
    };

    let mut stream = response.bytes_stream();
    let _ = status;
    let mut downloaded = resume_from;
    let mut window_start = Instant::now();
    let mut window_bytes = 0u64;
    let mut speed_start = Instant::now();
    let mut speed_bytes = downloaded;
    let mut last_persist = Instant::now();

    loop {
        let next = tokio::select! {
            _ = token.cancelled() => bail!("已取消"),
            res = tokio::time::timeout(READ_TIMEOUT, stream.next()) => res,
        };
        let data = match next {
            Err(_) => bail!("读取下载数据超时（90 秒没有收到新数据）"),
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

        let limit_kib = manager
            .settings
            .read()
            .map(|settings| settings.download_limit_kib)
            .unwrap_or(0);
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
    tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .await
        .with_context(|| format!("无法重置下载文件 {}", path.display()))?;
    Ok(())
}

fn header_u64(headers: &HeaderMap, name: reqwest::header::HeaderName) -> Option<u64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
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
}

async fn probe_url(manager: &HttpManager, url: &str) -> Result<ProbeInfo> {
    // 先尝试 HEAD，部分服务器不允许 HEAD 时再用带 Range 的 GET 探测。
    let head_result = tokio::time::timeout(
        PROBE_TIMEOUT,
        manager.client.head(url).send(),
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
                });
            }
            let headers = response.headers().clone();
            let final_url = response.url().clone();
            let total = header_u64(&headers, CONTENT_LENGTH).unwrap_or(0);
            return Ok(ProbeInfo {
                file_name: filename_from_headers(&headers, &final_url),
                total_bytes: total,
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
            .client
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
        url: trimmed.to_string(),
        name: final_name.clone(),
        target_dir,
        file_path,
        total_bytes: probe.total_bytes,
        downloaded_bytes: 0,
        paused,
        completed: false,
        error: None,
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
}