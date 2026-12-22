//! Offline integrity checks for parity manifests, fixtures and golden files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::util;

const REQUIRED_TOP_LEVEL: &[&str] = &[
    "module_map",
    "test_migration_map",
    "tauri_commands",
    "cli_flags",
    "cli_behavior",
    "data_paths",
    "expected_changes",
    "tool_versions",
];

const GOLDEN_FIXTURE_MAP: &[(&str, &[&str])] = &[
    ("ai", &["ai_cases"]),
    ("cli", &["cli_cases"]),
    ("config", &["config_formats"]),
    ("data", &["data_cases"]),
    ("diagnostics", &["diagnostics_cases"]),
    ("dsh", &["dsh_cases"]),
    ("mcp", &["mcp_cases", "mcp_transport"]),
    (
        "security",
        &["security_cases", "security_symlinks", "security_recovery"],
    ),
    ("skills", &["skills_cases"]),
    ("usage", &["usage_cases"]),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParitySummary {
    pub golden_count: usize,
    pub fixture_count: usize,
}

fn usage() -> String {
    "用法: cargo xtask parity".to_string()
}

pub fn parse_args(args: &[String]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--help" || flag == "-h" => Ok(true),
        _ => Err(usage()),
    }
}

fn non_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

fn validate_manifest(root: &Path, errors: &mut Vec<String>) -> usize {
    let path = root.join("fixtures/parity/manifest.json");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            errors.push(format!("无法读取 {}：{error}", path.display()));
            return 0;
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            errors.push(format!("无法解析 {}：{error}", path.display()));
            return 0;
        }
    };
    let Some(files) = value.get("files").and_then(Value::as_array) else {
        errors.push("fixtures/parity/manifest.json 缺少 files 数组".to_string());
        return 0;
    };
    let mut count = 0usize;
    let mut seen_paths = BTreeSet::new();
    for entry in files {
        let Some(relative) = entry.get("path").and_then(Value::as_str) else {
            errors.push("fixtures manifest 条目缺少 path".to_string());
            continue;
        };
        if !util::safe_relative(relative) {
            errors.push(format!("fixtures manifest 路径非法：{relative}"));
            continue;
        }
        if !seen_paths.insert(relative.to_string()) {
            errors.push(format!("fixtures manifest 重复登记路径：{relative}"));
        }
        let full = root.join("fixtures/parity").join(relative);
        if !full.is_file() {
            errors.push(format!(
                "fixtures manifest 指向不存在的路径：fixtures/parity/{relative}"
            ));
            continue;
        }
        count += 1;
        if let Some(bytes) = entry.get("bytes").and_then(Value::as_u64) {
            match fs::metadata(&full) {
                Ok(metadata) if metadata.len() == bytes => {}
                Ok(metadata) => errors.push(format!(
                    "fixture 大小与 manifest 不一致：{relative}（实际 {}，期望 {bytes}）",
                    metadata.len()
                )),
                Err(error) => errors.push(format!("无法读取 {relative} 元数据：{error}")),
            }
        }
        if let Some(expected_hash) = entry.get("sha256").and_then(Value::as_str) {
            match util::sha256_file(&full) {
                Ok(actual) if actual == expected_hash => {}
                Ok(actual) => errors.push(format!(
                    "fixture 哈希与 manifest 不一致：{relative}（实际 {actual}）"
                )),
                Err(error) => errors.push(error),
            }
        }
    }
    count
}

fn collect_relative_files(
    base: &Path,
    current: &Path,
    output: &mut Vec<String>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_relative_files(base, &path, output)?;
        } else if path.is_file() {
            output.push(util::normalize_relative(base, &path)?);
        }
    }
    Ok(())
}

fn validate_gui_fixtures(root: &Path, errors: &mut Vec<String>) -> usize {
    let directory = root.join("fixtures/parity/gui");
    if !directory.is_dir() {
        errors.push("缺少 fixtures/parity/gui 目录".to_string());
        return 0;
    }
    let metadata_path = directory.join("metadata.json");
    let text = match fs::read_to_string(&metadata_path) {
        Ok(text) => text,
        Err(error) => {
            errors.push(format!("无法读取 {}：{error}", metadata_path.display()));
            return 0;
        }
    };
    let metadata: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            errors.push(format!("无法解析 {}：{error}", metadata_path.display()));
            return 0;
        }
    };
    if metadata.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("fixtures/parity/gui/metadata.json schema_version 必须为 1".to_string());
    }
    if metadata
        .get("source_script")
        .and_then(Value::as_str)
        .is_none_or(|value| value.trim().is_empty())
    {
        errors.push("fixtures/parity/gui/metadata.json 缺少 source_script".to_string());
    }
    let Some(files) = metadata.get("files").and_then(Value::as_array) else {
        errors.push("fixtures/parity/gui/metadata.json 缺少 files 数组".to_string());
        return 0;
    };
    let mut mapped = BTreeSet::new();
    for entry in files {
        let Some(relative) = entry.get("path").and_then(Value::as_str) else {
            errors.push("GUI fixture 条目缺少 path".to_string());
            continue;
        };
        if !util::safe_relative(relative) {
            errors.push(format!("GUI fixture 路径非法：{relative}"));
            continue;
        }
        mapped.insert(relative.to_string());
        let full = directory.join(relative);
        if !full.is_file() {
            errors.push(format!(
                "GUI fixture 不存在：fixtures/parity/gui/{relative}"
            ));
            continue;
        }
        if let Some(expected_bytes) = entry.get("bytes").and_then(Value::as_u64) {
            match fs::metadata(&full) {
                Ok(metadata) if metadata.len() == expected_bytes => {}
                Ok(metadata) => errors.push(format!(
                    "GUI fixture 大小不一致：{relative}（实际 {}，期望 {expected_bytes}）",
                    metadata.len()
                )),
                Err(error) => errors.push(format!("无法读取 GUI fixture {relative}：{error}")),
            }
        }
        if let Some(expected_hash) = entry.get("sha256").and_then(Value::as_str) {
            match util::sha256_file(&full) {
                Ok(actual) if actual == expected_hash => {}
                Ok(actual) => errors.push(format!(
                    "GUI fixture 哈希不一致：{relative}（实际 {actual}）"
                )),
                Err(error) => errors.push(error),
            }
        }
    }
    for required in ["app.js", "dashboard.html", "popover.html"] {
        if !mapped.contains(required) {
            errors.push(format!("GUI fixture metadata 缺少 {required}"));
        }
    }
    let mut actual_files = Vec::new();
    if let Err(error) = collect_relative_files(&directory, &directory, &mut actual_files) {
        errors.push(error);
    } else {
        for relative in actual_files {
            if relative != "metadata.json" && !mapped.contains(&relative) {
                errors.push(format!(
                    "未映射 GUI fixture：fixtures/parity/gui/{relative}"
                ));
            }
        }
    }
    mapped.len()
}

fn validate_fixture_map(
    root: &Path,
    module_map: Option<&Value>,
    errors: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut fixture_map = BTreeMap::new();
    let Some(module_map) = module_map else {
        return fixture_map;
    };
    let Some(entries) = module_map.get("fixture_map").and_then(Value::as_object) else {
        errors.push("module_map 缺少 fixture_map 对象".to_string());
        return fixture_map;
    };
    for (id, value) in entries {
        let Some(relative) = value.as_str() else {
            errors.push(format!("fixture_map.{id} 必须为路径字符串"));
            continue;
        };
        if !util::safe_relative(relative) {
            errors.push(format!("fixture_map.{id} 路径非法：{relative}"));
            continue;
        }
        if !root.join(relative).is_file() {
            errors.push(format!("fixture_map.{id} 指向不存在的文件：{relative}"));
            continue;
        }
        fixture_map.insert(id.clone(), relative.to_string());
    }
    if let Some(modules) = module_map.get("modules").and_then(Value::as_array) {
        for module in modules {
            let module_name = module
                .get(["py", "thon"].concat().as_str())
                .and_then(Value::as_str)
                .unwrap_or("(unknown)");
            if let Some(fixtures) = module.get("fixtures").and_then(Value::as_array) {
                for fixture in fixtures {
                    if let Some(id) = fixture.as_str() {
                        if !fixture_map.contains_key(id) {
                            errors.push(format!("模块 {module_name} 引用了未映射 fixture: {id}"));
                        }
                    }
                }
            }
        }
    }
    fixture_map
}

fn validate_security_fixtures(
    root: &Path,
    fixture_map: &BTreeMap<String, String>,
    errors: &mut Vec<String>,
) {
    let mut states = BTreeSet::new();
    for (key, label) in [
        ("security_cases", "security"),
        ("security_symlinks", "symlink"),
        ("security_recovery", "recovery"),
    ] {
        let Some(relative) = fixture_map.get(key) else {
            errors.push(format!("fixture_map 缺少 {key}"));
            continue;
        };
        let path = root.join(relative);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("无法读取 security 夹具 {relative}：{error}"));
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                errors.push(format!("无法解析 security 夹具 {relative}：{error}"));
                continue;
            }
        };
        let Some(cases) = value.get("cases").and_then(Value::as_array) else {
            errors.push(format!("security 夹具 {relative} 缺少 cases 数组"));
            continue;
        };
        if cases.is_empty() {
            errors.push(format!("security 夹具 {relative} 的 cases 不能为空"));
        }
        for case in cases {
            let id = case.get("id").and_then(Value::as_str).unwrap_or("(no id)");
            for required in ["input", "expected", "assertion_test"] {
                if !case.get(required).is_some_and(non_empty_value) {
                    errors.push(format!("{label} 夹具 {id} 缺少非空 {required}"));
                }
            }
            if label == "recovery" {
                for container in ["input", "expected"] {
                    if let Some(state) = case
                        .get(container)
                        .and_then(|value| value.get("state"))
                        .and_then(Value::as_str)
                    {
                        states.insert(state.to_string());
                    }
                }
            }
        }
    }
    for required in ["prepared", "rolling_back", "rolled_back", "committed"] {
        if !states.contains(required) {
            errors.push(format!(
                "recovery_cases.json 未覆盖 FileTransaction 状态 {required}"
            ));
        }
    }
}

fn validate_goldens(
    root: &Path,
    fixture_map: &BTreeMap<String, String>,
    errors: &mut Vec<String>,
) -> usize {
    let golden_dir = root.join("parity/golden");
    let entries = match fs::read_dir(&golden_dir) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!("无法读取 {}：{error}", golden_dir.display()));
            return 0;
        }
    };
    let mut golden_files = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) if entry.path().extension().and_then(|ext| ext.to_str()) == Some("json") => {
                golden_files.push(entry.path());
            }
            Ok(_) => {}
            Err(error) => errors.push(format!("无法遍历 golden 目录：{error}")),
        }
    }
    golden_files.sort();

    let known: BTreeMap<&str, &[&str]> = GOLDEN_FIXTURE_MAP.iter().copied().collect();
    let mut seen = BTreeSet::new();
    for path in golden_files {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let relative = util::normalize_relative(root, &path).unwrap_or_else(|_| stem.clone());
        let Some(fixture_ids) = known.get(stem.as_str()) else {
            errors.push(format!("未映射 golden：{relative}"));
            continue;
        };
        seen.insert(stem.clone());
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("无法读取 golden {relative}：{error}"));
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                errors.push(format!("无法解析 golden {relative}：{error}"));
                continue;
            }
        };
        if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
            errors.push(format!("golden {relative} 的 schema_version 必须为 1"));
        }
        if stem == "usage" {
            if !value.get("v1_required").is_some_and(non_empty_value) {
                errors.push("golden usage.json 缺少 v1_required".to_string());
            }
        } else if !value.get("cases").is_some_and(non_empty_value) {
            errors.push(format!("golden {relative} 缺少非空 cases"));
        }
        for fixture_id in *fixture_ids {
            if !fixture_map.contains_key(*fixture_id) {
                errors.push(format!(
                    "golden {relative} 映射的 fixture {fixture_id} 未在 fixture_map 中定义"
                ));
            }
        }
        if stem == "security" {
            let bindings = value.get("fixture_bindings").and_then(Value::as_object);
            let Some(bindings) = bindings else {
                errors.push("golden security.json 缺少 fixture_bindings".to_string());
                continue;
            };
            for (binding_key, fixture_key) in [
                ("security", "security_cases"),
                ("symlinks", "security_symlinks"),
                ("recovery", "security_recovery"),
            ] {
                let expected = fixture_map.get(fixture_key).map(String::as_str);
                let actual = bindings.get(binding_key).and_then(Value::as_str);
                if actual != expected {
                    errors.push(format!(
                        "golden security.json fixture_bindings.{binding_key} 与 fixture_map 不一致"
                    ));
                }
            }
            let required_fields: BTreeSet<&str> = bindings
                .get("required_case_fields")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for required in ["input", "expected", "assertion_test"] {
                if !required_fields.contains(required) {
                    errors.push(format!(
                        "golden security.json required_case_fields 缺少 {required}"
                    ));
                }
            }
        }
    }
    for (stem, _) in GOLDEN_FIXTURE_MAP {
        if !seen.contains(*stem) {
            errors.push(format!("缺少 golden 文件：parity/golden/{stem}.json"));
        }
    }
    validate_security_fixtures(root, fixture_map, errors);
    seen.len()
}

fn validate_skip_baselines(root: &Path, errors: &mut Vec<String>) {
    let directory = root.join("parity/skip_baselines");
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) => {
            errors.push(format!("无法读取 {}：{error}", directory.display()));
            return;
        }
    };
    let mut platforms = BTreeSet::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("无法读取 {}：{error}", path.display()));
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                errors.push(format!("无法解析 {}：{error}", path.display()));
                continue;
            }
        };
        if stem == "schema" {
            if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
                errors
                    .push("parity/skip_baselines/schema.json schema_version 必须为 1".to_string());
            }
            let required: BTreeSet<&str> = value
                .get("required_fields")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            for field in [
                "platform",
                "rust_expected_ignored",
                "node_expected_skipped",
                "chrome_expected_skipped",
            ] {
                if !required.contains(field) {
                    errors.push(format!(
                        "skip 基线 schema.json required_fields 缺少 {field}"
                    ));
                }
            }
            continue;
        }
        if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
            errors.push(format!("skip 基线 {stem}.json schema_version 必须为 1"));
        }
        if value.get("platform").and_then(Value::as_str) != Some(stem.as_str()) {
            errors.push(format!(
                "skip 基线 {stem}.json 的 platform 字段与文件名不一致"
            ));
        }
        for field in [
            "rust_expected_ignored",
            "node_expected_skipped",
            "chrome_expected_skipped",
        ] {
            if value.get(field).and_then(Value::as_u64).is_none() {
                errors.push(format!("skip 基线 {stem}.json 缺少非负整数 {field}"));
            }
        }
        platforms.insert(stem);
    }
    for required in ["macos-arm64", "linux-x64", "windows-x64"] {
        if !platforms.contains(required) {
            errors.push(format!(
                "缺少 skip 基线 parity/skip_baselines/{required}.json"
            ));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RustToken {
    Ident(String),
    String(String),
    Punct(char),
    Literal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RustTestDef {
    name: String,
    ignored: bool,
    cfg: Vec<String>,
}

fn try_raw_string(bytes: &[u8], index: usize, byte_prefix: bool) -> Option<(String, usize)> {
    let rpos = if byte_prefix { index + 1 } else { index };
    if bytes.get(rpos) != Some(&b'r') {
        return None;
    }
    let mut cursor = rpos + 1;
    let mut hashes = 0usize;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let content_start = cursor + 1;
    cursor = content_start;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && bytes.get(cursor + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                let content = String::from_utf8_lossy(&bytes[content_start..cursor]).into_owned();
                return Some((content, cursor + 1 + hashes));
            }
        }
        cursor += 1;
    }
    Some((String::new(), bytes.len()))
}

fn try_simple_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut cursor = start + 1;
    let mut content = Vec::new();
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b'\\' {
            if let Some(next) = bytes.get(cursor + 1) {
                match next {
                    b'n' => content.push(b'\n'),
                    b'r' => content.push(b'\r'),
                    b't' => content.push(b'\t'),
                    b'\\' => content.push(b'\\'),
                    b'"' => content.push(b'"'),
                    other => content.push(*other),
                }
                cursor += 2;
                continue;
            }
            return Some((String::new(), bytes.len()));
        }
        if byte == b'"' {
            let text = String::from_utf8_lossy(&content).into_owned();
            return Some((text, cursor + 1));
        }
        content.push(byte);
        cursor += 1;
    }
    Some((String::new(), bytes.len()))
}

fn try_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let mut cursor = start + 1;
    if cursor >= bytes.len() {
        return None;
    }
    if bytes[cursor] == b'\\' {
        cursor += 1;
        if cursor >= bytes.len() {
            return None;
        }
        if bytes[cursor] == b'u' && bytes.get(cursor + 1) == Some(&b'{') {
            cursor += 2;
            while cursor < bytes.len() && bytes[cursor] != b'}' {
                cursor += 1;
            }
            if cursor < bytes.len() {
                cursor += 1;
            }
        } else {
            cursor += 1;
        }
    } else {
        let text = std::str::from_utf8(&bytes[cursor..]).ok()?;
        let character = text.chars().next()?;
        cursor += character.len_utf8();
    }
    if bytes.get(cursor) == Some(&b'\'') {
        Some(cursor + 1)
    } else {
        None
    }
}

fn rust_tokens(text: &str) -> Vec<RustToken> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            let mut depth = 1usize;
            while index < bytes.len() && depth > 0 {
                if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    depth += 1;
                    index += 2;
                } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    depth -= 1;
                    index += 2;
                } else {
                    index += 1;
                }
            }
            continue;
        }
        if byte == b'b' && bytes.get(index + 1) == Some(&b'r') {
            if let Some((content, next)) = try_raw_string(bytes, index, true) {
                tokens.push(RustToken::String(content));
                index = next;
                continue;
            }
        }
        if byte == b'r' {
            if let Some((content, next)) = try_raw_string(bytes, index, false) {
                tokens.push(RustToken::String(content));
                index = next;
                continue;
            }
        }
        if byte == b'b' && matches!(bytes.get(index + 1), Some(b'"') | Some(b'\'')) {
            index += 1;
            continue;
        }
        if byte == b'"' {
            if let Some((content, next)) = try_simple_string(bytes, index) {
                tokens.push(RustToken::String(content));
                index = next;
                continue;
            }
        }
        if byte == b'\'' {
            if let Some(next) = try_char_literal(bytes, index) {
                tokens.push(RustToken::Literal);
                index = next;
                continue;
            }
            tokens.push(RustToken::Punct('\''));
            index += 1;
            continue;
        }
        if byte.is_ascii_digit() {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'.'))
            {
                index += 1;
            }
            tokens.push(RustToken::Literal);
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            tokens.push(RustToken::Ident(
                String::from_utf8_lossy(&bytes[start..index]).into_owned(),
            ));
            continue;
        }
        if byte.is_ascii() {
            tokens.push(RustToken::Punct(byte as char));
            index += 1;
        } else {
            let text = std::str::from_utf8(&bytes[index..]).ok();
            if let Some(text) = text {
                let character = text.chars().next().unwrap_or('\0');
                tokens.push(RustToken::Literal);
                index += character.len_utf8();
            } else {
                tokens.push(RustToken::Literal);
                index += 1;
            }
        }
    }
    tokens
}

fn parse_rust_attribute(
    tokens: &[RustToken],
    index: usize,
) -> Option<(bool, Vec<RustToken>, usize)> {
    if tokens.get(index) != Some(&RustToken::Punct('#')) {
        return None;
    }
    let mut cursor = index + 1;
    let inner = tokens.get(cursor) == Some(&RustToken::Punct('!'));
    if inner {
        cursor += 1;
    }
    if tokens.get(cursor) != Some(&RustToken::Punct('[')) {
        return None;
    }
    cursor += 1;
    let start = cursor;
    let mut depth = 1usize;
    while cursor < tokens.len() {
        match tokens[cursor] {
            RustToken::Punct('[') => depth += 1,
            RustToken::Punct(']') => {
                depth -= 1;
                if depth == 0 {
                    return Some((inner, tokens[start..cursor].to_vec(), cursor + 1));
                }
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn stringify_rust_tokens(tokens: &[RustToken]) -> String {
    let mut output = String::new();
    for token in tokens {
        match token {
            RustToken::Ident(value) => output.push_str(value),
            RustToken::String(value) => {
                output.push('"');
                output.push_str(value);
                output.push('"');
            }
            RustToken::Punct(value) => output.push(*value),
            RustToken::Literal => output.push('0'),
        }
    }
    output
}

fn split_top_level(tokens: &[RustToken], separator: char) -> Vec<Vec<RustToken>> {
    let mut parts = Vec::new();
    let mut current = Vec::new();
    let mut depth = 0isize;
    for token in tokens {
        match token {
            RustToken::Punct('(') | RustToken::Punct('[') | RustToken::Punct('{') => {
                depth += 1;
                current.push(token.clone());
            }
            RustToken::Punct(')') | RustToken::Punct(']') | RustToken::Punct('}') => {
                depth -= 1;
                current.push(token.clone());
            }
            RustToken::Punct(value) if *value == separator && depth == 0 => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(token.clone()),
        }
    }
    parts.push(current);
    parts
}

fn attribute_path(attr: &[RustToken]) -> Vec<String> {
    let mut path = Vec::new();
    for token in attr {
        match token {
            RustToken::Ident(value) => path.push(value.clone()),
            RustToken::Punct('(') | RustToken::Punct('=') => break,
            RustToken::Punct(':') => {}
            _ => {}
        }
    }
    path
}

#[derive(Debug, Default, Clone)]
struct RustAttributeInfo {
    is_test: bool,
    ignored: bool,
    cfg: Vec<String>,
}

fn attribute_inner(attr: &[RustToken]) -> &[RustToken] {
    let Some(open) = attr
        .iter()
        .position(|token| *token == RustToken::Punct('('))
    else {
        return &[];
    };
    let mut depth = 0isize;
    for index in open..attr.len() {
        match attr[index] {
            RustToken::Punct('(') => depth += 1,
            RustToken::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return &attr[open + 1..index];
                }
            }
            _ => {}
        }
    }
    &[]
}

fn rust_attribute_info(attr: &[RustToken]) -> RustAttributeInfo {
    let path = attribute_path(attr);
    let first = path.first().map(String::as_str).unwrap_or_default();
    if first == "cfg" {
        return RustAttributeInfo {
            cfg: vec![format!(
                "cfg({})",
                stringify_rust_tokens(attribute_inner(attr))
            )],
            ..RustAttributeInfo::default()
        };
    }
    if first == "cfg_attr" {
        let parts = split_top_level(attribute_inner(attr), ',');
        let condition = parts
            .first()
            .map(|part| stringify_rust_tokens(part))
            .unwrap_or_default();
        let mut info = RustAttributeInfo::default();
        for part in parts.iter().skip(1) {
            let nested = rust_attribute_info(part);
            if nested.is_test {
                info.is_test = true;
                info.cfg.push(condition.clone());
            }
            if nested.ignored {
                info.ignored = true;
            }
            info.cfg.extend(nested.cfg);
        }
        return info;
    }
    if first == "ignore" {
        return RustAttributeInfo {
            ignored: true,
            ..RustAttributeInfo::default()
        };
    }
    RustAttributeInfo {
        is_test: path.last().is_some_and(|segment| segment == "test"),
        ignored: false,
        cfg: Vec::new(),
    }
}

fn rust_test_defs(text: &str) -> Vec<RustTestDef> {
    let tokens = rust_tokens(text);
    let mut definitions = Vec::new();
    let mut pending_attrs: Vec<Vec<RustToken>> = Vec::new();
    let mut cfg_stack: Vec<Option<String>> = Vec::new();
    let mut upcoming_block_cfg: Option<String> = None;
    let mut index = 0usize;
    while index < tokens.len() {
        if tokens[index] == RustToken::Punct('#') {
            if let Some((inner, attr, next)) = parse_rust_attribute(&tokens, index) {
                if !inner {
                    pending_attrs.push(attr);
                }
                index = next;
                continue;
            }
        }
        match &tokens[index] {
            RustToken::Punct('{') => {
                cfg_stack.push(upcoming_block_cfg.take());
                pending_attrs.clear();
                index += 1;
                continue;
            }
            RustToken::Punct('}') => {
                cfg_stack.pop();
                upcoming_block_cfg = None;
                pending_attrs.clear();
                index += 1;
                continue;
            }
            RustToken::Punct(';') => {
                upcoming_block_cfg = None;
                pending_attrs.clear();
                index += 1;
                continue;
            }
            RustToken::Ident(keyword) => match keyword.as_str() {
                "fn" => {
                    if let Some(RustToken::Ident(name)) = tokens.get(index + 1) {
                        let infos: Vec<RustAttributeInfo> = pending_attrs
                            .iter()
                            .map(|attr| rust_attribute_info(attr))
                            .collect();
                        if infos.iter().any(|info| info.is_test) {
                            let mut cfg = Vec::new();
                            if let Some(inherited) = cfg_stack.iter().rev().flatten().next() {
                                cfg.push(inherited.clone());
                            }
                            for info in &infos {
                                cfg.extend(info.cfg.iter().cloned());
                            }
                            definitions.push(RustTestDef {
                                name: name.clone(),
                                ignored: infos.iter().any(|info| info.ignored),
                                cfg,
                            });
                        }
                        pending_attrs.clear();
                        upcoming_block_cfg = None;
                    }
                }
                "mod" | "impl" | "trait" => {
                    let cfg = pending_attrs
                        .iter()
                        .flat_map(|attr| rust_attribute_info(attr).cfg)
                        .next();
                    upcoming_block_cfg = cfg;
                    pending_attrs.clear();
                }
                "struct" | "enum" | "union" | "type" | "static" | "use" | "macro_rules" => {
                    pending_attrs.clear();
                    upcoming_block_cfg = None;
                }
                "const" if tokens.get(index + 1) != Some(&RustToken::Ident("fn".to_string())) => {
                    pending_attrs.clear();
                    upcoming_block_cfg = None;
                }
                _ => {}
            },
            _ => {}
        }
        index += 1;
    }
    definitions
}

fn cfg_platform(values: &[String]) -> Option<String> {
    for cfg in values {
        let lower = cfg.to_ascii_lowercase();
        if lower.contains("not(any(unix, windows))") || lower.contains("not(any(windows, unix))") {
            return Some("other".to_string());
        }
        if lower.contains("windows") {
            return Some("windows".to_string());
        }
        if lower.contains("unix") {
            return Some("unix".to_string());
        }
        if lower.contains("macos") {
            return Some("macos".to_string());
        }
        if lower.contains("linux") {
            return Some("linux".to_string());
        }
    }
    None
}

fn token_has_ident(tokens: &[RustToken], needle: &str) -> bool {
    tokens
        .iter()
        .any(|token| matches!(token, RustToken::Ident(value) if value == needle))
}

fn tokens_have_declaration(tokens: &[RustToken], name: &str) -> bool {
    for window in tokens.windows(2) {
        if let [RustToken::Ident(keyword), RustToken::Ident(actual)] = window {
            if matches!(
                keyword.as_str(),
                "fn" | "struct" | "enum" | "trait" | "type" | "const" | "static" | "mod"
            ) && actual.as_str() == name
            {
                return true;
            }
        }
    }
    false
}

fn tokens_have_associated_member(tokens: &[RustToken], type_name: &str, member: &str) -> bool {
    let mut index = 0usize;
    while index < tokens.len() {
        let starts_block = matches!(
            &tokens[index],
            RustToken::Ident(keyword) if keyword == "impl" || keyword == "trait"
        ) && rust_item_block_context(tokens, index);
        if !starts_block {
            index += 1;
            continue;
        }
        let header_start = index + 1;
        let mut cursor = header_start;
        let mut paren_depth = 0isize;
        while cursor < tokens.len() {
            match tokens[cursor] {
                RustToken::Punct('(') => paren_depth += 1,
                RustToken::Punct(')') => paren_depth -= 1,
                RustToken::Punct('{') if paren_depth == 0 => break,
                RustToken::Punct(';') if paren_depth == 0 => break,
                _ => {}
            }
            cursor += 1;
        }
        if cursor >= tokens.len() || tokens[cursor] == RustToken::Punct(';') {
            index += 1;
            continue;
        }
        let header = &tokens[header_start..cursor];
        if token_has_ident(header, type_name) {
            let body_start = cursor + 1;
            let mut depth = 1usize;
            cursor = body_start;
            while cursor < tokens.len() && depth > 0 {
                match tokens[cursor] {
                    RustToken::Punct('{') => depth += 1,
                    RustToken::Punct('}') => depth -= 1,
                    _ => {}
                }
                cursor += 1;
            }
            let body_end = cursor.saturating_sub(1).max(body_start);
            let body = &tokens[body_start..body_end];
            for window in body.windows(2) {
                if let [RustToken::Ident(keyword), RustToken::Ident(actual)] = window {
                    if matches!(keyword.as_str(), "fn" | "const" | "type")
                        && actual.as_str() == member
                    {
                        return true;
                    }
                }
            }
            index = cursor.max(index + 1);
            continue;
        }
        index += 1;
    }
    false
}

fn symbol_implemented_in_sources(api: &str, tokens: &[RustToken]) -> bool {
    if let Some((type_path, member)) = api.rsplit_once("::") {
        let type_name = type_path.rsplit("::").next().unwrap_or(type_path).trim();
        return tokens_have_associated_member(tokens, type_name, member);
    }
    if tokens_have_declaration(tokens, api) {
        return true;
    }
    let mut index = 0usize;
    while index < tokens.len() {
        if matches!(&tokens[index], RustToken::Ident(keyword) if keyword == "impl")
            && rust_item_block_context(tokens, index)
        {
            let mut cursor = index + 1;
            while cursor < tokens.len()
                && !matches!(
                    tokens[cursor],
                    RustToken::Punct('{') | RustToken::Punct(';')
                )
            {
                if token_has_ident(&tokens[cursor..cursor + 1], api) {
                    return true;
                }
                cursor += 1;
            }
        }
        index += 1;
    }
    false
}

fn rust_item_block_context(tokens: &[RustToken], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let keyword = match &tokens[index] {
        RustToken::Ident(value) => value.as_str(),
        _ => return false,
    };
    match &tokens[index - 1] {
        RustToken::Punct('}') | RustToken::Punct(';') | RustToken::Punct(']') => true,
        RustToken::Ident(previous) if keyword == "impl" && previous == "unsafe" => true,
        RustToken::Ident(previous) if keyword == "trait" && previous == "pub" => true,
        RustToken::Punct(')') if keyword == "trait" => true,
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum JsToken {
    Ident(String),
    String(String),
    Punct(char),
    Literal,
    Regex,
}

fn regex_can_start(tokens: &[JsToken]) -> bool {
    match tokens.last() {
        None => true,
        Some(JsToken::Punct(value)) => matches!(
            value,
            '(' | '['
                | '{'
                | ','
                | ';'
                | ':'
                | '?'
                | '='
                | '!'
                | '&'
                | '|'
                | '+'
                | '-'
                | '*'
                | '%'
                | '^'
                | '~'
                | '<'
                | '>'
        ),
        Some(JsToken::Ident(value)) => matches!(
            value.as_str(),
            "return"
                | "throw"
                | "case"
                | "delete"
                | "void"
                | "typeof"
                | "instanceof"
                | "in"
                | "of"
                | "new"
                | "else"
                | "do"
                | "yield"
                | "await"
        ),
        _ => false,
    }
}

fn js_tokens(text: &str) -> Vec<JsToken> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            while index + 1 < bytes.len() {
                if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    index += 2;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if byte == b'/' && regex_can_start(&tokens) {
            let mut cursor = index + 1;
            let mut in_class = false;
            let mut closed = false;
            while cursor < bytes.len() && bytes[cursor] != b'\n' {
                let current = bytes[cursor];
                if current == b'\\' {
                    cursor += 2;
                    continue;
                }
                if current == b'[' {
                    in_class = true;
                } else if current == b']' {
                    in_class = false;
                } else if current == b'/' && !in_class {
                    cursor += 1;
                    while cursor < bytes.len() && bytes[cursor].is_ascii_alphabetic() {
                        cursor += 1;
                    }
                    closed = true;
                    break;
                }
                cursor += 1;
            }
            if closed {
                tokens.push(JsToken::Regex);
                index = cursor;
                continue;
            }
        }
        if byte == b'"' || byte == b'\'' || byte == b'`' {
            let quote = byte;
            let mut cursor = index + 1;
            let mut content = Vec::new();
            while cursor < bytes.len() {
                let current = bytes[cursor];
                if current == b'\\' {
                    if let Some(next) = bytes.get(cursor + 1) {
                        content.push(*next);
                        cursor += 2;
                        continue;
                    }
                    break;
                }
                if current == quote {
                    cursor += 1;
                    break;
                }
                content.push(current);
                cursor += 1;
            }
            tokens.push(JsToken::String(
                String::from_utf8_lossy(&content).into_owned(),
            ));
            index = cursor;
            continue;
        }
        if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'$'))
            {
                index += 1;
            }
            tokens.push(JsToken::Ident(
                String::from_utf8_lossy(&bytes[start..index]).into_owned(),
            ));
            continue;
        }
        if byte.is_ascii_digit() {
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'.' | b'_'))
            {
                index += 1;
            }
            tokens.push(JsToken::Literal);
            continue;
        }
        if byte.is_ascii() {
            tokens.push(JsToken::Punct(byte as char));
            index += 1;
        } else {
            let text = std::str::from_utf8(&bytes[index..]).ok();
            if let Some(text) = text {
                let character = text.chars().next().unwrap_or('\0');
                tokens.push(JsToken::Literal);
                index += character.len_utf8();
            } else {
                tokens.push(JsToken::Literal);
                index += 1;
            }
        }
    }
    tokens
}

#[derive(Debug, Clone)]
struct JsTestDef {
    name: String,
    skipped: bool,
}

#[derive(Debug, Clone)]
struct JsFunctionDef {
    name: String,
    has_assert: bool,
    referenced: bool,
}

#[derive(Debug, Clone)]
struct JsAnalysis {
    tokens: Vec<JsToken>,
    tests: Vec<JsTestDef>,
    functions: Vec<JsFunctionDef>,
    has_main_invocation: bool,
    has_assert: bool,
    has_spawn: bool,
    has_exit: bool,
}

fn js_matching(
    tokens: &[JsToken],
    open: usize,
    open_char: char,
    close_char: char,
) -> Option<usize> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate().skip(open) {
        if *token == JsToken::Punct(open_char) {
            depth += 1;
        } else if *token == JsToken::Punct(close_char) {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn js_body_has_assert(tokens: &[JsToken]) -> bool {
    tokens.iter().any(|token| {
        matches!(token, JsToken::Ident(value) if value == "assert" || value == "expect" || value == "throw")
    })
}

fn js_first_string_argument(tokens: &[JsToken], open: usize) -> Option<String> {
    match tokens.get(open + 1) {
        Some(JsToken::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn analyze_js(text: &str) -> JsAnalysis {
    let tokens = js_tokens(text);
    let mut tests = Vec::new();
    let mut functions = Vec::new();
    let mut has_main_invocation = false;
    let mut has_assert = false;
    let mut has_spawn = false;
    let mut has_exit = false;
    let mut index = 0usize;
    while index < tokens.len() {
        match &tokens[index] {
            JsToken::Ident(value) if value == "assert" || value == "expect" => {
                has_assert = true;
            }
            JsToken::Ident(value) if value == "spawn" || value == "spawnSync" => {
                if tokens.get(index + 1) == Some(&JsToken::Punct('(')) {
                    has_spawn = true;
                }
            }
            JsToken::Ident(value) if value == "exit" || value == "exitCode" => {
                has_exit = true;
            }
            JsToken::Ident(value) if value == "main" => {
                let previous_dot = index > 0 && tokens[index - 1] == JsToken::Punct('.');
                let previous_function = index > 0
                    && matches!(&tokens[index - 1], JsToken::Ident(word) if word == "function");
                if !previous_dot
                    && !previous_function
                    && tokens.get(index + 1) == Some(&JsToken::Punct('('))
                {
                    if let Some(close) = js_matching(&tokens, index + 1, '(', ')') {
                        if tokens.get(close + 1) != Some(&JsToken::Punct('{')) {
                            has_main_invocation = true;
                        }
                    }
                }
            }
            JsToken::Ident(value) if value == "function" => {
                if let Some(JsToken::Ident(name)) = tokens.get(index + 1) {
                    let mut cursor = index + 2;
                    while cursor < tokens.len() && tokens[cursor] != JsToken::Punct('(') {
                        cursor += 1;
                    }
                    if cursor < tokens.len() {
                        if let Some(close_paren) = js_matching(&tokens, cursor, '(', ')') {
                            let mut body_start = close_paren + 1;
                            while body_start < tokens.len()
                                && tokens[body_start] != JsToken::Punct('{')
                            {
                                body_start += 1;
                            }
                            if body_start < tokens.len() {
                                if let Some(body_end) = js_matching(&tokens, body_start, '{', '}') {
                                    let occurrences = tokens
                                        .iter()
                                        .filter(|token| {
                                            matches!(token, JsToken::Ident(found) if found == name)
                                        })
                                        .count();
                                    functions.push(JsFunctionDef {
                                        name: name.clone(),
                                        has_assert: js_body_has_assert(
                                            &tokens[body_start + 1..body_end],
                                        ),
                                        referenced: occurrences > 1,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            JsToken::Ident(value) if value == "const" || value == "let" || value == "var" => {
                if let Some(JsToken::Ident(name)) = tokens.get(index + 1) {
                    let mut cursor = index + 2;
                    while cursor < tokens.len() && tokens[cursor] != JsToken::Punct('=') {
                        cursor += 1;
                    }
                    if cursor < tokens.len() {
                        cursor += 1;
                        if matches!(tokens.get(cursor), Some(JsToken::Ident(word)) if word == "async")
                        {
                            cursor += 1;
                        }
                        if matches!(tokens.get(cursor), Some(JsToken::Ident(word)) if word == "function")
                        {
                            cursor += 1;
                        }
                        let mut has_body = false;
                        let mut body_start = cursor;
                        if tokens.get(cursor) == Some(&JsToken::Punct('(')) {
                            if let Some(close_paren) = js_matching(&tokens, cursor, '(', ')') {
                                cursor = close_paren + 1;
                                while cursor < tokens.len() && tokens[cursor] != JsToken::Punct('=')
                                {
                                    cursor += 1;
                                }
                                if tokens.get(cursor + 1) == Some(&JsToken::Punct('>')) {
                                    cursor += 2;
                                    if tokens.get(cursor) == Some(&JsToken::Punct('{')) {
                                        has_body = true;
                                        body_start = cursor;
                                    }
                                }
                            }
                        }
                        if has_body {
                            if let Some(body_end) = js_matching(&tokens, body_start, '{', '}') {
                                let occurrences = tokens
                                    .iter()
                                    .filter(|token| {
                                        matches!(token, JsToken::Ident(found) if found == name)
                                    })
                                    .count();
                                functions.push(JsFunctionDef {
                                    name: name.clone(),
                                    has_assert: js_body_has_assert(
                                        &tokens[body_start + 1..body_end],
                                    ),
                                    referenced: occurrences > 1,
                                });
                            }
                        }
                    }
                }
            }
            JsToken::Ident(value) if value == "test" || value == "it" => {
                let previous_dot = index > 0 && tokens[index - 1] == JsToken::Punct('.');
                let previous_function = index > 0
                    && matches!(&tokens[index - 1], JsToken::Ident(word) if word == "function");
                if previous_dot || previous_function {
                    index += 1;
                    continue;
                }
                let mut cursor = index + 1;
                let mut skipped = false;
                if tokens.get(cursor) == Some(&JsToken::Punct('.')) {
                    if let Some(JsToken::Ident(property)) = tokens.get(cursor + 1) {
                        skipped = property == "skip" || property == "todo";
                        cursor += 2;
                    }
                }
                if tokens.get(cursor) == Some(&JsToken::Punct('(')) {
                    if let Some(name) = js_first_string_argument(&tokens, cursor) {
                        tests.push(JsTestDef { name, skipped });
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    JsAnalysis {
        tokens,
        tests,
        functions,
        has_main_invocation,
        has_assert,
        has_spawn,
        has_exit,
    }
}

fn js_named_test_valid(analysis: &JsAnalysis, name: &str) -> bool {
    if analysis
        .tests
        .iter()
        .any(|test| !test.skipped && test.name == name)
    {
        return true;
    }
    analysis
        .functions
        .iter()
        .any(|function| function.name == name && function.has_assert && function.referenced)
}

fn js_has_executable_test(analysis: &JsAnalysis) -> bool {
    analysis.tests.iter().any(|test| !test.skipped)
        || (analysis.has_main_invocation && analysis.has_assert)
        || (analysis.has_spawn && analysis.has_exit)
}

fn js_has_active_code(analysis: &JsAnalysis) -> bool {
    analysis.tokens.iter().any(|token| {
        matches!(token, JsToken::Ident(_))
            || matches!(token, JsToken::Punct('('))
            || matches!(token, JsToken::String(_))
    })
}

fn crate_name_for_path(root: &Path, relative: &str) -> Option<String> {
    let path = root.join(relative);
    let mut current = path.parent();
    while let Some(directory) = current {
        let manifest = directory.join("Cargo.toml");
        if manifest.is_file() {
            if let Ok(text) = fs::read_to_string(&manifest) {
                if let Ok(value) = toml::from_str::<toml::Value>(&text) {
                    if let Some(name) = value
                        .get("package")
                        .and_then(|package| package.get("name"))
                        .and_then(toml::Value::as_str)
                    {
                        return Some(name.to_string());
                    }
                }
            }
        }
        if directory == root {
            break;
        }
        current = directory.parent();
    }
    if let Some(rest) = relative.strip_prefix("crates/") {
        return rest.split('/').next().map(str::to_string);
    }
    if relative.starts_with("src-tauri/") {
        return Some("skill-mcp-studio".to_string());
    }
    if relative.starts_with("xtask/") {
        return Some("xtask".to_string());
    }
    None
}

fn module_key_for_path(relative: &str) -> Option<String> {
    if let Some(rest) = relative.strip_prefix("crates/") {
        return rest.split('/').next().map(str::to_string);
    }
    if relative.starts_with("src-tauri/") {
        return Some("src-tauri".to_string());
    }
    if relative.starts_with("xtask/") {
        return Some("xtask".to_string());
    }
    None
}

fn cargo_target_for_path(root: &Path, relative: &str) -> Result<(String, String), String> {
    let package = crate_name_for_path(root, relative)
        .ok_or_else(|| format!("无法确定测试目标 {relative} 所属的 Cargo 包"))?;
    if !util::safe_relative(relative) || !root.join(relative).is_file() {
        return Err(format!("测试目标不存在：{relative}"));
    }
    let components: Vec<&str> = relative.split('/').collect();
    if let Some(position) = components.iter().position(|part| *part == "tests") {
        let tail = &components[position + 1..];
        let target = if tail.len() == 1 {
            tail[0].strip_suffix(".rs").unwrap_or(tail[0]).to_string()
        } else if tail.last() == Some(&"main.rs") && !tail.is_empty() {
            tail[0].to_string()
        } else if let Some(first) = tail.first() {
            first.to_string()
        } else {
            return Err(format!("测试目标路径缺少文件名：{relative}"));
        };
        return Ok((package, format!("--test {target}")));
    }
    if components.contains(&"src") {
        if let Some(position) = components.iter().position(|part| *part == "bin") {
            let bin = components
                .get(position + 1)
                .and_then(|name| name.strip_suffix(".rs"))
                .unwrap_or("bin");
            return Ok((package, format!("--bin {bin}")));
        }
        return Ok((package, "--lib".to_string()));
    }
    Err(format!("无法把 {relative} 映射到 Cargo 测试目标"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedTestTarget {
    relative: String,
    name: Option<String>,
    commands: Vec<String>,
    platform: Option<String>,
}

fn resolve_assertion_target(root: &Path, spec: &str) -> Result<ResolvedTestTarget, String> {
    let trimmed = spec.trim();
    let (relative, test_name) = match trimmed.split_once("::") {
        Some((path, name)) => (path.trim(), Some(name.trim())),
        None => (trimmed, None),
    };
    if test_name == Some("") {
        return Err(format!("断言测试名不能为空：{trimmed}"));
    }
    if !util::safe_relative(relative) {
        return Err(format!("断言测试路径非法：{relative}"));
    }
    let path = root.join(relative);
    if !path.is_file() {
        return Err(format!("断言测试文件不存在：{relative}"));
    }
    if relative.ends_with(".rs") {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("无法读取 {relative}：{error}"))?;
        let defs = rust_test_defs(&text);
        if defs.is_empty() {
            return Err(match test_name {
                Some(name) => format!(
                    "断言测试不存在：{relative}::{name}（文件未包含可执行 Rust 测试，注释与字符串不计）"
                ),
                None => format!(
                    "断言目标未包含可执行的 Rust 测试（注释与字符串不计）：{relative}"
                ),
            });
        }
        let (package, target_flag) = cargo_target_for_path(root, relative)?;
        let selected = if let Some(name) = test_name {
            let Some(definition) = defs.iter().find(|definition| definition.name == name) else {
                return Err(format!("断言测试不存在：{relative}::{name}"));
            };
            if definition.ignored {
                return Err(format!("断言测试被 #[ignore] 跳过：{relative}::{name}"));
            }
            vec![definition.clone()]
        } else {
            let active: Vec<RustTestDef> = defs
                .iter()
                .filter(|definition| !definition.ignored)
                .cloned()
                .collect();
            if active.is_empty() {
                return Err(format!("断言测试目标全部被忽略：{relative}"));
            }
            active
        };
        let platform = cfg_platform(
            &selected
                .first()
                .map(|definition| definition.cfg.clone())
                .unwrap_or_default(),
        );
        let commands = if let Some(name) = test_name {
            vec![format!(
                "cargo test -p {package} {target_flag} -- --exact {name}"
            )]
        } else {
            vec![format!("cargo test -p {package} {target_flag}")]
        };
        return Ok(ResolvedTestTarget {
            relative: relative.to_string(),
            name: test_name.map(str::to_string),
            commands,
            platform,
        });
    }
    if relative.ends_with(".mjs") || relative.ends_with(".js") {
        let text =
            fs::read_to_string(&path).map_err(|error| format!("无法读取 {relative}：{error}"))?;
        let analysis = analyze_js(&text);
        if !js_has_active_code(&analysis) {
            return Err(format!("JS 测试目标没有可执行代码：{relative}"));
        }
        if let Some(name) = test_name {
            if !js_named_test_valid(&analysis, name) {
                return Err(format!("JS 命名的可执行测试不存在：{relative}::{name}"));
            }
            let is_node_test = analysis
                .tests
                .iter()
                .any(|test| !test.skipped && test.name == name);
            let command = if is_node_test {
                format!("node --test {relative} --test-name-pattern {name}")
            } else {
                format!("node {relative}  # scenario {name}")
            };
            return Ok(ResolvedTestTarget {
                relative: relative.to_string(),
                name: Some(name.to_string()),
                commands: vec![command],
                platform: None,
            });
        }
        if !js_has_executable_test(&analysis) {
            return Err(format!(
                "JS 测试目标未包含 node:test 用例或 main/assert 可执行入口：{relative}"
            ));
        }
        let command = if analysis.tests.iter().any(|test| !test.skipped) {
            format!("node --test {relative}")
        } else {
            format!("node {relative}")
        };
        return Ok(ResolvedTestTarget {
            relative: relative.to_string(),
            name: None,
            commands: vec![command],
            platform: None,
        });
    }
    Err(format!("不支持的断言测试类型：{relative}"))
}

pub fn resolve_test_plan(root: &Path, spec: &str) -> Result<Vec<String>, String> {
    let mut commands = Vec::new();
    for target in spec
        .split(';')
        .map(str::trim)
        .filter(|target| !target.is_empty())
    {
        let resolved = resolve_assertion_target(root, target)?;
        commands.extend(resolved.commands);
    }
    if commands.is_empty() {
        return Err("断言测试目标为空".to_string());
    }
    Ok(commands)
}

fn validate_auxiliary_js_target(root: &Path, relative: &str) -> Result<(), String> {
    if !util::safe_relative(relative) {
        return Err(format!("辅助测试目标路径非法：{relative}"));
    }
    let path = root.join(relative);
    if !path.is_file() {
        return Err(format!("辅助测试目标不存在：{relative}"));
    }
    let text =
        fs::read_to_string(&path).map_err(|error| format!("无法读取 {relative}：{error}"))?;
    let analysis = analyze_js(&text);
    if !js_has_active_code(&analysis) {
        return Err(format!("辅助 JS 目标没有可执行代码：{relative}"));
    }
    Ok(())
}

fn crate_root_for_module(root: &Path, crate_name: &str) -> Result<PathBuf, String> {
    let crate_root = match crate_name {
        "src-tauri" | "skill-mcp-studio" => root.join("src-tauri"),
        "xtask" => root.join("xtask"),
        other => root.join("crates").join(other),
    };
    if !crate_root.join("src").is_dir() {
        return Err(format!(
            "module_map 目标 crate {crate_name} 未在 crates 中注册或缺少 src"
        ));
    }
    Ok(crate_root)
}

fn resolve_rust_module_deep(
    root: &Path,
    registered_crates: &BTreeSet<String>,
    crate_name: &str,
    rust_name: &str,
) -> Result<PathBuf, String> {
    if !registered_crates.contains(crate_name) {
        return Err(format!(
            "module_map 目标 crate {crate_name} 未在 crates 中注册"
        ));
    }
    let crate_root = crate_root_for_module(root, crate_name)?;
    let src = crate_root.join("src");
    let trimmed = rust_name.trim().trim_end_matches(".rs");
    if trimmed.is_empty() {
        return Err("module_map 目标缺少 rust 模块名".to_string());
    }
    let mut names = BTreeSet::new();
    names.insert(trimmed.to_string());
    names.insert(trimmed.replace('.', "/"));
    names.insert(trimmed.replace("::", "/"));
    for name in names {
        let candidate = src.join(format!("{name}.rs"));
        if candidate.is_file() {
            return Ok(candidate);
        }
        let candidate = src.join(&name).join("mod.rs");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "module_map 目标不存在：{crate_name}::{rust_name}（检查过 {}）",
        src.display()
    ))
}

fn collect_rust_sources(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}：{error}", directory.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, output)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            output.push(path);
        }
    }
    Ok(())
}

fn implementation_sources(module_path: &Path) -> Result<Vec<PathBuf>, String> {
    let mut sources = vec![module_path.to_path_buf()];
    let module_dir = if module_path.file_name().and_then(|name| name.to_str()) == Some("mod.rs") {
        module_path.parent().map(Path::to_path_buf)
    } else {
        module_path
            .file_stem()
            .map(|stem| module_path.with_file_name(stem))
    };
    if let Some(directory) = module_dir.filter(|directory| directory.is_dir()) {
        collect_rust_sources(&directory, &mut sources)?;
    }
    sources.sort();
    sources.dedup();
    Ok(sources)
}

fn target_fields(value: &Value) -> Option<(String, String)> {
    let object = value.as_object()?;
    let crate_name = object.get("crate")?.as_str()?.trim();
    let rust_name = object.get("rust")?.as_str()?.trim();
    if crate_name.is_empty() || rust_name.is_empty() {
        return None;
    }
    Some((crate_name.to_string(), rust_name.to_string()))
}

fn active_rust_file_tokens(root: &Path, relative: &str) -> Result<Vec<RustToken>, String> {
    let path = root.join(relative);
    let text =
        fs::read_to_string(&path).map_err(|error| format!("无法读取 {relative}：{error}"))?;
    Ok(rust_tokens(&text))
}

fn module_test_matches_api(
    tokens: &[RustToken],
    relative: &str,
    api: &str,
    rust_module: &str,
) -> bool {
    let module_tail = rust_module
        .split(['.', '/', ':'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(rust_module);
    let path_stem = Path::new(relative)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    if !module_tail.is_empty() && path_stem == module_tail {
        return true;
    }
    if let Some((type_path, member)) = api.rsplit_once("::") {
        let type_name = type_path.rsplit("::").next().unwrap_or(type_path);
        return token_has_ident(tokens, type_name) && token_has_ident(tokens, member);
    }
    token_has_ident(tokens, api)
        || (!module_tail.is_empty() && token_has_ident(tokens, module_tail))
}

fn validate_module_map_deep(root: &Path, value: &Value, errors: &mut Vec<String>) {
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("module_map.json schema_version 必须为 1".to_string());
    }
    let registered_crates: BTreeSet<String> = value
        .get("crates")
        .and_then(Value::as_object)
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    if registered_crates.is_empty() {
        errors.push("module_map.crates 不能为空".to_string());
    }
    let fixture_map: BTreeSet<String> = value
        .get("fixture_map")
        .and_then(Value::as_object)
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    let Some(modules) = value.get("modules").and_then(Value::as_array) else {
        errors.push("module_map 缺少 modules 数组".to_string());
        return;
    };
    if modules.is_empty() {
        errors.push("module_map.modules 不能为空".to_string());
    }
    if let Some(declared) = value.get("core_module_count").and_then(Value::as_u64) {
        let actual = modules
            .iter()
            .filter(|module| {
                module
                    .get(["py", "thon"].concat().as_str())
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.starts_with("core/"))
            })
            .count() as u64;
        if declared != actual {
            errors.push(format!(
                "module_map.core_module_count={declared} 与实际 core 模块数 {actual} 不一致"
            ));
        }
    }
    if let Some(declared) = value.get("python_file_count").and_then(Value::as_u64) {
        if declared != modules.len() as u64 {
            errors.push(format!(
                "module_map.python_file_count={declared} 与实际模块数 {} 不一致",
                modules.len()
            ));
        }
    }

    let mut checked_targets = 0usize;
    let mut saw_scan_module = false;
    let scan_module_name = ["scan", "py"].join(".");
    let mut scan_targets: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for module in modules {
        let module_name = module
            .get(["py", "thon"].concat().as_str())
            .and_then(Value::as_str)
            .unwrap_or("(unknown)")
            .to_string();
        if module_name == scan_module_name {
            saw_scan_module = true;
            if let Some(targets) = module.get("symbol_targets").and_then(Value::as_object) {
                for (symbol, target) in targets {
                    if let Some((crate_name, rust_name)) = target_fields(target) {
                        scan_targets
                            .entry(symbol.clone())
                            .or_default()
                            .push((crate_name, rust_name));
                    }
                }
            }
            if let Some(splits) = module.get("splits").and_then(Value::as_array) {
                for split in splits {
                    let Some((crate_name, rust_name)) = split.get("target").and_then(target_fields)
                    else {
                        continue;
                    };
                    if let Some(symbols) = split.get("symbols").and_then(Value::as_array) {
                        for symbol in symbols.iter().filter_map(Value::as_str) {
                            scan_targets
                                .entry(symbol.to_string())
                                .or_default()
                                .push((crate_name.clone(), rust_name.clone()));
                        }
                    }
                }
            }
        }
        let all_symbols: BTreeSet<String> = module
            .get("all_top_level_symbols")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut covered: BTreeSet<String> = module
            .get("covered_symbols")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let retired_count = module
            .get("retired_symbols")
            .and_then(Value::as_object)
            .map(|retired| {
                covered.extend(retired.keys().cloned());
                retired.len()
            })
            .unwrap_or(0);
        if let Some(targets) = module.get("symbol_targets").and_then(Value::as_object) {
            for (symbol, target) in targets {
                covered.insert(symbol.clone());
                match target_fields(target) {
                    Some((crate_name, rust_name)) => {
                        checked_targets += 1;
                        if let Err(error) = resolve_rust_module_deep(
                            root,
                            &registered_crates,
                            &crate_name,
                            &rust_name,
                        ) {
                            errors.push(format!("模块 {module_name} 的 {error}"));
                        }
                    }
                    None => errors.push(format!(
                        "模块 {module_name} 的 symbol_targets.{symbol} 缺少 crate/rust"
                    )),
                }
            }
        }
        if let Some(splits) = module.get("splits").and_then(Value::as_array) {
            for split in splits {
                if let Some(symbols) = split.get("symbols").and_then(Value::as_array) {
                    covered.extend(symbols.iter().filter_map(Value::as_str).map(str::to_string));
                }
                match split.get("target").and_then(target_fields) {
                    Some((crate_name, rust_name)) => {
                        checked_targets += 1;
                        if let Err(error) = resolve_rust_module_deep(
                            root,
                            &registered_crates,
                            &crate_name,
                            &rust_name,
                        ) {
                            errors.push(format!("模块 {module_name} 的 {error}"));
                        }
                    }
                    None => errors.push(format!("模块 {module_name} 的 splits 缺少 target")),
                }
            }
        }
        let missing_symbols: Vec<&String> = all_symbols.difference(&covered).collect();
        if !missing_symbols.is_empty() {
            errors.push(format!(
                "模块 {module_name} 未覆盖顶层符号：{missing_symbols:?}"
            ));
        }
        let extra_symbols: Vec<&String> = covered.difference(&all_symbols).collect();
        if !extra_symbols.is_empty() {
            errors.push(format!(
                "模块 {module_name} 覆盖了不存在的顶层符号：{extra_symbols:?}"
            ));
        }
        if module
            .get("covered_by")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            errors.push(format!("模块 {module_name} 缺少 covered_by"));
        }
        match module.get("default_target").and_then(target_fields) {
            Some((crate_name, rust_name)) => {
                checked_targets += 1;
                if let Err(error) =
                    resolve_rust_module_deep(root, &registered_crates, &crate_name, &rust_name)
                {
                    errors.push(format!("模块 {module_name} 的 {error}"));
                }
            }
            None => errors.push(format!("模块 {module_name} 缺少 default_target")),
        }
        if !all_symbols.is_empty() && retired_count == all_symbols.len() {
            errors.push(format!(
                "模块 {module_name} 把既有 Rust 目标整体退休（retired_symbols 覆盖全部符号）"
            ));
        }
        if let Some(fixtures) = module.get("fixtures").and_then(Value::as_array) {
            for fixture in fixtures.iter().filter_map(Value::as_str) {
                if !fixture_map.contains(fixture) {
                    errors.push(format!(
                        "模块 {module_name} 引用了未映射 fixture：{fixture}"
                    ));
                }
            }
        }

        #[derive(Clone)]
        struct ModuleTest {
            relative: String,
            crate_name: String,
            tokens: Vec<RustToken>,
            has_active_test: bool,
        }
        let mut module_tests = Vec::new();
        if let Some(tests) = module.get("tests").and_then(Value::as_array) {
            if tests.is_empty() {
                errors.push(format!("模块 {module_name} 缺少测试目标"));
            }
            for target in tests {
                let Some(relative) = target.as_str() else {
                    errors.push(format!("模块 {module_name} 的 tests 必须为路径字符串"));
                    continue;
                };
                if !util::safe_relative(relative) {
                    errors.push(format!("模块 {module_name} 的测试路径非法：{relative}"));
                    continue;
                }
                if !root.join(relative).is_file() {
                    errors.push(format!("模块 {module_name}：测试目标不存在：{relative}"));
                    continue;
                }
                match resolve_assertion_target(root, relative) {
                    Ok(_) => {}
                    Err(error) => {
                        errors.push(format!("模块 {module_name}：{error}"));
                        continue;
                    }
                }
                if let Ok(tokens) = active_rust_file_tokens(root, relative) {
                    let has_active_test = rust_test_defs(
                        &fs::read_to_string(root.join(relative)).unwrap_or_default(),
                    )
                    .iter()
                    .any(|definition| !definition.ignored);
                    if let Some(crate_name) = module_key_for_path(relative) {
                        module_tests.push(ModuleTest {
                            relative: relative.to_string(),
                            crate_name,
                            tokens,
                            has_active_test,
                        });
                    }
                }
            }
        } else {
            errors.push(format!("模块 {module_name} 缺少 tests 数组"));
        }

        if let Some(new_apis) = module.get("new_apis").and_then(Value::as_array) {
            for api in new_apis {
                let api_name = api
                    .get("api")
                    .and_then(Value::as_str)
                    .unwrap_or("(unknown)")
                    .to_string();
                let base = api
                    .get("crate")
                    .and_then(Value::as_str)
                    .zip(api.get("rust").and_then(Value::as_str));
                let implemented = api
                    .get("implemented_by")
                    .and_then(Value::as_str)
                    .zip(api.get("implemented_by_rust").and_then(Value::as_str));
                let (Some((base_crate, base_rust)), Some((impl_crate, impl_rust))) =
                    (base, implemented)
                else {
                    errors.push(format!(
                        "模块 {module_name} 的 new_apis {api_name} 缺少 crate/rust/implemented_by/implemented_by_rust"
                    ));
                    continue;
                };
                checked_targets += 2;
                if let Err(error) =
                    resolve_rust_module_deep(root, &registered_crates, base_crate, base_rust)
                {
                    errors.push(format!(
                        "模块 {module_name} 的 new_apis {api_name}：{error}"
                    ));
                }
                match resolve_rust_module_deep(root, &registered_crates, impl_crate, impl_rust) {
                    Ok(implementation_path) => {
                        let sources = implementation_sources(&implementation_path)
                            .unwrap_or_else(|_| vec![implementation_path.clone()]);
                        let mut all_tokens = Vec::new();
                        for source in sources {
                            if let Ok(text) = fs::read_to_string(&source) {
                                all_tokens.extend(rust_tokens(&text));
                            }
                        }
                        if !symbol_implemented_in_sources(&api_name, &all_tokens) {
                            errors.push(format!(
                                "new_apis {api_name} 未在 {impl_crate}::{impl_rust} 所在模块中实现"
                            ));
                        }
                    }
                    Err(error) => {
                        errors.push(format!(
                            "模块 {module_name} 的 new_apis {api_name}：{error}"
                        ));
                    }
                }
                for (role, target_crate, target_rust) in [
                    ("基础目标", base_crate, base_rust),
                    ("实现目标", impl_crate, impl_rust),
                ] {
                    let matched = module_tests.iter().any(|test| {
                        test.crate_name == target_crate
                            && test.has_active_test
                            && module_test_matches_api(
                                &test.tokens,
                                &test.relative,
                                &api_name,
                                target_rust,
                            )
                    });
                    if !matched {
                        errors.push(format!(
                            "模块 {module_name} 的 new_apis {api_name} 缺少{role} {target_crate}::{target_rust} 的可执行测试目标"
                        ));
                    }
                }
            }
        }
    }
    if !saw_scan_module {
        errors.push(format!("module_map 缺少 {scan_module_name} 模块"));
    } else {
        for (symbol, expected_crate, expected_rust) in [
            ("_run_icloud_backup_cmds", "sms-data", "cloud_backup"),
            ("_run_list_config_backups", "sms-data", "config_backups"),
            ("_run_restore_config_backup", "sms-data", "recovery"),
            ("_run_webdav", "sms-data", "webdav"),
        ] {
            let expected = (expected_crate, expected_rust);
            match scan_targets.get(symbol) {
                None => errors.push(format!(
                    "{scan_module_name} 的 {symbol} 必须映射到 sms-data::{expected_rust}"
                )),
                Some(targets)
                    if targets.iter().any(|(crate_name, rust_name)| {
                        (crate_name.as_str(), rust_name.as_str()) != expected
                    }) =>
                {
                    errors.push(format!(
                        "{scan_module_name} 的 {symbol} 必须且只能映射到 sms-data::{expected_rust}"
                    ));
                }
                Some(_) => {}
            }
        }
    }
    if checked_targets == 0 {
        errors.push("module_map 未包含任何可解析的 Rust 目标".to_string());
    }
}

fn validate_security_assertion_targets(
    root: &Path,
    fixture_map: &BTreeMap<String, String>,
    errors: &mut Vec<String>,
) {
    for (key, label) in [
        ("security_cases", "security"),
        ("security_symlinks", "symlink"),
        ("security_recovery", "recovery"),
    ] {
        let Some(relative) = fixture_map.get(key) else {
            continue;
        };
        let path = root.join(relative);
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(cases) = value.get("cases").and_then(Value::as_array) else {
            continue;
        };
        for case in cases {
            let id = case.get("id").and_then(Value::as_str).unwrap_or("(no id)");
            let Some(assertion) = case.get("assertion_test").and_then(Value::as_str) else {
                continue;
            };
            for target in assertion
                .split(';')
                .map(str::trim)
                .filter(|target| !target.is_empty())
            {
                if let Err(error) = resolve_assertion_target(root, target) {
                    errors.push(format!("{label} 夹具 {id}：{error}"));
                }
            }
        }
    }
}

fn validate_migration_target_cached(
    root: &Path,
    relative: &str,
    auxiliary: bool,
    cache: &mut BTreeMap<(bool, String), Result<(), String>>,
    errors: &mut Vec<String>,
    label: &str,
) {
    let result = cache
        .entry((auxiliary, relative.to_string()))
        .or_insert_with(|| {
            if !auxiliary {
                return resolve_assertion_target(root, relative).map(|_| ());
            }
            if relative.ends_with(".rs") {
                resolve_assertion_target(root, relative).map(|_| ())
            } else if relative.ends_with(".mjs") || relative.ends_with(".js") {
                validate_auxiliary_js_target(root, relative)
            } else {
                let path = root.join(relative);
                if path.is_file()
                    && fs::metadata(&path)
                        .map(|metadata| metadata.len() > 0)
                        .unwrap_or(false)
                {
                    Ok(())
                } else {
                    Err(format!("资产目标不存在或为空：{relative}"))
                }
            }
        });
    if let Err(error) = result {
        errors.push(format!("{label}：{error}"));
    }
}

fn validate_test_migration_map_deep(root: &Path, value: &Value, errors: &mut Vec<String>) {
    if let Err(mut verify_errors) = crate::verify::validate_test_migration_map(root) {
        errors.append(&mut verify_errors);
    }
    let Some(files) = value.get("files").and_then(Value::as_array) else {
        return;
    };
    if files.len() != 176 {
        errors.push(format!(
            "test_migration_map 应包含 176 个测试文件，实际 {}",
            files.len()
        ));
    }
    let method_count: usize = files
        .iter()
        .map(|file| {
            file.get("methods")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        })
        .sum();
    if method_count != 2791 {
        errors.push(format!(
            "test_migration_map 应包含 2791 个方法，实际 {method_count}"
        ));
    }
    let auxiliary = value
        .get("auxiliary_files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if auxiliary.len() != 6 {
        errors.push(format!(
            "test_migration_map 应包含 6 个辅助文件，实际 {}",
            auxiliary.len()
        ));
    }
    let required_auxiliary: BTreeSet<&str> = [
        "tests/conftest.py",
        "tests/_engine_source.py",
        "tests/_gui_interaction.py",
        "tests/_gui_source.py",
        "tests/_i18n_assert.py",
        "tests/_js_fn.py",
    ]
    .into_iter()
    .collect();
    let actual_auxiliary: BTreeSet<&str> = auxiliary
        .iter()
        .filter_map(|item| item.get("source").and_then(Value::as_str))
        .collect();
    for required in &required_auxiliary {
        if !actual_auxiliary.contains(required) {
            errors.push(format!("test_migration_map 缺少辅助文件映射：{required}"));
        }
    }
    for actual in actual_auxiliary.difference(&required_auxiliary) {
        errors.push(format!("test_migration_map 包含未预期辅助文件：{actual}"));
    }
    let assets = value
        .get("assets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if assets.len() != 2 {
        errors.push(format!(
            "test_migration_map 应包含 2 个资产映射，实际 {}",
            assets.len()
        ));
    }

    let mut strict_cache: BTreeMap<(bool, String), Result<(), String>> = BTreeMap::new();

    for file in files {
        let source = file
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)");
        if file.get("status").and_then(Value::as_str) == Some("migrate") {
            for target in file
                .get("targets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                validate_migration_target_cached(
                    root,
                    target,
                    false,
                    &mut strict_cache,
                    errors,
                    source,
                );
            }
        }
        for method in file
            .get("methods")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let method_id = method
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("(unknown)");
            if method.get("status").and_then(Value::as_str) == Some("migrate") {
                for target in method
                    .get("targets")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    validate_migration_target_cached(
                        root,
                        target,
                        false,
                        &mut strict_cache,
                        errors,
                        &format!("{source}::{method_id}"),
                    );
                }
            }
        }
    }
    for item in &auxiliary {
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)");
        if item.get("status").and_then(Value::as_str) == Some("migrate") {
            for target in item
                .get("targets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                validate_migration_target_cached(
                    root,
                    target,
                    true,
                    &mut strict_cache,
                    errors,
                    source,
                );
            }
        }
    }
    for asset in &assets {
        let source = asset
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)");
        if let Some(target) = asset.get("target").and_then(Value::as_str) {
            validate_migration_target_cached(root, target, true, &mut strict_cache, errors, source);
        }
    }

    for (source, required) in [
        (
            "tests/test_highrisk_modules.py",
            vec![
                "crates/sms-skills/tests/workspace_cleaner.rs",
                "crates/sms-skills/tests/version.rs",
                "crates/sms-skills/tests/sources.rs",
            ],
        ),
        (
            "tests/test_macos_keychain_guard.py",
            vec!["xtask/tests/shell_guards.rs"],
        ),
    ] {
        let entry = files
            .iter()
            .find(|file| file.get("source").and_then(Value::as_str) == Some(source));
        let Some(entry) = entry else {
            errors.push(format!("test_migration_map 缺少受保护模块 {source}"));
            continue;
        };
        if entry.get("status").and_then(Value::as_str) == Some("retire") {
            errors.push(format!("禁止把已有 Rust 测试目标的模块整体退休：{source}"));
        }
        let targets: BTreeSet<&str> = entry
            .get("targets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for target in required {
            if !targets.contains(target) {
                errors.push(format!("{source} 必须保留测试目标 {target}"));
            }
            if let Err(error) = resolve_assertion_target(root, target) {
                errors.push(format!("{source} 的目标测试无效：{error}"));
            }
        }
    }
}

fn validate_expected_changes_deep(root: &Path, value: &Value, errors: &mut Vec<String>) {
    if let Err(mut verify_errors) = crate::verify::validate_expected_changes(root) {
        errors.append(&mut verify_errors);
    }
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("expected_changes.json schema_version 必须为 1".to_string());
    }
    let Some(changes) = value.get("changes").and_then(Value::as_array) else {
        errors.push("expected_changes.json 缺少 changes 数组".to_string());
        return;
    };
    if changes.len() != 26 {
        errors.push(format!(
            "expected_changes.json 应包含 26 项，实际 {}",
            changes.len()
        ));
    }
    let mut seen_ids = BTreeSet::new();
    let mut exact_tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for change in changes {
        let id = change
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)")
            .to_string();
        if !seen_ids.insert(id.clone()) {
            errors.push(format!("expected_changes.json 重复 id：{id}"));
        }
        for field in [
            "category",
            "old_behavior",
            "new_behavior",
            "reason",
            "assertion_test",
        ] {
            if change
                .get(field)
                .and_then(Value::as_str)
                .is_none_or(|text| text.trim().is_empty())
            {
                errors.push(format!("expected_changes {id} 缺少非空 {field}"));
            }
        }
        let old = change
            .get("old_behavior")
            .and_then(Value::as_str)
            .unwrap_or("");
        let new = change
            .get("new_behavior")
            .and_then(Value::as_str)
            .unwrap_or("");
        if old == new && !old.is_empty() {
            errors.push(format!(
                "expected_changes {id} 的 old_behavior 与 new_behavior 相同"
            ));
        }
        let assertions = change
            .get("assertion_test")
            .and_then(Value::as_str)
            .unwrap_or("");
        let targets: Vec<&str> = assertions
            .split(';')
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .collect();
        let resolved_tests = exact_tests.entry(id.clone()).or_default();
        if targets.is_empty() {
            errors.push(format!("expected_changes {id} 缺少 assertion_test 目标"));
        }
        for target in targets {
            match resolve_assertion_target(root, target) {
                Ok(resolved) => {
                    if let Some(name) = resolved.name {
                        resolved_tests.insert(name);
                    }
                }
                Err(error) => {
                    errors.push(format!("expected_changes {id}：{error}"));
                }
            }
        }
    }
    let required: [(&str, &[&str]); 5] = [
        (
            "auth_secret_explicit_inputs",
            &[
                "set_auth_secret_requires_explicit_token_and_mode",
                "set_endpoint_auth_secret_requires_explicit_payload",
            ],
        ),
        (
            "rules_write_single_source",
            &["write_rules_requires_exactly_one_source"],
        ),
        (
            "version_early_no_side_effects",
            &[
                "version_and_help_have_no_side_effects",
                "outside_repo_prints_compiled_version",
            ],
        ),
        (
            "ai_confirm_tool_backend_only",
            &[
                "ai_confirm_tool_requires_backend_confirmation",
                "confirm_ai_tool_requires_issued_confirmation",
            ],
        ),
        (
            "open_url_windows_no_shell",
            &[
                "open_url_windows_uses_explorer_without_shell",
                "open_url_policy_has_no_cmd_start",
            ],
        ),
    ];
    for (id, tests) in required {
        match exact_tests.get(id) {
            Some(actual) => {
                for test_name in tests {
                    if !actual.contains(*test_name) {
                        errors.push(format!(
                            "expected_changes {id} 必须包含精确断言测试 {test_name}"
                        ));
                    }
                }
            }
            None => errors.push(format!("expected_changes 缺少必需条目 {id}")),
        }
    }
}

fn validate_deep(
    root: &Path,
    parsed: &BTreeMap<String, Value>,
    fixture_map: &BTreeMap<String, String>,
    errors: &mut Vec<String>,
) {
    if let Some(module_map) = parsed.get("module_map") {
        validate_module_map_deep(root, module_map, errors);
    }
    if let Some(migration_map) = parsed.get("test_migration_map") {
        validate_test_migration_map_deep(root, migration_map, errors);
    }
    if let Some(expected_changes) = parsed.get("expected_changes") {
        validate_expected_changes_deep(root, expected_changes, errors);
    }
    validate_security_assertion_targets(root, fixture_map, errors);
}

fn workspace_markers_present(root: &Path) -> bool {
    root.join("Cargo.toml").is_file()
        && (root.join("crates").is_dir()
            || root.join("src-tauri").is_dir()
            || root.join("xtask").is_dir())
}

fn validate_internal(root: &Path, deep: bool) -> Result<ParitySummary, Vec<String>> {
    let mut errors = Vec::new();
    let parity_dir = root.join("parity");
    let entries = match fs::read_dir(&parity_dir) {
        Ok(entries) => entries,
        Err(error) => {
            return Err(vec![format!("无法读取 {}：{error}", parity_dir.display())]);
        }
    };
    let mut parsed = BTreeMap::new();
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("无法读取 {}：{error}", path.display()));
                continue;
            }
        };
        let value: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(error) => {
                errors.push(format!("无法解析 {}：{error}", path.display()));
                continue;
            }
        };
        match value.get("schema_version").and_then(Value::as_u64) {
            Some(1) => {}
            Some(schema_version) => errors.push(format!(
                "parity/{stem}.json schema_version 必须为 1，实际 {schema_version}"
            )),
            None => errors.push(format!("parity/{stem}.json 缺少 schema_version")),
        }
        parsed.insert(stem.to_string(), value);
    }
    for required in REQUIRED_TOP_LEVEL {
        if !parsed.contains_key(*required) {
            errors.push(format!("缺少 parity/{required}.json"));
        }
    }

    let manifest_count = validate_manifest(root, &mut errors);
    let gui_fixture_count = validate_gui_fixtures(root, &mut errors);
    let module_map = parsed.get("module_map");
    let fixture_map = validate_fixture_map(root, module_map, &mut errors);
    let golden_count = validate_goldens(root, &fixture_map, &mut errors);
    validate_skip_baselines(root, &mut errors);
    if deep {
        validate_deep(root, &parsed, &fixture_map, &mut errors);
    }
    let mut seen = BTreeSet::new();
    errors.retain(|error| seen.insert(error.clone()));

    if errors.is_empty() {
        Ok(ParitySummary {
            golden_count,
            fixture_count: fixture_map.len().max(manifest_count).max(gui_fixture_count),
        })
    } else {
        Err(errors)
    }
}

pub fn validate(root: &Path) -> Result<ParitySummary, Vec<String>> {
    validate_internal(root, workspace_markers_present(root))
}

pub fn validate_full(root: &Path) -> Result<ParitySummary, Vec<String>> {
    validate_internal(root, true)
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    if parse_args(args)? {
        println!("{}", usage());
        return Ok(());
    }
    match validate_full(root) {
        Ok(summary) => {
            println!(
                "✓ parity 夹具、golden、模块映射与断言测试契约通过（{} 个 golden，{} 个 fixture）",
                summary.golden_count, summary.fixture_count
            );
            Ok(())
        }
        Err(errors) => Err(format!("parity 校验失败：\n  {}", errors.join("\n  "))),
    }
}
