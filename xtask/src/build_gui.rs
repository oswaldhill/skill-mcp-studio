//! Build `gui/dist` from the single-file dashboard source.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SCRIPT_OPEN: &str = "<script>";
pub const SCRIPT_CLOSE: &str = "</script>";
pub const SCRIPT_TAG: &str = r#"<script src="app.js" defer></script>"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSummary {
    pub files: Vec<String>,
}

struct Artifact {
    relative: PathBuf,
    bytes: Vec<u8>,
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn split_dashboard_html(html: &str) -> Result<(String, String), String> {
    let normalized = normalize_newlines(html);
    let open = normalized
        .find(SCRIPT_OPEN)
        .ok_or_else(|| "gui/dashboard.html 缺少内联 <script> 区块".to_string())?;
    let close = normalized
        .rfind(SCRIPT_CLOSE)
        .ok_or_else(|| "gui/dashboard.html 缺少 </script> 结束标签".to_string())?;
    let body_start = open + SCRIPT_OPEN.len();
    if close < body_start {
        return Err("gui/dashboard.html 的脚本区块顺序无效".to_string());
    }
    let body = normalized[body_start..close].to_string();
    let dist_html = format!(
        "{}{}{}",
        &normalized[..open],
        SCRIPT_TAG,
        &normalized[close + SCRIPT_CLOSE.len()..]
    );
    Ok((dist_html, body))
}

fn is_reference_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

fn quotation_candidates(html: &str, attribute: &str) -> Vec<String> {
    let bytes = html.as_bytes();
    let key = attribute.as_bytes();
    let mut output = Vec::new();
    let mut index = 0usize;
    while index + key.len() <= bytes.len() {
        if &bytes[index..index + key.len()] != key {
            index += 1;
            continue;
        }
        let before_ok = index == 0 || !is_reference_char(bytes[index - 1]);
        if !before_ok {
            index += 1;
            continue;
        }
        let mut cursor = index + key.len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'=' {
            index += 1;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor >= bytes.len() || !matches!(bytes[cursor], b'\'' | b'"') {
            index += 1;
            continue;
        }
        let quote = bytes[cursor];
        let start = cursor + 1;
        let Some(relative_end) = bytes[start..].iter().position(|byte| *byte == quote) else {
            break;
        };
        let end = start + relative_end;
        if let Ok(value) = std::str::from_utf8(&bytes[start..end]) {
            output.push(value.to_string());
        }
        index = end + 1;
    }
    output
}

fn css_url_candidates(html: &str) -> Vec<String> {
    let bytes = html.as_bytes();
    let needle = b"url(";
    let mut output = Vec::new();
    let mut index = 0usize;
    while index + needle.len() <= bytes.len() {
        if &bytes[index..index + needle.len()] != needle {
            index += 1;
            continue;
        }
        let mut cursor = index + needle.len();
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let quote = if cursor < bytes.len() && matches!(bytes[cursor], b'\'' | b'"') {
            let quote = bytes[cursor];
            cursor += 1;
            Some(quote)
        } else {
            None
        };
        let start = cursor;
        if let Some(quote) = quote {
            if let Some(relative_end) = bytes[start..].iter().position(|byte| *byte == quote) {
                let end = start + relative_end;
                if let Ok(value) = std::str::from_utf8(&bytes[start..end]) {
                    output.push(value.trim().to_string());
                }
                index = end + 1;
                continue;
            }
        } else if let Some(relative_end) = bytes[start..].iter().position(|byte| *byte == b')') {
            let end = start + relative_end;
            if let Ok(value) = std::str::from_utf8(&bytes[start..end]) {
                output.push(value.trim().to_string());
            }
            index = end + 1;
            continue;
        }
        index += 1;
    }
    output
}

pub fn referenced_assets(html: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut output = Vec::new();
    for raw in quotation_candidates(html, "src")
        .into_iter()
        .chain(quotation_candidates(html, "href"))
        .chain(css_url_candidates(html))
    {
        if raw.contains("${") || raw.contains("{{") {
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        if lower.starts_with("data:")
            || lower.starts_with("blob:")
            || raw.starts_with('#')
            || lower.starts_with("http://")
            || lower.starts_with("https://")
            || raw.starts_with("//")
            || raw.starts_with('/')
        {
            continue;
        }
        let path = raw
            .split('?')
            .next()
            .unwrap_or("")
            .split('#')
            .next()
            .unwrap_or("");
        if path.is_empty() {
            continue;
        }
        if seen.insert(path.to_string()) {
            output.push(path.to_string());
        }
    }
    output
}

fn collect_assets(root: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let assets_root = root.join("gui").join("assets");
    if !assets_root.is_dir() {
        return Err(format!("缺少 GUI 静态资源目录：{}", assets_root.display()));
    }
    let mut output = Vec::new();
    collect_assets_recursive(&assets_root, Path::new("assets"), &mut output)?;
    output.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(output)
}

fn collect_assets_recursive(
    directory: &Path,
    relative: &Path,
    output: &mut Vec<(PathBuf, Vec<u8>)>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}: {error}", directory.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}: {error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let child_relative = relative.join(entry.file_name());
        if path.is_dir() {
            collect_assets_recursive(&path, &child_relative, output)?;
        } else if path.is_file() {
            let bytes = fs::read(&path)
                .map_err(|error| format!("无法读取资源 {}: {error}", path.display()))?;
            output.push((child_relative, bytes));
        }
    }
    Ok(())
}

fn normalized_reference(reference: &str) -> Result<PathBuf, String> {
    let normalized = reference.replace('\\', "/");
    let path = PathBuf::from(&normalized);
    if path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(format!("页面引用不允许越出 dist：{reference}"));
    }
    Ok(path)
}

fn build_artifacts(root: &Path) -> Result<Vec<Artifact>, String> {
    let dashboard_path = root.join("gui").join("dashboard.html");
    let dashboard_source = fs::read_to_string(&dashboard_path)
        .map_err(|error| format!("无法读取 {}: {error}", dashboard_path.display()))?;
    let (dashboard_dist, app_js) = split_dashboard_html(&dashboard_source)?;

    let popover_path = root.join("gui").join("popover.html");
    let popover = fs::read(&popover_path)
        .map_err(|error| format!("无法读取 {}: {error}", popover_path.display()))?;
    let popover_refs = referenced_assets(&String::from_utf8_lossy(&popover));

    let mut artifacts = vec![
        Artifact {
            relative: PathBuf::from("dashboard.html"),
            bytes: dashboard_dist.as_bytes().to_vec(),
        },
        Artifact {
            relative: PathBuf::from("app.js"),
            bytes: app_js.into_bytes(),
        },
        Artifact {
            relative: PathBuf::from("popover.html"),
            bytes: popover,
        },
    ];
    for (relative, bytes) in collect_assets(root)? {
        artifacts.push(Artifact { relative, bytes });
    }
    artifacts.sort_by(|left, right| left.relative.cmp(&right.relative));

    let available: BTreeSet<PathBuf> = artifacts
        .iter()
        .map(|artifact| artifact.relative.clone())
        .collect();
    let mut references = referenced_assets(&dashboard_dist);
    references.extend(popover_refs);
    references.sort();
    references.dedup();
    let missing: Vec<String> = references
        .into_iter()
        .filter_map(|reference| match normalized_reference(&reference) {
            Ok(path) if available.contains(&path) => None,
            Ok(_) | Err(_) => Some(reference),
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "GUI 页面引用的静态资源不存在：{}",
            missing.join(", ")
        ));
    }
    Ok(artifacts)
}

fn summary(artifacts: &[Artifact]) -> BuildSummary {
    BuildSummary {
        files: artifacts
            .iter()
            .map(|artifact| artifact.relative.to_string_lossy().replace('\\', "/"))
            .collect(),
    }
}

pub fn build(root: &Path) -> Result<BuildSummary, String> {
    let artifacts = build_artifacts(root)?;
    let dist = root.join("gui").join("dist");
    for artifact in &artifacts {
        let destination = dist.join(&artifact.relative);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建 {}: {error}", parent.display()))?;
        }
        fs::write(&destination, &artifact.bytes)
            .map_err(|error| format!("无法写入 {}: {error}", destination.display()))?;
    }
    Ok(summary(&artifacts))
}

pub fn check(root: &Path) -> Result<(), String> {
    let artifacts = build_artifacts(root)?;
    let dist = root.join("gui").join("dist");
    let mut differences = Vec::new();
    for artifact in &artifacts {
        let destination = dist.join(&artifact.relative);
        match fs::read(&destination) {
            Ok(actual) if actual == artifact.bytes => {}
            Ok(_) => differences.push(format!("内容不同步: {}", artifact.relative.display())),
            Err(_) => differences.push(format!("产物缺失: {}", artifact.relative.display())),
        }
    }
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "gui/dist 与源文件不同步（{}）；请运行 `cargo xtask build-gui`",
            differences.join("；")
        ))
    }
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    match args {
        [] => {
            let summary = build(root)?;
            println!("gui/dist 已生成（{} 个文件）", summary.files.len());
            Ok(())
        }
        [flag] if flag == "--check" => {
            check(root)?;
            println!("gui/dist 与源文件同步");
            Ok(())
        }
        _ => Err("用法: cargo xtask build-gui [--check]".to_string()),
    }
}
