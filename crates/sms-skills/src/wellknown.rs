use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sms_foundation::sha256_bytes;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnownSource {
    pub kind: String,
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnownComparison {
    pub state: String,
    pub detail: String,
    pub remote_sha256: String,
    pub local_sha256: String,
}

pub fn classify_source(record: &serde_json::Value) -> WellKnownSource {
    let source_type = record
        .get("sourceType")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if matches!(
        source_type.as_str(),
        "well-known" | "wellknown" | "well_known"
    ) {
        let base = record
            .get("sourceBaseUrl")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                record
                    .get("source")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|host| format!("https://{host}"))
            })
            .unwrap_or_default();
        return WellKnownSource {
            kind: "wellknown".to_string(),
            base_url: base.trim_end_matches('/').to_string(),
        };
    }
    if source_type == "github" {
        return WellKnownSource {
            kind: "github".to_string(),
            base_url: String::new(),
        };
    }
    WellKnownSource {
        kind: "other".to_string(),
        base_url: String::new(),
    }
}

pub fn parse_index(payload: &serde_json::Value) -> BTreeSet<String> {
    let Some(items) = payload.get("skills").and_then(serde_json::Value::as_array) else {
        return BTreeSet::new();
    };
    items
        .iter()
        .filter_map(|item| item.get("name").and_then(serde_json::Value::as_str))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn compare_skill_with<F>(
    name: &str,
    local_dir: &Path,
    base_url: &str,
    fetch: F,
) -> WellKnownComparison
where
    F: FnOnce(&str) -> Option<Vec<u8>>,
{
    let local_file = local_dir.join("SKILL.md");
    if !local_file.is_file() {
        return WellKnownComparison {
            state: "unknown".to_string(),
            detail: "本地缺少 SKILL.md，无法比对".to_string(),
            remote_sha256: String::new(),
            local_sha256: String::new(),
        };
    }
    let Ok(local_body) = fs::read(&local_file) else {
        return WellKnownComparison {
            state: "unknown".to_string(),
            detail: "本地 SKILL.md 读取失败".to_string(),
            remote_sha256: String::new(),
            local_sha256: String::new(),
        };
    };
    let local_sha = sha256_bytes(&local_body);
    let base = base_url.trim_end_matches('/');
    if base.is_empty() {
        return WellKnownComparison {
            state: "unknown".to_string(),
            detail: "缺少 well-known 站点地址".to_string(),
            remote_sha256: String::new(),
            local_sha256: local_sha,
        };
    }
    let url = format!("{base}/.well-known/skills/{name}/SKILL.md");
    let Some(remote_body) = fetch(&url) else {
        return WellKnownComparison {
            state: "unknown".to_string(),
            detail: "远端未返回内容（404 或网络失败）".to_string(),
            remote_sha256: String::new(),
            local_sha256: local_sha,
        };
    };
    if remote_body.is_empty() {
        return WellKnownComparison {
            state: "unknown".to_string(),
            detail: "远端未返回内容（404 或网络失败）".to_string(),
            remote_sha256: String::new(),
            local_sha256: local_sha,
        };
    }
    let remote_sha = sha256_bytes(&remote_body);
    if remote_sha == local_sha {
        WellKnownComparison {
            state: "current".to_string(),
            detail: "与远端内容一致".to_string(),
            remote_sha256: remote_sha,
            local_sha256: local_sha,
        }
    } else {
        WellKnownComparison {
            state: "outdated".to_string(),
            detail: "远端 SKILL.md 与本地内容不同".to_string(),
            remote_sha256: remote_sha,
            local_sha256: local_sha,
        }
    }
}
