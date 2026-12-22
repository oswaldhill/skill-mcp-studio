use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};

const REGISTRY_DATA: &str = include_str!("registry_data.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryPlatform {
    MacOs,
    Windows,
    Linux,
}

impl RegistryPlatform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Linux
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::MacOs => "darwin",
            Self::Windows => "windows",
            Self::Linux => "linux",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallEvidence {
    #[serde(default)]
    pub app_bundles: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub config_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolRegistryEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: String,
    #[serde(default)]
    pub install: InstallEvidence,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_key_path: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules_roles: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

pub fn builtin_registry(platform: RegistryPlatform) -> Result<Vec<ToolRegistryEntry>, AppError> {
    let data: BTreeMap<String, Vec<ToolRegistryEntry>> = serde_json::from_str(REGISTRY_DATA)
        .map_err(|error| config_error(format!("embedded registry is invalid: {error}")))?;
    data.get(platform.key()).cloned().ok_or_else(|| {
        config_error(format!(
            "embedded registry has no platform entry: {}",
            platform.key()
        ))
    })
}

pub fn normalized_name(name: &str) -> String {
    name.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn find_tool<'a>(
    entries: &'a [ToolRegistryEntry],
    client: &str,
) -> Option<&'a ToolRegistryEntry> {
    let target = normalized_name(client);
    if target.is_empty() {
        return None;
    }
    entries.iter().find(|entry| {
        normalized_name(&entry.name) == target
            || entry
                .aliases
                .iter()
                .any(|alias| normalized_name(alias) == target)
    })
}

pub fn expand_registry_path(raw: &str, home_root: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_root.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home_root.join(rest.replace('\\', "/"));
    }
    for (prefix, relative) in [
        ("%USERPROFILE%", ""),
        ("%LOCALAPPDATA%", "AppData/Local"),
        ("%APPDATA%", "AppData/Roaming"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim_start_matches(['/', '\\']).replace('\\', "/");
            let base = if relative.is_empty() {
                home_root.to_path_buf()
            } else {
                home_root.join(relative)
            };
            return if rest.is_empty() {
                base
            } else {
                base.join(rest)
            };
        }
    }
    PathBuf::from(trimmed)
}

pub fn apply_tool_path_overrides(
    entries: &mut [ToolRegistryEntry],
    overrides: &serde_json::Value,
) -> Result<(), AppError> {
    let Some(tool_paths) = overrides
        .get("tool_paths")
        .and_then(serde_json::Value::as_object)
    else {
        return Ok(());
    };
    for (tool_name, fields) in tool_paths {
        let Some(fields) = fields.as_object() else {
            continue;
        };
        let Some(entry) = entries.iter_mut().find(|entry| {
            entry.name == *tool_name || normalized_name(&entry.name) == normalized_name(tool_name)
        }) else {
            continue;
        };
        for (field, value) in fields {
            match field.as_str() {
                "app_bundles" => entry.install.app_bundles = value_as_string_list(value)?,
                "commands" => entry.install.commands = value_as_string_list(value)?,
                "config_paths" => entry.install.config_paths = value_as_string_list(value)?,
                "skills_path" => entry.skills_paths = value_as_string_list(value)?,
                "mcp_config_path" => {
                    entry.config_path = value_as_string_list(value)?.into_iter().next();
                }
                "rules_paths" => entry.rules_paths = value_as_string_list(value)?,
                _ => {}
            }
        }
    }
    Ok(())
}

fn value_as_string_list(value: &serde_json::Value) -> Result<Vec<String>, AppError> {
    match value {
        serde_json::Value::Null => Ok(Vec::new()),
        serde_json::Value::String(text) => {
            if text.contains('\n') {
                Ok(text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_string)
                    .collect())
            } else if text.trim().is_empty() {
                Ok(Vec::new())
            } else {
                Ok(vec![text.clone()])
            }
        }
        serde_json::Value::Array(items) => items
            .iter()
            .map(|item| match item {
                serde_json::Value::String(text) => Ok(text.clone()),
                serde_json::Value::Number(number) => Ok(number.to_string()),
                serde_json::Value::Bool(flag) => Ok(flag.to_string()),
                _ => Err(config_error(
                    "tool path override list contains non-scalar value",
                )),
            })
            .collect(),
        serde_json::Value::Number(number) => Ok(vec![number.to_string()]),
        serde_json::Value::Bool(flag) => Ok(vec![flag.to_string()]),
        serde_json::Value::Object(_) => Err(config_error("tool path override cannot be an object")),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilityTemplate {
    pub tags: Vec<String>,
    pub capabilities: BTreeMap<String, Vec<String>>,
}

pub fn load_capability_templates(
    config: &serde_json::Value,
    project_dir: Option<&Path>,
    user_dir: Option<&Path>,
) -> Result<BTreeMap<String, CapabilityTemplate>, AppError> {
    let mut templates = BTreeMap::new();
    if let Some(raw) = config.get("templates") {
        let object = raw
            .as_object()
            .ok_or_else(|| config_error("'templates:' must be a mapping"))?;
        for (name, template) in object {
            templates.insert(name.clone(), normalize_template(name, template)?);
        }
    }
    templates.extend(load_template_directory(project_dir, "project")?);
    templates.extend(load_template_directory(user_dir, "user")?);
    Ok(templates)
}

fn load_template_directory(
    directory: Option<&Path>,
    label: &str,
) -> Result<BTreeMap<String, CapabilityTemplate>, AppError> {
    let Some(directory) = directory else {
        return Ok(BTreeMap::new());
    };
    if !directory.is_dir() {
        return Ok(BTreeMap::new());
    }
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .map_err(|error| config_error(format!("cannot read {label} template directory: {error}")))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| matches!(extension, "yaml" | "yml"))
        })
        .collect();
    files.sort();
    let mut templates = BTreeMap::new();
    let mut errors = Vec::new();
    for path in files {
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            errors.push(format!("{}: invalid file name", path.display()));
            continue;
        };
        match fs::read_to_string(&path)
            .map_err(|error| config_error(format!("{}: {error}", path.display())))
            .and_then(|text| crate::yaml_doc::parse_yaml_tolerant(&text))
            .and_then(|value| normalize_template(name, &value))
        {
            Ok(template) => {
                templates.insert(name.to_string(), template);
            }
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    if !errors.is_empty() {
        return Err(config_error(format!(
            "malformed {label} template(s) in {}:\n  {}",
            directory.display(),
            errors.join("\n  ")
        )));
    }
    Ok(templates)
}

fn normalize_template(
    name: &str,
    template: &serde_json::Value,
) -> Result<CapabilityTemplate, AppError> {
    let object = template
        .as_object()
        .ok_or_else(|| config_error(format!("template {name:?} must be a mapping")))?;
    let capabilities = object
        .get("capabilities")
        .and_then(serde_json::Value::as_object)
        .filter(|map| !map.is_empty())
        .ok_or_else(|| {
            config_error(format!("template {name:?} requires non-empty capabilities"))
        })?;
    let mut normalized = BTreeMap::new();
    for (group, tools) in capabilities {
        if group.is_empty() {
            return Err(config_error(format!(
                "template {name:?}: capability group name must not be empty"
            )));
        }
        let Some(items) = tools.as_array() else {
            return Err(config_error(format!(
                "template {name:?}: capability group {group:?} must be a list"
            )));
        };
        let mut list = Vec::new();
        for item in items {
            let Some(tool) = item.as_str().filter(|tool| !tool.is_empty()) else {
                return Err(config_error(format!(
                    "template {name:?}: capability group {group:?} contains non-string tool"
                )));
            };
            list.push(tool.to_string());
        }
        if list.is_empty() {
            return Err(config_error(format!(
                "template {name:?}: capability group {group:?} must not be empty"
            )));
        }
        normalized.insert(group.clone(), list);
    }
    let tags = match object.get("tags") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| config_error(format!("template {name:?}: tags must be strings")))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => {
            return Err(config_error(format!(
                "template {name:?}: tags must be a list"
            )))
        }
    };
    Ok(CapabilityTemplate {
        tags,
        capabilities: normalized,
    })
}

pub fn resolve_capabilities(
    profile: &serde_json::Value,
    templates: &BTreeMap<String, CapabilityTemplate>,
) -> Result<BTreeMap<String, Vec<String>>, AppError> {
    let required = profile
        .get("required_capabilities")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let required_object = if required.is_null() {
        serde_json::Map::new()
    } else {
        required
            .as_object()
            .cloned()
            .ok_or_else(|| config_error("'required_capabilities:' must be a mapping"))?
    };
    let mut handwritten = BTreeMap::new();
    for (group, value) in &required_object {
        if group == "extends" {
            continue;
        }
        let Some(items) = value.as_array() else {
            return Err(config_error(format!(
                "required capability group {group:?} must be a list"
            )));
        };
        let list = items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| config_error("capability tools must be strings"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        handwritten.insert(group.clone(), list);
    }
    let Some(extends) = required_object.get("extends") else {
        return Ok(handwritten);
    };
    if extends.is_null() {
        return Ok(handwritten);
    }
    let names: Vec<String> = match extends {
        serde_json::Value::String(name) if !name.is_empty() => vec![name.clone()],
        serde_json::Value::Array(items) if !items.is_empty() => items
            .iter()
            .map(|item| {
                item.as_str()
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| config_error("extends entries must be non-empty strings"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => {
            return Err(config_error(
                "required_capabilities.extends must be a non-empty string or list",
            ));
        }
    };
    let mut resolved: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in names {
        let template = templates
            .get(&name)
            .ok_or_else(|| config_error(format!("unknown capability template {name:?}")))?;
        for (group, tools) in &template.capabilities {
            let target = resolved.entry(group.clone()).or_default();
            let mut seen: BTreeSet<String> = target.iter().cloned().collect();
            for tool in tools {
                if seen.insert(tool.clone()) {
                    target.push(tool.clone());
                }
            }
        }
    }
    for (group, tools) in handwritten {
        resolved.insert(group, tools);
    }
    Ok(resolved)
}

fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}
