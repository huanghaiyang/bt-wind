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
}