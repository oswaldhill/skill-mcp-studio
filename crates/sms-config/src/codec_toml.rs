use std::collections::BTreeMap;
use std::str::FromStr;

use sms_contracts::{AppError, ErrorCode};
use toml_edit::{DocumentMut, Item, Table, Value};

pub fn validate_toml(text: &str) -> Result<toml::Value, AppError> {
    toml::from_str::<toml::Value>(text)
        .map_err(|error| config_error(format!("TOML parse error: {error}")))
}

pub fn parse_toml_to_json(text: &str) -> Result<serde_json::Value, AppError> {
    let value = validate_toml(text)?;
    Ok(toml_value_to_json(&value))
}

pub fn parse_mcp_servers_toml(
    text: &str,
    root_key: &str,
) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    let root = validate_toml(text)?;
    let Some(table) = root.get(root_key).and_then(toml::Value::as_table) else {
        return Ok(BTreeMap::new());
    };
    let mut servers = BTreeMap::new();
    for (name, value) in table {
        let Some(server_table) = value.as_table() else {
            continue;
        };
        let mut fields = serde_json::Map::new();
        for (field, field_value) in server_table {
            if field == "env" {
                if let Some(env_table) = field_value.as_table() {
                    let mut env = serde_json::Map::new();
                    for (env_key, env_value) in env_table {
                        if let Some(text) = toml_scalar_to_string(env_value) {
                            env.insert(env_key.clone(), serde_json::Value::String(text));
                        }
                    }
                    fields.insert(field.clone(), serde_json::Value::Object(env));
                }
                continue;
            }
            match field_value {
                toml::Value::Table(_) | toml::Value::Datetime(_) => {}
                toml::Value::String(_) => {
                    fields.insert(field.clone(), toml_value_to_json(field_value));
                }
                toml::Value::Integer(_) | toml::Value::Float(_) | toml::Value::Boolean(_) => {
                    if let Some(text) = toml_scalar_to_string(field_value) {
                        fields.insert(field.clone(), serde_json::Value::String(text));
                    }
                }
                toml::Value::Array(items) => {
                    let converted = items
                        .iter()
                        .filter_map(toml_scalar_to_string)
                        .map(serde_json::Value::String)
                        .collect();
                    fields.insert(field.clone(), serde_json::Value::Array(converted));
                }
            }
        }
        servers.insert(name.clone(), serde_json::Value::Object(fields));
    }
    Ok(servers)
}

pub fn parse_reasonix_toml(text: &str) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    let root = validate_toml(text)?;
    let Some(plugins) = root.get("plugins").and_then(toml::Value::as_array) else {
        return Ok(BTreeMap::new());
    };
    let mut servers = BTreeMap::new();
    for plugin in plugins {
        let Some(table) = plugin.as_table() else {
            continue;
        };
        let Some(name) = table.get("name").and_then(toml::Value::as_str) else {
            continue;
        };
        let mut fields = serde_json::Map::new();
        for (key, value) in table {
            if key != "name" {
                fields.insert(key.clone(), toml_value_to_json(value));
            }
        }
        servers.insert(name.to_string(), serde_json::Value::Object(fields));
    }
    Ok(servers)
}

pub fn parse_cordis_yaml(text: &str) -> Result<serde_json::Value, AppError> {
    crate::yaml_doc::parse_yaml_tolerant(text)
}

pub fn parse_reasonix_json(text: &str) -> Result<BTreeMap<String, serde_json::Value>, AppError> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| config_error(format!("JSON parse error: {error}")))?;
    let mut servers = BTreeMap::new();
    let Some(items) = value.get("mcp").and_then(serde_json::Value::as_array) else {
        return Ok(servers);
    };
    for item in items {
        let Some(entry) = item.as_str() else {
            continue;
        };
        let Some((name, command_line)) = entry.split_once('=') else {
            continue;
        };
        let mut parts = command_line.split_whitespace();
        let Some(command) = parts.next() else {
            continue;
        };
        let mut fields = serde_json::Map::new();
        fields.insert(
            "command".to_string(),
            serde_json::Value::String(command.to_string()),
        );
        fields.insert(
            "args".to_string(),
            serde_json::Value::Array(
                parts
                    .map(|part| serde_json::Value::String(part.to_string()))
                    .collect(),
            ),
        );
        servers.insert(name.trim().to_string(), serde_json::Value::Object(fields));
    }
    Ok(servers)
}

pub struct TomlEditor {
    document: DocumentMut,
}

impl TomlEditor {
    pub fn new(existing: Option<&str>) -> Result<Self, AppError> {
        let document = match existing {
            Some(text) => {
                validate_toml(text)?;
                DocumentMut::from_str(text)
                    .map_err(|error| config_error(format!("TOML editor parse error: {error}")))?
            }
            None => DocumentMut::new(),
        };
        Ok(Self { document })
    }

    pub fn set_string(&mut self, path: &[&str], value: &str) -> Result<(), AppError> {
        if path.is_empty() {
            return Err(config_error("TOML key path must not be empty"));
        }
        let table = descend_table(self.document.as_table_mut(), &path[..path.len() - 1])?;
        let key = path[path.len() - 1];
        table.insert(key, toml_edit::value(value));
        Ok(())
    }

    pub fn set_value(&mut self, path: &[&str], value: &serde_json::Value) -> Result<(), AppError> {
        if path.is_empty() {
            return Err(config_error("TOML key path must not be empty"));
        }
        let table = descend_table(self.document.as_table_mut(), &path[..path.len() - 1])?;
        let key = path[path.len() - 1];
        let item = json_to_toml_item(value)?;
        table.insert(key, item);
        Ok(())
    }

    pub fn remove(&mut self, path: &[&str]) -> bool {
        if path.is_empty() {
            return false;
        }
        let Ok(table) = descend_table(self.document.as_table_mut(), &path[..path.len() - 1]) else {
            return false;
        };
        table.remove(path[path.len() - 1]).is_some()
    }

    pub fn render(&self) -> String {
        self.document.to_string()
    }

    pub fn parse(&self) -> Result<toml::Value, AppError> {
        validate_toml(&self.render())
    }
}

pub fn emit_toml_deterministic(value: &serde_json::Value) -> Result<String, AppError> {
    let mut editor = TomlEditor::new(None)?;
    let Some(object) = value.as_object() else {
        return Err(config_error("TOML root value must be an object"));
    };
    let sorted: BTreeMap<&String, &serde_json::Value> = object.iter().collect();
    for (key, item) in sorted {
        editor.set_value(&[key.as_str()], item)?;
    }
    Ok(editor.render())
}

fn descend_table<'a>(mut table: &'a mut Table, path: &[&str]) -> Result<&'a mut Table, AppError> {
    for segment in path {
        if !table.contains_key(segment) {
            table.insert(segment, Item::Table(Table::new()));
        }
        let item = table
            .get_mut(segment)
            .ok_or_else(|| config_error("cannot create TOML table"))?;
        table = item
            .as_table_mut()
            .ok_or_else(|| config_error(format!("TOML path segment {segment:?} is not a table")))?;
    }
    Ok(table)
}

fn json_to_toml_item(value: &serde_json::Value) -> Result<Item, AppError> {
    match value {
        serde_json::Value::Null => Err(config_error("TOML does not support null values")),
        serde_json::Value::Bool(value) => Ok(toml_edit::value(*value)),
        serde_json::Value::Number(value) => {
            if let Some(integer) = value.as_i64() {
                Ok(toml_edit::value(integer))
            } else if let Some(float) = value.as_f64() {
                Ok(toml_edit::value(float))
            } else {
                Err(config_error("unsupported TOML number"))
            }
        }
        serde_json::Value::String(value) => Ok(toml_edit::value(value.clone())),
        serde_json::Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                let converted = json_to_toml_value(item)?;
                array.push(converted);
            }
            Ok(toml_edit::Item::Value(Value::Array(array)))
        }
        serde_json::Value::Object(object) => {
            let mut table = Table::new();
            let sorted: BTreeMap<&String, &serde_json::Value> = object.iter().collect();
            for (key, child) in sorted {
                table.insert(key, json_to_toml_item(child)?);
            }
            Ok(Item::Table(table))
        }
    }
}

fn json_to_toml_value(value: &serde_json::Value) -> Result<Value, AppError> {
    match value {
        serde_json::Value::Null => Err(config_error("TOML does not support null values")),
        serde_json::Value::Bool(value) => Ok(Value::from(*value)),
        serde_json::Value::Number(value) => {
            if let Some(integer) = value.as_i64() {
                Ok(Value::from(integer))
            } else if let Some(float) = value.as_f64() {
                Ok(Value::from(float))
            } else {
                Err(config_error("unsupported TOML number"))
            }
        }
        serde_json::Value::String(value) => Ok(Value::from(value.clone())),
        serde_json::Value::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                array.push(json_to_toml_value(item)?);
            }
            Ok(Value::Array(array))
        }
        serde_json::Value::Object(object) => {
            let mut inline = toml_edit::InlineTable::new();
            let sorted: BTreeMap<&String, &serde_json::Value> = object.iter().collect();
            for (key, child) in sorted {
                inline.insert(key, json_to_toml_value(child)?);
            }
            Ok(Value::InlineTable(inline))
        }
    }
}

fn toml_value_to_json(value: &toml::Value) -> serde_json::Value {
    match value {
        toml::Value::String(value) => serde_json::Value::String(value.clone()),
        toml::Value::Integer(value) => serde_json::Value::Number((*value).into()),
        toml::Value::Float(value) => serde_json::Number::from_f64(*value)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null),
        toml::Value::Boolean(value) => serde_json::Value::Bool(*value),
        toml::Value::Datetime(value) => serde_json::Value::String(value.to_string()),
        toml::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(toml_value_to_json).collect())
        }
        toml::Value::Table(table) => {
            let mut object = serde_json::Map::new();
            for (key, value) in table {
                object.insert(key.clone(), toml_value_to_json(value));
            }
            serde_json::Value::Object(object)
        }
    }
}

fn toml_scalar_to_string(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::String(value) => Some(value.clone()),
        toml::Value::Integer(value) => Some(value.to_string()),
        toml::Value::Float(value) => Some(value.to_string()),
        toml::Value::Boolean(value) => Some(value.to_string()),
        toml::Value::Datetime(value) => Some(value.to_string()),
        _ => None,
    }
}

fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}
