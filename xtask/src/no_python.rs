//! Offline scanner that prevents Python runtime calls from returning after the
//! v1.0 cutover. Historical snippets are permitted only in balanced markers.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::Path;

const HISTORY_START: &str = "<!-- no-python:allow-history:start -->";
const HISTORY_END: &str = "<!-- no-python:allow-history:end -->";
const DETECTOR_SOURCES: &[&str] = &["xtask/src/no_python.rs", "xtask/tests/no_python.rs"];
const SCANNED_DIRECTORIES: &[&str] = &[
    "crates",
    "src-tauri",
    "xtask",
    "scripts",
    "tools",
    ".github",
];
const SKIPPED_DIRECTORIES: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    ".pytest_cache",
    ".ruff_cache",
    "__pycache__",
    "dist",
    "build",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub path: String,
    pub line: usize,
    pub message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}: {}", self.path, self.line, self.message)
    }
}

fn normalized_relative(root: &Path, path: &Path) -> Result<String, String> {
    path.strip_prefix(root)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .map_err(|error| format!("无法计算相对路径：{error}"))
}

fn should_scan(relative: &str) -> bool {
    if relative.starts_with("docs/superpowers/") || DETECTOR_SOURCES.contains(&relative) {
        return false;
    }
    if relative
        .split('/')
        .any(|component| SKIPPED_DIRECTORIES.contains(&component))
    {
        return false;
    }
    let first = relative.split('/').next().unwrap_or_default();
    if SCANNED_DIRECTORIES.contains(&first) {
        return true;
    }
    relative.ends_with(".md") || (relative.starts_with("docs/") && relative.ends_with(".sh"))
}

fn collect_files(
    root: &Path,
    current: &Path,
    output: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| format!("无法读取 {}: {error}", current.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}: {error}", current.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if SKIPPED_DIRECTORIES.contains(&name.as_ref()) {
                continue;
            }
            collect_files(root, &path, output)?;
        } else if path.is_file() {
            let relative = normalized_relative(root, &path)?;
            if should_scan(&relative) {
                output.push((relative, path));
            }
        }
    }
    Ok(())
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn contains_python_command(line: &str) -> bool {
    let bytes = line.as_bytes();
    let needle = b"python";
    let mut index = 0usize;
    while index + needle.len() <= bytes.len() {
        if &bytes[index..index + needle.len()] != needle {
            index += 1;
            continue;
        }
        let boundary_before = index == 0 || !is_word(bytes[index - 1]);
        if !boundary_before {
            index += 1;
            continue;
        }
        let mut after = index + needle.len();
        while after < bytes.len() && (bytes[after].is_ascii_digit() || bytes[after] == b'w') {
            after += 1;
        }
        if after == bytes.len() || !is_word(bytes[after]) {
            return true;
        }
        index += 1;
    }
    false
}

fn line_findings(line: &str) -> BTreeSet<&'static str> {
    let mut findings = BTreeSet::new();
    if line.to_ascii_lowercase().contains("pyinstaller") {
        findings.insert("PyInstaller reference");
    }
    if line.contains("scan.py") {
        findings.insert("scan.py reference");
    }
    if contains_python_command(line) {
        findings.insert("python command or runtime");
    }
    findings
}

pub fn scan(root: &Path) -> Result<Vec<Finding>, String> {
    let mut candidates = Vec::new();
    collect_files(root, root, &mut candidates)?;
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    let mut findings = Vec::new();
    for (relative, path) in candidates {
        let bytes =
            fs::read(&path).map_err(|error| format!("无法读取 {}: {error}", path.display()))?;
        if bytes[..bytes.len().min(8000)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let mut in_history = false;
        let mut line_count = 0usize;
        for (line_index, line) in text.lines().enumerate() {
            let line_number = line_index + 1;
            line_count = line_number;
            let trimmed = line.trim();
            if trimmed == HISTORY_START {
                if in_history {
                    findings.push(Finding {
                        path: relative.clone(),
                        line: line_number,
                        message: "nested no-python history marker".to_string(),
                    });
                } else {
                    in_history = true;
                }
                continue;
            }
            if trimmed == HISTORY_END {
                if in_history {
                    in_history = false;
                } else {
                    findings.push(Finding {
                        path: relative.clone(),
                        line: line_number,
                        message: "no-python history end marker without start".to_string(),
                    });
                }
                continue;
            }
            if in_history {
                continue;
            }
            for reason in line_findings(line) {
                findings.push(Finding {
                    path: relative.clone(),
                    line: line_number,
                    message: reason.to_string(),
                });
            }
        }
        if in_history {
            findings.push(Finding {
                path: relative,
                line: line_count.max(1),
                message: "unclosed no-python history marker".to_string(),
            });
        }
    }
    Ok(findings)
}

pub fn run(root: &Path) -> Result<(), String> {
    let findings = scan(root)?;
    if findings.is_empty() {
        println!("未发现可执行 Python 运行时依赖");
        Ok(())
    } else {
        let details: Vec<String> = findings.iter().map(ToString::to_string).collect();
        Err(format!(
            "发现 Python 运行时依赖：\n  {}",
            details.join("\n  ")
        ))
    }
}
