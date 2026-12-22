//! High-risk MCP entry detection and legacy-channel inspection.
//!
//! The legacy checker is intentionally read-only. It never returns secret
//! values, and every gateway URL is stripped of credentials, queries and
//! fragments before it enters a report.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sms_config::normalized_name;
use sms_config::registry::expand_registry_path;

use crate::checker::{load_servers_from_text, prefer_url_entry};
use crate::{expand_user_path, sanitize_url};

const APP_CONTENTS: &str = ".app/contents/";
const INTERPRETERS: &[&str] = &[
    concat!("py", "thon"),
    concat!("py", "thon3"),
    "node",
    "bash",
    "sh",
    "zsh",
    "ruby",
    "perl",
];
const NOT_DETECTED: &str = "未检测到";

fn builtin_mcp_capable_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "Claude Code",
            "config_path": "~/.claude.json",
            "mcp_key_path": ["mcpServers"],
            "note": "全局 MCP 配置"
        }),
        json!({
            "name": "Cursor",
            "config_path": "~/.cursor/mcp.json",
            "mcp_key_path": ["mcpServers"],
            "note": "项目级/全局 MCP 配置"
        }),
        json!({
            "name": "Windsurf",
            "config_path": "~/.windsurf/mcp_config.json",
            "mcp_key_path": ["mcpServers"],
            "note": "全局 MCP 配置"
        }),
        json!({
            "name": "WorkBuddy",
            "config_path": "~/.workbuddy/mcp.json",
            "mcp_key_path": ["mcpServers"],
            "note": "全局 MCP 配置（原 CodeBuddy）"
        }),
        json!({
            "name": "Qoder",
            "config_path": "~/.qoder/settings.json",
            "mcp_key_path": ["mcpServers"],
            "note": "Qoder/通义灵码 MCP 配置"
        }),
        json!({
            "name": "Continue",
            "config_path": "~/.continue/config.json",
            "mcp_key_path": ["experimental", "mcpServers"],
            "note": "实验性 MCP 支持"
        }),
        json!({
            "name": "OpenCode",
            "config_path": "~/.config/opencode/opencode.json",
            "mcp_key_path": ["mcp"],
            "env_key": "environment",
            "note": "OpenCode 全局 MCP 配置"
        }),
        json!({
            "name": "Cherry Studio",
            "config_path": "~/.config/CherryStudio/mcp.json",
            "mcp_key_path": ["mcpServers"],
            "note": "MCP 配置存储在 IndexedDB 中"
        }),
        json!({
            "name": "Codex",
            "config_path": "~/.codex/config.toml",
            "mcp_key_path": ["mcp_servers"],
            "format": "toml",
            "note": "OpenAI Codex 全局 MCP 配置（TOML 格式）"
        }),
        json!({
            "name": "Reasonix",
            "config_path": "~/.reasonix/config.toml",
            "mcp_key_path": ["plugins"],
            "format": "reasonix_toml",
            "note": "Reasonix 全局 MCP 配置（TOML plugins 格式）"
        }),
    ]
}

fn overlay_tool(base: Option<&Value>, override_value: &Value) -> Value {
    let Some(base_object) = base.and_then(Value::as_object) else {
        return override_value.clone();
    };
    let Some(override_object) = override_value.as_object() else {
        return override_value.clone();
    };
    let mut merged = base_object.clone();
    for (key, value) in override_object {
        merged.insert(key.clone(), value.clone());
    }
    Value::Object(merged)
}

fn merge_tool_definitions(tools: &[Value], config: Option<&Value>) -> Vec<Value> {
    let mut overrides: Vec<Value> = Vec::new();
    if let Some(config_tools) = config
        .and_then(|value| value.get("mcp_tools"))
        .and_then(Value::as_array)
    {
        for tool in config_tools {
            if tool.get("name").and_then(Value::as_str).is_none()
                || tool.get("config_path").and_then(Value::as_str).is_none()
                || tool.get("mcp_key_path").and_then(Value::as_array).is_none()
            {
                continue;
            }
            overrides.push(tool.clone());
        }
    }
    overrides.extend(tools.iter().filter(|tool| tool.is_object()).cloned());

    let mut merged = Vec::new();
    let mut seen = BTreeSet::new();
    for builtin in builtin_mcp_capable_tools() {
        let name = builtin
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let normalized = normalized_name(&name);
        let matching: Vec<&Value> = overrides
            .iter()
            .filter(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|candidate| normalized_name(candidate) == normalized)
            })
            .collect();
        let mut resolved = builtin;
        for override_value in matching {
            resolved = overlay_tool(Some(&resolved), override_value);
        }
        seen.insert(normalized);
        merged.push(resolved);
    }
    for tool in overrides {
        let Some(name) = tool.get("name").and_then(Value::as_str) else {
            continue;
        };
        let normalized = normalized_name(name);
        if !normalized.is_empty() && seen.insert(normalized) {
            merged.push(tool);
        }
    }
    merged
}

fn env_home_root() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn normalize_path_text(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    let (prefix, rest) = if replaced.starts_with('/') {
        ("/", replaced.trim_start_matches('/'))
    } else if replaced.len() >= 3
        && replaced.as_bytes()[1] == b':'
        && replaced.as_bytes()[2] == b'/'
        && replaced.as_bytes()[0].is_ascii_alphabetic()
    {
        (&replaced[..3], replaced[3..].trim_start_matches('/'))
    } else {
        ("", replaced.as_str())
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if prefix.is_empty() {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    if prefix.is_empty() {
        if joined.is_empty() {
            ".".to_string()
        } else {
            joined
        }
    } else if prefix == "/" {
        format!("/{joined}")
    } else {
        format!("{prefix}{joined}")
    }
}

fn is_absolute_path_text(raw: &str) -> bool {
    let normalized = raw.trim().replace('\\', "/");
    normalized.starts_with('/')
        || (normalized.len() >= 3
            && normalized.as_bytes()[1] == b':'
            && normalized.as_bytes()[2] == b'/'
            && normalized.as_bytes()[0].is_ascii_alphabetic())
}

fn string_list(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn app_bundle_prefixes(tool: &Value, home_root: &Path) -> Vec<String> {
    let mut raw = string_list(tool, "app_bundles");
    if let Some(install) = tool.get("install") {
        raw.extend(string_list(install, "app_bundles"));
    }
    let mut prefixes = Vec::new();
    for item in raw {
        let expanded = expand_registry_path(&item, home_root);
        let normalized = normalize_path_text(&expanded.to_string_lossy());
        let trimmed = normalized.trim_end_matches('/').to_string();
        if !trimmed.is_empty() && !prefixes.contains(&trimmed) {
            prefixes.push(trimmed);
        }
    }
    prefixes
}

fn entry_paths(entry: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(command) = entry.get("command") {
        match command {
            Value::String(text) if !text.trim().is_empty() => {
                paths.push(text.trim().to_string());
            }
            Value::Array(items) => {
                if let Some(first) = items.first().and_then(Value::as_str) {
                    if !first.trim().is_empty() {
                        paths.push(first.trim().to_string());
                    }
                }
                for arg in items.iter().skip(1).filter_map(Value::as_str) {
                    if !arg.trim().is_empty() {
                        paths.push(arg.trim().to_string());
                    }
                }
            }
            _ => {}
        }
    }
    for arg in entry
        .get("args")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !arg.trim().is_empty() {
            paths.push(arg.trim().to_string());
        }
    }
    paths
}

fn matching_bundle(path: &str, prefixes: &[String]) -> Option<String> {
    if !is_absolute_path_text(path) {
        return None;
    }
    let normalized = normalize_path_text(path);
    for prefix in prefixes {
        if normalized == *prefix || normalized.starts_with(&format!("{prefix}/")) {
            return Some(prefix.clone());
        }
    }
    None
}

/// Decide whether an entry is likely bundled with the client and therefore
/// dangerous to remove without explicit confirmation.
///
/// R1: an absolute command/arg lives under the client's `app_bundles` prefix.
/// R2: a command/arg contains `.app/Contents/`.
/// R3: the key normalized equals the client name or one of its aliases; this is
///     skipped for entries already classified as attached.
pub fn is_high_risk_entry(entry: &Value, tool: &Value, is_attached: bool) -> (bool, String) {
    let home_root = env_home_root();
    is_high_risk_entry_with_home(entry, tool, is_attached, &home_root)
}

pub(crate) fn is_high_risk_entry_with_home(
    entry: &Value,
    tool: &Value,
    is_attached: bool,
    home_root: &Path,
) -> (bool, String) {
    let raw_key = entry.get("key").and_then(Value::as_str).unwrap_or("");
    let normalized_key = normalized_name(raw_key);

    if !normalized_key.is_empty() && !is_attached {
        let mut candidates = Vec::new();
        if let Some(name) = tool.get("name").and_then(Value::as_str) {
            candidates.push(name.to_string());
        }
        candidates.extend(string_list(tool, "aliases"));
        if candidates
            .iter()
            .any(|candidate| normalized_name(candidate) == normalized_key)
        {
            return (true, format!("条目名与客户端同名（{raw_key}）"));
        }
    }

    let prefixes = app_bundle_prefixes(tool, home_root);
    for path in entry_paths(entry) {
        if let Some(prefix) = matching_bundle(&path, &prefixes) {
            return (true, format!("命令位于 {prefix} 内（客户端自带）"));
        }
        let normalized = normalize_path_text(&path).to_ascii_lowercase();
        if normalized.contains(APP_CONTENTS) {
            return (true, "命令位于应用包内（客户端自带）".to_string());
        }
    }

    (false, String::new())
}

// ---------------------------------------------------------------------------
// Legacy channel checker
// ---------------------------------------------------------------------------

fn default_verify_script() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyChannelSpec {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub canonical: String,
    #[serde(default)]
    pub match_keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyDetectionBlock {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub server_name_keywords: Vec<String>,
    #[serde(default)]
    pub command_patterns: Vec<String>,
    #[serde(default)]
    pub env_keys: Vec<String>,
    #[serde(default)]
    pub url_pattern: String,
    #[serde(default)]
    pub gateway_url_env: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub placeholder_keys: Vec<String>,
    #[serde(default)]
    pub passthrough_patterns: Vec<String>,
    #[serde(default = "default_verify_script")]
    pub verify_script: bool,
    #[serde(default)]
    pub channels: Vec<LegacyChannelSpec>,
}

impl Default for LegacyDetectionBlock {
    fn default() -> Self {
        Self {
            label: String::new(),
            server_name_keywords: Vec::new(),
            command_patterns: Vec::new(),
            env_keys: Vec::new(),
            url_pattern: String::new(),
            gateway_url_env: String::new(),
            api_key_env: String::new(),
            placeholder_keys: Vec::new(),
            passthrough_patterns: Vec::new(),
            verify_script: true,
            channels: Vec::new(),
        }
    }
}

impl LegacyDetectionBlock {
    pub fn hermes_default() -> Self {
        Self {
            label: "hermes".to_string(),
            server_name_keywords: vec!["hermes".to_string()],
            command_patterns: vec!["hermes-bridge".to_string()],
            env_keys: vec![
                "NAS_GATEWAY_URL".to_string(),
                "NAS_API_KEY".to_string(),
                "NAS_MODEL".to_string(),
            ],
            url_pattern: r"nas[-_\./].*:\d+".to_string(),
            gateway_url_env: "NAS_GATEWAY_URL".to_string(),
            api_key_env: "NAS_API_KEY".to_string(),
            placeholder_keys: vec!["REPLACE_ME".to_string(), "your-key-here".to_string()],
            passthrough_patterns: vec!["v2-bridge".to_string(), "mcp-bridge".to_string()],
            verify_script: true,
            channels: vec![
                LegacyChannelSpec {
                    label: "nas".to_string(),
                    canonical: "hermes-nas".to_string(),
                    match_keywords: vec!["nas".to_string()],
                },
                LegacyChannelSpec {
                    label: "memory".to_string(),
                    canonical: "hermes-memory".to_string(),
                    match_keywords: vec!["memory".to_string()],
                },
                LegacyChannelSpec {
                    label: "gateway".to_string(),
                    canonical: "hermes-gateway".to_string(),
                    match_keywords: vec!["gateway".to_string()],
                },
            ],
        }
    }

    fn with_derived_env_fields(mut self) -> Self {
        if self.gateway_url_env.trim().is_empty() {
            if let Some(key) = self
                .env_keys
                .iter()
                .find(|key| key.trim().ends_with("_URL"))
            {
                self.gateway_url_env = key.trim().to_string();
            }
        }
        if self.api_key_env.trim().is_empty() {
            if let Some(key) = self.env_keys.iter().find(|key| {
                let upper = key.trim().to_ascii_uppercase();
                upper.ends_with("_KEY") || upper.ends_with("_TOKEN") || upper.ends_with("_SECRET")
            }) {
                self.api_key_env = key.trim().to_string();
            }
        }
        self
    }

    pub fn from_value(value: &Value) -> Self {
        let mut block = Self::default();
        let Some(object) = value.as_object() else {
            return block;
        };
        for (field, target) in [
            ("label", &mut block.label),
            ("url_pattern", &mut block.url_pattern),
            ("gateway_url_env", &mut block.gateway_url_env),
            ("api_key_env", &mut block.api_key_env),
        ] {
            if let Some(text) = object.get(field).and_then(Value::as_str) {
                *target = text.trim().to_string();
            }
        }
        for (field, target) in [
            ("server_name_keywords", &mut block.server_name_keywords),
            ("command_patterns", &mut block.command_patterns),
            ("env_keys", &mut block.env_keys),
            ("placeholder_keys", &mut block.placeholder_keys),
            ("passthrough_patterns", &mut block.passthrough_patterns),
        ] {
            if let Some(items) = object.get(field).and_then(Value::as_array) {
                *target = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(str::to_string)
                    .collect();
            }
        }
        if let Some(verify) = object.get("verify_script").and_then(Value::as_bool) {
            block.verify_script = verify;
        }
        if let Some(channels) = object.get("channels").and_then(Value::as_array) {
            block.channels = channels
                .iter()
                .filter_map(|channel| {
                    let channel = channel.as_object()?;
                    Some(LegacyChannelSpec {
                        label: channel
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        canonical: channel
                            .get("canonical")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string(),
                        match_keywords: channel
                            .get("match_keywords")
                            .and_then(Value::as_array)
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::trim)
                                    .filter(|item| !item.is_empty())
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    })
                })
                .collect();
        }
        block
    }
}

fn resolve_detections(profile: Option<&Value>) -> Vec<LegacyDetectionBlock> {
    let source = profile.and_then(|value| {
        if value.get("legacy_detection").is_some() {
            Some(value)
        } else if let Some(active) = value.get("active_profile").and_then(Value::as_str) {
            value
                .get("profiles")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(active))
        } else {
            None
        }
    });
    let Some(detection) = source.and_then(|value| value.get("legacy_detection")) else {
        return vec![LegacyDetectionBlock::hermes_default()];
    };
    match detection {
        Value::Null => vec![LegacyDetectionBlock::hermes_default()],
        Value::Object(_) => {
            let mut block = LegacyDetectionBlock::from_value(detection).with_derived_env_fields();
            if block.label.is_empty() {
                block.label = "hermes".to_string();
            }
            vec![block]
        }
        Value::Array(items) => {
            let blocks: Vec<LegacyDetectionBlock> = items
                .iter()
                .filter(|item| item.is_object())
                .map(|item| LegacyDetectionBlock::from_value(item).with_derived_env_fields())
                .collect();
            if blocks.is_empty() {
                vec![LegacyDetectionBlock::hermes_default()]
            } else {
                blocks
            }
        }
        _ => vec![LegacyDetectionBlock::hermes_default()],
    }
}

fn profile_name(profile: Option<&Value>) -> String {
    profile
        .and_then(|value| {
            value.get("name").and_then(Value::as_str).or_else(|| {
                value
                    .get("active_profile")
                    .and_then(Value::as_str)
                    .and_then(|active| {
                        value
                            .get("profiles")
                            .and_then(Value::as_object)
                            .and_then(|profiles| profiles.get(active))
                            .and_then(|profile| profile.get("name"))
                            .and_then(Value::as_str)
                    })
            })
        })
        .unwrap_or("")
        .trim()
        .to_string()
}

fn legacy_channel_of(name: &str, channels: &[LegacyChannelSpec], profile: &str) -> String {
    let lowered = name.to_ascii_lowercase();
    for channel in channels {
        for keyword in &channel.match_keywords {
            if !keyword.is_empty() && lowered.contains(&keyword.to_ascii_lowercase()) {
                return channel.label.clone();
            }
        }
    }
    if !profile.is_empty() && lowered == profile.to_ascii_lowercase() {
        if let Some(first) = channels.first() {
            return first.label.clone();
        }
    }
    String::new()
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LegacyServerMatch {
    pub name: String,
    pub kind: String,
    pub match_reason: String,
    pub gateway_url: String,
    pub has_env: bool,
    pub args_count: usize,
    pub script_exists: Option<bool>,
    pub key_valid: Option<bool>,
    pub deep_check_note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LegacyChannelCheck {
    pub name: String,
    pub mcp_capable: bool,
    pub installed: bool,
    pub has_mcp_config: bool,
    pub connected: bool,
    pub servers: Vec<LegacyServerMatch>,
    pub mcp_servers_count: usize,
    pub config_path: String,
    pub note: String,
    pub channel_complete: bool,
    pub missing_channels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyReport {
    pub capable_total: usize,
    pub capable_checked: usize,
    pub connected: usize,
    pub disconnected: usize,
    pub gateway_url: String,
    pub tools: Vec<LegacyChannelCheck>,
}

fn sanitize_gateway_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let sanitized = sanitize_url(trimmed);
    if sanitized == "<invalid-url>" {
        "<invalid-url>".to_string()
    } else {
        sanitized
    }
}

fn command_in_path(command: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|directory| {
        let candidate = directory.join(command);
        if candidate.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                return fs::metadata(&candidate)
                    .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false);
            }
            #[cfg(not(unix))]
            {
                return true;
            }
        }
        false
    })
}

fn script_exists(script: &str, home_root: &Path) -> bool {
    let trimmed = script.trim();
    if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return false;
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return expand_user_path(trimmed, home_root).is_file();
    }
    command_in_path(trimmed)
}

struct LegacyEvaluation {
    is_legacy: bool,
    server: LegacyServerMatch,
}

fn check_legacy_server(
    server_name: &str,
    server_config: &Value,
    env_key: &str,
    detection: &LegacyDetectionBlock,
    home_root: &Path,
) -> LegacyEvaluation {
    let mut is_legacy = false;
    let mut match_reason = String::new();

    let name_lower = server_name.to_ascii_lowercase();
    for keyword in &detection.server_name_keywords {
        if !keyword.is_empty() && name_lower.contains(&keyword.to_ascii_lowercase()) {
            is_legacy = true;
            match_reason = format!("服务名包含 '{keyword}'");
            break;
        }
    }

    let (command, mut args) = match server_config.get("command") {
        Some(Value::String(text)) => (
            text.trim().to_string(),
            server_config
                .get("args")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        ),
        Some(Value::Array(items)) => {
            let mut strings = items.iter().filter_map(Value::as_str).map(str::to_string);
            let command = strings.next().unwrap_or_default();
            let mut args: Vec<String> = strings.collect();
            if let Some(extra) = server_config.get("args").and_then(Value::as_array) {
                args.extend(extra.iter().filter_map(Value::as_str).map(str::to_string));
            }
            (command, args)
        }
        _ => (
            String::new(),
            server_config
                .get("args")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        ),
    };
    if !command.is_empty() {
        args.retain(|arg| !arg.is_empty());
    }
    let full_command = if args.is_empty() {
        command.clone()
    } else {
        format!("{command} {}", args.join(" "))
    };
    for pattern in &detection.command_patterns {
        if !pattern.is_empty() && full_command.contains(pattern) {
            is_legacy = true;
            if match_reason.is_empty() {
                match_reason = format!("命令包含 '{pattern}'");
            }
            break;
        }
    }

    let env = server_config
        .get(env_key)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut raw_gateway_url = String::new();
    for key in &detection.env_keys {
        if env.contains_key(key) {
            is_legacy = true;
            if match_reason.is_empty() {
                match_reason = format!("环境变量包含 '{key}'");
            }
            if !detection.gateway_url_env.is_empty() && key == &detection.gateway_url_env {
                if let Some(value) = env.get(key).and_then(Value::as_str) {
                    raw_gateway_url = value.trim().to_string();
                }
            }
            break;
        }
    }

    if raw_gateway_url.is_empty() {
        let candidate = env
            .get(&detection.gateway_url_env)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                server_config
                    .get("url")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            });
        if let Some(url) = candidate {
            let matches_pattern = if detection.url_pattern.trim().is_empty() {
                false
            } else {
                RegexBuilder::new(&detection.url_pattern)
                    .case_insensitive(true)
                    .build()
                    .map(|regex| regex.is_match(&url))
                    .unwrap_or(false)
            };
            if matches_pattern {
                raw_gateway_url = url;
                is_legacy = true;
                if match_reason.is_empty() {
                    match_reason = "URL 匹配 legacy 模式".to_string();
                }
            }
        }
    }

    let secret_env = detection.api_key_env.trim().to_string();
    let secret_value = if secret_env.is_empty() {
        String::new()
    } else {
        env.get(&secret_env)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let placeholder = !secret_value.is_empty()
        && detection
            .placeholder_keys
            .iter()
            .any(|placeholder| placeholder == &secret_value);

    let mut script_exists_value = None;
    let mut key_valid = None;
    let mut deep_check_note = String::new();
    if detection.verify_script {
        let script = args.first().cloned().unwrap_or_else(|| command.clone());
        let command_basename = Path::new(&command)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let selected_script = if !command.is_empty()
            && INTERPRETERS.contains(&command_basename)
            && !args.is_empty()
        {
            args.first().cloned().unwrap_or_default()
        } else {
            script
        };
        if !selected_script.is_empty()
            && !selected_script.starts_with("http://")
            && !selected_script.starts_with("https://")
        {
            let exists = script_exists(&selected_script, home_root);
            script_exists_value = Some(exists);
            if !exists {
                deep_check_note = "脚本不存在".to_string();
            } else if is_legacy {
                let passthrough = detection
                    .passthrough_patterns
                    .iter()
                    .any(|pattern| !pattern.is_empty() && selected_script.contains(pattern));
                if !secret_value.is_empty() {
                    key_valid = Some(!placeholder);
                    if placeholder {
                        deep_check_note = format!("{secret_env} 是占位值，网关会拒绝认证");
                    }
                } else if !passthrough
                    && !detection.gateway_url_env.is_empty()
                    && env
                        .get(&detection.gateway_url_env)
                        .and_then(Value::as_str)
                        .is_some_and(|value| !value.trim().is_empty())
                {
                    key_valid = Some(false);
                    deep_check_note = format!("有 {} 但缺 {secret_env}", detection.gateway_url_env);
                } else if passthrough {
                    key_valid = Some(true);
                }
            }
        }
    } else if is_legacy {
        if raw_gateway_url.is_empty() {
            key_valid = Some(false);
            let missing = if !detection.gateway_url_env.is_empty() {
                detection.gateway_url_env.clone()
            } else {
                secret_env.clone()
            };
            deep_check_note = format!("缺少 {missing}");
        } else if secret_value.is_empty() {
            key_valid = Some(false);
            deep_check_note = format!("缺少 {secret_env}");
        } else if placeholder {
            key_valid = Some(false);
            deep_check_note = format!("{secret_env} 是占位值");
        } else {
            key_valid = Some(true);
        }
    }

    LegacyEvaluation {
        is_legacy,
        server: LegacyServerMatch {
            name: server_name.to_string(),
            kind: detection.label.clone(),
            match_reason,
            gateway_url: sanitize_gateway_url(&raw_gateway_url),
            has_env: !env.is_empty(),
            args_count: args.len(),
            script_exists: script_exists_value,
            key_valid,
            deep_check_note,
        },
    }
}

fn tool_installed(tool: &Value, home_root: &Path) -> bool {
    if let Some(flag) = tool.get("is_installed").and_then(Value::as_bool) {
        return flag;
    }
    if let Some(flag) = tool.get("installed").and_then(Value::as_bool) {
        return flag;
    }
    let mut bundles = string_list(tool, "app_bundles");
    let mut commands = string_list(tool, "commands");
    let mut configs = string_list(tool, "config_paths");
    if let Some(install) = tool.get("install") {
        bundles.extend(string_list(install, "app_bundles"));
        commands.extend(string_list(install, "commands"));
        configs.extend(string_list(install, "config_paths"));
    }
    if bundles
        .iter()
        .any(|raw| expand_registry_path(raw, home_root).exists())
    {
        return true;
    }
    for raw in commands {
        let path = Path::new(&raw);
        if path.components().count() > 1 {
            if expand_registry_path(&raw, home_root).is_file() {
                return true;
            }
        } else if command_in_path(&raw) {
            return true;
        }
    }
    if let Some(raw) = tool.get("config_path").and_then(Value::as_str) {
        if !raw.trim().is_empty() && expand_registry_path(raw, home_root).is_file() {
            return true;
        }
    }
    configs
        .iter()
        .any(|raw| expand_registry_path(raw, home_root).is_file())
}

fn load_legacy_servers(tool: &Value, home_root: &Path) -> (Map<String, Value>, bool, String) {
    let primary_raw = tool
        .get("config_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let primary_format = tool.get("format").and_then(Value::as_str).unwrap_or("json");
    let primary_key_path: Vec<String> = tool
        .get("mcp_key_path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .filter(|items: &Vec<String>| !items.is_empty())
        .unwrap_or_else(|| vec!["mcpServers".to_string()]);

    let mut servers = Map::new();
    let mut config_exists = false;
    let mut parse_notes = Vec::new();

    let mut load_one = |path: &Path, format: &str, key_path: &[String]| {
        if !path.is_file() {
            return;
        }
        config_exists = true;
        match fs::read_to_string(path) {
            Ok(text) => match load_servers_from_text(&text, format, key_path) {
                Ok(found) => {
                    for (name, entry) in found {
                        let merged = prefer_url_entry(servers.get(&name), entry);
                        servers.insert(name, merged);
                    }
                }
                Err(_) => parse_notes.push("MCP 配置无法解析".to_string()),
            },
            Err(_) => parse_notes.push("MCP 配置无法读取".to_string()),
        }
    };

    if !primary_raw.is_empty() {
        let primary = expand_registry_path(primary_raw, home_root);
        load_one(&primary, primary_format, &primary_key_path);
    }
    for candidate in tool
        .get("config_candidates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(candidate) = candidate.as_object() else {
            continue;
        };
        let raw = candidate
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw.is_empty() {
            continue;
        }
        let format = candidate
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or(primary_format);
        let key_path: Vec<String> = candidate
            .get("key_path")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .filter(|items: &Vec<String>| !items.is_empty())
            .unwrap_or_else(|| primary_key_path.clone());
        let path = expand_registry_path(raw, home_root);
        load_one(&path, format, &key_path);
    }
    let note = parse_notes.first().cloned().unwrap_or_default();
    (servers, config_exists, note)
}

/// Check every MCP-capable client for declared legacy channels.
pub fn check_legacy_channels(
    tools: &[Value],
    config: Option<&Value>,
    profile: Option<&Value>,
) -> LegacyReport {
    let home_root = env_home_root();
    check_legacy_channels_with_home(tools, config, profile, &home_root)
}

pub fn check_legacy_channels_with_home(
    tools: &[Value],
    config: Option<&Value>,
    profile: Option<&Value>,
    home_root: &Path,
) -> LegacyReport {
    let detections = resolve_detections(profile);
    let profile_label = profile_name(profile);

    let merged_tools = merge_tool_definitions(tools, config);
    let tool_defs: Vec<&Value> = merged_tools.iter().collect();

    let mut results = Vec::with_capacity(tool_defs.len());
    let mut connected_count = 0usize;
    let mut disconnected_count = 0usize;
    let mut gateway_url = String::new();

    for tool in tool_defs {
        let tool_name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Unknown")
            .to_string();
        let explicit_installed = tool_installed(tool, home_root);
        let (servers, has_mcp_config, parse_note) = load_legacy_servers(tool, home_root);
        let installed = explicit_installed || has_mcp_config;
        let config_path = tool
            .get("config_path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let env_key = tool.get("env_key").and_then(Value::as_str).unwrap_or("env");

        let mut result = LegacyChannelCheck {
            name: tool_name,
            mcp_capable: true,
            installed,
            has_mcp_config,
            connected: false,
            servers: Vec::new(),
            mcp_servers_count: servers.len(),
            config_path,
            note: tool
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            channel_complete: false,
            missing_channels: Vec::new(),
        };

        if !has_mcp_config {
            result.note = if installed {
                "MCP 配置不存在".to_string()
            } else {
                "工具未安装".to_string()
            };
            results.push(result);
            continue;
        }

        let mut seen_servers = BTreeSet::new();
        for block in &detections {
            for (server_name, server_config) in &servers {
                if seen_servers.contains(server_name) {
                    continue;
                }
                let evaluation =
                    check_legacy_server(server_name, server_config, env_key, block, home_root);
                if evaluation.is_legacy {
                    seen_servers.insert(server_name.clone());
                    if !evaluation.server.gateway_url.is_empty() {
                        gateway_url = evaluation.server.gateway_url.clone();
                    }
                    result.servers.push(evaluation.server);
                }
            }
        }

        if result.servers.is_empty() {
            if !parse_note.is_empty() {
                result.note = parse_note;
            } else if servers.is_empty() {
                result.note = "MCP 配置为空".to_string();
            } else {
                let others: Vec<&str> = servers.keys().take(3).map(String::as_str).collect();
                result.note = format!(
                    "已配置 {} 个 MCP 服务，但未接入 legacy: {}",
                    servers.len(),
                    others.join(", ")
                );
            }
            if has_mcp_config {
                disconnected_count += 1;
            }
        } else {
            result.connected = true;
            connected_count += 1;
            let mut present = BTreeSet::new();
            for block in &detections {
                for server in &result.servers {
                    let label = legacy_channel_of(&server.name, &block.channels, &profile_label);
                    if !label.is_empty() {
                        present.insert(label);
                    }
                }
            }
            let mut missing = Vec::new();
            for block in &detections {
                for channel in &block.channels {
                    if !channel.label.is_empty()
                        && !present.contains(&channel.label)
                        && !missing.contains(&channel.label)
                    {
                        missing.push(channel.label.clone());
                    }
                }
            }
            result.channel_complete = missing.is_empty();
            result.missing_channels = missing;
        }
        results.push(result);
    }

    LegacyReport {
        capable_total: results.len(),
        capable_checked: results.iter().filter(|item| item.has_mcp_config).count(),
        connected: connected_count,
        disconnected: disconnected_count,
        gateway_url: if gateway_url.is_empty() {
            NOT_DETECTED.to_string()
        } else {
            sanitize_gateway_url(&gateway_url)
        },
        tools: results,
    }
}

pub fn format_legacy_report(report: &LegacyReport) -> String {
    let gateway = if report.gateway_url.trim().is_empty() || report.gateway_url == NOT_DETECTED {
        NOT_DETECTED.to_string()
    } else {
        sanitize_gateway_url(&report.gateway_url)
    };
    let mut lines = vec![
        "=".repeat(60),
        "  Legacy 通道连通性检查报告".to_string(),
        "=".repeat(60),
        String::new(),
        format!("  Gateway: {gateway}"),
        String::new(),
        format!("  支持 MCP 的工具总数: {}", report.capable_total),
        format!("  已检查配置:          {}", report.capable_checked),
        format!("  已接入 legacy:       {}", report.connected),
        format!("  未接入 legacy:       {}", report.disconnected),
        String::new(),
        "── 工具清单 ──".to_string(),
        String::new(),
    ];
    for tool in &report.tools {
        let icon_installed = if tool.installed { "✅" } else { "❌" };
        let icon_legacy = if tool.connected {
            "🟢"
        } else if tool.installed {
            "🔴"
        } else {
            "⚪"
        };
        if tool.connected {
            let server_names = tool
                .servers
                .iter()
                .map(|server| {
                    if server.kind.is_empty() {
                        server.name.clone()
                    } else {
                        format!("{}[{}]", server.name, server.kind)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let completeness = if tool.channel_complete {
                "通道完整 ✅".to_string()
            } else if tool.missing_channels.is_empty() {
                "通道不完整".to_string()
            } else {
                format!("⚠️ 缺 {}", tool.missing_channels.join("、"))
            };
            lines.push(format!(
                "  {icon_legacy} {icon_installed} {:<15} legacy ✓ [{server_names}]  {completeness}",
                tool.name
            ));
            for server in &tool.servers {
                let note = if server.deep_check_note.is_empty() {
                    String::new()
                } else {
                    format!("  ⚠️ {}", server.deep_check_note)
                };
                if let Some(script) = server.script_exists {
                    let script_icon = if script { "✅" } else { "❌" };
                    let key_icon = if server.key_valid == Some(true) {
                        "✅"
                    } else {
                        "❌"
                    };
                    lines.push(format!(
                        "      └ {}: 脚本{script_icon} key{key_icon}{note}",
                        server.name
                    ));
                } else if let Some(key) = server.key_valid {
                    let key_icon = if key { "✅" } else { "❌" };
                    lines.push(format!("      └ {}: token{key_icon}{note}", server.name));
                } else if !note.is_empty() {
                    lines.push(format!("      └ {}:{note}", server.name));
                }
            }
        } else if tool.installed {
            lines.push(format!(
                "  {icon_legacy} {icon_installed} {:<15} legacy ✗  {}",
                tool.name, tool.note
            ));
        } else {
            lines.push(format!(
                "  {icon_legacy} {icon_installed} {:<15} 未安装",
                tool.name
            ));
        }
    }
    lines.extend([String::new(), "=".repeat(60)]);
    lines.join("\n")
}
