use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sms_config::codec_toml::parse_toml_to_json;
use sms_config::registry::expand_registry_path;
use sms_config::yaml_doc::parse_yaml_tolerant;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeDisableSpec {
    pub path: String,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub key_path: Vec<String>,
}

pub fn read_native_disabled(
    spec: Option<&NativeDisableSpec>,
    home_root: &Path,
) -> BTreeSet<String> {
    let Some(spec) = spec else {
        return BTreeSet::new();
    };
    if spec.path.trim().is_empty() {
        return BTreeSet::new();
    }
    let path = expand_registry_path(&spec.path, home_root);
    if !path.is_file() {
        return BTreeSet::new();
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    let format = spec
        .format
        .as_deref()
        .unwrap_or("json")
        .to_ascii_lowercase();
    let data = match format.as_str() {
        "yaml" | "yml" => parse_yaml_tolerant(&text).ok(),
        "toml" => parse_toml_to_json(&text).ok(),
        _ => serde_json::from_str::<serde_json::Value>(&text).ok(),
    };
    let Some(data) = data else {
        return BTreeSet::new();
    };
    let Some(values) = nested_value(&data, &spec.key_path).and_then(serde_json::Value::as_array)
    else {
        return BTreeSet::new();
    };
    values
        .iter()
        .filter_map(|value| match value {
            serde_json::Value::String(text) => Some(text.clone()),
            serde_json::Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .collect()
}

pub fn read_native_disabled_from_tool(
    tool: &serde_json::Value,
    home_root: &Path,
) -> BTreeSet<String> {
    let spec = tool.get("native_disable").and_then(|value| {
        let object = value.as_object()?;
        Some(NativeDisableSpec {
            path: object
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string(),
            format: object
                .get("format")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            key_path: object
                .get("key_path")
                .or_else(|| object.get("keyPath"))
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        })
    });
    read_native_disabled(spec.as_ref(), home_root)
}

fn nested_value<'a>(
    data: &'a serde_json::Value,
    key_path: &[String],
) -> Option<&'a serde_json::Value> {
    let mut current = data;
    for key in key_path {
        current = current.as_object()?.get(key)?;
    }
    Some(current)
}
