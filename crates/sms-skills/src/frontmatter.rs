use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_config::yaml_doc::{parse_yaml_tolerant, YamlSpanDocument};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

pub const FRONTMATTER_READ_LIMIT: usize = 8192;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    pub homepage: String,
    pub version: String,
    pub requires_cli: String,
    pub cli: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillMetadata {
    pub name: String,
    pub description: String,
    pub homepage: String,
    pub version: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub is_cli: bool,
    pub cli: String,
    pub cli_basis: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontmatterUpdateResult {
    pub status: String,
    pub message: String,
    pub path: String,
    pub backup: Option<String>,
    pub changed: Vec<String>,
}

pub fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let (open_len, rest) = match text.strip_prefix("---\r\n") {
        Some(rest) => (5usize, rest),
        None => (4usize, text.strip_prefix("---\n")?),
    };
    let mut offset = 0usize;
    while offset <= rest.len() {
        let line_end = rest[offset..]
            .find('\n')
            .map(|index| offset + index)
            .unwrap_or(rest.len());
        let line = rest[offset..line_end].trim_end_matches('\r');
        if line.trim() == "---" {
            let body_start = if line_end < rest.len() {
                line_end + 1
            } else {
                line_end
            };
            let frontmatter_len = open_len + offset;
            let _ = frontmatter_len;
            let frontmatter = &rest[..offset];
            let body = &rest[body_start..];
            return Some((frontmatter, body));
        }
        if line_end >= rest.len() {
            break;
        }
        offset = line_end + 1;
    }
    None
}

pub fn parse_frontmatter_text(head: &str) -> SkillFrontmatter {
    let Some((frontmatter, _)) = split_frontmatter(head) else {
        return SkillFrontmatter::default();
    };
    parse_frontmatter_mapping(frontmatter).unwrap_or_default()
}

pub fn parse_frontmatter_mapping(text: &str) -> Result<SkillFrontmatter, AppError> {
    let value = parse_yaml_tolerant(text)?;
    let Some(object) = value.as_object() else {
        return Ok(SkillFrontmatter::default());
    };
    let metadata = object
        .get("metadata")
        .and_then(serde_json::Value::as_object);
    let scalar = |key: &str| -> Option<String> { object.get(key).and_then(yaml_scalar_string) };
    let name = scalar("name")
        .or_else(|| scalar("title"))
        .unwrap_or_default();
    let description = scalar("description")
        .or_else(|| {
            metadata
                .and_then(|meta| meta.get("short-description"))
                .and_then(yaml_scalar_string)
        })
        .unwrap_or_default();
    let homepage = scalar("homepage")
        .or_else(|| {
            metadata
                .and_then(|meta| meta.get("homepage"))
                .and_then(yaml_scalar_string)
        })
        .unwrap_or_default();
    Ok(SkillFrontmatter {
        name,
        description,
        homepage,
        version: scalar("version").unwrap_or_default(),
        requires_cli: scalar("requires_cli").unwrap_or_default(),
        cli: scalar("cli").unwrap_or_default(),
    })
}

fn yaml_scalar_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(value) => Some(value.trim().to_string()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

pub fn read_skill_frontmatter(path: &Path) -> SkillFrontmatter {
    let Ok(bytes) = fs::read(path) else {
        return SkillFrontmatter::default();
    };
    let end = bytes.len().min(FRONTMATTER_READ_LIMIT);
    let head = String::from_utf8_lossy(&bytes[..end]);
    parse_frontmatter_text(&head)
}

pub fn read_skill_metadata(path: &Path) -> SkillMetadata {
    let frontmatter = read_skill_frontmatter(path);
    let fallback_name = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    let updated_at = fs::metadata(path)
        .and_then(|metadata| metadata.modified().map(DateTime::<Utc>::from))
        .ok();
    let (is_cli, cli, cli_basis) = infer_cli_kind(&frontmatter);
    SkillMetadata {
        name: if frontmatter.name.is_empty() {
            fallback_name
        } else {
            frontmatter.name
        },
        description: frontmatter.description,
        homepage: frontmatter.homepage,
        version: (!frontmatter.version.is_empty()).then_some(frontmatter.version),
        updated_at,
        is_cli,
        cli,
        cli_basis,
    }
}

pub fn infer_cli_kind(frontmatter: &SkillFrontmatter) -> (bool, String, String) {
    let requires = frontmatter.requires_cli.trim().to_lowercase();
    let cli = frontmatter.cli.trim().to_string();
    if matches!(requires.as_str(), "true" | "yes" | "1") {
        return (true, cli, "frontmatter requires_cli=true".to_string());
    }
    if matches!(requires.as_str(), "false" | "no" | "0") {
        return (
            false,
            String::new(),
            "frontmatter requires_cli=false".to_string(),
        );
    }
    if !requires.is_empty() {
        return (
            true,
            if cli.is_empty() { requires } else { cli },
            "frontmatter requires_cli 指定命令".to_string(),
        );
    }
    if !cli.is_empty() {
        return (true, cli, "frontmatter cli 字段".to_string());
    }
    (false, String::new(), "未声明 CLI 依赖".to_string())
}

pub fn update_frontmatter_metadata(
    markdown_path: &Path,
    new_name: Option<&str>,
    new_description: Option<&str>,
    dry_run: bool,
) -> Result<FrontmatterUpdateResult, AppError> {
    let raw = fs::read_to_string(markdown_path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("读取 SKILL.md 失败：{error}"),
        )
    })?;
    let Some((frontmatter, body)) = split_frontmatter(&raw) else {
        return Ok(FrontmatterUpdateResult {
            status: "error".to_string(),
            message: "SKILL.md 没有 frontmatter，无法编辑元数据".to_string(),
            path: markdown_path.to_string_lossy().into_owned(),
            backup: None,
            changed: Vec::new(),
        });
    };
    let parsed = parse_yaml_tolerant(frontmatter).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("frontmatter YAML 解析失败：{}", error.message),
        )
    })?;
    let Some(object) = parsed.as_object() else {
        return Ok(FrontmatterUpdateResult {
            status: "error".to_string(),
            message: "frontmatter 不是映射，无法编辑".to_string(),
            path: markdown_path.to_string_lossy().into_owned(),
            backup: None,
            changed: Vec::new(),
        });
    };
    let name = new_name.map(str::trim).filter(|value| !value.is_empty());
    let desc = new_description.map(str::trim);
    if name.is_none() && desc.is_none() {
        return Ok(FrontmatterUpdateResult {
            status: "error".to_string(),
            message: "需要至少提供 new_name 或 new_description".to_string(),
            path: markdown_path.to_string_lossy().into_owned(),
            backup: None,
            changed: Vec::new(),
        });
    }
    let document = YamlSpanDocument::new(frontmatter)?;
    let mut updated = frontmatter.to_string();
    let mut changed = Vec::new();
    if let Some(name) = name {
        let has_name = object.contains_key("name");
        let has_title = object.contains_key("title");
        if has_name {
            let current = object.get("name").and_then(yaml_scalar_string);
            if current.as_deref() != Some(name) {
                updated = YamlSpanDocument::new(&updated)?
                    .set_value(&["name"], &serde_json::Value::String(name.to_string()))?;
                changed.push(format!("name → {name}"));
            }
        }
        if has_title {
            let current = object.get("title").and_then(yaml_scalar_string);
            if current.as_deref() != Some(name) {
                updated = YamlSpanDocument::new(&updated)?
                    .set_value(&["title"], &serde_json::Value::String(name.to_string()))?;
                changed.push(format!("title → {name}"));
            }
        }
        if !has_name && !has_title {
            updated = YamlSpanDocument::new(&updated)?
                .set_value(&["name"], &serde_json::Value::String(name.to_string()))?;
            changed.push(format!("name → {name}"));
        }
    }
    if let Some(desc) = desc {
        let current = object.get("description").and_then(yaml_scalar_string);
        if current.as_deref() != Some(desc) {
            updated = YamlSpanDocument::new(&updated)?.set_value(
                &["description"],
                &serde_json::Value::String(desc.to_string()),
            )?;
            changed.push("description 已更新".to_string());
        }
    }
    let _ = document;
    if changed.is_empty() {
        return Ok(FrontmatterUpdateResult {
            status: "unchanged".to_string(),
            message: "元数据无变化".to_string(),
            path: markdown_path.to_string_lossy().into_owned(),
            backup: None,
            changed,
        });
    }
    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let frontmatter_eol = if updated.ends_with('\n') {
        updated
    } else {
        format!("{updated}{eol}")
    };
    let new_raw = format!("---{eol}{frontmatter_eol}---{eol}{body}");
    if dry_run {
        return Ok(FrontmatterUpdateResult {
            status: "dry-run".to_string(),
            message: changed.join("；"),
            path: markdown_path.to_string_lossy().into_owned(),
            backup: None,
            changed,
        });
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        markdown_path,
        new_raw.as_bytes(),
        FileMode::Preserve,
        AtomicWriteOptions { backup: true },
    )?;
    Ok(FrontmatterUpdateResult {
        status: "ok".to_string(),
        message: changed.join("；"),
        path: markdown_path.to_string_lossy().into_owned(),
        backup: receipt.backup.map(|backup| backup.path),
        changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_crlf_and_lf() {
        let (fm, body) = split_frontmatter("---\na: 1\n---\nbody\n").unwrap();
        assert_eq!(fm, "a: 1\n");
        assert_eq!(body, "body\n");
        let (fm, body) = split_frontmatter("---\r\na: 1\r\n---\r\nbody\r\n").unwrap();
        assert_eq!(fm, "a: 1\r\n");
        assert_eq!(body, "body\r\n");
    }
}
