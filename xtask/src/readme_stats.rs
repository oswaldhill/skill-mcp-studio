//! Compute v1.0 README statistics from Rust source, workspace metadata, tests
//! and the GUI page structure.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const STATS_OPEN: &str = "<!--stats:";
const STATS_VALUE_END: &str = "-->";
const STATS_CLOSE: &str = "<!--/stats-->";
const KNOWN_METRICS: &[&str] = &[
    "cli-options",
    "core-modules",
    "gui-pages-sidebar",
    "gui-pages-total",
    "rust-modules",
    "rust-tests",
    "test-files",
    "workspace-crates",
];

fn visit_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}: {error}", directory.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("无法遍历 {}: {error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|value| value.to_str());
            if matches!(name, Some("target" | "node_modules" | ".git")) {
                continue;
            }
            visit_files(&path, output)?;
        } else if path.is_file() {
            output.push(path);
        }
    }
    Ok(())
}

fn crate_directories(root: &Path) -> Result<Vec<PathBuf>, String> {
    let directory = root.join("crates");
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut directories: Vec<_> = fs::read_dir(&directory)
        .map_err(|error| format!("无法读取 {}: {error}", directory.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("无法遍历 {}: {error}", directory.display()))?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    directories.sort();
    Ok(directories)
}

fn rust_files_under(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    visit_files(directory, &mut files)?;
    files.retain(|path| path.extension().and_then(|value| value.to_str()) == Some("rs"));
    Ok(files)
}

fn workspace_crate_count(root: &Path) -> Result<usize, String> {
    let manifest_path = root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest_path)
        .map_err(|error| format!("无法读取 {}: {error}", manifest_path.display()))?;
    let manifest: toml::Value = toml::from_str(&text)
        .map_err(|error| format!("无法解析 {}: {error}", manifest_path.display()))?;
    let members = manifest
        .get("workspace")
        .and_then(|value| value.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "Cargo.toml 缺少 workspace.members".to_string())?;
    let mut directories = BTreeSet::new();
    for member in members {
        let member = member
            .as_str()
            .ok_or_else(|| "workspace.members 必须仅含字符串".to_string())?;
        if let Some(prefix) = member.strip_suffix("/*") {
            let base = root.join(prefix);
            if !base.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&base)
                .map_err(|error| format!("无法读取 {}: {error}", base.display()))?
            {
                let path = entry
                    .map_err(|error| format!("无法遍历 {}: {error}", base.display()))?
                    .path();
                if path.join("Cargo.toml").is_file() {
                    directories.insert(path);
                }
            }
        } else {
            let path = root.join(member);
            if path.join("Cargo.toml").is_file() {
                directories.insert(path);
            }
        }
    }
    Ok(directories.len())
}

fn rust_module_count(root: &Path) -> Result<usize, String> {
    let mut count = 0usize;
    for directory in crate_directories(root)? {
        count += rust_files_under(&directory.join("src"))?.len();
    }
    Ok(count)
}

fn test_file_count(root: &Path) -> Result<usize, String> {
    let mut count = 0usize;
    for directory in crate_directories(root)? {
        count += rust_files_under(&directory.join("tests"))?.len();
    }
    Ok(count)
}

fn is_test_attribute(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("#[test]") || trimmed.starts_with("#[tokio::test")
}

fn rust_test_count(root: &Path) -> Result<usize, String> {
    let mut count = 0usize;
    for directory in crate_directories(root)? {
        for file in rust_files_under(&directory)? {
            let text = fs::read_to_string(&file)
                .map_err(|error| format!("无法读取 {}: {error}", file.display()))?;
            count += text.lines().filter(|line| is_test_attribute(line)).count();
        }
    }
    Ok(count)
}

fn is_cli_source(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let components: Vec<&str> = relative
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect();
    if components.first() != Some(&"crates") || components.get(2) != Some(&"src") {
        return false;
    }
    let crate_name = components.get(1).copied().unwrap_or_default();
    let file_name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    crate_name == "sms-cli"
        || file_name == "cli.rs"
        || components.contains(&"cli")
        || file_name.starts_with("cli_")
        || file_name.starts_with("cli.")
}

fn extract_string_literals(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut output = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }
        if bytes[index] != b'"' {
            index += 1;
            continue;
        }
        index += 1;
        let mut literal = String::new();
        while index < bytes.len() {
            match bytes[index] {
                b'"' => {
                    index += 1;
                    break;
                }
                b'\\' if index + 1 < bytes.len() => {
                    let escaped = bytes[index + 1];
                    literal.push(match escaped {
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        other => other as char,
                    });
                    index += 2;
                }
                byte => {
                    literal.push(byte as char);
                    index += 1;
                }
            }
        }
        output.push(literal);
    }
    output
}

fn mask_rust_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        if in_string {
            output.push(bytes[index]);
            if escaped {
                escaped = false;
            } else if bytes[index] == b'\\' {
                escaped = true;
            } else if bytes[index] == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if bytes[index] == b'"' {
            in_string = true;
            output.push(b'"');
            index += 1;
        } else if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
            output.extend_from_slice(b"  ");
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                output.push(b' ');
                index += 1;
            }
        } else if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
            output.extend_from_slice(b"  ");
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                output.push(if bytes[index] == b'\n' { b'\n' } else { b' ' });
                index += 1;
            }
            if index + 1 < bytes.len() {
                output.extend_from_slice(b"  ");
                index += 2;
            }
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn extract_named_long_options(source: &str) -> Vec<String> {
    let bytes = source.as_bytes();
    let mut output = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !source.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let keyword_len = if source[index..].starts_with("long_flag") {
            Some("long_flag".len())
        } else if source[index..].starts_with("long") {
            Some("long".len())
        } else {
            None
        };
        let Some(keyword_len) = keyword_len else {
            index += 1;
            continue;
        };
        let boundary_before = index == 0 || !is_ident_char(bytes[index - 1]);
        let boundary_after =
            index + keyword_len == bytes.len() || !is_ident_char(bytes[index + keyword_len]);
        if !boundary_before || !boundary_after {
            index += 1;
            continue;
        }
        let mut cursor = index + keyword_len;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor < bytes.len() && matches!(bytes[cursor], b'=' | b'(') {
            cursor += 1;
            while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
        } else {
            index += keyword_len;
            continue;
        }
        if cursor < bytes.len() && bytes[cursor] == b'"' {
            if let Some(literal) = extract_string_literals(&source[cursor..])
                .into_iter()
                .next()
            {
                let literal = literal.trim_start_matches('-');
                if !literal.is_empty() {
                    output.push(format!("--{literal}"));
                }
            }
        }
        index += keyword_len;
    }
    output
}

fn is_flag_name(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("--") else {
        return false;
    };
    rest.len() > 1
        && rest
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn cli_option_count(root: &Path) -> Result<usize, String> {
    let mut flags = BTreeSet::new();
    let mut auto_help = BTreeSet::new();
    let manifest_path = root.join("parity").join("cli_flags.json");
    if manifest_path.is_file() {
        let text = fs::read_to_string(&manifest_path)
            .map_err(|error| format!("无法读取 {}: {error}", manifest_path.display()))?;
        let manifest: serde_json::Value = serde_json::from_str(&text)
            .map_err(|error| format!("无法解析 {}: {error}", manifest_path.display()))?;
        for flag in manifest
            .get("flags")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
        {
            flags.insert(flag.to_string());
        }
        for flag in manifest
            .get("auto_help")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            auto_help.insert(flag.to_string());
        }
    }
    for directory in crate_directories(root)? {
        for file in rust_files_under(&directory.join("src"))? {
            if !is_cli_source(root, &file) {
                continue;
            }
            let text = fs::read_to_string(&file)
                .map_err(|error| format!("无法读取 {}: {error}", file.display()))?;
            let clean = mask_rust_comments(&text);
            for literal in extract_string_literals(&clean) {
                if is_flag_name(&literal) && !auto_help.contains(&literal) {
                    flags.insert(literal);
                }
            }
            flags.extend(
                extract_named_long_options(&clean)
                    .into_iter()
                    .filter(|flag| is_flag_name(flag) && !auto_help.contains(flag)),
            );
        }
    }
    Ok(flags.len())
}

fn quoted_ids(html: &str, prefix: &str) -> BTreeSet<String> {
    let mut values = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(relative) = html[cursor..].find(prefix) {
        let start = cursor + relative + prefix.len();
        let length = html[start..]
            .bytes()
            .take_while(|byte| byte.is_ascii_lowercase())
            .count();
        if length > 0 && html.as_bytes().get(start + length) == Some(&b'"') {
            values.insert(html[start..start + length].to_string());
            cursor = start + length + 1;
        } else {
            cursor = start;
        }
    }
    values
}

fn gui_page_counts(root: &Path) -> Result<(usize, usize), String> {
    let path = root.join("gui").join("dashboard.html");
    let html = fs::read_to_string(&path)
        .map_err(|error| format!("无法读取 {}: {error}", path.display()))?;
    let sidebar = quoted_ids(&html, "data-page=\"").len();
    let total = quoted_ids(&html, "id=\"page-").len();
    Ok((sidebar, total))
}

pub fn collect_metrics(root: &Path) -> Result<BTreeMap<String, usize>, String> {
    let (sidebar, total) = gui_page_counts(root)?;
    let modules = rust_module_count(root)?;
    let mut metrics = BTreeMap::new();
    metrics.insert("cli-options".to_string(), cli_option_count(root)?);
    metrics.insert("core-modules".to_string(), modules);
    metrics.insert("gui-pages-sidebar".to_string(), sidebar);
    metrics.insert("gui-pages-total".to_string(), total);
    metrics.insert("rust-modules".to_string(), modules);
    metrics.insert("rust-tests".to_string(), rust_test_count(root)?);
    metrics.insert("test-files".to_string(), test_file_count(root)?);
    metrics.insert("workspace-crates".to_string(), workspace_crate_count(root)?);
    Ok(metrics)
}

struct Marker {
    start: usize,
    end: usize,
    name: String,
    content: String,
}

fn parse_markers(text: &str) -> Result<Vec<Marker>, String> {
    let mut markers = Vec::new();
    let mut cursor = 0usize;
    while let Some(relative) = text[cursor..].find(STATS_OPEN) {
        let start = cursor + relative;
        let name_start = start + STATS_OPEN.len();
        let name_end = text[name_start..]
            .find(STATS_VALUE_END)
            .map(|offset| name_start + offset)
            .ok_or_else(|| format!("README 统计标记未闭合：offset {start}"))?;
        let name = text[name_start..name_end].to_string();
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
        {
            return Err(format!("README 统计标记名非法：{name:?}"));
        }
        let value_start = name_end + STATS_VALUE_END.len();
        let value_end = text[value_start..]
            .find(STATS_CLOSE)
            .map(|offset| value_start + offset)
            .ok_or_else(|| format!("README 统计标记 {name} 缺少 {STATS_CLOSE}"))?;
        let end = value_end + STATS_CLOSE.len();
        markers.push(Marker {
            start,
            end,
            name,
            content: text[value_start..value_end].to_string(),
        });
        cursor = end;
    }
    Ok(markers)
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let fix = match args {
        [] => false,
        [flag] if flag == "--check" => false,
        [flag] if flag == "--fix" => true,
        _ => return Err("用法: cargo xtask sync-readme-stats [--check|--fix]".to_string()),
    };
    let readme_path = root.join("README.md");
    let text = fs::read_to_string(&readme_path)
        .map_err(|error| format!("无法读取 {}: {error}", readme_path.display()))?;
    let markers = parse_markers(&text)?;
    if markers.is_empty() {
        return Err("README 缺少 <!--stats:*--> 标记".to_string());
    }
    for marker in &markers {
        if !KNOWN_METRICS.contains(&marker.name.as_str()) {
            return Err(format!("README 有未知的统计标记：{}", marker.name));
        }
    }
    let metrics = collect_metrics(root)?;

    let mut stale = Vec::new();
    for marker in &markers {
        let expected = metrics[&marker.name].to_string();
        if marker.content.trim() != expected {
            stale.push((marker.name.as_str(), marker.content.trim(), expected));
        }
    }
    if stale.is_empty() {
        println!("README 统计与代码一致（{} 项）", metrics.len());
        return Ok(());
    }
    if !fix {
        let details: Vec<String> = stale
            .iter()
            .map(|(name, actual, expected)| format!("{name}: {actual} -> {expected}"))
            .collect();
        return Err(format!(
            "README 统计已过期（{}）；运行 `cargo xtask sync-readme-stats --fix`",
            details.join(", ")
        ));
    }

    let mut updated = text.clone();
    for marker in markers.iter().rev() {
        let value = metrics[&marker.name].to_string();
        let replacement = format!(
            "{STATS_OPEN}{}{STATS_VALUE_END}{value}{STATS_CLOSE}",
            marker.name
        );
        updated.replace_range(marker.start..marker.end, &replacement);
    }
    fs::write(&readme_path, updated)
        .map_err(|error| format!("无法写入 {}: {error}", readme_path.display()))?;
    println!("README 统计已更新（{} 处）", stale.len());
    Ok(())
}
