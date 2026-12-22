use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::AppError;

use crate::config_store::{
    atomic_write_yaml, config_error, load_yaml_value, normalize_name, read_yaml_file_or_empty,
    register_profile_source, yaml_file_mode,
};
use crate::registry::normalized_name;
use crate::yaml_doc::{emit_yaml_deterministic, YamlSpanDocument};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayWriteResult {
    pub status: String,
    pub path: PathBuf,
    pub backup: Option<String>,
    pub cleared: Vec<PathBuf>,
}

pub fn profile_source_strings(config: &serde_json::Value) -> Result<Vec<String>, AppError> {
    match config.get("profile_sources") {
        None | Some(serde_json::Value::Null) => Ok(Vec::new()),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|value| !value.trim().is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        config_error("profile_sources entries must be non-empty strings")
                    })
            })
            .collect(),
        Some(_) => Err(config_error(
            "'profile_sources' must be a list of file paths",
        )),
    }
}

pub fn expand_config_path(raw: &str, base_dir: &Path, home_root: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_root.to_path_buf();
    }
    let expanded = if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        home_root.join(rest.replace('\\', "/"))
    } else {
        PathBuf::from(trimmed)
    };
    if expanded.is_absolute() {
        expanded
    } else {
        base_dir.join(expanded)
    }
}

pub fn resolve_profile_sources(
    config_path: &Path,
    config: &serde_json::Value,
    home_root: &Path,
) -> Result<Vec<PathBuf>, AppError> {
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let mut existing = Vec::new();
    for raw in profile_source_strings(config)? {
        let path = expand_config_path(&raw, base_dir, home_root);
        if path.is_file() {
            existing.push(path);
        }
    }
    Ok(existing)
}

pub fn apply_profile_sources(
    config: &mut serde_json::Value,
    config_path: &Path,
    home_root: &Path,
) -> Result<Vec<PathBuf>, AppError> {
    let source_strings = profile_source_strings(config)?;
    let config_object = config
        .as_object_mut()
        .ok_or_else(|| config_error("config root must be a mapping"))?;
    let base_dir = config_path.parent().unwrap_or_else(|| Path::new("."));
    let mut applied = Vec::new();
    for raw in source_strings {
        let source_path = expand_config_path(&raw, base_dir, home_root);
        if !source_path.is_file() {
            continue;
        }
        let data = read_yaml_file_or_empty(&source_path).map_err(|error| {
            config_error(format!("profile source {raw:?} could not be read: {error}"))
        })?;
        if data.is_null() {
            applied.push(source_path);
            continue;
        }
        let source = data
            .as_object()
            .ok_or_else(|| config_error(format!("profile source {raw:?} must be a mapping")))?;

        if let Some(profiles) = source.get("profiles") {
            if !profiles.is_object() || profiles.as_object().is_some_and(|map| map.is_empty()) {
                return Err(config_error(format!(
                    "profile source {raw:?}: 'profiles' must be a non-empty mapping"
                )));
            }
            let target_profiles = config_object
                .entry("profiles")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target_profiles.is_object() {
                *target_profiles = serde_json::Value::Object(serde_json::Map::new());
            }
            let target = target_profiles
                .as_object_mut()
                .expect("object ensured above");
            for (name, value) in profiles.as_object().expect("object checked above") {
                if value.is_null() {
                    target.remove(name);
                } else {
                    target.insert(name.clone(), value.clone());
                }
            }
        }
        if let Some(active) = source.get("active_profile") {
            config_object.insert("active_profile".to_string(), active.clone());
        }
        if let Some(unified) = source
            .get("unified_skills_dir")
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            config_object.insert(
                "unified_skills_dir".to_string(),
                serde_json::Value::String(unified.to_string()),
            );
        }
        if let Some(auto_discover) = source
            .get("auto_discover")
            .and_then(serde_json::Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let target = config_object
                .entry("auto_discover")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target.is_object() {
                *target = serde_json::Value::Object(serde_json::Map::new());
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
            .and_then(serde_json::Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let target = config_object
                .entry("templates")
                .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
            if !target.is_object() {
                *target = serde_json::Value::Object(serde_json::Map::new());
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
            .and_then(serde_json::Value::as_object)
            .filter(|map| !map.is_empty())
        {
            let valid_keys: Vec<String> = config_object
                .get("profiles")
                .and_then(serde_json::Value::as_object)
                .map(|profiles| {
                    profiles
                        .iter()
                        .filter(|(_, value)| !value.is_null())
                        .map(|(key, _)| key.clone())
                        .collect()
                })
                .unwrap_or_default();
            for (client_name, endpoints) in attach_overlay {
                let Some(list) = endpoints.as_array() else {
                    return Err(config_error(format!(
                        "profile source {raw:?}: client_mcp_attach[{client_name:?}] must be a list"
                    )));
                };
                let keys: Vec<String> = list
                    .iter()
                    .map(|endpoint| {
                        endpoint
                            .as_str()
                            .filter(|key| valid_keys.iter().any(|valid| valid == key))
                            .map(str::to_string)
                            .ok_or_else(|| {
                                config_error(format!(
                                    "profile source {raw:?}: client_mcp_attach[{client_name:?}] references unknown endpoint"
                                ))
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if let Some(registry) = config_object
                    .get_mut("mcp_tools")
                    .and_then(serde_json::Value::as_array_mut)
                {
                    let target = normalized_name(client_name);
                    for tool in registry {
                        let Some(tool_object) = tool.as_object_mut() else {
                            continue;
                        };
                        let Some(name) =
                            tool_object.get("name").and_then(serde_json::Value::as_str)
                        else {
                            continue;
                        };
                        if normalized_name(name) == target {
                            tool_object.insert(
                                "mcp_attach".to_string(),
                                serde_json::Value::Array(
                                    keys.iter()
                                        .map(|key| serde_json::Value::String(key.clone()))
                                        .collect(),
                                ),
                            );
                        }
                    }
                }
            }
        }
        if let Some(disabled) = source
            .get("disabled_tools")
            .and_then(serde_json::Value::as_array)
        {
            let mut merged: Vec<String> = config_object
                .get("disabled_tools")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(normalize_name)
                        .filter(|name| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            for name in disabled.iter().filter_map(serde_json::Value::as_str) {
                let normalized = normalize_name(name);
                if !normalized.is_empty() && !merged.contains(&normalized) {
                    merged.push(normalized);
                }
            }
            merged.sort();
            config_object.insert(
                "disabled_tools".to_string(),
                serde_json::Value::Array(
                    merged.into_iter().map(serde_json::Value::String).collect(),
                ),
            );
        }
        applied.push(source_path);
    }
    Ok(applied)
}

pub fn overlay_target(
    config_path: &Path,
    config: &serde_json::Value,
    home_root: &Path,
    local_overrides: &Path,
) -> Result<PathBuf, AppError> {
    let existing = resolve_profile_sources(config_path, config, home_root)?;
    Ok(existing
        .last()
        .cloned()
        .unwrap_or_else(|| local_overrides.to_path_buf()))
}

pub fn set_active_profile(
    config_path: &Path,
    key: &str,
    home_root: &Path,
    local_overrides: &Path,
    dry_run: bool,
) -> Result<OverlayWriteResult, AppError> {
    let trunk = load_yaml_value(config_path)?;
    let mut profiles: serde_json::Map<String, serde_json::Value> = trunk
        .get("profiles")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    let existing_sources = resolve_profile_sources(config_path, &trunk, home_root)?;
    for source in &existing_sources {
        let data = read_yaml_file_or_empty(source)?;
        if let Some(source_profiles) = data.get("profiles").and_then(serde_json::Value::as_object) {
            for (name, value) in source_profiles {
                if value.is_null() {
                    profiles.remove(name);
                } else {
                    profiles.insert(name.clone(), value.clone());
                }
            }
        }
    }
    let key = key.trim();
    if !key.is_empty() && !profiles.contains_key(key) {
        let mut available: Vec<String> = profiles.keys().cloned().collect();
        available.sort();
        return Err(config_error(format!(
            "endpoint {key:?} does not exist (available: {})",
            available.join(", ")
        )));
    }
    let target = existing_sources
        .last()
        .cloned()
        .unwrap_or_else(|| local_overrides.to_path_buf());
    let rendered = update_yaml_key(
        &target,
        "active_profile",
        &serde_json::Value::String(key.to_string()),
    )?;
    let mut backup = None;
    if !dry_run {
        let write = atomic_write_yaml(&target, rendered.as_bytes(), 0o600, true)?;
        backup = write.backup;
        if target == local_overrides {
            register_profile_source(config_path, home_root, &target, false)?;
        }
    }
    let mut cleared = Vec::new();
    if !dry_run {
        for other in &existing_sources {
            if other == &target {
                continue;
            }
            if let Some(updated) = clear_yaml_key_if_present(other, "active_profile")? {
                atomic_write_yaml(other, updated.as_bytes(), 0o600, true)?;
                cleared.push(other.clone());
            }
        }
    }
    Ok(OverlayWriteResult {
        status: if dry_run { "dry-run" } else { "ok" }.to_string(),
        path: target,
        backup,
        cleared,
    })
}

pub fn set_unified_dir(
    config_path: &Path,
    new_dir: &str,
    home_root: &Path,
    local_overrides: &Path,
    dry_run: bool,
) -> Result<OverlayWriteResult, AppError> {
    if new_dir.trim().is_empty() {
        return Err(config_error("unified skills directory must not be empty"));
    }
    let trunk = load_yaml_value(config_path)?;
    let target = overlay_target(config_path, &trunk, home_root, local_overrides)?;
    let existing = read_yaml_file_or_empty(&target)?;
    if existing
        .get("unified_skills_dir")
        .and_then(serde_json::Value::as_str)
        == Some(new_dir)
    {
        return Ok(OverlayWriteResult {
            status: "unchanged".to_string(),
            path: target,
            backup: None,
            cleared: Vec::new(),
        });
    }
    let rendered = update_yaml_key(
        &target,
        "unified_skills_dir",
        &serde_json::Value::String(new_dir.to_string()),
    )?;
    let mut backup = None;
    if !dry_run {
        backup = atomic_write_yaml(&target, rendered.as_bytes(), 0o600, true)?.backup;
        if target == local_overrides {
            register_profile_source(config_path, home_root, &target, false)?;
        }
    }
    Ok(OverlayWriteResult {
        status: if dry_run { "dry-run" } else { "ok" }.to_string(),
        path: target,
        backup,
        cleared: Vec::new(),
    })
}

pub fn append_disabled_tool(
    config_path: &Path,
    home_root: &Path,
    local_overrides: &Path,
    tool_name: &str,
    dry_run: bool,
) -> Result<OverlayWriteResult, AppError> {
    let trunk = load_yaml_value(config_path)?;
    let target = overlay_target(config_path, &trunk, home_root, local_overrides)?;
    let existing = read_yaml_file_or_empty(&target)?;
    let normalized_target = normalized_name(tool_name);
    if existing
        .get("disabled_tools")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .any(|item| normalized_name(item) == normalized_target)
        })
    {
        return Ok(OverlayWriteResult {
            status: "unchanged".to_string(),
            path: target,
            backup: None,
            cleared: Vec::new(),
        });
    }
    let rendered = if target.is_file() {
        let raw = read_yaml_text(&target)?;
        let document = YamlSpanDocument::new(&raw)?;
        document.append_sequence_value(&["disabled_tools"], tool_name)?
    } else {
        emit_yaml_deterministic(&serde_json::json!({
            "disabled_tools": [tool_name]
        }))?
    };
    let mut backup = None;
    if !dry_run {
        backup = atomic_write_yaml(
            &target,
            rendered.as_bytes(),
            yaml_file_mode(&target, 0o600),
            true,
        )?
        .backup;
        if target == local_overrides {
            register_profile_source(config_path, home_root, &target, false)?;
        }
    }
    Ok(OverlayWriteResult {
        status: if dry_run { "dry-run" } else { "ok" }.to_string(),
        path: target,
        backup,
        cleared: Vec::new(),
    })
}

pub fn update_yaml_key(
    path: &Path,
    key: &str,
    value: &serde_json::Value,
) -> Result<String, AppError> {
    if path.is_file() {
        let text = read_yaml_text(path)?;
        let document = YamlSpanDocument::new(&text)?;
        document.set_value(&[key], value)
    } else {
        let mut object = serde_json::Map::new();
        object.insert(key.to_string(), value.clone());
        emit_yaml_deterministic(&serde_json::Value::Object(object))
    }
}

pub fn clear_yaml_key_if_present(path: &Path, key: &str) -> Result<Option<String>, AppError> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = read_yaml_text(path)?;
    let document = YamlSpanDocument::new(&text)?;
    document.remove_key(&[key])
}

fn read_yaml_text(path: &Path) -> Result<String, AppError> {
    fs::read_to_string(path)
        .map_err(|error| config_error(format!("cannot read {}: {error}", path.display())))
}
