//! MCP client configuration loading, inspection and endpoint-status adapters.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sms_config::codec_toml::{parse_mcp_servers_toml, parse_reasonix_json, parse_reasonix_toml};
use sms_config::yaml_doc::parse_yaml_tolerant;
use sms_contracts::diagnostics::EndpointProbeResult;
use sms_contracts::snapshot::EndpointRecord;
use sms_contracts::AppError;
use sms_foundation::{CancellationToken, SecretStore};
use url::Url;

use crate::credentials::{auth_configured, auth_mode, resolve_auth, AuthMode};
use crate::probe::{probe_endpoint, probe_endpoint_record};
use crate::render::{parse_servers_for_semantic, ConfigFormat};
use crate::sanitize_url;
use crate::transport::{ProbeContext, ProbeSpec, UrlPolicy};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const MIN_PROBE_TIMEOUT: Duration = Duration::from_millis(100);
const MAX_PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ENDPOINT_PROBE_CONCURRENCY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectMcpConfiguration {
    pub configured_url: String,
    pub legacy_channels: Vec<String>,
    pub mcp_configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct McpCheckSummary {
    pub full_capabilities: usize,
    pub installed: usize,
    pub legacy_channels: usize,
    pub mcp_configured: usize,
    pub mcp_connected: usize,
    pub skills_compliant: usize,
}

pub fn is_valid_mcp_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || url.host_str().is_none() {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return false;
    }
    url.path().trim_end_matches('/').ends_with("/mcp")
}

fn nested_value<'a>(value: &'a Value, keys: &[String]) -> Option<&'a Value> {
    let mut current = value;
    for key in keys {
        current = current.as_object()?.get(key)?;
    }
    Some(current)
}

fn default_home_root() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn expand_client_path(raw: &str, home_root: &Path) -> PathBuf {
    if raw.trim().is_empty() {
        return PathBuf::new();
    }
    sms_config::registry::expand_registry_path(raw.trim(), home_root)
}

fn collect_cordis_entries(value: &Value, inherited_disabled: bool, out: &mut Map<String, Value>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_cordis_entries(item, inherited_disabled, out);
            }
        }
        Value::Object(object) => {
            let disabled =
                inherited_disabled || object.get("disabled").and_then(Value::as_bool) == Some(true);
            if let Some(config) = object.get("config").and_then(Value::as_object) {
                let server_name = config
                    .get("serverName")
                    .and_then(Value::as_str)
                    .or_else(|| object.get("serverName").and_then(Value::as_str));
                if let Some(name) = server_name {
                    if !disabled && !name.trim().is_empty() {
                        let mut entry = config.clone();
                        if !entry.contains_key("url") {
                            entry.insert("url".to_string(), Value::String(String::new()));
                        }
                        out.insert(name.to_string(), Value::Object(entry));
                    }
                }
            }
            for key in ["insert", "entries", "plugins"] {
                if let Some(items) = object.get(key) {
                    collect_cordis_entries(items, disabled, out);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn load_servers_from_text(
    text: &str,
    config_format: &str,
    key_path: &[String],
) -> Result<Map<String, Value>, AppError> {
    let format = ConfigFormat::parse(config_format)?;
    match format {
        ConfigFormat::CordisYaml => {
            let value = parse_yaml_tolerant(text)?;
            let mut servers = Map::new();
            collect_cordis_entries(&value, false, &mut servers);
            Ok(servers)
        }
        _ => parse_servers_for_semantic(format, key_path, text),
    }
}

fn load_mcp_servers_inner(
    config_path: &Path,
    config_format: &str,
    key_path: &[String],
) -> Map<String, Value> {
    if config_path.as_os_str().is_empty() || !config_path.is_file() {
        return Map::new();
    }
    let Ok(text) = fs::read_to_string(config_path) else {
        return Map::new();
    };
    let format = config_format.trim().to_ascii_lowercase();
    let key_path = if key_path.is_empty() {
        vec!["mcpServers".to_string()]
    } else {
        key_path.to_vec()
    };
    match format.as_str() {
        "toml" => {
            let root = key_path
                .first()
                .map(String::as_str)
                .unwrap_or("mcp_servers");
            let servers = parse_mcp_servers_toml(&text, root).unwrap_or_default();
            servers.into_iter().collect()
        }
        "reasonix_toml" | "reasonix-toml" => parse_reasonix_toml(&text)
            .unwrap_or_default()
            .into_iter()
            .collect(),
        "reasonix" | "reasonix_json" | "reasonix-json" => parse_reasonix_json(&text)
            .unwrap_or_default()
            .into_iter()
            .collect(),
        "cordis_yaml" | "cordis-yaml" | "cordis" => parse_yaml_tolerant(&text)
            .map(|value| {
                let mut servers = Map::new();
                collect_cordis_entries(&value, false, &mut servers);
                servers
            })
            .unwrap_or_default(),
        "yaml" | "yml" => parse_yaml_tolerant(&text)
            .ok()
            .and_then(|value| nested_value(&value, &key_path).cloned())
            .and_then(|value| value.as_object().cloned())
            .map(|map| {
                map.into_iter()
                    .filter(|(_, value)| value.is_object())
                    .collect()
            })
            .unwrap_or_default(),
        _ => {
            let cleaned = if format == "jsonc" {
                sms_config::mask_jsonc_comments(&text)
            } else {
                text
            };
            serde_json::from_str::<Value>(&cleaned)
                .ok()
                .and_then(|value| nested_value(&value, &key_path).cloned())
                .and_then(|value| value.as_object().cloned())
                .unwrap_or_default()
        }
    }
}

/// Load a client's MCP servers in file order. Missing or unreadable files are
/// treated as an empty configuration.
pub fn load_mcp_servers(
    config_path: &Path,
    config_format: &str,
    key_path: &[String],
) -> Map<String, Value> {
    load_mcp_servers_inner(config_path, config_format, key_path)
}

pub fn prefer_url_entry(existing: Option<&Value>, incoming: Value) -> Value {
    let existing_has_url = existing
        .and_then(|value| value.get("url"))
        .and_then(Value::as_str)
        .is_some_and(|url| !url.trim().is_empty());
    let incoming_has_url = incoming
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|url| !url.trim().is_empty());
    if existing_has_url && !incoming_has_url {
        existing.cloned().unwrap_or(incoming)
    } else {
        incoming
    }
}

fn tool_key_path(tool: &Value) -> Vec<String> {
    let path = tool
        .get("mcp_key_path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if path.is_empty() {
        vec!["mcpServers".to_string()]
    } else {
        path
    }
}

pub fn load_tool_servers(tool: &Value) -> Map<String, Value> {
    let home = default_home_root();
    let primary_raw = tool
        .get("config_path")
        .and_then(Value::as_str)
        .unwrap_or("");
    let primary_format = tool.get("format").and_then(Value::as_str).unwrap_or("json");
    let primary_key_path = tool_key_path(tool);
    let mut servers = load_mcp_servers(
        &expand_client_path(primary_raw, &home),
        primary_format,
        &primary_key_path,
    );
    let Some(candidates) = tool.get("config_candidates").and_then(Value::as_array) else {
        return servers;
    };
    for candidate in candidates {
        let Some(candidate) = candidate.as_object() else {
            continue;
        };
        let raw_path = candidate.get("path").and_then(Value::as_str).unwrap_or("");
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
            .filter(|path| !path.is_empty())
            .unwrap_or_else(|| primary_key_path.clone());
        let candidate_servers = load_mcp_servers(
            &expand_client_path(raw_path, &home),
            format,
            &candidate_key_path,
        );
        for (name, entry) in candidate_servers {
            let merged = prefer_url_entry(servers.get(&name), entry);
            servers.insert(name, merged);
        }
    }
    servers
}

pub fn inspect_mcp_configuration(
    servers: &Map<String, Value>,
    expected_name: &str,
    expected_url: &str,
    legacy_names: &[String],
) -> InspectMcpConfiguration {
    let expected = servers.get(expected_name);
    let raw_url = expected
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let mcp_configured = expected
        .and_then(Value::as_object)
        .is_some_and(|entry| !entry.is_empty())
        && !raw_url.is_empty()
        && raw_url.trim_end_matches('/') == expected_url.trim().trim_end_matches('/')
        && is_valid_mcp_url(raw_url);
    let legacy_set: BTreeSet<&str> = legacy_names.iter().map(String::as_str).collect();
    let mut legacy_channels: Vec<String> = servers
        .keys()
        .filter(|name| legacy_set.contains(name.as_str()))
        .cloned()
        .collect();
    legacy_channels.sort();
    InspectMcpConfiguration {
        mcp_configured,
        configured_url: if raw_url.is_empty() {
            String::new()
        } else {
            sanitize_url(raw_url)
        },
        legacy_channels,
    }
}

pub fn check_mcp_configuration(
    tool: &Value,
    expected_name: &str,
    expected_url: &str,
    legacy_names: &[String],
) -> InspectMcpConfiguration {
    let servers = load_tool_servers(tool);
    inspect_mcp_configuration(&servers, expected_name, expected_url, legacy_names)
}

pub fn summarize_records(records: &[Value]) -> McpCheckSummary {
    let mut summary = McpCheckSummary::default();
    for record in records {
        if record.get("installed").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        summary.installed += 1;
        if record.get("skills_compliant").and_then(Value::as_bool) == Some(true) {
            summary.skills_compliant += 1;
        }
        if record.get("mcp_configured").and_then(Value::as_bool) == Some(true) {
            summary.mcp_configured += 1;
        }
        let connected = record.get("mcp_initialize_ok").and_then(Value::as_bool) == Some(true)
            && record.get("mcp_tools_list_ok").and_then(Value::as_bool) == Some(true);
        if connected {
            summary.mcp_connected += 1;
            if record
                .get("capabilities")
                .and_then(Value::as_object)
                .is_some_and(|capabilities| {
                    !capabilities.is_empty()
                        && capabilities
                            .values()
                            .all(|value| value.as_bool() == Some(true))
                })
            {
                summary.full_capabilities += 1;
            }
        }
        summary.legacy_channels += record
            .get("legacy_channels")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
    }
    summary
}

/// Exit code for configuration auditing only. Endpoint-status probing is a
/// separate operation and must never be folded into this value.
pub fn audit_exit_code(findings: usize, errors: usize) -> i32 {
    if errors > 0 {
        2
    } else if findings > 0 {
        1
    } else {
        0
    }
}

fn profile_identity(profile: &Value, fallback: &str) -> (String, String) {
    let key = profile
        .get("key")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(fallback)
        .to_string();
    let name = profile
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&key)
        .to_string();
    (key, name)
}

fn failed_probe(key: &str, name: &str, message: impl Into<String>) -> EndpointProbeResult {
    EndpointProbeResult {
        checked_at: Some(chrono::Utc::now()),
        error: Some(message.into().chars().take(256).collect()),
        http_status: None,
        key: key.to_string(),
        latency_ms: Some(0),
        name: name.to_string(),
        state: crate::probe::ENDPOINT_FAILED.to_string(),
    }
}

fn probe_spec_for_profile(
    profile: &Value,
    store: &dyn SecretStore,
) -> Result<(String, String, ProbeSpec), Box<EndpointProbeResult>> {
    let (key, name) = profile_identity(profile, "endpoint");
    let transport = profile
        .get("transport")
        .and_then(Value::as_str)
        .unwrap_or("streamable-http")
        .to_string();
    let mut spec = ProbeSpec {
        transport: transport.clone(),
        ..ProbeSpec::default()
    };
    spec.retries = profile
        .get("probe_retries")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(1);
    if transport.eq_ignore_ascii_case("stdio") {
        spec.command = profile
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        spec.args = profile
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(env) = profile.get("env").and_then(Value::as_object) {
            for (env_key, value) in env {
                if let Some(value) = value.as_str() {
                    spec.env.insert(env_key.clone(), value.to_string());
                }
            }
        }
    } else {
        spec.url = profile
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        spec.url_policy = match profile
            .get("url_policy")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("relaxed") => UrlPolicy::Relaxed,
            _ => UrlPolicy::Strict,
        };
    }
    let mode = auth_mode(profile);
    let configured = auth_configured(profile);
    if mode != AuthMode::Token || configured {
        let resolved = resolve_auth(profile, store);
        if resolved.ok {
            let token = std::str::from_utf8(resolved.token.expose_secret())
                .unwrap_or("")
                .to_string();
            if !token.is_empty() {
                spec.token = Some(token);
            }
        } else if mode != AuthMode::Token {
            let message = resolved
                .error
                .unwrap_or_else(|| "credential unavailable".to_string());
            return Err(Box::new(failed_probe(
                &key,
                &name,
                format!("credential unavailable: {message}"),
            )));
        }
    }
    Ok((key, name, spec))
}

fn probe_timeout(profile: Option<&Value>, override_timeout: Option<Duration>) -> Duration {
    let timeout = override_timeout
        .or_else(|| {
            profile
                .and_then(|profile| profile.get("probe_timeout"))
                .and_then(Value::as_f64)
                .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                .map(|seconds| Duration::from_secs_f64(seconds.min(60.0)))
        })
        .unwrap_or(DEFAULT_PROBE_TIMEOUT);
    timeout.clamp(MIN_PROBE_TIMEOUT, MAX_PROBE_TIMEOUT)
}

pub async fn probe_endpoint_profile(
    profile: &Value,
    store: &dyn SecretStore,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> EndpointProbeResult {
    match probe_spec_for_profile(profile, store) {
        Ok((key, name, spec)) => {
            probe_endpoint(&key, &name, &spec, context, cancel, deadline).await
        }
        Err(result) => *result,
    }
}

pub async fn probe_endpoint_records(
    records: &[EndpointRecord],
    config: &Value,
    store: &dyn SecretStore,
    context: &ProbeContext,
    cancel: CancellationToken,
    timeout_override: Option<Duration>,
) -> Vec<EndpointProbeResult> {
    let mut completed: Vec<(usize, EndpointProbeResult)> = stream::iter(0..records.len())
        .map(|index| {
            let record = &records[index];
            let profile = config
                .get("profiles")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(&record.key));
            let cancel = cancel.clone();
            async move {
                let result = if let Some(profile) = profile {
                    let deadline = Instant::now() + probe_timeout(Some(profile), timeout_override);
                    let mut profile = profile.clone();
                    if let Some(object) = profile.as_object_mut() {
                        object.insert("key".to_string(), Value::String(record.key.clone()));
                        if !object.contains_key("name") {
                            object.insert("name".to_string(), Value::String(record.name.clone()));
                        }
                    }
                    probe_endpoint_profile(&profile, store, context, cancel, deadline).await
                } else {
                    let deadline = Instant::now() + probe_timeout(None, timeout_override);
                    probe_endpoint_record(record, None, context, cancel, deadline).await
                };
                (index, result)
            }
        })
        .buffer_unordered(MAX_ENDPOINT_PROBE_CONCURRENCY)
        .collect()
        .await;
    completed.sort_by_key(|(index, _)| *index);
    completed.into_iter().map(|(_, result)| result).collect()
}
