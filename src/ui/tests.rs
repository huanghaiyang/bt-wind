use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bt_wind::{Engine, Settings, TaskKind, TaskSort};
use eframe::egui::{
    Context, DroppedFile, DroppedFileHandle, Event, Key, Modifiers, PointerButton, Pos2, RawInput,
    Rect, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo, vec2,
};

use super::{BtWindApp, app::Page, dialogs::AddTab};

const SCREEN_W: f32 = 1280.0;
const SCREEN_H: f32 = 820.0;

/// 无头 UI 测试驱动：直接跑 `BtWindApp::show_ui`，通过 `RawInput` 注入鼠标、键盘与拖放事件。
struct Harness {
    ctx: Context,
    app: BtWindApp,
    time: f64,
    screen: Rect,
}

impl Harness {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("ui-{name}"));
        let _ = fs::remove_dir_all(&root);
        let downloads = root.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let settings = Settings {
            download_dir: downloads,
            listen_port: 0,
            dht_enabled: false,
            stop_seeding: true,
            ..Default::default()
        };
        let engine = Engine::new(root.join("data"), settings).expect("engine should start");
        let ctx = Context::default();
        let app = BtWindApp::from_engine(&ctx, engine);
        let mut harness = Self {
            ctx,
            app,
            time: 0.0,
            screen: Rect::from_min_size(Pos2::ZERO, vec2(SCREEN_W, SCREEN_H)),
        };
        harness.idle_frames(3);
        harness
    }

    fn frame(&mut self, events: Vec<Event>, dropped: Vec<DroppedFileHandle>) {
        self.time += 1.0 / 60.0;
        let input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            events,
            dropped_files: dropped,
            ..Default::default()
        };
        let out = self.ctx.run_ui(input, |ui| self.app.show_ui(ui));
        // 无头测试不应用纹理增量，否则会触发 epaint 纹理断言。
        out.drop_without_applying_deltas();
    }

    fn idle(&mut self) {
        self.frame(vec![], vec![]);
    }

    /// 模拟点击窗口关闭按钮，返回本轮 egui 发出的视口命令。
    fn request_close(&mut self) -> Vec<ViewportCommand> {
        self.time += 1.0 / 60.0;
        let mut viewports = eframe::egui::ViewportIdMap::default();
        viewports.insert(
            ViewportId::ROOT,
            ViewportInfo {
                events: vec![ViewportEvent::Close],
                ..Default::default()
            },
        );
        let input = RawInput {
            screen_rect: Some(self.screen),
            time: Some(self.time),
            viewports,
            ..Default::default()
        };
        let out = self.ctx.run_ui(input, |ui| self.app.show_ui(ui));
        let commands = out
            .viewport_output
            .get(&ViewportId::ROOT)
            .map(|viewport| viewport.commands.clone())
            .unwrap_or_default();
        out.drop_without_applying_deltas();
        commands
    }

    fn idle_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.idle();
        }
    }

    fn pointer_button(&mut self, pos: Pos2, pressed: bool) {
        self.frame(
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
            vec![],
        );
    }

    fn click(&mut self, x: f32, y: f32) {
        let pos = Pos2::new(x, y);
        self.frame(vec![Event::PointerMoved(pos)], vec![]);
        self.pointer_button(pos, true);
        self.pointer_button(pos, false);
        self.idle();
    }

    fn press_key(&mut self, key: Key) {
        self.frame(
            vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            vec![],
        );
        self.frame(
            vec![Event::Key {
                key,
                physical_key: Some(key),
                pressed: false,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            vec![],
        );
    }

    fn shortcut(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(
            vec![
                Event::ModifiersChanged(modifiers),
                Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                },
            ],
            vec![],
        );
        self.idle();
        self.frame(
            vec![
                Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: false,
                    repeat: false,
                    modifiers,
                },
                Event::ModifiersChanged(Modifiers::NONE),
            ],
            vec![],
        );
        self.idle();
    }

    fn type_text(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.to_string())], vec![]);
        self.idle();
    }

    fn drop_file(&mut self, path: &Path) {
        let handle: DroppedFileHandle = Arc::new(TestDroppedFile {
            path: path.to_path_buf(),
        });
        self.frame(vec![], vec![handle]);
        self.idle();
    }

    fn wait_for(&mut self, timeout: Duration, what: &str, pred: impl Fn(&BtWindApp) -> bool) {
        let start = Instant::now();
        loop {
            if pred(&self.app) {
                return;
            }
            assert!(
                start.elapsed() < timeout,
                "等待超时：{what}（已完成 {} 帧）",
                (self.time * 60.0) as u32
            );
            self.idle();
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

#[derive(Debug)]
struct TestDroppedFile {
    path: PathBuf,
}

impl DroppedFile for TestDroppedFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        fs::read(&self.path).map_err(|err| err.to_string())
    }
}

/// 生成一个合法的单文件 BTv1 种子（2 KiB，一个 16 KiB 分片）。
fn write_test_torrent(path: &Path) {
    write_test_torrent_named(path, "ui-drop-test.bin");
}

fn write_test_torrent_named(path: &Path, info_name: &str) {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"d4:infod6:lengthi2048e4:name");
    bytes.extend_from_slice(format!("{}:", info_name.len()).as_bytes());
    bytes.extend_from_slice(info_name.as_bytes());
    bytes.extend_from_slice(b"12:piece lengthi16384e6:pieces20:");
    bytes.extend(std::iter::repeat_n(b'a', 20));
    // info 字典结束 + 顶层字典结束
    bytes.extend_from_slice(b"ee");
    fs::write(path, bytes).unwrap();
}

#[test]
fn sidebar_navigation_switches_pages() {
    let mut h = Harness::new("nav");
    assert_eq!(h.app.page, Page::All);

    h.click(114.0, 411.0);
    assert_eq!(h.app.page, Page::Traffic, "点击侧栏“流量统计”应切到流量统计页");

    h.click(114.0, 463.0);
    assert_eq!(h.app.page, Page::Settings, "点击侧栏“设置”应切到设置页");

    h.click(114.0, 257.0);
    assert_eq!(h.app.page, Page::Completed);

    h.click(114.0, 309.0);
    assert_eq!(h.app.page, Page::Paused);

    h.click(114.0, 205.0);
    assert_eq!(h.app.page, Page::Downloading);

    h.click(114.0, 153.0);
    assert_eq!(h.app.page, Page::All);
}

#[test]
fn shortcuts_open_and_close_dialogs() {
    let mut h = Harness::new("shortcuts");

    h.shortcut(Key::N, Modifiers::COMMAND);
    assert!(h.app.add_dialog.is_some(), "Ctrl+N 应打开新建下载弹窗");

    h.press_key(Key::Escape);
    assert!(h.app.add_dialog.is_none(), "Esc 应关闭新建下载弹窗");

    // 先选中一个任务打开详情，再验证 Esc 依次关闭详情。
    h.app.selected_hash = Some("abc".repeat(13) + "ab");
    h.idle_frames(2);
    h.press_key(Key::Escape);
    assert!(h.app.selected_hash.is_none(), "Esc 应关闭任务详情面板");
}

#[test]
fn quick_add_validates_input_and_enter_submits() {
    let mut h = Harness::new("quick-add");

    // 点击输入框获得焦点后输入非法链接并回车。
    h.click(600.0, 129.0);
    h.type_text("not-a-valid-link");
    h.press_key(Key::Enter);
    h.idle_frames(2);
    let toast = h.app.toast.as_ref().expect("非法链接应给出提示");
    assert!(
        toast.message.contains("链接格式不正确"),
        "unexpected toast: {}",
        toast.message
    );
    assert!(h.app.pending_labels.is_empty());
    assert_eq!(h.app.quick_add, "not-a-valid-link");

    // 清空后点击“解析下载”按钮：空内容提示。
    h.app.quick_add.clear();
    h.idle();
    h.click(1091.0, 129.0);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("请先粘贴")),
        "空输入点击解析应提示先粘贴链接"
    );

    // 非法格式：错误提示，不产生后台任务。
    h.app.quick_add = "not-a-valid-link".to_string();
    h.idle();
    h.click(1091.0, 129.0);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("链接格式不正确")),
        "非法输入应提示格式不正确"
    );
    assert!(h.app.pending_labels.is_empty());

    // 合法磁力链接：清空输入框并进入后台解析。
    h.app.quick_add =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=ui-test".to_string();
    h.idle();
    h.click(1091.0, 129.0);
    assert!(h.app.quick_add.is_empty(), "提交后输入框应清空");
    assert_eq!(h.app.pending_labels.len(), 1, "应出现后台解析提示");
}

#[test]
fn settings_save_updates_engine_and_reports_restart() {
    let mut h = Harness::new("settings");
    h.click(114.0, 463.0);
    assert_eq!(h.app.page, Page::Settings);

    // 限速保存后立即生效，不提示重启。
    h.app.settings_form.download_limit_kib = "2048".to_string();
    h.app.settings_form.upload_limit_kib = "512".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    let saved = h.app.engine.settings();
    assert_eq!(saved.download_limit_kib, 2048);
    assert_eq!(saved.upload_limit_kib, 512);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("设置已保存并生效")),
        "保存限速后应提示已生效"
    );
    let on_disk = Settings::load(&h.app.engine.data_dir().to_path_buf());
    assert_eq!(on_disk.download_limit_kib, 2048);
    assert_eq!(on_disk.upload_limit_kib, 512);

    // 非法限速：提示错误且不覆盖已保存配置。
    h.app.settings_form.download_limit_kib = "abc".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("下载限速需填写")),
        "非法限速应给出错误提示"
    );
    assert_eq!(h.app.engine.settings().download_limit_kib, 2048);

    // 修改端口：保存成功，但需要重启后生效。
    h.app.settings_form.download_limit_kib = "2048".to_string();
    h.app.settings_form.listen_port = "6881".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    assert_eq!(h.app.engine.settings().listen_port, 6881);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("重启 BT Wind 后生效")),
        "修改端口后应提示重启生效"
    );
}

#[test]
fn dropped_torrent_adds_task_and_invalid_drop_is_rejected() {
    let mut h = Harness::new("drop");

    // 非种子文件：只提示，不添加任务。
    h.drop_file(Path::new("D:/not-a-torrent.txt"));
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("仅支持拖入 .torrent")),
        "拖入非种子文件应给出提示"
    );
    assert!(h.app.tasks.is_empty());

    // 拖入合法种子：直接加入引擎并开始任务。
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let torrent = torrent_dir.join("ui-drop-test.torrent");
    write_test_torrent(&torrent);
    h.drop_file(&torrent);

    h.wait_for(Duration::from_secs(8), "拖入的种子应出现在任务列表", |app| {
        app.tasks.len() == 1 && app.pending_labels.is_empty()
    });
    let task = &h.app.tasks[0];
    assert_eq!(task.name, "ui-drop-test.bin");
    assert!(task.has_metadata, "本地种子应立即带元数据");
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("已添加任务")),
        "任务添加成功后应弹出 toast"
    );
}

#[test]
fn dropping_multiple_torrents_keeps_every_parse_job() {
    let mut h = Harness::new("multi-drop");
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let names = ["multi-a.bin", "multi-b.bin", "multi-c.bin", "multi-d.bin"];
    let mut dropped: Vec<DroppedFileHandle> = Vec::new();
    for (idx, name) in names.iter().enumerate() {
        let path = torrent_dir.join(format!("dropped-{idx}.torrent"));
        write_test_torrent_named(&path, name);
        dropped.push(Arc::new(TestDroppedFile { path }));
    }

    // 同一帧拖入多个种子，模拟“种子队列”一次收到一批文件。
    h.frame(vec![], dropped);
    assert_eq!(h.app.pending_labels.len(), names.len(), "每个种子都应有解析提示");
    assert_eq!(h.app.pending_job_ids.len(), names.len(), "每个种子都应有独立任务编号");
    for idx in 0..names.len() {
        assert!(
            h.app.pending_labels.iter().any(|label| label.contains(&format!("dropped-{idx}.torrent"))),
            "应显示每个种子的解析提示：{:?}",
            h.app.pending_labels
        );
    }

    h.wait_for(
        Duration::from_secs(15),
        "同一批拖入的种子都应完成解析并加入任务列表",
        |app| {
            app.tasks.len() == names.len()
                && app.pending_labels.is_empty()
                && app.pending_job_ids.is_empty()
        },
    );
    let mut task_names: Vec<String> = h.app.tasks.iter().map(|task| task.name.clone()).collect();
    task_names.sort();
    let mut expected: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    expected.sort();
    assert_eq!(task_names, expected, "队列后面的种子不能丢失解析任务");
}

#[test]
fn batch_enqueue_torrent_paths_adds_all_valid_and_skips_non_torrent() {
    let mut h = Harness::new("batch-enqueue");
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let first = torrent_dir.join("batch-a.torrent");
    let second = torrent_dir.join("batch-b.torrent");
    write_test_torrent_named(&first, "batch-a.bin");
    write_test_torrent_named(&second, "batch-b.bin");
    let not_torrent = torrent_dir.join("readme.txt");
    fs::write(&not_torrent, b"not a torrent").unwrap();

    let target = h.app.effective_download_dir();
    h.app
        .enqueue_torrent_paths(&[first, second, not_torrent], target, false);
    assert_eq!(h.app.pending_labels.len(), 2, "两个合法种子都应加入解析队列");
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("忽略 1 个非 .torrent")),
        "混入非种子文件时应提示跳过数量"
    );

    h.wait_for(
        Duration::from_secs(15),
        "批量加入的种子都应完成解析并出现在任务列表",
        |app| app.tasks.len() == 2 && app.pending_labels.is_empty(),
    );
    let mut names: Vec<String> = h.app.tasks.iter().map(|task| task.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["batch-a.bin".to_string(), "batch-b.bin".to_string()]);
}

#[test]
fn add_dialog_accepts_multiple_torrents_and_confirm_adds_all() {
    let mut h = Harness::new("add-dialog-multi");
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let info_names = ["dialog-multi-a.bin", "dialog-multi-b.bin", "dialog-multi-c.bin"];
    let mut dropped: Vec<DroppedFileHandle> = Vec::new();
    for (idx, name) in info_names.iter().enumerate() {
        let path = torrent_dir.join(format!("dialog-{idx}.torrent"));
        write_test_torrent_named(&path, name);
        dropped.push(Arc::new(TestDroppedFile { path }));
    }

    // 打开“新建下载”弹窗后一次拖入多个种子：应进入批量模式并列出全部文件。
    h.shortcut(Key::N, Modifiers::COMMAND);
    h.frame(vec![], dropped);
    h.idle();
    let dialog = h.app.add_dialog.as_ref().expect("弹窗应保持打开");
    assert_eq!(dialog.tab, AddTab::Torrent);
    assert!(dialog.is_multi_torrent(), "多个种子应进入批量选择模式");
    assert_eq!(dialog.torrent_batch.len(), 3);
    assert_eq!(dialog.torrent_batch[0].name, "dialog-0.torrent");
    assert!(dialog.torrent_bytes.is_none(), "批量模式不应在界面线程同步解析种子内容");
    assert!(dialog.torrent_files.is_empty());
    assert!(dialog.error.is_none());

    // 批量列表有 3 行（3×26 + 42 高），弹窗变高，确认按钮中心 y≈663。
    h.click(870.0, 663.0);
    assert!(h.app.add_dialog.is_none(), "确认后弹窗应关闭");
    assert_eq!(h.app.pending_job_ids.len(), 3, "每个选中的种子都应独立入队");

    h.wait_for(
        Duration::from_secs(20),
        "批量确认的种子都应完成解析并进入任务列表",
        |app| {
            app.tasks.len() == info_names.len()
                && app.pending_labels.is_empty()
                && app.pending_job_ids.is_empty()
        },
    );
    let mut names: Vec<String> = h.app.tasks.iter().map(|task| task.name.clone()).collect();
    names.sort();
    let mut expected: Vec<String> = info_names.iter().map(|name| name.to_string()).collect();
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn pending_jobs_are_removed_by_id_when_completed_out_of_order() {
    let mut h = Harness::new("pending-out-of-order");
    h.app.push_pending_job(101, "正在解析种子：big.torrent");
    h.app.push_pending_job(102, "正在解析种子：small.torrent");

    // 小种子先完成：只移除小种子的提示，大队列里的其它种子提示必须保留。
    h.app.complete_pending_job(102);
    assert_eq!(h.app.pending_job_ids, vec![101]);
    assert_eq!(h.app.pending_labels, vec!["正在解析种子：big.torrent"]);

    // 未知或重复的完成事件不应误删其他种子的提示。
    h.app.complete_pending_job(102);
    h.app.complete_pending_job(999);
    assert_eq!(h.app.pending_labels, vec!["正在解析种子：big.torrent"]);

    h.app.complete_pending_job(101);
    assert!(h.app.pending_labels.is_empty());
    assert!(h.app.pending_job_ids.is_empty());
}

#[test]
fn add_dialog_validates_magnet_and_accepts_dropped_torrent() {
    let mut h = Harness::new("add-dialog");

    // Ctrl+N 打开弹窗，磁力输入框自动获得焦点。
    h.shortcut(Key::N, Modifiers::COMMAND);
    assert!(h.app.add_dialog.is_some());
    h.type_text("not-a-valid-link");

    // 点击“开始下载”：校验失败，错误显示在弹窗内而不是 toast。
    h.click(870.0, 620.0);
    let dialog = h.app.add_dialog.as_ref().expect("校验失败时弹窗应保持打开");
    assert_eq!(dialog.magnet_text, "not-a-valid-link");
    assert!(
        dialog
            .error
            .as_deref()
            .is_some_and(|e| e.contains("HTTP/HTTPS")),
        "链接格式错误应显示在弹窗内"
    );
    assert!(h.app.pending_labels.is_empty());
    assert!(h.app.toast.is_none());

    // 弹窗打开时拖入 .torrent：应切到“种子文件”标签并载入文件。
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let torrent = torrent_dir.join("ui-drop-test.torrent");
    write_test_torrent(&torrent);
    h.drop_file(&torrent);
    let dialog = h.app.add_dialog.as_ref().unwrap();
    assert_eq!(dialog.tab, AddTab::Torrent);
    assert_eq!(dialog.torrent_name.as_deref(), Some("ui-drop-test.torrent"));
    assert!(dialog.torrent_bytes.is_some());
    assert!(dialog.error.is_none(), "切换文件后应清除旧错误");

    // 点击“开始下载”确认添加（Torrent 标签弹窗更矮，按钮中心 y≈603）。
    h.click(870.0, 603.0);
    assert!(h.app.add_dialog.is_none(), "确认后弹窗应关闭");
    h.wait_for(Duration::from_secs(8), "弹窗确认的种子应加入任务列表", |app| {
        app.tasks.len() == 1 && app.pending_labels.is_empty()
    });
    assert_eq!(h.app.tasks[0].name, "ui-drop-test.bin");
}

#[test]
fn details_panel_pause_resume_and_delete_flow() {
    let mut h = Harness::new("details-delete");

    // 先拖入一个本地种子，等待真实任务出现。
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let torrent = torrent_dir.join("ui-drop-test.torrent");
    write_test_torrent(&torrent);
    h.drop_file(&torrent);
    h.wait_for(Duration::from_secs(8), "种子任务应就绪", |app| {
        app.tasks.len() == 1 && app.pending_labels.is_empty()
    });
    let hash = h.app.tasks[0].info_hash.clone();
    h.wait_for(Duration::from_secs(8), "任务应进入活动状态", |app| {
        app.tasks[0].status.is_active()
    });

    // 点击任务卡片打开详情面板。
    h.click(650.0, 382.0);
    assert_eq!(h.app.selected_hash.as_deref(), Some(hash.as_str()));
    assert!(h.app.delete_dialog.is_none());

    // 详情底部主按钮：暂停下载。
    h.click(1053.0, 785.0);
    h.wait_for(Duration::from_secs(6), "任务应变为已暂停", |app| {
        app.tasks[0].status.is_paused()
    });

    // 同一按钮变为“继续下载”。
    h.click(1053.0, 785.0);
    h.wait_for(Duration::from_secs(6), "任务应恢复活动状态", |app| {
        app.tasks[0].status.is_active()
    });

    // 详情底部“删除任务”打开确认弹窗。
    h.click(1211.0, 785.0);
    assert!(h.app.delete_dialog.is_some(), "点击删除任务应弹出确认框");
    assert!(
        !h.app.delete_dialog.as_ref().unwrap().delete_files,
        "默认只删除任务记录"
    );

    // Esc 取消：弹窗关闭，任务保留。
    h.press_key(Key::Escape);
    assert!(h.app.delete_dialog.is_none());
    assert_eq!(h.app.tasks.len(), 1);

    // 重新打开并开启“同时删除已下载的文件”，点击“永久删除”。
    h.click(1211.0, 785.0);
    assert!(h.app.delete_dialog.is_some());
    h.idle_frames(2);
    h.click(600.0, 426.0);
    assert!(
        h.app.delete_dialog.as_ref().unwrap().delete_files,
        "点击开关文字应切换为删除文件"
    );
    h.idle_frames(2);
    h.click(768.0, 522.0);
    assert!(h.app.delete_dialog.is_none(), "确认后删除弹窗应关闭");
    h.wait_for(Duration::from_secs(8), "任务应被删除", |app| {
        app.tasks.is_empty()
            && app.selected_hash.is_none()
            && app
                .toast
                .as_ref()
                .is_some_and(|t| t.message.contains("任务已删除"))
    });
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|t| t.message.contains("任务已删除")),
        "删除成功后应弹出提示"
    );
}

#[test]
fn new_task_location_defaults_to_settings_and_can_override_and_reset() {
    let mut h = Harness::new("quick-location");
    let settings_dir = h.app.engine.download_dir();
    assert_eq!(h.app.effective_download_dir(), settings_dir);
    assert!(h.app.quick_target_dir.is_none());

    // 新建下载弹窗默认使用设置中的下载目录。
    h.shortcut(Key::N, Modifiers::COMMAND);
    let dialog = h.app.add_dialog.as_ref().expect("Ctrl+N 应打开新建下载弹窗");
    assert_eq!(dialog.target_dir, settings_dir.to_string_lossy());
    assert_eq!(dialog.default_dir, settings_dir);
    h.press_key(Key::Escape);

    // 通过快捷栏选择自定义保存位置（目录选择器是原生弹窗，这里直接注入选择结果）。
    let custom = h.app.engine.data_dir().join("custom-save");
    fs::create_dir_all(&custom).unwrap();
    h.app.quick_target_dir = Some(custom.clone());
    h.idle_frames(2);
    assert_eq!(h.app.effective_download_dir(), custom);

    // 新建下载弹窗沿用当前保存位置，并可通过「恢复默认」回到设置中的地址。
    h.shortcut(Key::N, Modifiers::COMMAND);
    {
        let dialog = h.app.add_dialog.as_ref().unwrap();
        assert_eq!(dialog.target_dir, custom.to_string_lossy());
        assert_eq!(dialog.default_dir, settings_dir);
    }
    h.idle_frames(2);
    h.click(904.0, 481.0);
    assert_eq!(
        h.app.add_dialog.as_ref().unwrap().target_dir,
        settings_dir.to_string_lossy(),
        "弹窗内点击恢复默认应回到设置中的下载目录"
    );
    h.press_key(Key::Escape);
    assert!(h.app.add_dialog.is_none());

    // 拖入种子时保存到当前选择的目录。
    let torrent_dir = h.app.engine.data_dir().join("torrents");
    fs::create_dir_all(&torrent_dir).unwrap();
    let torrent = torrent_dir.join("ui-drop-test.torrent");
    write_test_torrent(&torrent);
    h.drop_file(&torrent);
    h.wait_for(Duration::from_secs(8), "自定义位置的种子应加入任务列表", |app| {
        app.tasks.len() == 1 && app.pending_labels.is_empty()
    });
    assert_eq!(h.app.tasks[0].content_path, custom, "单文件任务应保存到自定义目录");

    // 点击快捷栏「恢复默认」：恢复跟随设置中的下载目录。
    h.click(1097.0, 170.0);
    assert!(h.app.quick_target_dir.is_none());
    assert_eq!(h.app.effective_download_dir(), settings_dir);

    // 设置里修改默认下载目录后，默认保存位置自动跟随。
    let new_default = h.app.engine.data_dir().join("new-default-downloads");
    let mut next = h.app.engine.settings();
    next.download_dir = new_default.clone();
    h.app.engine.apply_settings(next).unwrap();
    assert_eq!(h.app.effective_download_dir(), new_default);
}

#[test]
#[cfg(debug_assertions)]
fn preview_scenarios_render_at_default_and_minimum_sizes() {
    let mut h = Harness::new("preview-smoke");
    let scenarios = [
        "settings",
        "settings_changed",
        "add_magnet",
        "add_magnet_error",
        "add_magnet_custom",
        "add_torrent",
        "add_torrent_multi",
        "tasks",
        "sort",
        "sort_menu",
        "quick_custom",
        "tasks_pending",
        "delete",
        "search_empty",
        "drop_overlay",
        "magnet_empty",
        "http",
        "migrate",
        "verify",
        "update",
        "traffic",
        "traffic_month",
        "exit_confirm",
    ];
    for scenario in scenarios {
        // 重置界面状态，避免上一个场景残留。
        h.app.preview_static = true;
        h.app.preview_drop_overlay = false;
        h.app.quick_target_dir = None;
        h.app.page = Page::All;
        h.app.search.clear();
        h.app.selected_hash = None;
        h.app.add_dialog = None;
        h.app.delete_dialog = None;
        h.app.migrate_dialog = None;
        h.app.toast = None;
        h.app.pending_labels.clear();
        h.app.pending_job_ids.clear();
        h.app.tasks.clear();
        h.app.task_sort = TaskSort::Manual;
        h.app.task_sort_desc = false;
        h.app.preview_sort_menu = false;
        eframe::egui::Popup::close_all(&h.ctx);
        h.app.apply_preview(scenario);

        h.screen = Rect::from_min_size(Pos2::ZERO, vec2(SCREEN_W, SCREEN_H));
        h.idle_frames(3);

        // 最小窗口尺寸下也必须能够完整渲染，不出现 panic。
        h.screen = Rect::from_min_size(Pos2::ZERO, vec2(1060.0, 680.0));
        h.idle_frames(3);
    }

    // 最小尺寸切换到设置页与空态也需稳定。
    h.app.preview_static = true;
    h.app.page = Page::Settings;
    h.app.selected_hash = None;
    h.app.add_dialog = None;
    h.app.delete_dialog = None;
    h.app.migrate_dialog = None;
    h.screen = Rect::from_min_size(Pos2::ZERO, vec2(1060.0, 680.0));
    h.idle_frames(3);
}

/// 测试用极简 HTTP 文件服务器：支持 HEAD 与 GET，返回固定文件名与内容。
struct FileServer {
    url: String,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl FileServer {
    fn start(payload: Vec<u8>, filename: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let filename = filename.to_string();
        let header_name = filename.clone();
        let join = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let request = String::from_utf8_lossy(&buf[..n]);
                        let first = request.lines().next().unwrap_or("");
                        let is_head = first.starts_with("HEAD ");
                        let is_get = first.starts_with("GET ");
                        let status = if is_head || is_get {
                            "200 OK"
                        } else {
                            "405 Method Not Allowed"
                        };
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"{header_name}\"\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        if is_get {
                            let _ = stream.write_all(&payload);
                        }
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
            url: format!("http://{addr}/{filename}"),
            stop,
            join: Some(join),
        }
    }
}

impl Drop for FileServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[test]
fn http_link_downloads_and_migrates_via_ui() {
    let mut h = Harness::new("ui-http-migrate");
    let payload: Vec<u8> = (0..200_000usize).map(|i| (i % 251) as u8).collect();
    let server = FileServer::start(payload.clone(), "ui-http-test.bin");

    // 快捷栏粘贴 HTTP 直链并回车。
    h.click(600.0, 129.0);
    h.type_text(&server.url);
    h.press_key(Key::Enter);
    h.wait_for(Duration::from_secs(15), "HTTP 直链应下载完成", |app| {
        app.tasks.len() == 1
            && app.pending_labels.is_empty()
            && app.tasks[0].status.is_completed()
    });
    let task = h.app.tasks[0].clone();
    assert_eq!(task.kind, TaskKind::Http);
    assert_eq!(task.name, "ui-http-test.bin");
    let old_path = h.app.engine.download_dir().join("ui-http-test.bin");
    assert_eq!(task.content_path, old_path);
    assert_eq!(fs::read(&old_path).unwrap(), payload, "下载文件内容应一致");
    h.wait_for(Duration::from_secs(8), "下载完成应有提示", |app| {
        app.toast
            .as_ref()
            .is_some_and(|toast| toast.message.contains("下载完成"))
    });

    // 打开详情面板，点击保存位置卡片中的「迁移位置」。
    h.idle_frames(2);
    h.click(650.0, 382.0);
    assert_eq!(h.app.selected_hash.as_deref(), Some(task.info_hash.as_str()));
    h.idle_frames(2);
    h.click(1178.0, 415.0);
    assert!(
        h.app.migrate_dialog.is_some(),
        "点击「迁移位置」应打开迁移弹窗"
    );
    h.idle_frames(2);
    h.press_key(Key::Escape);
    assert!(h.app.migrate_dialog.is_none(), "Esc 应关闭迁移弹窗");

    // 再次打开弹窗，指定新目录并点击「开始迁移」。
    h.click(1178.0, 415.0);
    assert!(h.app.migrate_dialog.is_some());
    let new_dir = h.app.engine.data_dir().join("migrated");
    h.app.migrate_dialog.as_mut().unwrap().target_dir = new_dir.to_string_lossy().to_string();
    h.idle_frames(2);
    h.click(860.0, 527.0);
    assert!(h.app.migrate_dialog.is_none(), "确认后迁移弹窗应关闭");
    let new_path = new_dir.join("ui-http-test.bin");
    h.wait_for(Duration::from_secs(15), "HTTP 任务应迁移到新位置", |app| {
        app.tasks.len() == 1
            && app.tasks[0].content_path == new_path
            && !app.tasks[0].migrating
            && app.tasks[0].status.is_completed()
    });
    assert!(!old_path.exists(), "原位置文件应已移动");
    assert_eq!(fs::read(&new_path).unwrap(), payload);
    assert!(
        h.app
            .toast
            .as_ref()
            .is_some_and(|toast| toast.message.contains("已迁移")),
        "迁移成功应弹出提示，实际：{:?}",
        h.app.toast.as_ref().map(|toast| &toast.message)
    );

    // 删除任务时点击开关本体开启“同时删除已下载的文件”，确认后磁盘文件应一并删除。
    h.idle_frames(2);
    h.click(1211.0, 785.0);
    assert!(h.app.delete_dialog.is_some(), "点击删除任务应弹出确认框");
    h.idle_frames(2);
    h.click(490.0, 426.0);
    assert!(
        h.app.delete_dialog.as_ref().unwrap().delete_files,
        "点击开关本体应开启同时删除文件"
    );
    h.idle_frames(2);
    h.click(768.0, 522.0);
    h.wait_for(Duration::from_secs(10), "任务和磁盘文件都应删除", |app| {
        app.tasks.is_empty()
            && app.selected_hash.is_none()
            && !new_path.exists()
    });
    assert!(!new_path.exists(), "勾选同时删除文件后，磁盘文件应被删除");
}

#[test]
fn traffic_page_shows_recorded_http_traffic_and_switches_ranges() {
    let mut h = Harness::new("traffic-page");
    let payload: Vec<u8> = (0..64_000usize).map(|i| (i % 239) as u8).collect();
    let server = FileServer::start(payload.clone(), "traffic-ui.bin");

    h.click(600.0, 129.0);
    h.type_text(&server.url);
    h.press_key(Key::Enter);
    h.wait_for(Duration::from_secs(15), "HTTP 直链应下载完成", |app| {
        app.tasks.len() == 1
            && app.pending_labels.is_empty()
            && app.tasks[0].status.is_completed()
    });

    h.click(114.0, 411.0);
    assert_eq!(h.app.page, Page::Traffic);
    assert_eq!(
        h.app.traffic_snapshot.total.downloaded_bytes,
        payload.len() as u64,
        "HTTP 下载应把实际接收的字节计入流量统计"
    );
    assert_eq!(h.app.traffic_snapshot.total.uploaded_bytes, 0);
    assert_eq!(h.app.traffic_snapshot.days.len(), 1);
    assert_eq!(h.app.traffic_snapshot.months.len(), 1);
    assert_eq!(h.app.traffic_range, super::traffic::TrafficRange::Day);

    // 月视图切换按钮位于流量明细面板右上角（趋势洞察卡片下方的明细面板）。
    h.click(1184.0, 430.0);
    assert_eq!(h.app.traffic_range, super::traffic::TrafficRange::Month);
    h.click(1099.0, 430.0);
    assert_eq!(h.app.traffic_range, super::traffic::TrafficRange::Day);
}

#[test]
fn closing_window_requires_confirmation() {
    let mut h = Harness::new("exit-confirm");

    let commands = h.request_close();
    assert!(h.app.exit_confirm, "点击关闭应弹出退出确认");
    assert!(
        commands.contains(&ViewportCommand::CancelClose),
        "首次关闭必须取消关闭并等待用户确认"
    );
    assert!(!commands.contains(&ViewportCommand::Close));

    // 重复点击关闭仍然停留在确认框，不会直接退出。
    let commands = h.request_close();
    assert!(h.app.exit_confirm);
    assert!(commands.contains(&ViewportCommand::CancelClose));

    // Esc 取消退出，应用继续运行。
    h.idle_frames(2);
    h.press_key(Key::Escape);
    assert!(!h.app.exit_confirm);
    assert!(!h.app.exit_confirmed);

    // 再次关闭并点击「退出程序」。
    let commands = h.request_close();
    assert!(commands.contains(&ViewportCommand::CancelClose));
    h.idle_frames(2);
    h.click(796.0, 479.0);
    assert!(
        h.app.exit_confirmed,
        "点击「退出程序」应确认退出并发送关闭命令"
    );
    assert!(!h.app.exit_confirm);

    // 确认后窗口管理器再次投递关闭事件时不再拦截。
    let commands = h.request_close();
    assert!(!commands.contains(&ViewportCommand::CancelClose));
}

#[test]
fn details_header_rename_and_single_task_speed_limit() {
    let mut h = Harness::new("rename-speed");
    let payload: Vec<u8> = (0..48_000usize).map(|i| (i % 211) as u8).collect();
    let server = FileServer::start(payload.clone(), "rename-me.bin");
    h.click(600.0, 129.0);
    h.type_text(&server.url);
    h.press_key(Key::Enter);
    h.wait_for(Duration::from_secs(15), "HTTP 直链应下载完成", |app| {
        app.tasks.len() == 1 && app.tasks[0].status.is_completed()
    });
    let hash = h.app.tasks[0].info_hash.clone();
    h.app.selected_hash = Some(hash.clone());
    h.idle_frames(2);

    // 详情面板头部右侧“重命名”按钮。
    h.click(1144.0, 29.0);
    assert!(h.app.rename_dialog.is_some(), "点击重命名应弹出重命名弹窗");
    h.app
        .rename_dialog
        .as_mut()
        .unwrap()
        .input = "我的安装包".to_string();
    h.press_key(Key::Enter);
    assert!(h.app.rename_dialog.is_none(), "回车确认后弹窗应关闭");
    h.wait_for(Duration::from_secs(5), "任务列表应显示新名称", |app| {
        app.tasks
            .iter()
            .any(|t| t.info_hash == hash && t.name == "我的安装包")
    });
    assert_eq!(
        fs::read(h.app.engine.download_dir().join("rename-me.bin")).unwrap(),
        payload,
        "重命名不应改动下载内容"
    );

    // 详情面板头部右侧“限速”按钮：完成的任务不可设置，先开始第二个任务。
    let payload2: Vec<u8> = (0..40_000usize).map(|i| (i % 173) as u8).collect();
    let server2 = FileServer::start(payload2, "limit-me.bin");
    let mut settings = h.app.engine.settings();
    settings.download_limit_kib = 1;
    h.app.engine.apply_settings(settings).unwrap();
    h.click(600.0, 129.0);
    h.type_text(&server2.url);
    h.press_key(Key::Enter);
    h.wait_for(Duration::from_secs(10), "第二个任务应进入下载中", |app| {
        app.tasks.len() == 2
            && app
                .tasks
                .iter()
                .any(|t| t.name == "limit-me.bin" && t.status.is_active())
    });
    let active_hash = h
        .app
        .tasks
        .iter()
        .find(|t| t.name == "limit-me.bin")
        .unwrap()
        .info_hash
        .clone();
    h.app.selected_hash = Some(active_hash.clone());
    h.idle_frames(2);
    h.click(1206.0, 29.0);
    assert!(h.app.speed_dialog.is_some(), "点击限速应弹出单任务限速弹窗");
    h.app.speed_dialog.as_mut().unwrap().input = "256".to_string();
    h.press_key(Key::Enter);
    assert!(h.app.speed_dialog.is_none());
    h.wait_for(Duration::from_secs(5), "单任务限速应写入任务视图", |app| {
        app.tasks
            .iter()
            .any(|t| t.info_hash == active_hash && t.speed_limit_kib == 256)
    });
    h.app.engine.pause_all();
}


#[test]
fn batch_mode_selects_toggles_and_clears_tasks() {
    let mut h = Harness::new("batch");
    let payload: Vec<u8> = (0..16_000usize).map(|i| (i % 197) as u8).collect();
    let server_a = FileServer::start(payload.clone(), "batch-a.bin");
    let server_b = FileServer::start(payload, "batch-b.bin");
    for url in [&server_a.url, &server_b.url] {
        h.click(600.0, 129.0);
        h.type_text(url);
        h.press_key(Key::Enter);
        h.idle_frames(3);
    }
    h.wait_for(Duration::from_secs(20), "两个 HTTP 任务应完成", |app| {
        app.tasks.len() == 2 && app.tasks.iter().all(|t| t.status.is_completed())
    });

    // 任务列表标题右侧“批量管理”按钮（统计卡高 86，标题行中心 y≈321）。
    h.click(1040.0, 321.0);
    assert!(h.app.multi_select_mode, "点击应进入批量管理模式");
    // 点击第一张任务卡片勾选（批量操作栏下方第一张卡片中心 y≈450）。
    h.click(600.0, 450.0);
    assert_eq!(h.app.multi_selected.len(), 1, "点击卡片应勾选该任务");
    // 批量栏“全选”（批量操作栏中心 y≈361）。
    h.click(959.0, 361.0);
    assert_eq!(h.app.multi_selected.len(), 2, "全选应勾选全部任务");
    // 再次点击卡片可取消单个勾选。
    h.click(600.0, 450.0);
    assert_eq!(h.app.multi_selected.len(), 1, "再次点击卡片应取消勾选");
    // 批量栏“取消”退出批量模式并清空选择。
    h.click(1215.0, 361.0);
    assert!(!h.app.multi_select_mode);
    assert!(h.app.multi_selected.is_empty());
}

#[test]
fn settings_advanced_fields_validate_and_preserve_task_order() {
    let mut h = Harness::new("settings-advanced");
    h.click(114.0, 463.0);
    assert_eq!(h.app.page, Page::Settings);
    h.app
        .engine
        .set_task_order(vec!["existing-task-order".to_string()]);
    {
        let form = &mut h.app.settings_form;
        form.http_connections = "8".to_string();
        form.max_concurrent = "2".to_string();
        form.timeout_secs = "45".to_string();
        form.max_retries = "5".to_string();
        form.seed_ratio_limit = "2.5".to_string();
        form.seed_time_limit_minutes = "120".to_string();
        form.proxy_mode = bt_wind::ProxyMode::Manual;
        form.proxy_url = "http://127.0.0.1:7890".to_string();
        form.custom_user_agent = "CustomUA/1.0".to_string();
        form.custom_referer = "https://example.com/".to_string();
        form.custom_cookie = "k=v".to_string();
        form.schedule_enabled = true;
        form.schedule_start = "23:00".to_string();
        form.schedule_end = "07:00".to_string();
        form.schedule_download_limit_kib = "1024".to_string();
        form.theme = bt_wind::ThemeMode::Dark;
        form.notify_on_complete = true;
    }
    h.idle();
    h.click(1112.0, 49.0);
    let saved = h.app.engine.settings();
    assert_eq!(saved.http_connections, 8);
    assert_eq!(saved.max_concurrent_downloads, 2);
    assert_eq!(saved.timeout_secs, 45);
    assert_eq!(saved.max_retries, 5);
    assert_eq!(saved.seed_ratio_limit, 2.5);
    assert_eq!(saved.seed_time_limit_minutes, 120);
    assert_eq!(saved.proxy_mode, bt_wind::ProxyMode::Manual);
    assert_eq!(saved.proxy_url, "http://127.0.0.1:7890");
    assert_eq!(saved.custom_user_agent, "CustomUA/1.0");
    assert_eq!(saved.custom_referer, "https://example.com/");
    assert_eq!(saved.custom_cookie, "k=v");
    assert!(saved.schedule_enabled);
    assert_eq!(saved.schedule_start, "23:00");
    assert_eq!(saved.schedule_end, "07:00");
    assert_eq!(saved.schedule_download_limit_kib, 1024);
    assert_eq!(saved.theme, bt_wind::ThemeMode::Dark);
    assert!(saved.notify_on_complete);
    assert_eq!(
        saved.task_order,
        vec!["existing-task-order".to_string()],
        "保存设置不应覆盖用户拖拽的任务顺序"
    );
    assert_eq!(h.app.task_order, vec!["existing-task-order".to_string()]);
    h.idle_frames(2);
    assert!(h.app.dark_mode, "保存深色主题后应即时切换");

    // 非法输入：手动代理缺地址、计划时间格式错误、并发超范围。
    h.app.settings_form.proxy_url = "  ".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    let toast = h.app.toast.as_ref().map(|t| t.message.clone()).unwrap_or_default();
    assert!(toast.contains("代理地址"), "缺少代理地址应提示：{toast}");
    assert_eq!(h.app.engine.settings().proxy_url, "http://127.0.0.1:7890");

    h.app.settings_form.proxy_url = "socks5://127.0.0.1:1080".to_string();
    h.app.settings_form.schedule_end = "25:99".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    let toast = h.app.toast.as_ref().map(|t| t.message.clone()).unwrap_or_default();
    assert!(toast.contains("HH:MM"), "非法计划时间应提示：{toast}");

    h.app.settings_form.schedule_end = "07:00".to_string();
    h.app.settings_form.http_connections = "99".to_string();
    h.idle();
    h.click(1112.0, 49.0);
    let toast = h.app.toast.as_ref().map(|t| t.message.clone()).unwrap_or_default();
    assert!(toast.contains("HTTP 连接数"), "超范围连接数应提示：{toast}");
}

#[test]
fn traffic_page_clear_requires_second_click_and_clears_snapshot() {
    let mut h = Harness::new("traffic-clear");
    let payload: Vec<u8> = (0..20_000usize).map(|i| (i % 181) as u8).collect();
    let server = FileServer::start(payload.clone(), "clear-me.bin");
    h.click(600.0, 129.0);
    h.type_text(&server.url);
    h.press_key(Key::Enter);
    h.wait_for(Duration::from_secs(15), "HTTP 直链应下载完成", |app| {
        app.tasks.len() == 1 && app.tasks[0].status.is_completed()
    });
    h.click(114.0, 411.0);
    assert_eq!(h.app.page, Page::Traffic);
    assert_eq!(h.app.traffic_snapshot.total.downloaded_bytes, payload.len() as u64);

    // 右上角“清空统计”按钮需要点击两次确认。
    h.click(1200.0, 50.0);
    assert!(h.app.traffic_clear_armed, "首次点击应进入二次确认");
    assert_eq!(h.app.traffic_snapshot.days.len(), 1, "首次点击不应清空数据");
    h.click(1200.0, 50.0);
    assert!(!h.app.traffic_clear_armed);
    assert!(h.app.traffic_snapshot.days.is_empty(), "二次确认后应清空统计");
    assert_eq!(h.app.traffic_snapshot.total.downloaded_bytes, 0);
    let reloaded = bt_wind::traffic::TrafficStore::load(&h.app.engine.data_dir().to_path_buf()).snapshot();
    assert!(reloaded.days.is_empty(), "清空结果应立即写入磁盘");
}

#[test]
fn task_sort_orders_by_field_direction_and_persists() {
    let mut h = Harness::new("task-sort");
    h.app.apply_preview("tasks");
    assert_eq!(
        h.app.filtered_tasks()[0].name,
        "Ubuntu 26.04 LTS Desktop amd64.iso",
        "默认手动排序下新任务在前"
    );

    h.app.apply_task_sort(TaskSort::Name, false);
    let names: Vec<String> = h
        .app
        .filtered_tasks()
        .into_iter()
        .map(|t| t.name.to_lowercase())
        .collect();
    assert!(
        names.windows(2).all(|w| w[0] <= w[1]),
        "按名称升序排列：{names:?}"
    );

    h.app.apply_task_sort(TaskSort::DownloadSpeed, true);
    let speeds: Vec<u64> = h.app.filtered_tasks().iter().map(|t| t.download_bps).collect();
    assert!(speeds.windows(2).all(|w| w[0] >= w[1]), "按速度降序：{speeds:?}");
    assert_eq!(h.app.filtered_tasks()[0].name, "Ubuntu 26.04 LTS Desktop amd64.iso");

    h.app.apply_task_sort(TaskSort::DownloadSpeed, false);
    let speeds: Vec<u64> = h.app.filtered_tasks().iter().map(|t| t.download_bps).collect();
    assert!(speeds.windows(2).all(|w| w[0] <= w[1]), "按速度升序：{speeds:?}");

    h.app.apply_task_sort(TaskSort::Progress, true);
    let ordered = h.app.filtered_tasks();
    assert!(ordered[0].name.contains("Criterion"), "进度降序第一名应为 100% 的任务");
    assert!(
        ordered.windows(2).all(|w| w[0].progress >= w[1].progress),
        "按进度降序"
    );

    h.app.apply_task_sort(TaskSort::TotalSize, true);
    let ordered = h.app.filtered_tasks();
    assert!(ordered[0].name.contains("Criterion"), "文件大小降序第一名应为最大任务");
    assert!(ordered.windows(2).all(|w| w[0].total_bytes >= w[1].total_bytes));

    h.app.apply_task_sort(TaskSort::Status, false);
    let ordered = h.app.filtered_tasks();
    assert!(ordered[0].status.is_active() && ordered[1].status.is_active());
    assert!(ordered.last().unwrap().status.is_completed());
    assert!(matches!(
        ordered[ordered.len() - 2].status,
        bt_wind::TaskStatus::Error(_)
    ));

    h.app.apply_task_sort(TaskSort::AddedTime, true);
    assert_eq!(h.app.filtered_tasks()[0].id, 7, "添加时间降序应为最新任务");
    h.app.apply_task_sort(TaskSort::AddedTime, false);
    assert_eq!(h.app.filtered_tasks()[0].id, 1, "添加时间升序应为最早任务");

    let saved = h.app.engine.settings();
    assert_eq!(saved.task_sort, TaskSort::AddedTime);
    assert!(!saved.task_sort_desc);

    // 设置页保存使用旧设置快照时，不应覆盖任务页的排序选择。
    let mut stale = saved.clone();
    stale.task_sort = TaskSort::Status;
    stale.task_sort_desc = true;
    h.app.engine.apply_settings(stale).unwrap();
    assert_eq!(h.app.engine.settings().task_sort, TaskSort::AddedTime);
    assert!(!h.app.engine.settings().task_sort_desc);

    // 切回手动排序后按拖拽顺序展示，方向状态归零。
    let pinned = h.app.tasks[5].info_hash.clone();
    let mut dragged: Vec<String> = vec![pinned.clone()];
    dragged.extend(
        h.app
            .tasks
            .iter()
            .filter(|t| t.info_hash != pinned)
            .map(|t| t.info_hash.clone()),
    );
    h.app.task_order = dragged;
    h.app.apply_task_sort(TaskSort::Manual, true);
    assert_eq!(h.app.filtered_tasks()[0].info_hash, pinned);
    assert!(!h.app.task_sort_desc);
    let saved = h.app.engine.settings();
    assert_eq!(saved.task_sort, TaskSort::Manual);
    assert!(!saved.task_sort_desc);
}

#[test]
fn task_sort_menu_selects_field_and_direction_button_flips() {
    let mut h = Harness::new("task-sort-click");
    h.app.apply_preview("tasks");
    h.app.selected_hash = None;
    h.app.toast = None;
    h.idle_frames(2);
    let popup_id = eframe::egui::Id::unique("task_sort_field").with("popup");

    // 标题行排序字段按钮（内容区左侧约 x=454，标题行 y=321）。
    h.click(454.0, 321.0);
    assert!(
        eframe::egui::Popup::is_id_open(&h.ctx, popup_id),
        "点击排序字段按钮应打开排序菜单"
    );
    // 菜单第 5 项“下载速度”：菜单顶部 y≈340，行高 34 + 间距 2。
    h.click(500.0, 507.0);
    assert_eq!(h.app.task_sort, TaskSort::DownloadSpeed, "应切换到按下载速度排序");
    assert!(h.app.task_sort_desc, "下载速度默认从高到低");
    assert!(
        !eframe::egui::Popup::is_id_open(&h.ctx, popup_id),
        "选择排序方式后菜单应自动关闭"
    );
    assert_eq!(h.app.engine.settings().task_sort, TaskSort::DownloadSpeed);

    // 点击右侧方向按钮切换为升序。
    h.click(524.0, 321.0);
    assert!(!h.app.task_sort_desc, "点击方向按钮应切换为从低到高");
    assert!(!h.app.engine.settings().task_sort_desc);

    // 再次打开菜单选择“手动排序”（第 1 项）。
    h.click(454.0, 321.0);
    assert!(eframe::egui::Popup::is_id_open(&h.ctx, popup_id));
    h.click(500.0, 363.0);
    assert_eq!(h.app.task_sort, TaskSort::Manual, "应切回手动排序");
    assert!(!h.app.task_sort_desc, "手动排序不保留升降序状态");
}

#[test]
fn task_added_time_sort_uses_real_timestamp_when_ids_collide() {
    let mut h = Harness::new("task-sort-added-at");
    h.app.apply_preview("tasks");
    // 模拟真实重启/归档后的数据：librqbit 会话句柄 id 会复用、重复，并且与添加顺序无关。
    let mut tasks = h.app.tasks.clone();
    tasks.sort_by_key(|task| task.added_at);
    for task in &mut tasks {
        task.id = 0;
    }
    h.app.tasks = tasks;

    h.app.apply_task_sort(TaskSort::AddedTime, true);
    let desc = h.app.filtered_tasks();
    assert_eq!(desc[0].name, "Ubuntu 26.04 LTS Desktop amd64.iso", "添加时间降序应按真实添加时间取最新任务");
    assert!(
        desc.windows(2).all(|w| w[0].added_at >= w[1].added_at),
        "添加时间降序必须单调不增"
    );

    h.app.apply_task_sort(TaskSort::AddedTime, false);
    let asc = h.app.filtered_tasks();
    assert_eq!(asc[0].name, "示例：损坏的种子文件", "添加时间升序应按真实添加时间取最早任务");
    assert!(
        asc.windows(2).all(|w| w[0].added_at <= w[1].added_at),
        "添加时间升序必须单调不减"
    );
}

#[test]
fn manual_drag_reorder_inserts_after_target_when_dragging_down() {
    let mut h = Harness::new("task-drag-order");
    h.app.apply_preview("tasks");
    h.app.apply_task_sort(TaskSort::Manual, false);
    let initial: Vec<String> = h.app.filtered_tasks().into_iter().map(|t| t.info_hash).collect();
    assert!(initial.len() >= 3);

    // 向下拖到紧邻的下一张卡片：应落到目标之后，形成交换而不是位置不变。
    h.app.dragging_task = Some(initial[0].clone());
    h.app.finish_drag_reorder(Some(initial[1].as_str()));
    let after_down: Vec<String> = h.app.filtered_tasks().into_iter().map(|t| t.info_hash).collect();
    assert_eq!(after_down[0], initial[1], "向下拖拽后原第二项应排到第一");
    assert_eq!(after_down[1], initial[0], "向下拖拽后原第一项应落到目标卡片之后");

    // 向上拖到更靠前的卡片：应插到目标卡片之前。
    h.app.dragging_task = Some(initial[2].clone());
    h.app.finish_drag_reorder(Some(initial[1].as_str()));
    let after_up: Vec<String> = h.app.filtered_tasks().into_iter().map(|t| t.info_hash).collect();
    let pos_second = after_up.iter().position(|h| h == &initial[1]).unwrap();
    let pos_third = after_up.iter().position(|h| h == &initial[2]).unwrap();
    let pos_first = after_up.iter().position(|h| h == &initial[0]).unwrap();
    assert!(pos_third < pos_second, "向上拖拽应插到目标卡片之前");
    assert!(pos_second < pos_first);
    assert_eq!(h.app.engine.settings().task_order, after_up);
}

#[test]
fn migrating_task_shows_migration_progress_in_card_and_details() {
    let mut h = Harness::new("migrate-progress-ui");
    h.app.apply_preview("tasks");
    let mut task = h
        .app
        .tasks
        .iter()
        .find(|task| task.status.is_completed())
        .cloned()
        .expect("预览任务应包含已完成任务");
    task.migrating = true;
    task.migrate_progress = 0.0;
    task.migrate_bytes = 0;
    task.migrate_total_bytes = 0;
    assert!(task.shows_progress(), "迁移中的已完成任务应显示进度条");
    assert_eq!(
        super::tasks::task_percent_text(&task),
        "—",
        "尚未拿到总字节时显示占位符"
    );

    task.migrate_total_bytes = 4_000_000;
    task.migrate_bytes = 1_700_000;
    task.migrate_progress = task.migrate_bytes as f32 / task.migrate_total_bytes as f32;
    assert_eq!(super::tasks::task_percent_text(&task), "42.5%");
    h.app.selected_hash = Some(task.info_hash.clone());
    h.app.tasks = vec![task];
    h.idle_frames(3);
    assert!(h.app.tasks[0].migrating);
    assert_eq!(h.app.tasks[0].migrate_bytes, 1_700_000);
    assert_eq!(h.app.tasks[0].migrate_total_bytes, 4_000_000);
}
