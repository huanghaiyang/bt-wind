use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// 文件被其他进程占用时的统一提示，供各层错误文案复用。
pub const FILE_BUSY_HINT: &str =
    "文件正被其他程序占用，请关闭正在使用该文件的程序后重试";

/// 判断 I/O 错误是否属于 Windows 文件占用类错误。
/// Windows 上占用/共享冲突通常是 32、33；覆盖被打开的文件时系统常返回 5（拒绝访问）。
pub fn is_file_busy_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        if matches!(err.raw_os_error(), Some(5) | Some(32) | Some(33)) {
            return true;
        }
    }
    let text = err.to_string().to_ascii_lowercase();
    text.contains("os error 32")
        || text.contains("os error 33")
        || text.contains("sharing violation")
        || text.contains("lock violation")
        || text.contains("being used by another process")
        || text.contains("used by another process")
        || err.to_string().contains("另一个程序正在使用")
        || err.to_string().contains("另一个程序已锁定")
        || err.to_string().contains("正由另一进程使用")
}

/// 从 anyhow 错误链中判断是否包含文件占用。
pub fn is_file_busy_chain(err: &anyhow::Error) -> bool {
    for cause in err.chain() {
        if let Some(io_err) = cause.downcast_ref::<io::Error>() {
            if is_file_busy_error(io_err) {
                return true;
            }
        }
        let text = cause.to_string();
        let lower = text.to_ascii_lowercase();
        if lower.contains("os error 32")
            || lower.contains("os error 33")
            || lower.contains("sharing violation")
            || lower.contains("lock violation")
            || lower.contains("being used by another process")
            || text.contains("另一个程序正在使用")
            || text.contains("另一个程序已锁定")
            || text.contains("正由另一进程使用")
        {
            return true;
        }
    }
    false
}

/// 为错误信息补充文件被占用的处理提示，避免只展示晦涩的系统错误码。
pub fn format_error_with_busy_hint(err: &anyhow::Error) -> String {
    let message = format!("{err:#}");
    if is_file_busy_chain(err) && !message.contains(FILE_BUSY_HINT) {
        format!("{message}。{FILE_BUSY_HINT}")
    } else {
        message
    }
}

/// 把底层 I/O 错误转换成面向用户的操作失败文案，占用类错误直接给出处理办法。
pub fn file_io_error(action: &str, path: &Path, err: &io::Error) -> String {
    if is_file_busy_error(err) {
        format!("{action}：{}（{}）", FILE_BUSY_HINT, path.display())
    } else {
        format!("{action}：{err}（{}）", path.display())
    }
}

/// 对可能由杀毒软件、资源管理器索引等造成的短暂占用做退避重试。
pub fn retry_file_io<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const DELAYS_MS: [u64; 7] = [50, 100, 150, 250, 350, 500, 700];
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if is_file_busy_error(&err) && attempt < DELAYS_MS.len() => {
                thread::sleep(Duration::from_millis(DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

/// 判断重命名失败是否只是因为跨卷（需要走复制后删除的路径）。
fn is_cross_device_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(18) {
        return true;
    }
    let _ = err;
    false
}

/// 启动耗时追踪：仅在设置 BT_WIND_PROFILE_LOG 时向指定文件追加毫秒时间戳。
pub fn startup_profile(label: &str) {
    let Some(path) = std::env::var_os("BT_WIND_PROFILE_LOG") else {
        return;
    };
    static PROFILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PROFILE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let line = format!("{ms} {label}\n");
        let _ = f.write_all(line.as_bytes());
    }
}
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 当前 Unix 时间戳（毫秒），用于记录任务的真实添加时间。
pub fn unix_now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 读取文件/目录的最后修改时间（Unix 毫秒）；旧版任务记录缺少添加时间时用它回填。
pub fn file_mtime_millis(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

/// 阻塞式计算文件 SHA-256（流式读取，不把大文件一次性读入内存）。
pub fn sha256_file_blocking(path: &Path, mut on_progress: impl FnMut(u64)) -> Result<String> {
    let mut file = retry_file_io(|| fs::File::open(path))
        .map_err(|err| anyhow!(file_io_error("无法打开文件", path, &err)))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let read = retry_file_io(|| file.read(&mut buf))
            .map_err(|err| anyhow!(file_io_error("读取文件失败", path, &err)))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
        done += read as u64;
        on_progress(done);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// 以 1024 为进制展示文件大小，标签沿用用户熟悉的 KB / MB / GB。
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.2} MB", b / MB)
    } else if b < TB {
        format!("{:.2} GB", b / GB)
    } else {
        format!("{:.2} TB", b / TB)
    }
}

/// 精确一些的容量展示，用于详情面板。
pub fn format_size_exact(bytes: u64) -> String {
    let text = format_bytes(bytes);
    format!("{text}（{bytes} 字节）")
}

pub fn format_speed(bytes_per_sec: u64) -> String {
    if bytes_per_sec == 0 {
        return "0 KB/s".to_string();
    }
    format!("{}/s", format_bytes(bytes_per_sec))
}

/// 紧凑的剩余时间：45 秒 / 02:15 / 1:02:15。
pub fn format_eta(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds} 秒")
    } else if seconds < 3600 {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    } else {
        let hours = seconds / 3600;
        let minutes = (seconds % 3600) / 60;
        let secs = seconds % 60;
        format!("{hours}:{minutes:02}:{secs:02}")
    }
}

/// 把速率限制（KiB/s）转成 librqbit 需要的字节/秒；0 表示不限速。
pub fn kib_to_bps_limit(kib: u64) -> Option<std::num::NonZeroU32> {
    let bps = kib.saturating_mul(1024);
    if bps == 0 {
        None
    } else {
        std::num::NonZeroU32::new(bps.min(u32::MAX as u64) as u32)
    }
}

pub fn format_limit(kib: u64) -> String {
    if kib == 0 {
        "不限速".to_string()
    } else if kib >= 1024 {
        let mb = kib as f64 / 1024.0;
        if (mb.fract()).abs() < 0.005 {
            format!("{mb:.0} MB/s")
        } else {
            format!("{mb:.1} MB/s")
        }
    } else {
        format!("{kib} KB/s")
    }
}

pub fn percent_text(progress: f32, finished: bool) -> String {
    if finished {
        "100%".to_string()
    } else {
        format!("{:.1}%", (progress.clamp(0.0, 1.0) * 100.0))
    }
}

/// 将简短哈希展示为前 10 位 + 省略号 + 后 6 位。
pub fn short_hash(hash: &str) -> String {
    if hash.len() <= 18 {
        hash.to_string()
    } else {
        format!("{}…{}", &hash[..10], &hash[hash.len() - 6..])
    }
}

/// 在阻塞上下文中移动文件或文件夹：优先原子重命名，跨卷时退回复制后删除源。
/// 失败时会清理已复制出的目标，尽量保证源数据保持原样。
pub fn move_path_blocking(source: &Path, destination: &Path) -> Result<()> {
    move_path_blocking_with_progress(source, destination, |_, _| {})
}

/// 与 [`move_path_blocking`] 相同，但通过 `on_progress(已处理字节, 总字节)` 汇报迁移进度。
/// 同卷重命名会直接完成（进度从 0 跳到 100%）；跨卷复制时按分块持续汇报实际已复制字节。
pub fn move_path_blocking_with_progress<F>(
    source: &Path,
    destination: &Path,
    mut on_progress: F,
) -> Result<()>
where
    F: FnMut(u64, u64),
{
    if !source.exists() {
        return Err(anyhow!("源文件不存在：{}", source.display()));
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("无法创建目标目录 {}", parent.display()))?;
        }
    }
    let total_bytes = path_size_bytes(source).unwrap_or(0);
    on_progress(0, total_bytes);
    match retry_file_io(|| fs::rename(source, destination)) {
        Ok(()) => {
            on_progress(total_bytes, total_bytes);
            Ok(())
        }
        Err(rename_err) => {
            if is_file_busy_error(&rename_err) {
                return Err(anyhow!(
                    "移动“{}”失败：{}（源路径：{}，目标路径：{}）",
                    source.display(),
                    FILE_BUSY_HINT,
                    source.display(),
                    destination.display()
                ));
            }
            if !is_cross_device_error(&rename_err) {
                return Err(anyhow!(
                    "移动“{}”到“{}”失败：{rename_err}",
                    source.display(),
                    destination.display()
                ));
            }
            let mut copied = 0u64;
            if let Err(copy_err) =
                copy_recursive_with_progress(source, destination, total_bytes, &mut copied, &mut on_progress)
            {
                let _ = remove_path_blocking(destination);
                let hint = if is_file_busy_chain(&copy_err) {
                    format!("（{FILE_BUSY_HINT}）")
                } else {
                    String::new()
                };
                return Err(anyhow!(
                    "移动“{}”失败：跨盘复制失败（{copy_err:#}）{hint}",
                    source.display()
                ));
            }
            on_progress(copied, total_bytes.max(copied));
            if let Err(remove_err) = remove_path_blocking(source) {
                let _ = remove_path_blocking(destination);
                let hint = if is_file_busy_chain(&remove_err) {
                    format!("（{FILE_BUSY_HINT}）")
                } else {
                    String::new()
                };
                return Err(anyhow!(
                    "已复制到新位置，但删除原文件失败：{remove_err:#}{hint}；已撤销本次移动"
                ));
            }
            Ok(())
        }
    }
}

/// 递归统计文件或文件夹的总字节数，用于迁移进度百分比。
fn path_size_bytes(path: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        let mut total = 0u64;
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            total = total.saturating_add(path_size_bytes(&entry.path()).unwrap_or(0));
        }
        Ok(total)
    } else {
        Ok(meta.len())
    }
}

fn copy_recursive_with_progress<F>(
    source: &Path,
    destination: &Path,
    total: u64,
    processed: &mut u64,
    on_progress: &mut F,
) -> Result<()>
where
    F: FnMut(u64, u64),
{
    let meta = fs::symlink_metadata(source)
        .with_context(|| format!("无法读取源路径 {}", source.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(destination)
            .with_context(|| format!("无法创建目录 {}", destination.display()))?;
        for entry in fs::read_dir(source)
            .with_context(|| format!("无法读取目录 {}", source.display()))?
        {
            let entry = entry.with_context(|| format!("读取目录项失败 {}", source.display()))?;
            copy_recursive_with_progress(
                &entry.path(),
                &destination.join(entry.file_name()),
                total,
                processed,
                on_progress,
            )?;
        }
        Ok(())
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut reader = retry_file_io(|| fs::File::open(source))
            .map_err(|err| anyhow!(file_io_error("打开文件失败", source, &err)))?;
        let mut writer = retry_file_io(|| fs::File::create(destination))
            .map_err(|err| anyhow!(file_io_error("创建目标文件失败", destination, &err)))?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let read = reader
                .read(&mut buf)
                .map_err(|err| anyhow!(file_io_error("读取源文件失败", source, &err)))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&buf[..read])
                .map_err(|err| anyhow!(file_io_error("写入目标文件失败", destination, &err)))?;
            *processed = processed.saturating_add(read as u64);
            on_progress((*processed).min(total.max(*processed)), total);
        }
        writer.flush()?;
        drop(writer);
        let _ = fs::set_permissions(destination, meta.permissions());
        Ok(())
    }
}

pub(crate) fn remove_path_blocking(path: &Path) -> Result<()> {
    let meta = match retry_file_io(|| fs::symlink_metadata(path)) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(anyhow!(file_io_error("无法访问文件", path, &err))),
    };
    if meta.is_dir() {
        retry_file_io(|| fs::remove_dir_all(path))
            .map_err(|err| anyhow!(file_io_error("无法删除目录", path, &err)))
    } else {
        retry_file_io(|| fs::remove_file(path))
            .map_err(|err| anyhow!(file_io_error("无法删除文件", path, &err)))
    }
}

/// 生成不与现有文件冲突的文件路径：`name.ext`、`name (1).ext`、`name (2).ext`……
pub fn unique_file_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|s| s.to_str());
    for index in 1..10_000u32 {
        let name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({index}).{ext}"),
            _ => format!("{stem} ({index})"),
        };
        let candidate = dir.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}", std::process::id()))
}

/// 下载完成后按设置执行动作（默认 `None` 不执行任何操作）。
/// 返回面向用户的结果描述，供事件通知/Toast 使用。
pub fn perform_after_complete(
    action: crate::settings::AfterComplete,
    content_path: &Path,
) -> Option<String> {
    use crate::settings::AfterComplete;
    match action {
        AfterComplete::None => None,
        AfterComplete::Shutdown => {
            if crate::win_shell::shutdown_system(60) {
                Some("已按设置计划在 60 秒后关机（可用 shutdown /a 取消）".to_string())
            } else {
                Some("已按设置请求关机，但当前系统不支持自动关机".to_string())
            }
        }
        AfterComplete::Sleep => {
            if crate::win_shell::suspend_system() {
                Some("已按设置请求系统休眠".to_string())
            } else {
                Some("已按设置请求休眠，但当前系统不支持自动休眠".to_string())
            }
        }
        AfterComplete::OpenFolder => {
            let folder = if content_path.is_dir() {
                content_path.to_path_buf()
            } else {
                content_path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| content_path.to_path_buf())
            };
            open_folder_native(&folder, content_path.is_file().then_some(content_path));
            Some(format!("已按设置打开文件夹：{}", folder.display()))
        }
        AfterComplete::OpenFile => {
            if content_path.is_file() {
                open_file_native(content_path);
                Some(format!("已按设置打开文件：{}", content_path.display()))
            } else if content_path.is_dir() {
                open_folder_native(content_path, None);
                Some(format!("已按设置打开文件夹：{}", content_path.display()))
            } else {
                Some(format!(
                    "完成动作未执行：文件不存在（{}）",
                    content_path.display()
                ))
            }
        }
    }
}

pub fn open_folder_native(folder: &Path, select_file: Option<&Path>) {
    #[cfg(target_os = "windows")]
    {
        if let Some(file) = select_file {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(file.as_os_str());
            let _ = std::process::Command::new("explorer").arg(arg).spawn();
        } else {
            let _ = std::process::Command::new("explorer").arg(folder).spawn();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(file) = select_file {
            let _ = std::process::Command::new("open").arg("-R").arg(file).spawn();
        } else {
            let _ = std::process::Command::new("open").arg(folder).spawn();
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(folder).spawn();
    }
}

pub fn open_file_native(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("cmd");
        cmd.arg("/C").arg("start").arg("");
        cmd.raw_arg(format!("\"{}\"", path.display()));
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn formats_speed() {
        assert_eq!(format_speed(0), "0 KB/s");
        assert_eq!(format_speed(1536), "1.5 KB/s");
        assert_eq!(format_speed(2 * 1024 * 1024), "2.00 MB/s");
    }

    #[test]
    fn formats_eta() {
        assert_eq!(format_eta(0), "0 秒");
        assert_eq!(format_eta(59), "59 秒");
        assert_eq!(format_eta(60), "01:00");
        assert_eq!(format_eta(3599), "59:59");
        assert_eq!(format_eta(3661), "1:01:01");
    }

    #[test]
    fn converts_limits() {
        assert!(kib_to_bps_limit(0).is_none());
        assert_eq!(kib_to_bps_limit(1).unwrap().get(), 1024);
        assert_eq!(format_limit(0), "不限速");
        assert_eq!(format_limit(2048), "2 MB/s");
        assert_eq!(format_limit(512), "512 KB/s");
    }

    #[test]
    fn shortens_hash() {
        assert_eq!(short_hash("abc"), "abc");
        assert_eq!(
            short_hash("0123456789abcdef0123456789abcdef01234567"),
            "0123456789…234567"
        );
    }

    #[test]
    fn moves_files_and_folders_and_picks_unique_names() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("util-move-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src-folder/sub")).unwrap();
        fs::write(root.join("src-file.txt"), b"hello").unwrap();
        fs::write(root.join("src-folder/sub/a.bin"), b"abc").unwrap();

        move_path_blocking(&root.join("src-file.txt"), &root.join("dst/文件.txt")).unwrap();
        assert_eq!(fs::read(root.join("dst/文件.txt")).unwrap(), b"hello");
        assert!(!root.join("src-file.txt").exists());

        move_path_blocking(&root.join("src-folder"), &root.join("dst-folder")).unwrap();
        assert_eq!(fs::read(root.join("dst-folder/sub/a.bin")).unwrap(), b"abc");
        assert!(!root.join("src-folder").exists());

        fs::write(root.join("dup.txt"), b"1").unwrap();
        let second = unique_file_path(&root, "dup.txt");
        assert_eq!(second.file_name().unwrap(), "dup (1).txt");
        fs::write(&second, b"2").unwrap();
        let third = unique_file_path(&root, "dup.txt");
        assert_eq!(third.file_name().unwrap(), "dup (2).txt");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn move_reports_occupied_file_and_succeeds_after_release() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("util-move-locked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("locked.bin");
        let destination = root.join("moved/locked.bin");
        fs::write(&source, b"locked-file").unwrap();

        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&source)
            .unwrap();
        let err = move_path_blocking(&source, &destination).unwrap_err();
        assert!(
            format!("{err:#}").contains(FILE_BUSY_HINT),
            "错误信息应提示文件被占用：{err:#}"
        );
        assert!(source.exists(), "移动失败时源文件必须保留");
        assert!(!destination.exists(), "失败时不应留下目标文件");

        drop(handle);
        move_path_blocking(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"locked-file");
        assert!(!source.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_reports_progress_for_copy_and_rename() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("util-move-progress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/sub")).unwrap();
        let payload: Vec<u8> = (0..(2 * 1024 * 1024 + 123)).map(|i| (i % 251) as u8).collect();
        fs::write(root.join("src/sub/large.bin"), &payload).unwrap();
        fs::write(root.join("src/small.txt"), b"small").unwrap();
        let total = path_size_bytes(&root.join("src")).unwrap();
        assert_eq!(total, payload.len() as u64 + 5);

        // 跨卷复制分支：按分块汇报递增的已复制字节，最终到达总字节。
        let mut events = Vec::new();
        let mut processed = 0u64;
        copy_recursive_with_progress(
            &root.join("src"),
            &root.join("copied"),
            total,
            &mut processed,
            &mut |done, total| events.push((done, total)),
        )
        .unwrap();
        assert!(events.len() >= 2, "复制大文件时应报告多个进度点：{events:?}");
        assert!(
            events.windows(2).all(|w| w[0].0 <= w[1].0),
            "复制进度应单调不减：{events:?}"
        );
        assert_eq!(*events.last().unwrap(), (total, total));
        assert_eq!(
            fs::read(root.join("copied/sub/large.bin")).unwrap(),
            payload
        );

        // 同卷重命名分支：立即报告 0 与 100%。
        let mut rename_events = Vec::new();
        move_path_blocking_with_progress(&root.join("copied"), &root.join("moved"), |done, total| {
            rename_events.push((done, total))
        })
        .unwrap();
        assert_eq!(rename_events.first().copied(), Some((0, total)));
        assert_eq!(rename_events.last().copied(), Some((total, total)));
        assert!(root.join("moved/sub/large.bin").is_file());
        let _ = fs::remove_dir_all(&root);
    }
}