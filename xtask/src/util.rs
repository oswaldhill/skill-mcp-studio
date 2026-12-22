//! Shared read-only helpers for hashing, temporary workspaces, date parsing,
//! platform naming and release artifact scanning.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Result<Self, String> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("系统时间早于 UNIX epoch：{error}"))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "sms-xtask-{label}-{}-{nanos}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|error| format!("无法创建临时目录 {}：{error}", path.display()))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    crate::privacy::sha256_hex(bytes)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    Ok(sha256_bytes(&bytes))
}

pub fn collect_tree(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    fn visit(
        base: &Path,
        current: &Path,
        output: &mut BTreeMap<String, Vec<u8>>,
    ) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(current)
            .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .map_err(|error| format!("无法计算相对路径：{error}"))?
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("无法读取 {} 元数据：{error}", path.display()))?;
            if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path)
                    .map_err(|error| format!("无法读取符号链接 {}：{error}", path.display()))?;
                let mut encoded = b"symlink:".to_vec();
                encoded.extend_from_slice(target.to_string_lossy().as_bytes());
                output.insert(relative, encoded);
            } else if metadata.is_dir() {
                output.insert(format!("{relative}/"), Vec::new());
                visit(base, &path, output)?;
            } else if metadata.is_file() {
                let bytes = fs::read(&path)
                    .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
                let mut encoded = b"file:".to_vec();
                encoded.extend_from_slice(&bytes);
                output.insert(relative, encoded);
            }
        }
        Ok(())
    }

    let mut output = BTreeMap::new();
    visit(root, root, &mut output)?;
    Ok(output)
}

pub fn sha256_tree(root: &Path) -> Result<String, String> {
    let tree = collect_tree(root)?;
    let mut material = Vec::new();
    for (path, bytes) in tree {
        material.extend_from_slice(path.as_bytes());
        material.push(0);
        material.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        material.extend_from_slice(&bytes);
    }
    Ok(sha256_bytes(&material))
}

pub fn copy_dir_all(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| format!("无法读取 {}：{error}", source.display()))?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(source)
            .map_err(|error| format!("无法读取符号链接 {}：{error}", source.display()))?;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
        }
        return create_symlink(&target, destination);
    }
    if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
        }
        fs::copy(source, destination).map_err(|error| {
            format!(
                "无法复制 {} 到 {}：{error}",
                source.display(),
                destination.display()
            )
        })?;
        return Ok(());
    }
    fs::create_dir_all(destination)
        .map_err(|error| format!("无法创建 {}：{error}", destination.display()))?;
    let mut entries: Vec<_> = fs::read_dir(source)
        .map_err(|error| format!("无法读取 {}：{error}", source.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", source.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        copy_dir_all(&entry.path(), &destination.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn create_symlink(target: &Path, link: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link).map_err(|error| {
        format!(
            "无法创建符号链接 {} -> {}：{error}",
            link.display(),
            target.display()
        )
    })
}

#[cfg(windows)]
pub fn create_symlink(target: &Path, link: &Path) -> Result<(), String> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
    .map_err(|error| {
        format!(
            "无法创建符号链接 {} -> {}：{error}",
            link.display(),
            target.display()
        )
    })
}

pub fn safe_relative(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.starts_with('\\') {
        return false;
    }
    let normalized = path.replace('\\', "/");
    let candidate = Path::new(&normalized);
    !candidate.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

pub fn normalize_relative(root: &Path, path: &Path) -> Result<String, String> {
    path.strip_prefix(root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .map_err(|error| format!("无法计算相对路径：{error}"))
}

pub fn set_mtime(path: &Path, unix_secs: u64) -> Result<(), String> {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|error| format!("无法打开 {} 设置时间：{error}", path.display()))?;
    let time = UNIX_EPOCH + std::time::Duration::from_secs(unix_secs);
    file.set_modified(time)
        .map_err(|error| format!("无法设置 {} 时间：{error}", path.display()))
}

pub fn file_modified(path: &Path) -> Result<SystemTime, String> {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .map_err(|error| format!("无法读取 {} 修改时间：{error}", path.display()))
}

pub fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn is_hex64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn parse_iso8601_utc(value: &str) -> Result<i64, String> {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return Err(format!(
            "时间戳必须为 YYYY-MM-DDTHH:MM:SSZ 格式，收到 {value:?}"
        ));
    }
    let digits = |start: usize, end: usize| -> Result<i32, String> {
        if !bytes[start..end].iter().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("时间戳包含非数字字段：{value:?}"));
        }
        std::str::from_utf8(&bytes[start..end])
            .ok()
            .and_then(|part| part.parse::<i32>().ok())
            .ok_or_else(|| format!("无法解析时间戳：{value:?}"))
    };
    let year = digits(0, 4)?;
    let month = digits(5, 7)?;
    let day = digits(8, 10)?;
    let hour = digits(11, 13)?;
    let minute = digits(14, 16)?;
    let second = digits(17, 19)?;
    if year < 1970 || !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 59 {
        return Err(format!("时间戳字段越界：{value:?}"));
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if day < 1 || day > days_in_month {
        return Err(format!("时间戳日期无效：{value:?}"));
    }
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Ok(i64::from(days) * 86_400
        + i64::from(hour) * 3600
        + i64::from(minute) * 60
        + i64::from(second))
}

pub fn detect_platform() -> Result<&'static str, String> {
    platform_for(std::env::consts::OS, std::env::consts::ARCH)
}

pub fn platform_for(os: &str, arch: &str) -> Result<&'static str, String> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("macos-arm64"),
        ("linux", "x86_64") => Ok("linux-x64"),
        ("windows", "x86_64") => Ok("windows-x64"),
        _ => Err(format!("不支持的平台 {os}/{arch}")),
    }
}

pub fn canonical_platform(value: &str) -> Result<&'static str, String> {
    match value {
        "macos-arm64" => Ok("macos-arm64"),
        "linux-x64" => Ok("linux-x64"),
        "windows-x64" => Ok("windows-x64"),
        _ => Err(format!(
            "非法平台 {value:?}，必须为 macos-arm64、linux-x64 或 windows-x64"
        )),
    }
}

pub fn checksum_suffixes(platform: &str) -> Result<&'static [&'static str], String> {
    match canonical_platform(platform)? {
        "macos-arm64" => Ok(&["macos-arm64", "macos"]),
        "linux-x64" => Ok(&["linux-x64", "linux"]),
        "windows-x64" => Ok(&["windows-x64", "windows"]),
        _ => unreachable!(),
    }
}

pub fn forbidden_needles() -> Vec<(String, Vec<u8>)> {
    let py_runtime = ["py", "thon"].concat();
    vec![
        (
            "打包器标记".to_string(),
            ["pyinst", "aller"].concat().into_bytes(),
        ),
        (
            "旧入口标记".to_string(),
            ["sc", "an", ".", "py"].concat().into_bytes(),
        ),
        (
            "运行时库标记".to_string(),
            ["lib", &py_runtime].concat().into_bytes(),
        ),
        (
            "运行时版本标记".to_string(),
            [py_runtime.as_str(), "3"].concat().into_bytes(),
        ),
        (
            "运行时可执行文件标记".to_string(),
            [py_runtime.as_str(), ".exe"].concat().into_bytes(),
        ),
        (
            "虚拟环境标记".to_string(),
            [py_runtime.as_str(), "venv.cfg"].concat().into_bytes(),
        ),
    ]
}

fn ascii_lower(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(u8::to_ascii_lowercase).collect()
}

pub fn scan_bytes_for_forbidden(bytes: &[u8], label: &str) -> Vec<String> {
    let lowered = ascii_lower(bytes);
    let mut findings = Vec::new();
    for (kind, needle) in forbidden_needles() {
        let needle = ascii_lower(&needle);
        if lowered.windows(needle.len()).any(|window| window == needle) {
            findings.push(format!("{label}: 发现禁止的{kind}"));
        }
    }
    let py_word = ascii_lower(["py", "thon"].concat().as_bytes());
    for index in 0..lowered.len().saturating_sub(py_word.len()) {
        if lowered[index..index + py_word.len()] != py_word {
            continue;
        }
        let before_ok = index == 0
            || matches!(
                lowered[index - 1],
                b'/' | b'\\' | 0 | b' ' | b'\t' | b'\n' | b'\r'
            );
        let after = index + py_word.len();
        let after_byte = lowered.get(after).copied().unwrap_or(0);
        let command_like = matches!(
            after_byte,
            b' ' | b'\t' | b'-' | b'/' | b'\\' | 0 | b'\n' | b'\r'
        );
        if before_ok
            && command_like
            && lowered
                .get(after..after + 2)
                .is_some_and(|pair| pair == b" -" || pair == b"/" || pair == b"\\")
        {
            findings.push(format!("{label}: 发现禁止的命令行解释器调用"));
            break;
        }
    }
    findings
}

pub fn scan_file_for_forbidden(path: &Path, label: &str) -> Result<Vec<String>, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("无法读取 {} 元数据：{error}", path.display()))?;
    if metadata.len() > 256 * 1024 * 1024 {
        return Err(format!("{} 过大，拒绝一次性审计", path.display()));
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    Ok(scan_bytes_for_forbidden(&bytes, label))
}

pub fn scan_tree_for_forbidden(root: &Path) -> Result<Vec<String>, String> {
    fn visit(root: &Path, current: &Path, output: &mut Vec<String>) -> Result<(), String> {
        let mut entries: Vec<_> = fs::read_dir(current)
            .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let relative = normalize_relative(root, &path)?;
            output.extend(scan_bytes_for_forbidden(relative.as_bytes(), &relative));
            let metadata = fs::symlink_metadata(&path)
                .map_err(|error| format!("无法读取 {} 元数据：{error}", path.display()))?;
            if metadata.file_type().is_symlink() {
                let target = fs::read_link(&path)
                    .map_err(|error| format!("无法读取符号链接 {}：{error}", path.display()))?;
                output.extend(scan_bytes_for_forbidden(
                    target.to_string_lossy().as_bytes(),
                    &relative,
                ));
            } else if metadata.is_dir() {
                visit(root, &path, output)?;
            } else if metadata.is_file() {
                output.extend(scan_file_for_forbidden(&path, &relative)?);
            }
        }
        Ok(())
    }
    let mut output = Vec::new();
    visit(root, root, &mut output)?;
    Ok(output)
}

pub fn dir_size(root: &Path) -> Result<u64, String> {
    fn visit(current: &Path, total: &mut u64) -> Result<(), String> {
        let metadata = fs::symlink_metadata(current)
            .map_err(|error| format!("无法读取 {} 元数据：{error}", current.display()))?;
        if metadata.file_type().is_symlink() {
            return Ok(());
        }
        if metadata.is_file() {
            *total = total.saturating_add(metadata.len());
            return Ok(());
        }
        let mut entries: Vec<_> = fs::read_dir(current)
            .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            visit(&entry.path(), total)?;
        }
        Ok(())
    }
    let mut total = 0u64;
    visit(root, &mut total)?;
    Ok(total)
}

pub fn write_file(path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
    }
    let mut file =
        File::create(path).map_err(|error| format!("无法创建 {}：{error}", path.display()))?;
    file.write_all(bytes.as_ref())
        .map_err(|error| format!("无法写入 {}：{error}", path.display()))
}
