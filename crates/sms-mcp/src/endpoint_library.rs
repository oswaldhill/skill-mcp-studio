//! Endpoint library read model and per-client attachment resolution.
//!
//! The endpoint library is the `profiles` mapping (optionally overlaid through
//! `profile_sources`). A client without a non-empty `mcp_attach` declaration
//! attaches to every endpoint, preserving the original full-matrix behaviour.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sms_config::normalized_name;
use sms_contracts::snapshot::EndpointRecord;
use sms_contracts::AppError;
use sms_foundation::paths::AppPaths;

use crate::endpoint_store::{endpoint_record_from_profile, sanitized_profile_for_display};
use crate::render::parse_yaml_document;
use crate::{config_error, invalid_argument};

fn legacy_profile(config: &Value) -> Option<(String, Value)> {
    let legacy = config.get("unified_mcp")?.as_object()?;
    if legacy.is_empty() {
        return None;
    }
    let name = legacy
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("default")
        .to_string();
    let mut profile = legacy.clone();
    if !profile.contains_key("name") {
        profile.insert("name".to_string(), Value::String(name.clone()));
    }
    if !profile.contains_key("transport") {
        profile.insert(
            "transport".to_string(),
            Value::String("streamable-http".to_string()),
        );
    }
    if !profile.contains_key("url_policy") {
        profile.insert(
            "url_policy".to_string(),
            Value::String("strict".to_string()),
        );
    }
    if !profile.contains_key("auth_token_env") {
        profile.insert(
            "auth_token_env".to_string(),
            Value::String(crate::credentials::DEFAULT_ENV_VAR.to_string()),
        );
    }
    if !profile.contains_key("probe_timeout") {
        profile.insert("probe_timeout".to_string(), json!(8.0));
    }
    Some((name.clone(), Value::Object(profile)))
}

fn merge_known_profiles(target: &mut Value, profiles: &Map<String, Value>) {
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    let target = target.as_object_mut().expect("object ensured");
    for (name, value) in profiles {
        if value.is_null() {
            target.remove(name);
        } else {
            target.insert(name.clone(), value.clone());
        }
    }
}

/// Apply profile sources with the same precedence and overlay fields as
/// `sms_config::load_config`, while treating an empty `profiles: {}` or
/// `profiles: []` overlay as an empty overlay rather than a corrupt document.
///
/// `sms_config` intentionally rejects empty profile mappings. Existing user
/// installations can still contain those placeholders (for example after a
/// legacy CLI removed the last endpoint), so the read adapter tolerates them
/// without weakening malformed-config validation.
fn apply_profile_sources_compat(
    config: &mut Value,
    config_path: &Path,
    home_root: &Path,
) -> Result<bool, AppError> {
    let raw_sources = sms_config::profile_source_strings(config)?;
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let config_object = config
        .as_object_mut()
        .ok_or_else(|| config_error("config root must be a mapping"))?;
    let mut tolerated_empty_profiles = false;

    for raw in raw_sources {
        let source_path = sms_config::overlays::expand_config_path(&raw, base_dir, home_root);
        if !source_path.is_file() {
            continue;
        }
        let data = sms_config::read_yaml_file_or_empty(&source_path).map_err(|error| {
            config_error(format!(
                "profile source {raw:?} could not be read: {}",
                error.message
            ))
        })?;
        if data.is_null() {
            continue;
        }
        let source = data
            .as_object()
            .ok_or_else(|| config_error(format!("profile source {raw:?} must be a mapping")))?;

        if let Some(profiles) = source.get("profiles") {
            match profiles {
                Value::Null => {}
                Value::Object(map) if map.is_empty() => {
                    tolerated_empty_profiles = true;
                }
                Value::Array(items) if items.is_empty() => {
                    tolerated_empty_profiles = true;
                }
                Value::Object(map) => {
                    let target = config_object
                        .entry("profiles")
                        .or_insert_with(|| Value::Object(Map::new()));
                    merge_known_profiles(target, map);
                }
                _ => {
                    return Err(config_error(format!(
                        "profile source {raw:?}: 'profiles' must be a mapping"
                    )));
                }
            }
        }
        if let Some(active) = source.get("active_profile") {
            config_object.insert("active_profile".to_string(), active.clone());
        }
        if let Some(unified) = source
            .get("unified_skills_dir")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            config_object.insert(
                "unified_skills_dir".to_string(),
                Value::String(unified.to_string()),
            );
        }
        if let Some(auto_discover) = source
            .get("auto_discover")
            .and_then(Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let target = config_object
                .entry("auto_discover")
                .or_insert_with(|| Value::Object(Map::new()));
            if !target.is_object() {
                *target = Value::Object(Map::new());
            }
            for (key, value) in auto_discover {
                target
                    .as_object_mut()
                    .expect("object ensured")
                    .insert(key.clone(), value.clone());
            }
        }
        if let Some(templates) = source
            .get("templates")
            .and_then(Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let target = config_object
                .entry("templates")
                .or_insert_with(|| Value::Object(Map::new()));
            if !target.is_object() {
                *target = Value::Object(Map::new());
            }
            for (key, value) in templates {
                target
                    .as_object_mut()
                    .expect("object ensured")
                    .insert(key.clone(), value.clone());
            }
        }
        if let Some(attach_overlay) = source
            .get("client_mcp_attach")
            .and_then(Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let valid_keys: BTreeSet<String> = config_object
                .get("profiles")
                .and_then(Value::as_object)
                .map(|profiles| {
                    profiles
                        .iter()
                        .filter(|(_, value)| !value.is_null())
                        .map(|(key, _)| key.clone())
                        .collect()
                })
                .unwrap_or_default();
            let mut validated = Vec::new();
            for (client_name, endpoints) in attach_overlay {
                let list = endpoints.as_array().ok_or_else(|| {
                    config_error(format!(
                        "profile source {raw:?}: client_mcp_attach[{client_name:?}] must be a list"
                    ))
                })?;
                let keys: Vec<String> = list
                    .iter()
                    .map(|endpoint| {
                        endpoint
                            .as_str()
                            .filter(|key| valid_keys.contains(*key))
                            .map(str::to_string)
                            .ok_or_else(|| {
                                config_error(format!(
                                    "profile source {raw:?}: client_mcp_attach[{client_name:?}] references unknown endpoint"
                                ))
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                validated.push((client_name.clone(), keys));
            }
            if let Some(registry) = config_object
                .get_mut("mcp_tools")
                .and_then(Value::as_array_mut)
            {
                for (client_name, keys) in validated {
                    let target = normalized_name(&client_name);
                    for tool in registry.iter_mut() {
                        let Some(tool_object) = tool.as_object_mut() else {
                            continue;
                        };
                        let Some(name) = tool_object.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        if normalized_name(name) == target {
                            tool_object.insert(
                                "mcp_attach".to_string(),
                                Value::Array(
                                    keys.iter().map(|key| Value::String(key.clone())).collect(),
                                ),
                            );
                        }
                    }
                }
            }
        }
        if let Some(disabled) = source.get("disabled_tools").and_then(Value::as_array) {
            let mut merged: Vec<String> = config_object
                .get("disabled_tools")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(normalized_name)
                        .filter(|name| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            for name in disabled.iter().filter_map(Value::as_str) {
                let normalized = normalized_name(name);
                if !normalized.is_empty() && !merged.contains(&normalized) {
                    merged.push(normalized);
                }
            }
            merged.sort();
            config_object.insert(
                "disabled_tools".to_string(),
                Value::Array(merged.into_iter().map(Value::String).collect()),
            );
        }
    }
    Ok(tolerated_empty_profiles)
}

/// Load the runtime config through `sms-config`, with a narrow compatibility
/// fallback for legacy overlays that contain empty `profiles` placeholders.
pub fn load_config_compatible(config_path: &Path, home_root: &Path) -> Result<Value, AppError> {
    match sms_config::load_config(config_path, home_root) {
        Ok(config) => Ok(config),
        Err(primary_error) => {
            let mut config = sms_config::read_config(config_path)?;
            let tolerated = apply_profile_sources_compat(&mut config, config_path, home_root)?;
            if !tolerated {
                return Err(primary_error);
            }
            sms_config::apply_primary_git_source_from_ledger(&mut config, config_path, home_root);
            Ok(config)
        }
    }
}

pub fn load_runtime_config(paths: &AppPaths) -> Result<Value, AppError> {
    let mut config = load_config_compatible(&paths.config_path(), paths.user_home())?;
    if let Some(profile) = paths.profile_override() {
        if let Some(object) = config.as_object_mut() {
            object.insert(
                "active_profile".to_string(),
                Value::String(profile.to_string()),
            );
        }
    }
    Ok(config)
}

/// Endpoint keys in deterministic display order.
pub fn list_profiles(config: &Value) -> Vec<String> {
    match config.get("profiles") {
        Some(Value::Object(profiles)) => {
            let mut keys: Vec<String> = profiles
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, _)| key.clone())
                .collect();
            keys.sort();
            keys
        }
        Some(Value::Array(items)) if items.is_empty() => Vec::new(),
        None | Some(Value::Null) => legacy_profile(config)
            .map(|(key, _)| vec![key])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(crate) fn profiles_in_order(config: &Value) -> Result<Vec<(String, Value)>, AppError> {
    match config.get("profiles") {
        Some(Value::Null) | None => Ok(legacy_profile(config)
            .map(|(key, profile)| vec![(key, profile)])
            .unwrap_or_default()),
        Some(Value::Array(items)) if items.is_empty() => Ok(Vec::new()),
        Some(Value::Object(profiles)) => {
            let mut entries = profiles
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, profile)| {
                    profile
                        .as_object()
                        .is_some()
                        .then(|| (key.clone(), profile.clone()))
                        .ok_or_else(|| config_error(format!("profile {key:?} must be a mapping")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort_by(|left, right| left.0.cmp(&right.0));
            Ok(entries)
        }
        Some(Value::Array(_)) => Err(config_error("'profiles:' must be a mapping")),
        Some(_) => Err(config_error("'profiles:' must be a mapping")),
    }
}

fn profile_source_documents_in(
    base_dir: &Path,
    home_root: &Path,
    config: &Value,
) -> Result<Vec<Value>, AppError> {
    let mut documents = Vec::new();
    for raw in sms_config::profile_source_strings(config)? {
        let path = sms_config::overlays::expand_config_path(&raw, base_dir, home_root);
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|_| {
            config_error("profile source could not be read while resolving endpoints")
        })?;
        documents.push(parse_yaml_document(&text)?);
    }
    Ok(documents)
}

fn source_base_dir<'a>(config_path: &'a Path, home_root: &'a Path) -> &'a Path {
    config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(home_root)
}

fn merge_profiles_from_documents(
    config: &Value,
    documents: &[Value],
) -> Result<Map<String, Value>, AppError> {
    let mut profiles: Map<String, Value> = profiles_in_order(config)?.into_iter().collect();
    for document in documents {
        let Some(source_profiles) = document.get("profiles") else {
            continue;
        };
        match source_profiles {
            Value::Null => {}
            Value::Array(items) if items.is_empty() => {}
            Value::Object(map) => {
                for (key, value) in map {
                    if value.is_null() {
                        profiles.remove(key);
                    } else if value.is_object() {
                        profiles.insert(key.clone(), value.clone());
                    } else {
                        return Err(config_error("profile source entries must be mappings"));
                    }
                }
            }
            _ => {
                return Err(config_error("profile source 'profiles:' must be a mapping"));
            }
        }
    }
    Ok(profiles)
}

/// Resolve the endpoint-library profiles from an in-memory config plus every
/// existing `profile_sources` overlay. Later overlays win and `null` removes an
/// endpoint inherited from an earlier layer.
pub(crate) fn profiles_with_sources_in(
    base_dir: &Path,
    home_root: &Path,
    config: &Value,
) -> Result<Map<String, Value>, AppError> {
    let documents = profile_source_documents_in(base_dir, home_root, config)?;
    merge_profiles_from_documents(config, &documents)
}

pub(crate) fn profiles_with_sources_at(
    config_path: &Path,
    home_root: &Path,
    config: &Value,
) -> Result<Map<String, Value>, AppError> {
    profiles_with_sources_in(source_base_dir(config_path, home_root), home_root, config)
}

pub(crate) fn profiles_with_sources(
    paths: &AppPaths,
    config: &Value,
) -> Result<Map<String, Value>, AppError> {
    profiles_with_sources_at(&paths.config_path(), paths.user_home(), config)
}

/// Build an in-memory MCP view with overlay profiles and `active_profile`
/// applied. The caller's config is never mutated.
pub(crate) fn resolved_mcp_config_in(
    base_dir: &Path,
    home_root: &Path,
    config: &Value,
) -> Result<Value, AppError> {
    let documents = profile_source_documents_in(base_dir, home_root, config)?;
    let profiles = merge_profiles_from_documents(config, &documents)?;
    let mut resolved = config.clone();
    let object = resolved
        .as_object_mut()
        .ok_or_else(|| config_error("config root must be a mapping"))?;
    object.insert("profiles".to_string(), Value::Object(profiles));
    for document in &documents {
        if let Some(active) = document.get("active_profile") {
            object.insert("active_profile".to_string(), active.clone());
        }
    }
    Ok(resolved)
}

pub(crate) fn resolved_mcp_config_at(
    config_path: &Path,
    home_root: &Path,
    config: &Value,
) -> Result<Value, AppError> {
    resolved_mcp_config_in(source_base_dir(config_path, home_root), home_root, config)
}

pub(crate) fn resolved_mcp_config(paths: &AppPaths, config: &Value) -> Result<Value, AppError> {
    resolved_mcp_config_at(&paths.config_path(), paths.user_home(), config)
}

pub fn load_profile(config: &Value, key: Option<&str>) -> Result<(String, Value), AppError> {
    let profiles = profiles_in_order(config)?;
    if profiles.is_empty() {
        return Err(config_error(
            "no endpoints found: declare 'profiles:' (or legacy 'unified_mcp:')",
        ));
    }
    let selected = key
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            config
                .get("active_profile")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_string)
        })
        .ok_or_else(|| config_error("no endpoint selected and active_profile is not set"))?;
    profiles
        .into_iter()
        .find(|(name, _)| name == &selected)
        .ok_or_else(|| config_error(format!("profile {selected:?} not found")))
}

pub fn resolve_client_attach(tool: &Value, config: &Value) -> Result<Vec<String>, AppError> {
    let client_name = tool.get("name").and_then(Value::as_str).unwrap_or("?");
    match tool.get("mcp_attach") {
        None | Some(Value::Null) => profiles_in_order(config)
            .map(|profiles| profiles.into_iter().map(|(key, _)| key).collect()),
        Some(Value::Array(items)) if items.is_empty() => profiles_in_order(config)
            .map(|profiles| profiles.into_iter().map(|(key, _)| key).collect()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|key| !key.trim().is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        invalid_argument(format!(
                            "client {client_name:?}: 'mcp_attach' must be a list of endpoint keys"
                        ))
                    })
            })
            .collect(),
        Some(_) => Err(invalid_argument(format!(
            "client {client_name:?}: 'mcp_attach' must be a list of endpoint keys"
        ))),
    }
}

pub fn has_explicit_attach(config: &Value) -> bool {
    config
        .get("mcp_tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|tool| match tool.get("mcp_attach") {
                Some(Value::Array(items)) => !items.is_empty(),
                Some(Value::Null) | None => false,
                Some(_) => true,
            })
        })
}

fn config_tools(config: &Value) -> Vec<&Value> {
    let mut tools = Vec::new();
    for section in ["mcp_tools", "tools", "discovered_tools"] {
        if let Some(items) = config.get(section).and_then(Value::as_array) {
            tools.extend(items.iter().filter(|item| item.is_object()));
        }
    }
    tools
}

pub fn clients_attached_to(
    config: &Value,
    endpoint_key: &str,
) -> Result<BTreeSet<String>, AppError> {
    let mut attached = BTreeSet::new();
    let trunk_names: BTreeSet<String> = config
        .get("mcp_tools")
        .and_then(Value::as_array)
        .map(|tools| {
            tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .map(normalized_name)
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    for tool in config
        .get("mcp_tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if resolve_client_attach(tool, config)?
            .iter()
            .any(|key| key == endpoint_key)
        {
            if let Some(name) = tool
                .get("name")
                .and_then(Value::as_str)
                .map(normalized_name)
                .filter(|name| !name.is_empty())
            {
                attached.insert(name);
            }
        }
    }
    for tool in config_tools(config) {
        let Some(name) = tool
            .get("name")
            .and_then(Value::as_str)
            .map(normalized_name)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if trunk_names.contains(&name) {
            continue;
        }
        let Some(explicit) = tool.get("mcp_attach").and_then(Value::as_array) else {
            continue;
        };
        if explicit.is_empty() {
            continue;
        }
        if resolve_client_attach(tool, config)?
            .iter()
            .any(|key| key == endpoint_key)
        {
            attached.insert(name);
        }
    }
    Ok(attached)
}

pub fn attach_map(config: &Value) -> BTreeMap<String, Vec<String>> {
    let mut mapping = BTreeMap::new();
    let Some(tools) = config.get("mcp_tools").and_then(Value::as_array) else {
        return mapping;
    };
    for tool in tools {
        let Some(attach) = tool.get("mcp_attach").and_then(Value::as_array) else {
            continue;
        };
        if attach.is_empty() {
            continue;
        }
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Unknown")
            .to_string();
        mapping.insert(
            name,
            attach
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        );
    }
    mapping
}

pub fn validate_attachment(config: &Value) -> Result<(), AppError> {
    let available_sorted: Vec<String> = profiles_in_order(config)?
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let available: BTreeSet<String> = available_sorted.iter().cloned().collect();
    for section in ["mcp_tools", "tools"] {
        let Some(tools) = config.get(section).and_then(Value::as_array) else {
            continue;
        };
        for tool in tools {
            let Some(attach) = tool.get("mcp_attach") else {
                continue;
            };
            if attach.is_null() {
                continue;
            }
            let Some(items) = attach.as_array() else {
                return Err(invalid_argument(format!(
                    "client {:?}: 'mcp_attach' must be a list of endpoint keys",
                    tool.get("name").and_then(Value::as_str).unwrap_or("?")
                )));
            };
            for item in items {
                let key = item
                    .as_str()
                    .filter(|key| !key.trim().is_empty())
                    .ok_or_else(|| {
                        invalid_argument(format!(
                            "client {:?}: 'mcp_attach' must contain only endpoint keys",
                            tool.get("name").and_then(Value::as_str).unwrap_or("?")
                        ))
                    })?;
                if !available.contains(key) {
                    return Err(invalid_argument(format!(
                        "client {:?}: mcp_attach references unknown endpoint {key:?}; available: {}",
                        tool.get("name").and_then(Value::as_str).unwrap_or("?"),
                        available_sorted.join(", ")
                    )));
                }
            }
        }
    }
    Ok(())
}

pub fn attachment_expected_keys(
    config: &Value,
    client_name: &str,
) -> Result<Vec<String>, AppError> {
    let wanted = normalized_name(client_name);
    let tool = config_tools(config)
        .into_iter()
        .find(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| normalized_name(name) == wanted)
        })
        .ok_or_else(|| invalid_argument(format!("client {client_name:?} not found")))?;
    resolve_client_attach(tool, config)
}

pub fn endpoint_entries(config: &Value, mask_secrets: bool) -> Result<Vec<Value>, AppError> {
    let mut entries = Vec::new();
    for (key, profile) in profiles_in_order(config)? {
        let mut object = profile
            .as_object()
            .cloned()
            .ok_or_else(|| config_error("profile must be a mapping"))?;
        object.insert("key".to_string(), Value::String(key));
        let entry = Value::Object(object);
        entries.push(if mask_secrets {
            sanitized_profile_for_display(&entry)
        } else {
            entry
        });
    }
    Ok(entries)
}

pub fn endpoint_records(config: &Value) -> Result<Vec<EndpointRecord>, AppError> {
    Ok(profiles_in_order(config)?
        .into_iter()
        .map(|(key, profile)| endpoint_record_from_profile(&key, &profile))
        .collect())
}

pub fn list_endpoints(config: &Value) -> Result<Vec<EndpointRecord>, AppError> {
    endpoint_records(config)
}

pub fn merged_legacy_names(config: &Value, tool: &Value) -> Vec<String> {
    let mut names = BTreeSet::new();
    if let Ok(profiles) = profiles_in_order(config) {
        for (_, profile) in profiles {
            for legacy in profile
                .get("legacy_names")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                names.insert(legacy.to_string());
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
        names.insert(legacy.to_string());
    }
    names.into_iter().collect()
}

fn apply_attach_mapping(
    tools: &mut [Value],
    available: &BTreeSet<String>,
    mapping: &Map<String, Value>,
) -> Result<(), AppError> {
    for (client_name, value) in mapping {
        let Some(items) = value.as_array() else {
            return Err(config_error(format!(
                "client_mcp_attach[{client_name:?}] must be a list"
            )));
        };
        let mut keys = Vec::new();
        for item in items {
            let key = item
                .as_str()
                .filter(|key| available.contains(*key))
                .ok_or_else(|| {
                    config_error(format!(
                        "client_mcp_attach[{client_name:?}] references unknown endpoint"
                    ))
                })?;
            keys.push(Value::String(key.to_string()));
        }
        let wanted = normalized_name(client_name);
        for tool in tools.iter_mut() {
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .map(normalized_name)
                .unwrap_or_default();
            if name == wanted {
                if let Some(object) = tool.as_object_mut() {
                    object.insert("mcp_attach".to_string(), Value::Array(keys.clone()));
                }
            }
        }
    }
    Ok(())
}

fn field_value_is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(object) => object.is_empty(),
        _ => false,
    }
}

fn merge_tool_fields(target: &mut Map<String, Value>, incoming: &Map<String, Value>) {
    for (key, value) in incoming {
        if field_value_is_empty(value) {
            continue;
        }
        match target.get_mut(key) {
            None => {
                target.insert(key.clone(), value.clone());
            }
            Some(current) if field_value_is_empty(current) => {
                *current = value.clone();
            }
            Some(Value::Object(current_object)) => {
                if let Value::Object(incoming_object) = value {
                    merge_tool_fields(current_object, incoming_object);
                }
            }
            Some(Value::Array(current_items)) => {
                if let Value::Array(incoming_items) = value {
                    for item in incoming_items {
                        if !current_items.contains(item) {
                            current_items.push(item.clone());
                        }
                    }
                }
            }
            Some(_) => {}
        }
    }
}

fn merged_effective_tools(paths: &AppPaths, config: &Value) -> Result<Vec<Value>, AppError> {
    let discovered = sms_config::load_discovered(paths)?;
    let mut sources: Vec<&Value> = Vec::new();
    for section in ["mcp_tools", "tools"] {
        if let Some(items) = config.get(section).and_then(Value::as_array) {
            sources.extend(items.iter());
        }
    }
    sources.extend(discovered.iter());

    let mut tools: Vec<Value> = Vec::new();
    let mut indexes: BTreeMap<String, usize> = BTreeMap::new();
    for tool in sources {
        let Some(object) = tool.as_object() else {
            continue;
        };
        let Some(name) = object
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let normalized = normalized_name(name);
        if normalized.is_empty() {
            continue;
        }
        if let Some(index) = indexes.get(&normalized).copied() {
            if let Some(target) = tools[index].as_object_mut() {
                merge_tool_fields(target, object);
            }
        } else {
            indexes.insert(normalized, tools.len());
            tools.push(tool.clone());
        }
    }

    let disabled: BTreeSet<String> = config
        .get("disabled_tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(normalized_name)
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !disabled.is_empty() {
        tools.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .map(normalized_name)
                .is_none_or(|name| !disabled.contains(&name))
        });
    }
    Ok(tools)
}

/// Effective client registry (mcp_tools + tools + discovered_tools.yaml) with
/// `client_mcp_attach` overlays applied to discovered clients as well.
pub fn effective_tools_with_attach(
    paths: &AppPaths,
    config: &Value,
) -> Result<Vec<Value>, AppError> {
    let mut tools = merged_effective_tools(paths, config)?;
    let available: BTreeSet<String> = profiles_with_sources(paths, config)?
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    let mut mappings: Vec<Map<String, Value>> = Vec::new();
    if let Some(mapping) = config.get("client_mcp_attach").and_then(Value::as_object) {
        mappings.push(mapping.clone());
    }
    let mut disabled: BTreeSet<String> = config
        .get("disabled_tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(normalized_name)
                .filter(|name| !name.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let config_path = paths.config_path();
    let base_dir = config_path.parent().unwrap_or(paths.home_root());
    for raw in sms_config::profile_source_strings(config)? {
        let path: PathBuf =
            sms_config::overlays::expand_config_path(&raw, base_dir, paths.user_home());
        if !path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(|_| {
            config_error("profile source could not be read while resolving attachments")
        })?;
        let document = parse_yaml_document(&text)?;
        if let Some(mapping) = document.get("client_mcp_attach").and_then(Value::as_object) {
            mappings.push(mapping.clone());
        }
        if let Some(items) = document.get("disabled_tools").and_then(Value::as_array) {
            for name in items.iter().filter_map(Value::as_str) {
                let normalized = normalized_name(name);
                if !normalized.is_empty() {
                    disabled.insert(normalized);
                }
            }
        }
    }
    for mapping in &mappings {
        apply_attach_mapping(&mut tools, &available, mapping)?;
    }
    if !disabled.is_empty() {
        tools.retain(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .map(normalized_name)
                .is_none_or(|name| !disabled.contains(&name))
        });
    }
    Ok(tools)
}

pub fn find_effective_tool<'a>(tools: &'a [Value], client_name: &str) -> Option<&'a Value> {
    let wanted = normalized_name(client_name);
    tools.iter().find(|tool| {
        tool.get("name")
            .and_then(Value::as_str)
            .is_some_and(|name| normalized_name(name) == wanted)
    })
}

#[derive(Clone)]
pub struct EndpointLibrary {
    config: Value,
}

impl fmt::Debug for EndpointLibrary {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EndpointLibrary")
            .field("endpoint_keys", &list_profiles(&self.config))
            .finish()
    }
}

impl EndpointLibrary {
    pub fn new(config: Value) -> Result<Self, AppError> {
        profiles_in_order(&config)?;
        Ok(Self { config })
    }

    pub fn from_paths(paths: &AppPaths) -> Result<Self, AppError> {
        let config = load_runtime_config(paths)?;
        Self::new(config)
    }

    pub fn config(&self) -> &Value {
        &self.config
    }

    pub fn endpoint_keys(&self) -> Vec<String> {
        list_profiles(&self.config)
    }

    pub fn endpoints(&self) -> Result<Vec<EndpointRecord>, AppError> {
        endpoint_records(&self.config)
    }

    pub fn entries(&self, mask_secrets: bool) -> Result<Vec<Value>, AppError> {
        endpoint_entries(&self.config, mask_secrets)
    }

    pub fn load_profile(&self, key: Option<&str>) -> Result<(String, Value), AppError> {
        load_profile(&self.config, key)
    }

    pub fn resolve_attach(&self, tool: &Value) -> Result<Vec<String>, AppError> {
        resolve_client_attach(tool, &self.config)
    }

    pub fn validate_attachment(&self) -> Result<(), AppError> {
        validate_attachment(&self.config)
    }

    pub fn clients_attached_to(&self, endpoint_key: &str) -> Result<BTreeSet<String>, AppError> {
        clients_attached_to(&self.config, endpoint_key)
    }
}
