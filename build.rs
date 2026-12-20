//! 把应用图标与版本信息嵌入 Windows 可执行文件资源，
//! 使资源管理器、桌面快捷方式与任务栏显示正确的 BT Wind 图标。

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env!("CARGO_PKG_VERSION");
    let version4 = format!("{version}.0");

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico")
        .set("ProductName", "BT Wind")
        .set(
            "FileDescription",
            "BT Wind - 纯下载、无广告、无捆绑的 BitTorrent 下载器",
        )
        .set("FileVersion", &version4)
        .set("ProductVersion", &version4)
        .set("OriginalFilename", "bt-wind.exe")
        .set(
            "LegalCopyright",
            "Copyright (c) 2026 BT Wind contributors. MIT License.",
        );
    res.compile()
        .expect("无法编译 Windows 图标资源（需要 Windows SDK 的 rc.exe）");
}