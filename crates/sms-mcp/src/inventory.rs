//! Read-only MCP inventory, attachment consistency and duplicate URL analysis.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sms_config::normalized_name;
use sms_contracts::snapshot::{McpClientInventory, McpInventory, McpInventoryEntry};
use sms_contracts::AppError;
use sms_foundation::paths::AppPaths;

use crate::checker::{expand_client_path, load_mcp_servers, prefer_url_entry};
use crate::endpoint_library::{
    effective_tools_with_attach, profiles_in_order, resolve_client_attach, resolved_mcp_config,
};
use crate::risk::is_high_risk_entry_with_home;
use crate::{sanitize_arguments, sanitize_command, sanitize_url};

fn default_classification() -> String {
    "unmanaged".to_string()
}

fn sanitize_display_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let sanitized = sanitize_url(trimmed);
    if sanitized != "<invalid-url>" {
        return sanitized;
    }
    if trimmed.contains('?') || trimmed.contains('#') || trimmed.contains('@') {
        "<REDACTED-url>".to_string()
    } else {
        trimmed.to_string()
    }
}

fn value_nonempty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(object) => !object.is_empty(),
        _ => true,
    }
}

fn sanitization_revealed_credential(raw: &str, sanitized: &str) -> bool {
    !raw.contains(crate::credentials::REDACTED) && sanitized.contains(crate::credentials::REDACTED)
}

fn key_looks_credential(key: &str) -> bool {
    if crate::key_looks_sensitive(key) {
        return true;
    }
    let lower = key.to_ascii_lowercase();
    lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.contains("authorization")
        || lower.contains("credential")
        || lower == "auth"
}

fn entry_has_credential(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                let lower = key.to_ascii_lowercase();
                if crate::key_looks_sensitive(&lower) && value_nonempty(child) {
                    return true;
                }
                if matches!(
                    lower.as_str(),
                    "auth_token" | "token" | "authorization" | "bearer_token_env_var"
                ) && value_nonempty(child)
                {
                    return true;
                }
                if matches!(lower.as_str(), "headers" | "http_headers") {
                    if let Some(headers) = child.as_object() {
                        if headers.iter().any(|(name, value)| {
                            key_looks_credential(name) && value_nonempty(value)
                        }) {
                            return true;
                        }
                    }
                }
                if matches!(lower.as_str(), "command" | "args") {
                    let raw_strings: Vec<String> = match child {
                        Value::String(text) => vec![text.clone()],
                        Value::Array(items) => items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect(),
                        _ => Vec::new(),
                    };
                    if raw_strings
                        .iter()
                        .any(|item| crate::text_contains_url_credentials(item))
                    {
                        return true;
                    }
                    if raw_strings.iter().any(|item| {
                        sanitization_revealed_credential(item, &crate::sanitize_command(item))
                    }) {
                        return true;
                    }
                    if child.is_array() {
                        let sanitized = crate::sanitize_arguments(&raw_strings);
                        if raw_strings
                            .iter()
                            .zip(sanitized.iter())
                            .any(|(raw, clean)| sanitization_revealed_credential(raw, clean))
                        {
                            return true;
                        }
                    }
                }
                if lower == "env" {
                    if let Some(env) = child.as_object() {
                        if env.iter().any(|(name, value)| {
                            key_looks_credential(name) && value_nonempty(value)
                        }) {
                            return true;
                        }
                    }
                }
                if lower == "url" {
                    if let Some(raw) = child.as_str() {
                        if crate::text_contains_url_credentials(raw) {
                            return true;
                        }
                        if let Ok(url) = url::Url::parse(raw.trim()) {
                            if !url.username().is_empty()
                                || url.password().is_some()
                                || url.query().is_some()
                            {
                                return true;
                            }
                        }
                    }
                }
                if entry_has_credential(child) {
                    return true;
                }
            }
            false
        }
        Value::Array(items) => items.iter().any(entry_has_credential),
        _ => false,
    }
}

fn raw_command_and_args(value: &Value) -> (String, Vec<String>) {
    let mut args = value
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let command = match value.get("command") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => {
            let mut strings = items.iter().filter_map(Value::as_str).map(str::to_string);
            let command = strings.next().unwrap_or_default();
            let mut inline: Vec<String> = strings.collect();
            inline.extend(args);
            args = inline;
            command
        }
        _ => String::new(),
    };
    (command, args)
}

/// One MCP server entry found in a client configuration.
///
/// Public fields are safe to serialize; raw values are skipped by serde and
/// never printed by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpEntry {
    pub key: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_classification")]
    pub classification: String,
    #[serde(default)]
    pub endpoint_key: Option<String>,
    #[serde(default)]
    pub has_credential: bool,
    #[serde(skip)]
    pub raw_url: String,
    #[serde(skip)]
    pub raw_command: String,
    #[serde(skip)]
    pub raw_args: Vec<String>,
}

impl Default for McpEntry {
    fn default() -> Self {
        Self {
            key: String::new(),
            url: String::new(),
            command: String::new(),
            args: Vec::new(),
            classification: default_classification(),
            endpoint_key: None,
            has_credential: false,
            raw_url: String::new(),
            raw_command: String::new(),
            raw_args: Vec::new(),
        }
    }
}

impl fmt::Debug for McpEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpEntry")
            .field("key", &self.key)
            .field("url", &self.url)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("classification", &self.classification)
            .field("endpoint_key", &self.endpoint_key)
            .field("has_credential", &self.has_credential)
            .finish()
    }
}

impl McpEntry {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            ..Self::default()
        }
    }

    pub fn from_url(key: impl Into<String>, url: impl Into<String>) -> Self {
        let raw_url = url.into().trim().to_string();
        let mut entry = Self::new(key);
        entry.url = sanitize_display_url(&raw_url);
        entry.has_credential = crate::text_contains_url_credentials(&raw_url);
        entry.raw_url = raw_url;
        entry
    }

    fn from_raw(key: &str, raw: &Value) -> Self {
        let mut entry = Self::new(key);
        if let Some(text) = raw.as_str() {
            entry.raw_url = text.trim().to_string();
            entry.url = sanitize_display_url(&entry.raw_url);
            entry.has_credential = crate::text_contains_url_credentials(&entry.raw_url);
            return entry;
        }
        let (command, args) = raw_command_and_args(raw);
        entry.raw_url = raw
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        entry.url = sanitize_display_url(&entry.raw_url);
        entry.raw_command = command.clone();
        entry.raw_args = args.clone();
        entry.command = sanitize_command(&command);
        entry.args = sanitize_arguments(&args);
        entry.has_credential = entry_has_credential(raw);
        entry
    }

    pub(crate) fn raw_value(&self) -> Value {
        json!({
            "key": self.key,
            "url": if self.raw_url.is_empty() { self.url.clone() } else { self.raw_url.clone() },
            "command": self.raw_command,
            "args": self.raw_args,
        })
    }

    fn comparison_url(&self) -> &str {
        if self.raw_url.is_empty() {
            self.url.as_str()
        } else {
            self.raw_url.as_str()
        }
    }

    fn is_http_entry(&self) -> bool {
        if !self.raw_command.trim().is_empty() || !self.command.trim().is_empty() {
            return false;
        }
        let lower = self.comparison_url().trim().to_ascii_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AttachmentConsistency {
    pub expected: Vec<String>,
    pub observed: Vec<String>,
    pub missing: Vec<String>,
    pub undeclared: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateUrlGroup {
    pub url: String,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateEndpointGroup {
    pub url: String,
    pub keep: String,
    pub remove: Vec<String>,
}

fn default_home_root() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn tool_key_path(tool: &Value) -> Vec<String> {
    tool.get("mcp_key_path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .filter(|items| !items.is_empty())
        .unwrap_or_else(|| vec!["mcpServers".to_string()])
}

pub(crate) fn load_tool_servers_with_home(tool: &Value, home_root: &Path) -> Map<String, Value> {
    let primary_raw = tool
        .get("config_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let primary_format = tool.get("format").and_then(Value::as_str).unwrap_or("json");
    let key_path = tool_key_path(tool);
    let mut servers = if primary_raw.is_empty() {
        Map::new()
    } else {
        load_mcp_servers(
            &expand_client_path(primary_raw, home_root),
            primary_format,
            &key_path,
        )
    };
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
        let candidate_key_path = candidate
            .get("key_path")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty())
            .unwrap_or_else(|| key_path.clone());
        let found = load_mcp_servers(
            &expand_client_path(raw, home_root),
            format,
            &candidate_key_path,
        );
        for (name, entry) in found {
            let merged = prefer_url_entry(servers.get(&name), entry);
            servers.insert(name, merged);
        }
    }
    servers
}

pub fn list_client_mcp_entries(tool: &Value) -> Vec<McpEntry> {
    let home = default_home_root();
    list_client_mcp_entries_with_home(tool, &home)
}

pub fn list_client_mcp_entries_with_home(tool: &Value, home_root: &Path) -> Vec<McpEntry> {
    load_tool_servers_with_home(tool, home_root)
        .into_iter()
        .map(|(key, raw)| McpEntry::from_raw(&key, &raw))
        .collect()
}

fn endpoint_lookup_from_entries(endpoint_entries: &[Value]) -> BTreeMap<String, (String, String)> {
    let mut by_name = BTreeMap::new();
    for endpoint in endpoint_entries {
        let Some(object) = endpoint.as_object() else {
            continue;
        };
        let key = object
            .get("key")
            .and_then(Value::as_str)
            .or_else(|| object.get("name").and_then(Value::as_str))
            .unwrap_or("");
        if key.is_empty() {
            continue;
        }
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(key);
        let url = object
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        by_name.insert(name.to_string(), (key.to_string(), url));
    }
    by_name
}

fn url_agrees(entry_url: &str, endpoint_url: &str) -> bool {
    let entry_url = entry_url.trim();
    let endpoint_url = endpoint_url.trim();
    entry_url.is_empty() || endpoint_url.is_empty() || entry_url == endpoint_url
}

fn classify_entries_inner(
    entries: &[McpEntry],
    by_name: &BTreeMap<String, (String, String)>,
    legacy_names: &[String],
    canonical_name: Option<&str>,
    canonical_endpoint_key: Option<&str>,
) -> Vec<McpEntry> {
    let legacy: BTreeSet<&str> = legacy_names.iter().map(String::as_str).collect();
    entries
        .iter()
        .map(|entry| {
            let mut clone = entry.clone();
            clone.endpoint_key = None;
            if legacy.contains(entry.key.as_str()) {
                clone.classification = "legacy".to_string();
            } else if let Some((endpoint_key, endpoint_url)) = by_name.get(&entry.key) {
                if url_agrees(entry.comparison_url(), endpoint_url) {
                    clone.classification = "attached".to_string();
                    clone.endpoint_key = Some(endpoint_key.clone());
                } else {
                    clone.classification = "unmanaged".to_string();
                }
            } else if canonical_name.is_some_and(|name| !name.is_empty() && entry.key == name) {
                clone.classification = "attached".to_string();
                clone.endpoint_key = canonical_endpoint_key
                    .filter(|key| !key.is_empty())
                    .map(str::to_string);
            } else {
                clone.classification = "unmanaged".to_string();
            }
            clone
        })
        .collect()
}

pub fn classify_entries(
    entries: &[McpEntry],
    endpoint_entries: &[Value],
    legacy_names: &[String],
    canonical_name: Option<&str>,
    canonical_endpoint_key: Option<&str>,
) -> Vec<McpEntry> {
    let by_name = endpoint_lookup_from_entries(endpoint_entries);
    classify_entries_inner(
        entries,
        &by_name,
        legacy_names,
        canonical_name,
        canonical_endpoint_key,
    )
}

pub fn observed_endpoint_keys(entries: &[McpEntry]) -> Vec<String> {
    let mut observed = Vec::new();
    for entry in entries {
        if entry.classification != "attached" {
            continue;
        }
        if let Some(key) = entry.endpoint_key.as_deref().filter(|key| !key.is_empty()) {
            if !observed.iter().any(|item| item == key) {
                observed.push(key.to_string());
            }
        }
    }
    observed
}

pub fn attachment_consistency(
    entries: &[McpEntry],
    expected_keys: &[String],
) -> AttachmentConsistency {
    let mut expected = Vec::new();
    for key in expected_keys {
        if !key.is_empty() && !expected.iter().any(|item| item == key) {
            expected.push(key.clone());
        }
    }
    let observed = observed_endpoint_keys(entries);
    let missing = expected
        .iter()
        .filter(|key| !observed.contains(key))
        .cloned()
        .collect();
    let undeclared = observed
        .iter()
        .filter(|key| !expected.contains(key))
        .cloned()
        .collect();
    AttachmentConsistency {
        expected,
        observed,
        missing,
        undeclared,
    }
}

fn workbuddy_alias(
    tool: &Value,
    entries: &[McpEntry],
    by_name: &BTreeMap<String, (String, String)>,
    canonical_endpoint_key: Option<&str>,
) -> Option<(String, Option<String>)> {
    let tool_name = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if tool_name != "workbuddy" && tool_name != "codebuddy" {
        return None;
    }
    let alias = entries.iter().find(|entry| {
        entry.key == "WorkBuddy"
            && !entry.comparison_url().is_empty()
            && entry.raw_command.is_empty()
    })?;
    let alias_url = alias.comparison_url().trim();
    let mut matches = Vec::new();
    for (endpoint_key, endpoint_url) in by_name.values() {
        if endpoint_url.trim() == alias_url {
            matches.push(endpoint_key.clone());
        }
    }
    let preferred = canonical_endpoint_key
        .filter(|preferred| matches.iter().any(|key| key == *preferred))
        .map(str::to_string);
    let selected = preferred.or_else(|| (matches.len() == 1).then(|| matches[0].clone()));
    Some(("WorkBuddy".to_string(), selected))
}

fn inventory_client_with_lookup(
    tool: &Value,
    entries: Vec<McpEntry>,
    by_name: BTreeMap<String, (String, String)>,
    legacy_names: &[String],
    canonical_name: Option<&str>,
    canonical_endpoint_key: Option<&str>,
) -> Vec<McpEntry> {
    let mut canonical_name = canonical_name
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            tool.get("unified_name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        });
    let mut canonical_endpoint_key = canonical_endpoint_key
        .filter(|key| !key.is_empty())
        .map(str::to_string);
    if let Some((name, endpoint_key)) =
        workbuddy_alias(tool, &entries, &by_name, canonical_endpoint_key.as_deref())
    {
        canonical_name = Some(name);
        canonical_endpoint_key = endpoint_key;
    }
    classify_entries_inner(
        &entries,
        &by_name,
        legacy_names,
        canonical_name.as_deref(),
        canonical_endpoint_key.as_deref(),
    )
}

pub fn inventory_client(
    tool: &Value,
    endpoint_entries: &[Value],
    legacy_names: &[String],
    canonical_name: Option<&str>,
    canonical_endpoint_key: Option<&str>,
) -> Vec<McpEntry> {
    let entries = list_client_mcp_entries(tool);
    let by_name = endpoint_lookup_from_entries(endpoint_entries);
    inventory_client_with_lookup(
        tool,
        entries,
        by_name,
        legacy_names,
        canonical_name,
        canonical_endpoint_key,
    )
}

pub(crate) fn inventory_client_from_config(
    config: &Value,
    tool: &Value,
    home_root: &Path,
) -> Vec<McpEntry> {
    let entries = list_client_mcp_entries_with_home(tool, home_root);
    let mut by_name = BTreeMap::new();
    let mut legacy_names = BTreeSet::new();
    if let Ok(profiles) = profiles_in_order(config) {
        for (key, profile) in profiles {
            let name = profile
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or(&key)
                .to_string();
            let url = profile
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            by_name.insert(name, (key, url));
            for legacy in profile
                .get("legacy_names")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                legacy_names.insert(legacy.to_string());
            }
        }
    }
    for legacy in tool
        .get("legacy_names")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        legacy_names.insert(legacy.to_string());
    }
    let canonical_endpoint_key = config
        .get("active_profile")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let canonical_name = tool
        .get("unified_name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let legacy_names: Vec<String> = legacy_names.into_iter().collect();
    inventory_client_with_lookup(
        tool,
        entries,
        by_name,
        &legacy_names,
        canonical_name,
        canonical_endpoint_key,
    )
}

pub fn duplicate_url_groups(entries: &[McpEntry]) -> Vec<DuplicateUrlGroup> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for entry in entries {
        if !entry.is_http_entry() {
            continue;
        }
        let raw = entry.comparison_url().trim().to_string();
        if raw.is_empty() {
            continue;
        }
        if let Some((_, keys)) = groups.iter_mut().find(|(url, _)| *url == raw) {
            keys.push(entry.key.clone());
        } else {
            groups.push((raw, vec![entry.key.clone()]));
        }
    }
    groups
        .into_iter()
        .filter(|(_, keys)| keys.len() >= 2)
        .map(|(raw, keys)| DuplicateUrlGroup {
            url: sanitize_display_url(&raw),
            keys,
        })
        .collect()
}

pub fn duplicate_endpoint_entries(
    entries: &[McpEntry],
    canonical_endpoint_key: Option<&str>,
) -> Vec<DuplicateEndpointGroup> {
    let mut groups: Vec<(String, Vec<&McpEntry>)> = Vec::new();
    for entry in entries {
        if !entry.is_http_entry() {
            continue;
        }
        let raw = entry.comparison_url().trim().to_string();
        if raw.is_empty() {
            continue;
        }
        if let Some((_, group)) = groups.iter_mut().find(|(url, _)| *url == raw) {
            group.push(entry);
        } else {
            groups.push((raw, vec![entry]));
        }
    }

    let mut output = Vec::new();
    for (raw, group) in groups {
        if group.len() < 2 {
            continue;
        }
        let attached: Vec<&McpEntry> = group
            .iter()
            .copied()
            .filter(|entry| entry.classification == "attached")
            .collect();
        if attached.len() != 1 {
            continue;
        }
        let keep = attached[0];
        let _ = canonical_endpoint_key;
        let removable: Vec<String> = group
            .iter()
            .filter(|entry| entry.key != keep.key && entry.classification == "unmanaged")
            .map(|entry| entry.key.clone())
            .collect();
        if removable.is_empty() {
            continue;
        }
        output.push(DuplicateEndpointGroup {
            url: sanitize_display_url(&raw),
            keep: keep.key.clone(),
            remove: removable,
        });
    }
    output
}

pub fn inventory_all(paths: &AppPaths, config: &Value) -> Result<McpInventory, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let tools = effective_tools_with_attach(paths, &resolved)?;
    let home_root = paths.user_home();
    let mut seen = BTreeSet::new();
    let mut clients = Vec::new();
    for tool in tools {
        let Some(name) = tool
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if tool.get("non_agent").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if !seen.insert(normalized_name(name)) {
            continue;
        }
        let config_path = tool
            .get("config_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string);
        let mcp_support = tool.get("mcp_support").and_then(Value::as_bool);
        let supports_mcp = mcp_support.unwrap_or_else(|| {
            config_path.is_some()
                || tool
                    .get("config_candidates")
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty())
        });
        if !supports_mcp && config_path.is_none() {
            continue;
        }
        let auto_configurable = config_path.is_some()
            && tool.get("fix_supported").and_then(Value::as_bool) != Some(false);
        let entries = if supports_mcp || config_path.is_some() {
            inventory_client_from_config(&resolved, &tool, home_root)
        } else {
            Vec::new()
        };
        let expected_attach = if auto_configurable {
            resolve_client_attach(&tool, &resolved)?
        } else {
            Vec::new()
        };
        let consistency = attachment_consistency(&entries, &expected_attach);
        let inventory_entries = entries
            .iter()
            .map(|entry| {
                let (high_risk, _) = is_high_risk_entry_with_home(
                    &entry.raw_value(),
                    &tool,
                    entry.classification == "attached",
                    home_root,
                );
                McpInventoryEntry {
                    classification: entry.classification.clone(),
                    endpoint_key: entry.endpoint_key.clone(),
                    has_credential: entry.has_credential,
                    high_risk,
                    name: entry.key.clone(),
                }
            })
            .collect();
        clients.push(McpClientInventory {
            config_path,
            entries: inventory_entries,
            missing_attach: consistency.missing,
            name: name.to_string(),
            undeclared_attach: consistency.undeclared,
        });
    }
    Ok(McpInventory { clients })
}
