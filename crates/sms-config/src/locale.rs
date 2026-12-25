use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sms_contracts::snapshot::{LanguagesView, LocaleBundle, LocaleInfo};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

use crate::config_store::read_config;

pub const BASE_LANG: &str = "zh";
const EMBEDDED_ZH: &str = include_str!("../../../locale/zh.json");
const EMBEDDED_EN: &str = include_str!("../../../locale/en.json");

pub fn is_english(code: &str) -> bool {
    let normalized = code.trim().to_ascii_lowercase().replace('_', "-");
    normalized == "en" || normalized.starts_with("en-")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleBundleView {
    pub code: String,
    pub base: String,
    pub messages: BTreeMap<String, String>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleImportResult {
    pub code: String,
    pub path: PathBuf,
    pub accepted: usize,
    pub ignored: Vec<String>,
    pub ignored_count: usize,
    pub overwritten: bool,
    pub total_keys: usize,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleTemplateView {
    pub code: String,
    pub content: String,
}

pub fn validate_code(code: &str) -> Result<String, AppError> {
    let value = code.trim();
    let mut chars = value.chars();
    let valid = chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && value.len() <= 24
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '-');
    if !valid {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("非法语言代码：{code:?}"),
        ));
    }
    Ok(value.to_string())
}

fn embedded_message(code: &str) -> Option<&'static str> {
    match code {
        "zh" => Some(EMBEDDED_ZH),
        "en" => Some(EMBEDDED_EN),
        _ => None,
    }
}

/// Return the compile-time embedded locale pack, if one exists for `code`.
pub fn builtin_locale_text(code: &str) -> Option<&'static str> {
    let code = validate_code(code).ok()?;
    embedded_message(&code)
}

fn parse_locale_json(text: &str) -> Option<BTreeMap<String, serde_json::Value>> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let mut out = BTreeMap::new();
    for (key, value) in object {
        if key == "_meta" {
            if value.is_object() {
                out.insert(key.clone(), value.clone());
            }
        } else if !key.starts_with('_') && value.is_string() {
            out.insert(key.clone(), value.clone());
        }
    }
    Some(out)
}

fn read_locale_file(path: &PathBuf) -> Option<BTreeMap<String, serde_json::Value>> {
    let text = fs::read_to_string(path).ok()?;
    parse_locale_json(&text)
}

fn read_messages_map(
    paths: &AppPaths,
    code: &str,
) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    let mut merged = BTreeMap::new();
    if let Some(text) = embedded_message(code) {
        if let Some(entries) = parse_locale_json(text) {
            merged.extend(entries);
        }
    }
    let resource = paths
        .resource_dir()
        .join("locale")
        .join(format!("{code}.json"));
    if resource.is_file() {
        if let Some(entries) = read_locale_file(&resource) {
            merged.extend(entries);
        }
    } else if let Some(repo_locale) = paths
        .resource_dir()
        .parent()
        .map(|parent| parent.join("locale").join(format!("{code}.json")))
    {
        if repo_locale.is_file() {
            if let Some(entries) = read_locale_file(&repo_locale) {
                merged.extend(entries);
            }
        }
    }
    let custom = paths.locales_dir().join(format!("{code}.json"));
    if custom.is_file() {
        if let Some(entries) = read_locale_file(&custom) {
            merged.extend(entries);
        }
    }
    Ok(merged)
}

fn message_strings(data: &BTreeMap<String, serde_json::Value>) -> BTreeMap<String, String> {
    data.iter()
        .filter(|(key, _)| key.as_str() != "_meta")
        .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
        .collect()
}

fn meta_name(data: &BTreeMap<String, serde_json::Value>, code: &str) -> String {
    data.get("_meta")
        .and_then(serde_json::Value::as_object)
        .and_then(|meta| meta.get("name"))
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(code)
        .to_string()
}

fn scan_locale_codes(directory: &PathBuf) -> Vec<String> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut codes: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.path().file_name()?.to_str().map(str::to_string))
        .filter_map(|name| name.strip_suffix(".json").map(str::to_string))
        .filter(|code| validate_code(code).is_ok())
        .collect();
    codes.sort();
    codes.dedup();
    codes
}

pub fn list_languages(paths: &AppPaths) -> Result<LanguagesView, AppError> {
    let mut builtin = BTreeSet::from(["en".to_string(), BASE_LANG.to_string()]);
    let resource_locale = paths.resource_dir().join("locale");
    if resource_locale.is_dir() {
        builtin.extend(scan_locale_codes(&resource_locale));
    }
    let mut builtin_rows = Vec::new();
    for code in builtin {
        let data = read_messages_map(paths, &code)?;
        builtin_rows.push(LocaleInfo {
            name: meta_name(&data, &code),
            code,
            source: "builtin".to_string(),
        });
    }
    builtin_rows
        .sort_by(|a, b| (a.code != BASE_LANG, &a.code).cmp(&(b.code != BASE_LANG, &b.code)));
    let mut custom_rows = Vec::new();
    for code in scan_locale_codes(&paths.locales_dir()) {
        let data = read_messages_map(paths, &code)?;
        custom_rows.push(LocaleInfo {
            name: meta_name(&data, &code),
            code,
            source: "custom".to_string(),
        });
    }
    let config = read_config(&paths.config_path()).unwrap_or_else(|_| serde_json::json!({}));
    let current = read_setting(&config).to_string();
    Ok(LanguagesView {
        builtin: builtin_rows,
        current,
        custom: custom_rows,
    })
}

pub fn load_messages(paths: &AppPaths, code: &str) -> Result<BTreeMap<String, String>, AppError> {
    let code = validate_code(code)?;
    Ok(message_strings(&read_messages_map(paths, &code)?))
}

pub fn bundle(paths: &AppPaths, code: &str) -> Result<LocaleBundleView, AppError> {
    let code = validate_code(code)?;
    let base = load_messages(paths, BASE_LANG)?;
    let target = if code == BASE_LANG {
        BTreeMap::new()
    } else {
        load_messages(paths, &code)?
    };
    let mut messages = base.clone();
    messages.extend(target.clone());
    let missing = base
        .keys()
        .filter(|key| !target.contains_key(*key))
        .cloned()
        .collect();
    Ok(LocaleBundleView {
        code,
        base: BASE_LANG.to_string(),
        messages,
        missing,
    })
}

pub fn bundle_dto(bundle: &LocaleBundleView) -> LocaleBundle {
    LocaleBundle {
        code: bundle.code.clone(),
        entries: bundle.messages.clone(),
    }
}

pub fn read_setting(config: &serde_json::Value) -> &str {
    let raw = config
        .get("settings")
        .and_then(|settings| settings.get("language"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim();
    if raw.is_empty() || validate_code(raw).is_err() {
        BASE_LANG
    } else {
        raw
    }
}

pub fn set_language(
    paths: &AppPaths,
    config: &mut serde_json::Value,
    code: &str,
) -> Result<String, AppError> {
    let code = validate_code(code)?;
    let available = list_languages(paths)?;
    let known = available
        .builtin
        .iter()
        .chain(available.custom.iter())
        .any(|item| item.code == code);
    if !known {
        let mut names: Vec<String> = available
            .builtin
            .into_iter()
            .chain(available.custom)
            .map(|item| item.code)
            .collect();
        names.sort();
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("未知语言：{code}（可用：{}）", names.join(", ")),
        ));
    }
    let object = config
        .as_object_mut()
        .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "config root must be a mapping"))?;
    let settings = object
        .entry("settings")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !settings.is_object() {
        *settings = serde_json::Value::Object(serde_json::Map::new());
    }
    settings
        .as_object_mut()
        .expect("object ensured above")
        .insert(
            "language".to_string(),
            serde_json::Value::String(code.clone()),
        );
    Ok(code)
}

pub fn template(paths: &AppPaths, code: &str) -> Result<LocaleTemplateView, AppError> {
    let code = validate_code(code)?;
    let base = read_messages_map(paths, BASE_LANG)?;
    let mut output = serde_json::Map::new();
    output.insert(
        "_meta".to_string(),
        serde_json::json!({
            "name": format!("Your language ({code})"),
            "code": code,
            "note": "Missing keys fall back to the baseline language (zh). Do not translate {placeholders}."
        }),
    );
    output.insert(
        "_help".to_string(),
        serde_json::json!({
            "how": "Copy locale/zh.json, rename the file to <code>.json, then translate the values. Keys must not be changed.",
            "place": "Put the file in data/locales/ (listed by --list-languages).",
            "fallback": "Any key you omit falls back to the baseline language.",
            "keys": "Keys starting with an underscore (_meta / _help) are ignored."
        }),
    );
    for (key, value) in base {
        if key.starts_with('_') {
            continue;
        }
        output.insert(key, value);
    }
    let content = serde_json::to_string_pretty(&serde_json::Value::Object(output))
        .map_err(|error| AppError::new(ErrorCode::ConfigError, error.to_string()))?
        + "\n";
    Ok(LocaleTemplateView { code, content })
}

pub fn import_pack(
    paths: &AppPaths,
    code: &str,
    data: &serde_json::Value,
    overwrite: bool,
    dry_run: bool,
) -> Result<LocaleImportResult, AppError> {
    let code = validate_code(code)?;
    let object = data
        .as_object()
        .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "语言包必须是 JSON 对象"))?;
    let base = read_messages_map(paths, BASE_LANG)?;
    let base_keys: BTreeSet<String> = base
        .keys()
        .filter(|key| !key.starts_with('_'))
        .cloned()
        .collect();
    let path = paths.locales_dir().join(format!("{code}.json"));
    let existed = path.is_file();
    if existed && !overwrite {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("{code} 已存在于 data/locales/（加 --overwrite 才会覆盖）"),
        ));
    }
    let mut clean = serde_json::Map::new();
    let mut ignored = Vec::new();
    for (key, value) in object {
        if key.starts_with('_') {
            continue;
        }
        if !value.is_string() || !base_keys.contains(key) {
            ignored.push(key.clone());
            continue;
        }
        clean.insert(key.clone(), value.clone());
    }
    if clean.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "语言包里没有任何可用的键（键名须与 locale/zh.json 一致）",
        ));
    }
    let mut payload = serde_json::Map::new();
    if let Some(meta) = object.get("_meta").and_then(serde_json::Value::as_object) {
        let mut filtered = serde_json::Map::new();
        for key in ["name", "code", "note"] {
            if let Some(value) = meta.get(key) {
                filtered.insert(
                    key.to_string(),
                    serde_json::Value::String(value.to_string()),
                );
            }
        }
        payload.insert("_meta".to_string(), serde_json::Value::Object(filtered));
    }
    payload.extend(clean);
    let accepted = payload
        .len()
        .saturating_sub(usize::from(payload.contains_key("_meta")));
    let rendered = serde_json::to_string_pretty(&serde_json::Value::Object(payload))
        .map_err(|error| AppError::new(ErrorCode::ConfigError, error.to_string()))?
        + "\n";
    if !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
        }
        AtomicFileStore::always().atomic_write_with_options(
            &path,
            rendered.as_bytes(),
            FileMode::Exact(0o644),
            AtomicWriteOptions { backup: true },
        )?;
    }
    Ok(LocaleImportResult {
        code,
        path,
        accepted,
        ignored: ignored.iter().take(20).cloned().collect(),
        ignored_count: ignored.len(),
        overwritten: existed,
        total_keys: base_keys.len(),
        dry_run,
    })
}
