//! 开发调试用的界面预览场景（仅存在于调试构建，release 不会编译）。
//!
//! 通过环境变量 `BT_WIND_PREVIEW=<场景名>` 启动，直接把界面置入指定状态，
//! 便于在真实窗口中截图走查弹窗、设置页、任务列表与详情面板。

use std::{fs, sync::Arc};

use bt_wind::{
    DailyTraffic, MonthlyTraffic, TaskKind, TaskSort, TaskStatus, TaskView, TrafficSnapshot,
    TrafficTotals, UpdateState, VerifyState, engine::FileView,
};

use super::app::{BtWindApp, Page, ToastKind};
use super::dialogs::{AddDialog, AddTab};
use super::traffic::TrafficRange;

fn fake_hash(seed: u8) -> String {
    format!("{seed:02x}").repeat(20)
}

fn file(path: &str, size: u64, progress_bytes: u64) -> FileView {
    FileView {
        path: path.to_string(),
        size,
        progress_bytes,
        padding: false,
    }
}

fn base_task(id: usize, seed: u8, name: &str, status: TaskStatus, download_dir: &std::path::Path) -> TaskView {
    let has_metadata = !matches!(status, TaskStatus::FetchingMetadata);
    let update = if matches!(status, TaskStatus::Completed) {
        UpdateState::Idle
    } else {
        UpdateState::NotSupported
    };
    TaskView {
        id,
        added_at: id as u64 * 1_000,
        info_hash: fake_hash(seed),
        name: name.to_string(),
        status,
        kind: TaskKind::Torrent,
        url: String::new(),
        total_bytes: 0,
        progress_bytes: 0,
        progress: 0.0,
        download_bps: 0,
        upload_bps: 0,
        uploaded_bytes: 0,
        peers_live: 0,
        peers_seen: 0,
        eta_secs: None,
        is_multi_file: false,
        content_path: download_dir.join(name),
        files: Arc::new(Vec::new()),
        trackers: Vec::new(),
        error: None,
        finished: false,
        seeding: false,
        has_metadata,
        migrating: false,
        migrate_progress: 0.0,
        migrate_bytes: 0,
        migrate_total_bytes: 0,
        verify: VerifyState::NotChecked,
        update,
        queued: false,
        speed_limit_kib: 0,
    }
}

fn sample_trackers() -> Vec<String> {
    vec![
        "http://tracker.opentrackr.org:1337/announce".to_string(),
        "udp://tracker.openbittorrent.com:6969/announce".to_string(),
        "udp://tracker.torrent.eu.org:451/announce".to_string(),
        "udp://exodus.desync.com:6969/announce".to_string(),
        "https://tracker2.ctix.cn:443/announce".to_string(),
    ]
}

fn fake_tasks(download_dir: &std::path::Path) -> Vec<TaskView> {
    // 7. 单文件下载中
    let mut iso = base_task(
        7,
        0xa1,
        "Ubuntu 26.04 LTS Desktop amd64.iso",
        TaskStatus::Downloading,
        download_dir,
    );
    iso.total_bytes = 6_517_555_200;
    iso.progress_bytes = 3_120_000_000;
    iso.progress = iso.progress_bytes as f32 / iso.total_bytes as f32;
    iso.download_bps = 8_912_896;
    iso.upload_bps = 1_310_720;
    iso.uploaded_bytes = 2_411_724_800;
    iso.peers_live = 36;
    iso.peers_seen = 148;
    iso.eta_secs = Some(342);
    iso.content_path = download_dir.to_path_buf();
    iso.files = Arc::new(vec![file(&iso.name, iso.total_bytes, iso.progress_bytes)]);
    iso.trackers = sample_trackers();

    // 6. 多文件下载中（详情面板默认选中它）
    let mut suite = base_task(
        6,
        0xb2,
        "RustRover 2026.3 完整开发工具包",
        TaskStatus::Downloading,
        download_dir,
    );
    suite.total_bytes = 3_050_000_000;
    suite.progress_bytes = 2_196_000_000;
    suite.progress = suite.progress_bytes as f32 / suite.total_bytes as f32;
    suite.download_bps = 3_450_000;
    suite.upload_bps = 430_000;
    suite.uploaded_bytes = 864_000_000;
    suite.peers_live = 18;
    suite.peers_seen = 96;
    suite.eta_secs = Some(233);
    suite.is_multi_file = true;
    suite.files = Arc::new(vec![
        file("RustRover-2026.3/bin/rustrover64.exe", 920_000_000, 920_000_000),
        file("RustRover-2026.3/bin/rustrover.aab", 860_000_000, 812_000_000),
        file("RustRover-2026.3/plugins/java-tools.jar", 240_000_000, 201_600_000),
        file("RustRover-2026.3/plugins/rust-syntax.jar", 138_000_000, 110_400_000),
        file("RustRover-2026.3/lib/app.jar", 512_000_000, 96_000_000),
        file("RustRover-2026.3/lib/util.jar", 310_000_000, 62_000_000),
        file("RustRover-2026.3/help/index.html", 42_000_000, 0),
        file("RustRover-2026.3/build.txt", 28_000_000, 0),
        FileView {
            path: "RustRover-2026.3/.pad/3072".to_string(),
            size: 3072,
            progress_bytes: 0,
            padding: true,
        },
    ]);
    suite.trackers = {
        let mut list = sample_trackers();
        list.extend([
            "udp://tracker1.bt.moack.co.kr:80/announce".to_string(),
            "udp://tracker.zerobytes.xyz:1337/announce".to_string(),
            "http://tracker.torrentsnipe.info:2701/announce".to_string(),
            "udp://open.stealth.si:80/announce".to_string(),
            "udp://tracker.tiny-vps.com:6969/announce".to_string(),
            "https://tracker.gbitt.info:443/announce".to_string(),
        ]);
        list
    };

    // 5. 正在获取磁力元数据
    let mut magnet = base_task(
        5,
        0xc3,
        "DeepSeek-R1-Distill-Qwen-32B-GGUF",
        TaskStatus::FetchingMetadata,
        download_dir,
    );
    magnet.peers_live = 14;
    magnet.peers_seen = 62;

    // 4. 校验已有文件
    let mut checking = base_task(
        4,
        0xd4,
        "Blender 5.1 演示素材合集",
        TaskStatus::Checking,
        download_dir,
    );
    checking.total_bytes = 1_335_443_456;
    checking.progress_bytes = 470_000_000;
    checking.progress = 0.352;
    checking.peers_live = 9;
    checking.peers_seen = 40;
    checking.is_multi_file = true;
    checking.files = Arc::new(vec![
        file("Blender-5.1-Demo/scenes/forest.blend", 820_000_000, 820_000_000),
        file("Blender-5.1-Demo/textures/pack.zip", 415_000_000, 0),
        file("Blender-5.1-Demo/readme.txt", 100_443_456, 0),
    ]);

    // 3. 已暂停
    let mut paused = base_task(
        3,
        0xe5,
        "Arch Linux 2026.12.01 x86_64.iso",
        TaskStatus::Paused,
        download_dir,
    );
    paused.total_bytes = 1_610_612_736;
    paused.progress_bytes = 1_021_000_000;
    paused.progress = paused.progress_bytes as f32 / paused.total_bytes as f32;
    paused.uploaded_bytes = 128_000_000;
    paused.peers_live = 0;
    paused.peers_seen = 54;
    paused.content_path = download_dir.to_path_buf();
    paused.files = Arc::new(vec![file(&paused.name, paused.total_bytes, paused.progress_bytes)]);
    paused.trackers = sample_trackers().into_iter().take(3).collect();

    // 2. 已完成（做种中）
    let mut completed = base_task(
        2,
        0xf6,
        "Criterion Collection 4K 修复版合集",
        TaskStatus::Completed,
        download_dir,
    );
    completed.total_bytes = 45_700_000_000;
    completed.progress_bytes = completed.total_bytes;
    completed.progress = 1.0;
    completed.finished = true;
    completed.seeding = true;
    completed.upload_bps = 131_072;
    completed.uploaded_bytes = 12_300_000_000;
    completed.peers_live = 4;
    completed.peers_seen = 120;
    completed.is_multi_file = true;
    completed.files = Arc::new(vec![
        file("Criterion-4K/01-七武士-1954.mkv", 12_400_000_000, 12_400_000_000),
        file("Criterion-4K/02-雨中曲-1952.mkv", 9_800_000_000, 9_800_000_000),
        file("Criterion-4K/03-十二怒汉-1957.mkv", 8_200_000_000, 8_200_000_000),
        file("Criterion-4K/04-东京物语-1953.mkv", 7_900_000_000, 7_900_000_000),
        file("Criterion-4K/05-八部半-1963.mkv", 7_300_000_000, 7_300_000_000),
        file("Criterion-4K/cover.jpg", 100_000_000, 100_000_000),
    ]);
    completed.trackers = sample_trackers().into_iter().take(2).collect();

    // 1. 出错
    let error = base_task(
        1,
        0x1a,
        "示例：损坏的种子文件",
        TaskStatus::Error("种子文件已损坏，无法解析元数据".to_string()),
        download_dir,
    );

    vec![iso, suite, magnet, checking, paused, completed, error]
}

fn fake_http_tasks(download_dir: &std::path::Path) -> Vec<TaskView> {
    let completed_name = "rust-1.99.0-x86_64-pc-windows-msvc.exe";
    let completed_total = 312_000_000u64;
    let completed = TaskView {
        id: 1_000_002,
        added_at: 1_000_002_000,
        info_hash: "http-1000002".to_string(),
        name: completed_name.to_string(),
        status: TaskStatus::Completed,
        kind: TaskKind::Http,
        url: "https://static.rust-lang.org/dist/rust-1.99.0-x86_64-pc-windows-msvc.exe".to_string(),
        total_bytes: completed_total,
        progress_bytes: completed_total,
        progress: 1.0,
        download_bps: 0,
        upload_bps: 0,
        uploaded_bytes: 0,
        peers_live: 0,
        peers_seen: 0,
        eta_secs: None,
        is_multi_file: false,
        content_path: download_dir.join(completed_name),
        files: Arc::new(vec![file(completed_name, completed_total, completed_total)]),
        trackers: Vec::new(),
        error: None,
        finished: true,
        seeding: false,
        has_metadata: true,
        migrating: false,
        migrate_progress: 0.0,
        migrate_bytes: 0,
        migrate_total_bytes: 0,
        verify: VerifyState::NotChecked,
        update: UpdateState::Idle,
        queued: false,
        speed_limit_kib: 0,
    };

    let downloading_name = "RustRover-2026.3-linux-x64.tar.gz";
    let downloading_total = 1_240_000_000u64;
    let downloading_progress = 514_000_000u64;
    let downloading = TaskView {
        id: 1_000_001,
        added_at: 1_000_001_000,
        info_hash: "http-1000001".to_string(),
        name: downloading_name.to_string(),
        status: TaskStatus::Downloading,
        kind: TaskKind::Http,
        url: "https://download.jetbrains.com/rustrover/RustRover-2026.3-linux-x64.tar.gz"
            .to_string(),
        total_bytes: downloading_total,
        progress_bytes: downloading_progress,
        progress: downloading_progress as f32 / downloading_total as f32,
        download_bps: 5_400_000,
        upload_bps: 0,
        uploaded_bytes: 0,
        peers_live: 0,
        peers_seen: 0,
        eta_secs: Some(134),
        is_multi_file: false,
        content_path: download_dir.join(downloading_name),
        files: Arc::new(vec![file(
            downloading_name,
            downloading_total,
            downloading_progress,
        )]),
        trackers: Vec::new(),
        error: None,
        finished: false,
        seeding: false,
        has_metadata: true,
        migrating: false,
        migrate_progress: 0.0,
        migrate_bytes: 0,
        migrate_total_bytes: 0,
        verify: VerifyState::NotChecked,
        update: UpdateState::NotSupported,
        queued: false,
        speed_limit_kib: 0,
    };

    vec![completed, downloading]
}

fn preview_torrent_bytes() -> Vec<u8> {
    let announce = "http://tracker.example.com:6969/announce";
    let name = "BT-Wind-Demo.iso";
    let mut info = format!(
        "d6:lengthi262144e4:name{}:{name}12:piece lengthi262144e6:pieces20:",
        name.len()
    )
    .into_bytes();
    info.extend_from_slice(&[0x5a; 20]);
    info.push(b'e');
    let mut torrent = format!("d8:announce{}:{announce}4:info", announce.len()).into_bytes();
    torrent.extend_from_slice(&info);
    torrent.push(b'e');
    torrent
}

fn fake_traffic() -> TrafficSnapshot {
    use chrono::{Duration, Local};
    use std::collections::BTreeMap;

    let today = Local::now().date_naive();
    let samples = [
        (0i64, 3_214_000_000u64, 412_000_000u64),
        (1, 1_848_000_000, 263_000_000),
        (2, 6_920_000_000, 1_180_000_000),
        (3, 640_000_000, 92_000_000),
        (4, 12_450_000_000, 2_360_000_000),
        (5, 288_000_000, 36_000_000),
        (6, 4_106_000_000, 728_000_000),
        (12, 985_000_000, 140_000_000),
        (18, 2_248_000_000, 318_000_000),
        (33, 4_580_000_000, 690_000_000),
        (39, 1_920_000_000, 266_000_000),
    ];

    let mut days = Vec::new();
    let mut month_map: BTreeMap<String, TrafficTotals> = BTreeMap::new();
    let mut total = TrafficTotals::default();
    let mut this_month = TrafficTotals::default();
    let today_key = today.format("%Y-%m-%d").to_string();
    let current_month = today_key[..7].to_string();
    let mut today_totals = TrafficTotals::default();

    for (offset, downloaded, uploaded) in samples {
        let date = today - Duration::days(offset);
        let key = date.format("%Y-%m-%d").to_string();
        let totals = TrafficTotals {
            downloaded_bytes: downloaded,
            uploaded_bytes: uploaded,
        };
        total.downloaded_bytes += downloaded;
        total.uploaded_bytes += uploaded;
        let month_key = key[..7].to_string();
        let month = month_map.entry(month_key.clone()).or_default();
        month.downloaded_bytes += downloaded;
        month.uploaded_bytes += uploaded;
        if month_key == current_month {
            this_month.downloaded_bytes += downloaded;
            this_month.uploaded_bytes += uploaded;
        }
        if key == today_key {
            today_totals = totals;
        }
        days.push(DailyTraffic { date: key, totals });
    }

    let months = month_map
        .into_iter()
        .rev()
        .map(|(month, totals)| MonthlyTraffic { month, totals })
        .collect();

    TrafficSnapshot {
        today: today_totals,
        this_month,
        total,
        days,
        months,
        http: TrafficTotals { downloaded_bytes: 18_640_000_000, uploaded_bytes: 0 },
        bt: TrafficTotals { downloaded_bytes: 12_450_000_000, uploaded_bytes: 4_620_000_000 },
        top_tasks: vec![
            bt_wind::TaskTraffic { name: "Ubuntu 26.04 LTS Desktop amd64.iso".into(), totals: TrafficTotals { downloaded_bytes: 8_912_000_000, uploaded_bytes: 2_411_000_000 } },
            bt_wind::TaskTraffic { name: "RustRover 2026.3 完整开发工具包".into(), totals: TrafficTotals { downloaded_bytes: 6_320_000_000, uploaded_bytes: 1_640_000_000 } },
            bt_wind::TaskTraffic { name: "rust-1.99.0-x86_64-pc-windows-msvc.exe".into(), totals: TrafficTotals { downloaded_bytes: 312_000_000, uploaded_bytes: 0 } },
        ],
    }
}

impl BtWindApp {
    pub(crate) fn apply_preview(&mut self, scenario: &str) {
        self.preview_static = true;
        self.quick_target_dir = None;
        self.migrate_dialog = None;
        self.exit_confirm = false;
        self.exit_confirmed = false;
        let download_dir = self.engine.download_dir();
        let scenario = scenario.trim().to_ascii_lowercase();
        match scenario.as_str() {
            "settings" => {
                self.navigate_to(Page::Settings);
            }
            "settings_changed" => {
                self.navigate_to(Page::Settings);
                let boot = self.boot_listen_port;
                self.settings_form.listen_port = if boot == 0 { "6881" } else { "6882" }.to_string();
                self.settings_form.download_limit_kib = "2048".to_string();
                self.settings_form.upload_limit_kib = "512".to_string();
                self.toast(
                    "设置已保存；端口 / DHT 修改将在重启 BT Wind 后生效",
                    ToastKind::Info,
                );
            }
            "add_magnet" => {
                self.open_add_dialog(None);
                if let Some(dialog) = self.add_dialog.as_mut() {
                    dialog.magnet_text = "magnet:?xt=urn:btih:b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2&dn=RustRover%202026.3%20%E5%AE%8C%E6%95%B4%E5%BC%80%E5%8F%91%E5%B7%A5%E5%85%B7%E5%8C%85".to_string();
                }
            }
            "add_magnet_error" => {
                self.open_add_dialog(None);
                if let Some(dialog) = self.add_dialog.as_mut() {
                    dialog.magnet_text = "not-a-valid-link".to_string();
                    dialog.error = Some(
                        "请输入 HTTP/HTTPS 下载链接、magnet 磁力链接或 40 位 BTv1 特征码"
                            .to_string(),
                    );
                }
            }
            "add_magnet_custom" => {
                self.quick_target_dir = Some(download_dir.join("电影与剧集"));
                self.open_add_dialog(None);
                if let Some(dialog) = self.add_dialog.as_mut() {
                    dialog.magnet_text = "magnet:?xt=urn:btih:b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2&dn=RustRover%202026.3%20%E5%AE%8C%E6%95%B4%E5%BC%80%E5%8F%91%E5%B7%A5%E5%85%B7%E5%8C%85".to_string();
                }
            }
            "add_torrent" => {
                let path = self.engine.data_dir().join("preview-demo.torrent");
                let _ = fs::write(&path, preview_torrent_bytes());
                self.open_add_dialog(Some(path));
            }
            "add_torrent_multi" => {
                let dir = self.engine.data_dir();
                let names = [
                    "Ubuntu-26.04-desktop-amd64.iso.torrent",
                    "Arch-Linux-2026.12.01-x86_64.iso.torrent",
                    "Criterion-Collection-4K.torrent",
                ];
                let mut paths = Vec::new();
                for name in names {
                    let path = dir.join(name);
                    let _ = fs::write(&path, preview_torrent_bytes());
                    paths.push(path);
                }
                self.open_add_dialog_with_torrents(&paths);
            }
            "tasks" => {
                let tasks = fake_tasks(&download_dir);
                self.selected_hash = Some(tasks[1].info_hash.clone());
                self.tasks = tasks;
            }
            "sort" => {
                self.tasks = fake_tasks(&download_dir);
                self.selected_hash = None;
                self.task_sort = TaskSort::DownloadSpeed;
                self.task_sort_desc = true;
            }
            "sort_menu" => {
                self.tasks = fake_tasks(&download_dir);
                self.selected_hash = None;
                self.task_sort = TaskSort::Progress;
                self.task_sort_desc = true;
                self.preview_sort_menu = true;
            }
            "quick_custom" => {
                let tasks = fake_tasks(&download_dir);
                self.tasks = tasks;
                self.quick_target_dir = Some(download_dir.join("电影与剧集"));
            }
            "tasks_pending" => {
                self.tasks = fake_tasks(&download_dir);
                self.page = Page::Downloading;
                self.pending_labels = vec!["正在解析磁力链接".to_string()];
                self.toast(
                    "已添加任务：Arch Linux 2026.12.01 x86_64.iso",
                    ToastKind::Success,
                );
            }
            "delete" => {
                let tasks = fake_tasks(&download_dir);
                self.selected_hash = Some(tasks[4].info_hash.clone());
                self.tasks = tasks;
                if let Some(task) = self.selected_task() {
                    self.request_delete(&task);
                }
                if let Some(dialog) = self.delete_dialog.as_mut() {
                    dialog.delete_files = true;
                }
            }
            "search_empty" => {
                self.tasks = fake_tasks(&download_dir);
                self.search = "不存在的关键词".to_string();
            }
            "http" => {
                let mut tasks = fake_http_tasks(&download_dir);
                tasks.extend(fake_tasks(&download_dir));
                self.selected_hash = Some(tasks[0].info_hash.clone());
                self.tasks = tasks;
            }
            "migrate" => {
                let mut tasks = fake_http_tasks(&download_dir);
                tasks.extend(fake_tasks(&download_dir));
                self.selected_hash = Some(tasks[0].info_hash.clone());
                let completed = tasks[0].clone();
                self.tasks = tasks;
                self.open_migrate_dialog(&completed);
                if let Some(dialog) = self.migrate_dialog.as_mut() {
                    dialog.target_dir = download_dir.join("归档").display().to_string();
                }
            }
            "drop_overlay" => {
                let tasks = fake_tasks(&download_dir);
                self.tasks = tasks;
                self.preview_drop_overlay = true;
            }
            "verify" => {
                let mut tasks = fake_tasks(&download_dir);
                let completed = &mut tasks[5];
                let failed = vec![
                    "Criterion-4K/02-雨中曲-1952.mkv".to_string(),
                    "Criterion-4K/cover.jpg".to_string(),
                ];
                if let Some(idx) = completed.files.iter().position(|f| f.path == failed[0]) {
                    let size = completed.files[idx].size;
                    Arc::make_mut(&mut completed.files)[idx].progress_bytes = size * 64 / 100;
                }
                if let Some(idx) = completed.files.iter().position(|f| f.path == failed[1]) {
                    Arc::make_mut(&mut completed.files)[idx].progress_bytes = 0;
                }
                completed.verify = VerifyState::Failed {
                    failed_files: Arc::new(failed),
                    failed_bytes: 9_900_000_000,
                    checked_at: 1_766_000_000,
                };
                completed.seeding = false;
                completed.id = 99;
                self.selected_hash = Some(tasks[5].info_hash.clone());
                self.tasks = tasks;
            }
            "update" => {
                let mut tasks = fake_http_tasks(&download_dir);
                let completed = &mut tasks[0];
                completed.verify = VerifyState::Passed {
                    checked_at: 1_766_000_000,
                };
                completed.update = UpdateState::Available {
                    checked_at: 1_766_000_000,
                    old_size: 312_000_000,
                    new_size: 334_000_000,
                    reason: "服务器文件版本标识（ETag）已变化".to_string(),
                };
                self.selected_hash = Some(tasks[0].info_hash.clone());
                self.tasks = tasks;
            }
            "magnet_empty" => {
                self.add_dialog = Some(AddDialog::new(&download_dir));
            }
            "traffic" => {
                self.page = Page::Traffic;
                self.traffic_snapshot = fake_traffic();
                self.traffic_range = TrafficRange::Day;
            }
            "traffic_month" => {
                self.page = Page::Traffic;
                self.traffic_snapshot = fake_traffic();
                self.traffic_range = TrafficRange::Month;
            }
            "exit_confirm" => {
                self.tasks = fake_tasks(&download_dir);
                self.exit_confirm = true;
            }
            "settings_advanced" => {
                self.navigate_to(Page::Settings);
                self.preview_settings_scroll = 610.0;
            }
            "settings_advanced2" => {
                self.navigate_to(Page::Settings);
                self.preview_settings_scroll = 1080.0;
            }
            "add_torrent_files" => {
                self.open_add_dialog(None);
                if let Some(dialog) = self.add_dialog.as_mut() {
                    dialog.tab = AddTab::Torrent;
                    dialog.torrent_name = Some("RustRover-2026.3.torrent".to_string());
                    dialog.torrent_bytes = Some(Vec::new());
                    dialog.torrent_files = vec![
                        (0, "RustRover-2026.3/bin/rustrover64.exe".to_string(), 920_000_000),
                        (1, "RustRover-2026.3/bin/rustrover.aab".to_string(), 860_000_000),
                        (2, "RustRover-2026.3/plugins/java-tools.jar".to_string(), 240_000_000),
                        (3, "RustRover-2026.3/lib/app.jar".to_string(), 512_000_000),
                        (4, "RustRover-2026.3/help/index.html".to_string(), 42_000_000),
                        (5, "RustRover-2026.3/build.txt".to_string(), 28_000_000),
                    ];
                    dialog.selected_files = [0usize, 1, 2, 3, 4, 5].into_iter().collect();
                }
            }
            "queue" => {
                let mut tasks = fake_tasks(&download_dir);
                for t in tasks.iter_mut() {
                    t.queued = false;
                }
                if let Some(queued) = tasks.iter_mut().find(|t| t.name.contains("DeepSeek")) {
                    queued.status = TaskStatus::Paused;
                    queued.queued = true;
                    queued.download_bps = 0;
                    queued.upload_bps = 0;
                }
                if let Some(iso) = tasks.iter_mut().find(|t| t.name.contains("Ubuntu")) {
                    iso.speed_limit_kib = 512;
                }
                self.tasks = tasks;
                self.selected_hash = None;
            }
            "batch" => {
                let tasks = fake_tasks(&download_dir);
                self.multi_selected = tasks
                    .iter()
                    .take(3)
                    .map(|t| t.info_hash.clone())
                    .collect();
                self.multi_select_mode = true;
                self.tasks = tasks;
                self.selected_hash = None;
            }
            "rename" => {
                let tasks = fake_tasks(&download_dir);
                self.selected_hash = Some(tasks[1].info_hash.clone());
                self.tasks = tasks;
                self.rename_dialog = Some(super::dialogs::RenameDialog {
                    hash: self.selected_hash.clone().unwrap_or_default(),
                    name: "RustRover 2026.3 完整开发工具包".to_string(),
                    input: "RustRover 2026.3 完整开发工具包".to_string(),
                    error: None,
                });
            }
            "speed" => {
                let tasks = fake_tasks(&download_dir);
                self.selected_hash = Some(tasks[1].info_hash.clone());
                self.tasks = tasks;
                self.speed_dialog = Some(super::dialogs::SpeedDialog {
                    hash: self.selected_hash.clone().unwrap_or_default(),
                    name: "RustRover 2026.3 完整开发工具包".to_string(),
                    input: "512".to_string(),
                    error: None,
                });
            }
            "dark" => {
                self.tasks = fake_tasks(&download_dir);
                self.dark_mode = true;
                self.pending_theme = Some(true);
            }
            "dark_traffic" => {
                self.page = Page::Traffic;
                self.traffic_snapshot = fake_traffic();
                self.traffic_range = TrafficRange::Day;
                self.dark_mode = true;
                self.pending_theme = Some(true);
            }
            "dark_settings" => {
                self.navigate_to(Page::Settings);
                self.preview_settings_scroll = 610.0;
                self.dark_mode = true;
                self.pending_theme = Some(true);
            }
            _ => {}
        }
    }
}