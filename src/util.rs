use anyhow::{Context, Result, anyhow};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 阻塞式计算文件 SHA-256（流式读取，不把大文件一次性读入内存）。
pub fn sha256_file_blocking(path: &Path, mut on_progress: impl FnMut(u64)) -> Result<String> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("无法打开文件 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    loop {
        let read = file
            .read(&mut buf)
            .with_context(|| format!("读取文件失败 {}", path.display()))?;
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
    if !source.exists() {
        return Err(anyhow!("源文件不存在：{}", source.display()));
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("无法创建目标目录 {}", parent.display()))?;
        }
    }
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            if let Err(copy_err) = copy_recursive(source, destination) {
                let _ = remove_path_blocking(destination);
                return Err(anyhow!(
                    "移动“{}”失败：重命名失败（{rename_err}），复制也失败（{copy_err}）",
                    source.display()
                ));
            }
            if let Err(remove_err) = remove_path_blocking(source) {
                let _ = remove_path_blocking(destination);
                return Err(anyhow!(
                    "已复制到新位置，但删除原文件失败（{remove_err}），已撤销本次移动"
                ));
            }
            Ok(())
        }
    }
}

fn copy_recursive(source: &Path, destination: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(source)
        .with_context(|| format!("无法读取源路径 {}", source.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(destination)
            .with_context(|| format!("无法创建目录 {}", destination.display()))?;
        for entry in fs::read_dir(source)
            .with_context(|| format!("无法读取目录 {}", source.display()))?
        {
            let entry = entry.with_context(|| format!("读取目录项失败 {}", source.display()))?;
            copy_recursive(&entry.path(), &destination.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)
            .with_context(|| format!("复制文件失败 {}", source.display()))?;
        Ok(())
    }
}

fn remove_path_blocking(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(anyhow!("无法访问 {}：{err}", path.display())),
    };
    if meta.is_dir() {
        fs::remove_dir_all(path).with_context(|| format!("无法删除目录 {}", path.display()))
    } else {
        fs::remove_file(path).with_context(|| format!("无法删除文件 {}", path.display()))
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
}