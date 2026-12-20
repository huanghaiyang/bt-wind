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

/// 应用设置。所有字段都有默认值，后续版本增加字段时可兼容旧配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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

/// 数据目录下的引擎持久化目录（任务列表、断点信息）。
pub fn session_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("session")
}

pub fn settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings.json")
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