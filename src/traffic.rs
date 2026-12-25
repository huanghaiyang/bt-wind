//! 本地流量账本：按天累计 BT / HTTP 的真实上传与下载字节，持久化到数据目录。
//!
//! - HTTP：每收到一个网络数据块就调用 [`TrafficStore::record_download`] 累加实际下载量；
//! - BT：采样 librqbit 会话级计数器（`session.stats_snapshot()`），按两次采样的差值
//!   累加下载与上传量，任务暂停、归档或删除不会丢计数；
//! - 账本按 `YYYY-MM-DD` 保存，展示时实时聚合出月份视图和累计总量。

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

const TRAFFIC_FILE: &str = "traffic_stats.json";
const TRAFFIC_VERSION: u32 = 1;
const FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// 下载与上传字节数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrafficTotals {
    pub downloaded_bytes: u64,
    pub uploaded_bytes: u64,
}

impl TrafficTotals {
    pub fn total(&self) -> u64 {
        self.downloaded_bytes
            .saturating_add(self.uploaded_bytes)
    }

    fn add(&mut self, downloaded: u64, uploaded: u64) {
        self.downloaded_bytes = self.downloaded_bytes.saturating_add(downloaded);
        self.uploaded_bytes = self.uploaded_bytes.saturating_add(uploaded);
    }
}

/// 单日流量记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyTraffic {
    /// `YYYY-MM-DD`
    pub date: String,
    pub totals: TrafficTotals,
}

/// 单月流量记录（由每日记录聚合）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyTraffic {
    /// `YYYY-MM`
    pub month: String,
    pub totals: TrafficTotals,
}

/// 按任务聚合的流量（用于 Top N 展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTraffic {
    pub name: String,
    pub totals: TrafficTotals,
}

/// 供界面展示的流量快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrafficSnapshot {
    pub today: TrafficTotals,
    pub this_month: TrafficTotals,
    pub total: TrafficTotals,
    /// 按日期倒序，最新的一天在最前。
    pub days: Vec<DailyTraffic>,
    /// 按月份倒序，最新的月份在最前。
    pub months: Vec<MonthlyTraffic>,
    /// HTTP/HTTPS 直链下载累计（按协议拆分）。
    pub http: TrafficTotals,
    /// BT 下载与上传累计（按协议拆分）。
    pub bt: TrafficTotals,
    /// 按任务流量从高到低的 Top N。
    pub top_tasks: Vec<TaskTraffic>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrafficFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    days: BTreeMap<String, TrafficTotals>,
    #[serde(default)]
    http: TrafficTotals,
    #[serde(default)]
    bt: TrafficTotals,
    #[serde(default)]
    tasks: BTreeMap<String, TrafficTotals>,
}

struct TrafficState {
    days: BTreeMap<String, TrafficTotals>,
    http: TrafficTotals,
    bt: TrafficTotals,
    tasks: BTreeMap<String, TrafficTotals>,
    dirty: bool,
    last_saved: Instant,
    /// 上一次采样到的 librqbit 会话级（下载、上传）累计字节。
    bt_session_last: (u64, u64),
    /// 每个 BT 任务上一次采样的 (名称, 进度字节, 上传字节)，用于按任务归因。
    bt_task_last: HashMap<String, (String, u64, u64)>,
}

/// 线程安全的流量账本，引擎、HTTP 传输任务与界面共享。
pub struct TrafficStore {
    path: PathBuf,
    inner: Mutex<TrafficState>,
}

impl TrafficStore {
    /// 从数据目录加载账本；文件缺失或损坏时从空账本开始，不影响主流程。
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join(TRAFFIC_FILE);
        let file = load_file(&path);
        Self {
            path,
            inner: Mutex::new(TrafficState {
                days: file.days,
                http: file.http,
                bt: file.bt,
                tasks: file.tasks,
                dirty: false,
                last_saved: Instant::now(),
                bt_session_last: (0, 0),
                bt_task_last: HashMap::new(),
            }),
        }
    }

    /// 记录一次实际的 HTTP 下载新增字节（不计入任务归因）。
    pub fn record_download(&self, bytes: u64) {
        self.record_http_download("", bytes);
    }

    /// 记录一次实际的 HTTP 下载新增字节，并按任务名归因。
    pub fn record_http_download(&self, task_name: &str, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let day = today_key();
        let mut state = lock(&self.inner);
        let totals = state.days.entry(day).or_default();
        totals.add(bytes, 0);
        state.http.add(bytes, 0);
        if !task_name.is_empty() {
            let task = state.tasks.entry(task_name.to_string()).or_default();
            task.add(bytes, 0);
        }
        state.dirty = true;
    }

    /// 根据任务快照的增量归因 BT 任务流量（最新一次快照中的 BT 任务进度/上传量）。
    /// 传入了任务名与当前累计量；只更新任务 Top 列表，不重复增加全局 BT 总量。
    pub fn observe_bt_task_totals(&self, entries: &[(String, String, u64, u64)]) {
        let mut state = lock(&self.inner);
        let mut changed = false;
        for (hash, name, progress, uploaded) in entries {
            let (prev_name, prev_progress, prev_uploaded) = state
                .bt_task_last
                .get(hash)
                .cloned()
                .unwrap_or_else(|| (name.clone(), 0, 0));
            let (down_delta, up_delta) = if *progress >= prev_progress && *uploaded >= prev_uploaded {
                (progress - prev_progress, uploaded - prev_uploaded)
            } else {
                // 任务被重置/重新下载或重新出现，仅累计新增部分。
                (*progress, *uploaded)
            };
            state
                .bt_task_last
                .insert(hash.clone(), (name.clone(), *progress, *uploaded));
            if down_delta == 0 && up_delta == 0 {
                continue;
            }
            let key = if !name.is_empty() { name } else { &prev_name };
            if key.is_empty() {
                continue;
            }
            let task = state.tasks.entry(key.clone()).or_default();
            task.add(down_delta, up_delta);
            changed = true;
        }
        if changed {
            state.dirty = true;
        }
    }

    /// 清空全部流量统计（包含协议拆分、任务 Top 与采样基线）。
    pub fn clear(&self) {
        let mut state = lock(&self.inner);
        state.days.clear();
        state.http = TrafficTotals::default();
        state.bt = TrafficTotals::default();
        state.tasks.clear();
        state.bt_task_last.clear();
        state.bt_session_last = (0, 0);
        state.dirty = true;
    }

    /// 导出按天明细为 CSV 文本（含表头，按日期升序）。
    pub fn export_csv(&self) -> String {
        let state = lock(&self.inner);
        let mut out = String::from("date,downloaded_bytes,uploaded_bytes,total_bytes\n");
        for (date, totals) in &state.days {
            out.push_str(&format!(
                "{},{},{},{}\n",
                date,
                totals.downloaded_bytes,
                totals.uploaded_bytes,
                totals.total()
            ));
        }
        out
    }

    /// 导出 CSV 到指定文件（带 UTF-8 BOM，方便 Excel 直接打开）。
    pub fn export_csv_to(&self, path: &Path) -> std::io::Result<()> {
        let csv = self.export_csv();
        let mut bytes = vec![0xEFu8, 0xBB, 0xBF];
        bytes.extend_from_slice(csv.as_bytes());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)
    }

    /// 采样 librqbit 会话级累计计数器，把与上次采样之间的增量计入今天。
    ///
    /// librqbit 的会话计数器在整个进程生命周期内只增不减，并且跨任务共享，
    /// 因此即使任务很快完成/归档，下一次采样仍能拿到完整字节数。
    pub fn observe_bt_session(&self, fetched_bytes: u64, uploaded_bytes: u64) {
        let mut state = lock(&self.inner);
        let (prev_fetched, prev_uploaded) = state.bt_session_last;
        // 正常情况下计数器单调递增；若底层会话被重建导致计数回落，则从新值重新累计。
        let downloaded = if fetched_bytes >= prev_fetched {
            fetched_bytes - prev_fetched
        } else {
            fetched_bytes
        };
        let uploaded = if uploaded_bytes >= prev_uploaded {
            uploaded_bytes - prev_uploaded
        } else {
            uploaded_bytes
        };
        state.bt_session_last = (fetched_bytes, uploaded_bytes);
        if downloaded == 0 && uploaded == 0 {
            return;
        }
        let day = today_key();
        let totals = state.days.entry(day).or_default();
        totals.add(downloaded, uploaded);
        state.bt.add(downloaded, uploaded);
        state.dirty = true;
    }

    /// 把流量计入指定日期（`YYYY-MM-DD`）。供内部累计与单元测试使用。
    pub(crate) fn record_on(&self, day: &str, downloaded_bytes: u64, uploaded_bytes: u64) {
        if !is_day_key(day) || (downloaded_bytes == 0 && uploaded_bytes == 0) {
            return;
        }
        let mut state = lock(&self.inner);
        let totals = state.days.entry(day.to_string()).or_default();
        totals.add(downloaded_bytes, uploaded_bytes);
        state.dirty = true;
    }

    /// 生成当前展示快照：今日、本月、累计、协议拆分、任务 Top 与按天/按月的倒序明细。
    pub fn snapshot(&self) -> TrafficSnapshot {
        let today = today_key();
        let month = today.get(..7).unwrap_or(today.as_str()).to_string();
        let state = lock(&self.inner);
        let mut snapshot = snapshot_from_days(&state.days, &today, &month);
        snapshot.http = state.http;
        snapshot.bt = state.bt;
        let mut top: Vec<TaskTraffic> = state
            .tasks
            .iter()
            .map(|(name, totals)| TaskTraffic {
                name: name.clone(),
                totals: *totals,
            })
            .collect();
        top.sort_by(|a, b| b.totals.total().cmp(&a.totals.total()).then_with(|| a.name.cmp(&b.name)));
        top.truncate(8);
        snapshot.top_tasks = top;
        snapshot
    }

    /// 有未保存改动且距上次保存超过 1 秒时落盘。由快照线程周期性调用。
    pub fn save_if_due(&self) {
        let should_save = {
            let state = lock(&self.inner);
            state.dirty && state.last_saved.elapsed() >= FLUSH_INTERVAL
        };
        if should_save {
            self.flush();
        }
    }

    /// 立即把账本写入磁盘（原子替换），没有改动时直接返回。
    pub fn flush(&self) {
        let mut state = lock(&self.inner);
        if !state.dirty {
            return;
        }
        let file = TrafficFile {
            version: TRAFFIC_VERSION,
            days: state.days.clone(),
            http: state.http,
            bt: state.bt,
            tasks: state.tasks.clone(),
        };
        match serde_json::to_string_pretty(&file) {
            Ok(text) => {
                if let Err(err) = write_atomic(&self.path, text.as_bytes()) {
                    tracing::warn!(error = %err, path = %self.path.display(), "保存流量统计失败");
                    return;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "序列化流量统计失败");
                return;
            }
        }
        state.dirty = false;
        state.last_saved = Instant::now();
    }
}

impl Drop for TrafficStore {
    fn drop(&mut self) {
        self.flush();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn load_file(path: &Path) -> TrafficFile {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return TrafficFile::default(),
        Err(err) => {
            tracing::warn!(error = %err, path = %path.display(), "读取流量统计失败");
            return TrafficFile::default();
        }
    };
    match serde_json::from_str::<TrafficFile>(&text) {
        Ok(mut file) => {
            file.days = file
                .days
                .into_iter()
                .filter(|(day, _)| is_day_key(day))
                .collect();
            file
        }
        Err(err) => {
            tracing::warn!(error = %err, path = %path.display(), "流量统计文件损坏，已忽略旧记录");
            TrafficFile::default()
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    if fs::rename(&tmp, path).is_err() {
        // Windows 上目标文件被短暂占用时 rename 可能失败，退化为直接覆盖写入。
        if let Err(overwrite_err) = fs::write(path, bytes) {
            let _ = fs::remove_file(&tmp);
            return Err(overwrite_err);
        }
        let _ = fs::remove_file(&tmp);
    }
    Ok(())
}

fn is_day_key(day: &str) -> bool {
    let bytes = day.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(idx, byte)| idx == 4 || idx == 7 || byte.is_ascii_digit())
}

fn snapshot_from_days(
    days: &BTreeMap<String, TrafficTotals>,
    today: &str,
    month: &str,
) -> TrafficSnapshot {
    let mut total = TrafficTotals::default();
    let mut this_month = TrafficTotals::default();
    let mut month_map: BTreeMap<String, TrafficTotals> = BTreeMap::new();
    let mut daily = Vec::with_capacity(days.len());

    for (date, totals) in days {
        total.add(totals.downloaded_bytes, totals.uploaded_bytes);
        let month_key = date.get(..7).unwrap_or(date.as_str());
        let month_totals = month_map.entry(month_key.to_string()).or_default();
        month_totals.add(totals.downloaded_bytes, totals.uploaded_bytes);
        if month_key == month {
            this_month.add(totals.downloaded_bytes, totals.uploaded_bytes);
        }
        daily.push(DailyTraffic {
            date: date.clone(),
            totals: *totals,
        });
    }
    daily.reverse();

    let months = month_map
        .into_iter()
        .rev()
        .map(|(month, totals)| MonthlyTraffic { month, totals })
        .collect();

    TrafficSnapshot {
        today: days.get(today).copied().unwrap_or_default(),
        this_month,
        total,
        days: daily,
        months,
        http: TrafficTotals::default(),
        bt: TrafficTotals::default(),
        top_tasks: Vec::new(),
    }
}

fn today_key() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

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
                .join(format!("traffic-{tag}-{}-{stamp}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn aggregates_days_and_months_and_persists() {
        let dir = TestDir::new("aggregate");
        let store = TrafficStore::load(&dir.path);
        store.record_on("2026-11-30", 100, 10);
        store.record_on("2026-12-01", 200, 20);
        store.record_on("2026-12-24", 300, 30);
        store.record_on("2026-12-24", 50, 5);

        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.total,
            TrafficTotals {
                downloaded_bytes: 650,
                uploaded_bytes: 65,
            }
        );
        let dates: Vec<&str> = snapshot.days.iter().map(|d| d.date.as_str()).collect();
        assert_eq!(dates, ["2026-12-24", "2026-12-01", "2026-11-30"]);
        assert_eq!(
            snapshot.days[0].totals,
            TrafficTotals {
                downloaded_bytes: 350,
                uploaded_bytes: 35,
            }
        );
        let months: Vec<(&str, u64, u64)> = snapshot
            .months
            .iter()
            .map(|m| {
                (
                    m.month.as_str(),
                    m.totals.downloaded_bytes,
                    m.totals.uploaded_bytes,
                )
            })
            .collect();
        assert_eq!(
            months,
            [("2026-12", 550, 55), ("2026-11", 100, 10)]
        );

        store.flush();
        drop(store);
        let reloaded = TrafficStore::load(&dir.path).snapshot();
        assert_eq!(reloaded.total, snapshot.total);
        assert_eq!(reloaded.days, snapshot.days);
        assert_eq!(reloaded.months, snapshot.months);
    }

    #[test]
    fn records_download_bytes_into_today_and_total() {
        let dir = TestDir::new("download");
        let store = TrafficStore::load(&dir.path);
        store.record_download(1024);
        store.record_download(2048);
        let snapshot = store.snapshot();
        assert_eq!(snapshot.today.downloaded_bytes, 3072);
        assert_eq!(snapshot.today.uploaded_bytes, 0);
        assert_eq!(snapshot.total.downloaded_bytes, 3072);
        assert_eq!(snapshot.days.len(), 1);
    }

    #[test]
    fn bt_session_sampling_counts_deltas_and_handles_counter_reset() {
        let dir = TestDir::new("bt");
        let store = TrafficStore::load(&dir.path);
        store.observe_bt_session(100, 50);
        store.observe_bt_session(160, 80);
        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.total,
            TrafficTotals {
                downloaded_bytes: 160,
                uploaded_bytes: 80,
            }
        );

        // 模拟会话重建导致计数器回落：当前值应作为新的增量继续累计。
        store.observe_bt_session(30, 10);
        let snapshot = store.snapshot();
        assert_eq!(
            snapshot.total,
            TrafficTotals {
                downloaded_bytes: 190,
                uploaded_bytes: 90,
            }
        );
        assert_eq!(snapshot.today, snapshot.total);
    }

    #[test]
    fn corrupt_file_is_ignored_and_replaced_on_flush() {
        let dir = TestDir::new("corrupt");
        fs::write(dir.path.join(TRAFFIC_FILE), b"{ not valid json").unwrap();
        let store = TrafficStore::load(&dir.path);
        assert_eq!(store.snapshot().total, TrafficTotals::default());
        store.record_download(77);
        store.flush();
        drop(store);
        let reloaded = TrafficStore::load(&dir.path).snapshot();
        assert_eq!(reloaded.total.downloaded_bytes, 77);
    }
}