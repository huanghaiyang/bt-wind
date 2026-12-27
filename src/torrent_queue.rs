//! 种子解析队列使用的纯计算部分：读取 `.torrent`、校验元数据并提取完整文件列表。
//!
//! 这里不依赖 librqbit 会话，因此可以在独立线程池中并发执行，不会占用 Tokio 网络工作线程，
//! 也不会被会话写锁阻塞。文件数量很多时，文件列表的解码会按块拆分到多个线程并行完成。

use anyhow::{Result, anyhow, bail};
use librqbit::{ByteBuf, FileDetails, torrent_from_bytes};
use std::{fs, path::Path, sync::LazyLock, thread};

/// 单个 `.torrent` 文件的大小上限（与界面提示保持一致）。
pub const MAX_TORRENT_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// 文件数达到该阈值后，为单个种子启用多线程文件列表解析。
pub const PARALLEL_FILE_THRESHOLD: usize = 512;

/// 后台解析工作线程数：至少 2 个，避免单线程队列卡住后续种子；最多 8 个控制内存峰值。
pub fn parse_worker_count() -> usize {
    static WORKERS: LazyLock<usize> = LazyLock::new(|| {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
    });
    *WORKERS
}

/// 大种子内部文件列表并行解析时的线程数。
pub fn file_parallelism(worker_count: usize) -> usize {
    worker_count.clamp(2, 4)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFileEntry {
    pub path: String,
    pub size: u64,
    pub padding: bool,
}

/// 从 `.torrent` 字节解析出的元数据摘要，用于入队前的快速校验与去重判断。
#[derive(Debug, Clone)]
pub struct ParsedTorrent {
    pub info_hash: String,
    pub name: Option<String>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub is_multi_file: bool,
    pub files: Vec<ParsedFileEntry>,
    /// 本次文件列表实际使用的解析线程数（1 表示文件数较少或线程创建失败时串行解析）。
    pub file_parse_threads: usize,
}

/// 校验 `.torrent` 文件路径的扩展名、文件类型与大小上限，返回文件名和字节数。
/// 只读取元数据，不读取种子内容，适合在批量选择多个种子时快速校验。
pub fn validate_torrent_file(path: &Path) -> Result<(String, u64), String> {
    let is_torrent = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("torrent"));
    if !is_torrent {
        return Err("请选择 .torrent 格式的种子文件".to_string());
    }
    let meta = fs::metadata(path).map_err(|err| format!("无法读取种子文件：{err}"))?;
    if !meta.is_file() {
        return Err("所选路径不是文件".to_string());
    }
    if meta.len() > MAX_TORRENT_FILE_BYTES {
        return Err("种子文件过大（超过 32 MB），无法添加".to_string());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("未命名.torrent")
        .to_string();
    Ok((name, meta.len()))
}

/// 从磁盘读取并校验 `.torrent` 文件路径；错误信息直接面向界面展示。
pub fn read_torrent_file(path: &Path) -> Result<(String, Vec<u8>), String> {
    let (name, _) = validate_torrent_file(path)?;
    let bytes = fs::read(path).map_err(|err| format!("读取种子文件失败：{err}"))?;
    Ok((name, bytes))
}

/// 解析 `.torrent` 字节：校验元数据并返回完整文件列表。
///
/// 这个函数本身是阻塞的，只应在后台解析线程或阻塞线程池中调用。
pub fn parse_torrent_bytes(bytes: &[u8]) -> Result<ParsedTorrent> {
    if bytes.is_empty() {
        bail!("种子文件为空");
    }

    let meta = torrent_from_bytes(bytes)
        .map_err(|err| anyhow!("不是有效的 .torrent 文件：{err}"))?;
    let info_hash = meta.info_hash.as_string();
    let validated = meta
        .info
        .data
        .validate()
        .map_err(|err| anyhow!("种子文件内容无效：{err}"))?;
    let name = validated
        .name()
        .map(|name| name.into_owned())
        .filter(|name| !name.is_empty());

    // 收集文件详情后，按文件数量决定串行或并行转换文件路径。
    let details: Vec<FileDetails<'_, ByteBuf<'_>>> = validated.iter_file_details().collect();
    let is_multi_file = details.len() > 1;
    let total_bytes = details.iter().map(|file| file.len).sum();
    let (files, build_threads) = build_file_entries(&details);
    let file_parse_threads = if details.len() >= PARALLEL_FILE_THRESHOLD {
        build_threads
    } else {
        1
    };

    Ok(ParsedTorrent {
        info_hash,
        name,
        file_count: files.len(),
        total_bytes,
        is_multi_file,
        files,
        file_parse_threads,
    })
}

fn file_entry(details: &FileDetails<'_, ByteBuf<'_>>) -> ParsedFileEntry {
    ParsedFileEntry {
        path: details.filename.to_string().replace('\\', "/"),
        size: details.len,
        padding: details.attrs().padding,
    }
}

fn build_file_entries(
    details: &[FileDetails<'_, ByteBuf<'_>>],
) -> (Vec<ParsedFileEntry>, usize) {
    if details.len() < PARALLEL_FILE_THRESHOLD {
        return (details.iter().map(file_entry).collect(), 1);
    }

    let threads = file_parallelism(parse_worker_count()).min(details.len());
    let chunk_size = details.len().div_ceil(threads);
    let chunk_count = details.len().div_ceil(chunk_size);
    let mut ordered: Vec<Option<Vec<ParsedFileEntry>>> = (0..chunk_count).map(|_| None).collect();
    let mut spawned_threads = 0usize;

    thread::scope(|scope| {
        let mut handles = Vec::new();
        for (idx, chunk) in details.chunks(chunk_size).enumerate() {
            if idx + 1 == chunk_count {
                // 最后一块在当前线程完成，避免无意义的线程切换。
                ordered[idx] = Some(chunk.iter().map(file_entry).collect());
                continue;
            }
            match thread::Builder::new()
                .name(format!("bt-wind-fileparse-{idx}"))
                .spawn_scoped(scope, move || {
                    chunk.iter().map(file_entry).collect::<Vec<ParsedFileEntry>>()
                }) {
                Ok(handle) => {
                    spawned_threads += 1;
                    handles.push((idx, handle));
                }
                Err(_) => {
                    // 线程创建失败时退回当前线程解析该块，保证任何情况下都不丢文件。
                    ordered[idx] = Some(chunk.iter().map(file_entry).collect());
                }
            }
        }
        for (idx, handle) in handles {
            if let Ok(entries) = handle.join() {
                ordered[idx] = Some(entries);
            }
        }
    });

    if spawned_threads == 0 || ordered.iter().any(Option::is_none) {
        return (details.iter().map(file_entry).collect(), 1);
    }
    (
        ordered.into_iter().flatten().flatten().collect(),
        1 + spawned_threads,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bencode_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(bytes.len().to_string().as_bytes());
        out.push(b':');
        out.extend_from_slice(bytes);
    }

    fn bencode_int(out: &mut Vec<u8>, value: u64) {
        out.push(b'i');
        out.extend_from_slice(value.to_string().as_bytes());
        out.push(b'e');
    }

    fn single_file_torrent(name: &str, size: u64) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(b'd');
        bencode_bytes(&mut out, b"info");
        out.push(b'd');
        bencode_bytes(&mut out, b"length");
        bencode_int(&mut out, size);
        bencode_bytes(&mut out, b"name");
        bencode_bytes(&mut out, name.as_bytes());
        bencode_bytes(&mut out, b"piece length");
        bencode_int(&mut out, 16_384);
        bencode_bytes(&mut out, b"pieces");
        bencode_bytes(&mut out, &[0x11; 20]);
        out.push(b'e');
        out.push(b'e');
        out
    }

    fn multi_file_torrent(file_count: usize) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(b'd');
        bencode_bytes(&mut out, b"info");
        out.push(b'd');
        bencode_bytes(&mut out, b"files");
        out.push(b'l');
        for idx in 0..file_count {
            out.push(b'd');
            bencode_bytes(&mut out, b"length");
            bencode_int(&mut out, 16);
            bencode_bytes(&mut out, b"path");
            out.push(b'l');
            bencode_bytes(&mut out, b"dir");
            bencode_bytes(&mut out, format!("file-{idx:05}.bin").as_bytes());
            out.push(b'e');
            out.push(b'e');
        }
        out.push(b'e');
        bencode_bytes(&mut out, b"name");
        bencode_bytes(&mut out, b"many-files");
        bencode_bytes(&mut out, b"piece length");
        bencode_int(&mut out, 16_384);
        bencode_bytes(&mut out, b"pieces");
        let pieces_len = (file_count * 16).div_ceil(16_384).max(1);
        bencode_bytes(&mut out, &vec![0x22; pieces_len * 20]);
        out.push(b'e');
        out.push(b'e');
        out
    }

    #[test]
    fn parses_single_file_torrent() {
        let parsed = parse_torrent_bytes(&single_file_torrent("hello.bin", 4096)).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("hello.bin"));
        assert_eq!(parsed.file_count, 1);
        assert_eq!(parsed.total_bytes, 4096);
        assert!(!parsed.is_multi_file);
        assert_eq!(parsed.files[0].path, "hello.bin");
        assert!(!parsed.files[0].padding);
        assert_eq!(parsed.file_parse_threads, 1);
        assert_eq!(parsed.info_hash.len(), 40);
    }

    #[test]
    fn parses_large_file_list_in_parallel_preserving_order() {
        let count = PARALLEL_FILE_THRESHOLD * 3 + 7;
        let bytes = multi_file_torrent(count);
        let parsed = parse_torrent_bytes(&bytes).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("many-files"));
        assert_eq!(parsed.file_count, count);
        assert_eq!(parsed.total_bytes, count as u64 * 16);
        assert!(parsed.is_multi_file);
        assert!(parsed.file_parse_threads >= 2);
        assert_eq!(parsed.files.len(), count);
        for (idx, file) in parsed.files.iter().enumerate() {
            assert_eq!(file.path, format!("dir/file-{idx:05}.bin"));
            assert_eq!(file.size, 16);
            assert!(!file.padding);
        }
    }

    #[test]
    fn rejects_empty_and_invalid_torrent_bytes() {
        assert!(parse_torrent_bytes(&[]).unwrap_err().to_string().contains("种子文件为空"));
        let err = parse_torrent_bytes(b"not a torrent").unwrap_err().to_string();
        assert!(err.contains("不是有效的 .torrent 文件"), "unexpected error: {err}");
    }

    #[test]
    fn validate_torrent_file_reports_name_size_and_errors() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("torrent-queue-validate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let wrong = root.join("seed.txt");
        fs::write(&wrong, b"x").unwrap();
        assert!(validate_torrent_file(&wrong).unwrap_err().contains(".torrent"));
        assert!(validate_torrent_file(&root.join("missing.torrent"))
            .unwrap_err()
            .contains("无法读取种子文件"));

        let dir_torrent = root.join("folder.torrent");
        fs::create_dir_all(&dir_torrent).unwrap();
        assert!(validate_torrent_file(&dir_torrent).unwrap_err().contains("不是文件"));

        let ok = root.join("ok.torrent");
        fs::write(&ok, b"data").unwrap();
        assert_eq!(validate_torrent_file(&ok).unwrap(), ("ok.torrent".to_string(), 4));

        let huge = root.join("huge.torrent");
        let file = fs::File::create(&huge).unwrap();
        file.set_len(MAX_TORRENT_FILE_BYTES + 1).unwrap();
        assert!(validate_torrent_file(&huge).unwrap_err().contains("超过 32 MB"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_torrent_file_enforces_extension_and_size() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("torrent-queue-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let wrong = root.join("seed.txt");
        fs::write(&wrong, b"x").unwrap();
        assert!(read_torrent_file(&wrong).unwrap_err().contains(".torrent"));
        let ok = root.join("ok.torrent");
        fs::write(&ok, b"data").unwrap();
        let (name, bytes) = read_torrent_file(&ok).unwrap();
        assert_eq!(name, "ok.torrent");
        assert_eq!(bytes, b"data");
        let _ = fs::remove_dir_all(&root);
    }
}