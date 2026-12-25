#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use anyhow::Context;
use eframe::egui;
use std::sync::Arc;

use bt_wind::{
    Engine, Settings,
    settings::{APP_NAME, default_data_dir},
};

fn main() {
    if let Err(err) = run() {
        let _ = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("BT Wind 启动失败")
            .set_description(format!("{err:#}"))
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

fn run() -> anyhow::Result<()> {
    if std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .try_init();
    }

    let data_dir = default_data_dir();
    bt_wind::util::startup_profile("main.run.start");

    // 引擎初始化（恢复会话、加载归档、打开任务文件）放到后台线程，
    // 与窗口和 OpenGL 上下文初始化并行，避免任务较多时拖慢窗口出现。
    let window_state = bt_wind::WindowState::load(&data_dir);
    let (engine_tx, engine_rx) = std::sync::mpsc::channel::<Result<Engine, String>>();
    std::thread::Builder::new()
        .name("bt-wind-init".to_string())
        .spawn(move || {
            let result = (|| -> anyhow::Result<Engine> {
                std::fs::create_dir_all(&data_dir)
                    .with_context(|| format!("无法创建数据目录 {}", data_dir.display()))?;
                let settings = Settings::load(&data_dir);
                bt_wind::util::startup_profile("init.settings_loaded");
                Engine::new(data_dir, settings).context("初始化下载引擎失败")
            })();
            bt_wind::util::startup_profile(if result.is_ok() {
                "init.engine_ready"
            } else {
                "init.engine_failed"
            });
            let _ = engine_tx.send(result.map_err(|err| format!("{err:#}")));
        })
        .context("创建启动初始化线程失败")?;

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_app_id("bt-wind")
        .with_inner_size([1280.0, 820.0])
        .with_min_inner_size([1060.0, 680.0])
        .with_icon(load_icon());
    if let Some(state) = window_state {
        viewport = viewport
            .with_inner_size([state.width, state.height])
            .with_position([state.x, state.y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            bt_wind::util::startup_profile("main.app_closure.start");
            let engine = engine_rx
                .recv()
                .map_err(|_| std::io::Error::other("下载引擎初始化线程异常退出"))?
                .map_err(std::io::Error::other)?;
            bt_wind::util::startup_profile("main.app_closure.engine_ready");
            let app = ui::BtWindApp::new(cc, engine);
            bt_wind::util::startup_profile("main.app_closure.done");
            // 调试构建支持通过环境变量把界面直接置入指定预览状态，便于截图走查。
            #[cfg(debug_assertions)]
            let app = {
                let mut app = app;
                if let Some(scenario) = std::env::var("BT_WIND_PREVIEW")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                {
                    app.apply_preview(&scenario);
                }
                app
            };
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow::anyhow!("无法启动图形界面：{err}"))?;
    Ok(())
}

fn load_icon() -> Arc<egui::IconData> {
    const ICON_RGBA: &[u8] = include_bytes!("../assets/icon_128.rgba");
    Arc::new(egui::IconData {
        rgba: ICON_RGBA.to_vec(),
        width: 128,
        height: 128,
    })
}