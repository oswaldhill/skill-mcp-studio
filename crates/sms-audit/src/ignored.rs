use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use sms_config::yaml_doc::{emit_yaml_deterministic, parse_yaml_tolerant};
use sms_contracts::commands::IgnoreChangeRequest;
use sms_contracts::{
    AppError, ErrorCode, IgnoredChange, IgnoredChangesView, SnapshotChange, SnapshotComparison,
    SnapshotComparisonStatus, SnapshotDiff, SnapshotSummary,
};
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode, WriteReceipt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoredEntry {
    pub dim: String,
    pub name: String,
    pub change_type: String,
    pub ignored_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IgnoreChangeOutcome {
    pub changed: bool,
    pub entries: Vec<IgnoredEntry>,
    pub receipt: Option<WriteReceipt>,
}

pub fn fingerprint_key(dim: &str, name: &str, change_type: &str) -> String {
    format!("{dim}|{name}|{change_type}")
}

pub fn change_fingerprint(dim: &str, change: &SnapshotChange) -> String {
    fingerprint_key(dim, &change.name, &change.r#type)
}

pub fn parse_fingerprint(raw: &str) -> Result<(String, String, String), AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "fingerprint must not be empty",
        ));
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        match value {
            serde_json::Value::Array(items) if items.len() == 3 => {
                let parts: Vec<String> = items
                    .into_iter()
                    .map(|item| {
                        item.as_str().map(str::to_string).ok_or_else(|| {
                            AppError::new(
                                ErrorCode::InvalidArgument,
                                "fingerprint array entries must be strings",
                            )
                        })
                    })
                    .collect::<Result<_, _>>()?;
                return Ok((parts[0].clone(), parts[1].clone(), parts[2].clone()));
            }
            serde_json::Value::Object(object) => {
                let dim = object
                    .get("dim")
                    .or_else(|| object.get("dimension"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let name = object
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let change_type = object
                    .get("type")
                    .or_else(|| object.get("change_type"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if !dim.is_empty() && !change_type.is_empty() {
                    return Ok((dim.to_string(), name.to_string(), change_type.to_string()));
                }
            }
            _ => {}
        }
    }
    let parts: Vec<&str> = trimmed.split('|').collect();
    if parts.len() != 3 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("invalid change fingerprint: {raw}"),
        ));
    }
    let dim = parts[0].trim();
    let name = parts[1].trim();
    let change_type = parts[2].trim();
    if dim.is_empty() || change_type.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("invalid change fingerprint: {raw}"),
        ));
    }
    Ok((dim.to_string(), name.to_string(), change_type.to_string()))
}

pub fn load_ignored(paths: &AppPaths) -> Vec<IgnoredEntry> {
    load_ignored_at(&paths.ignored_changes_path())
}

pub fn load_ignored_at(path: &Path) -> Vec<IgnoredEntry> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(value) = parse_yaml_tolerant(&raw) else {
        return Vec::new();
    };
    let items = match &value {
        serde_json::Value::Object(object) => match object.get("ignored") {
            Some(serde_json::Value::Array(items)) => items.clone(),
            _ => return Vec::new(),
        },
        serde_json::Value::Array(items) => items.clone(),
        _ => return Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| parse_ignored_entry(&item))
        .collect()
}

pub fn save_ignored(
    paths: &AppPaths,
    entries: &[IgnoredEntry],
    dry_run: bool,
) -> Result<Option<WriteReceipt>, AppError> {
    save_ignored_at(&paths.ignored_changes_path(), entries, dry_run)
}

pub fn save_ignored_at(
    path: &Path,
    entries: &[IgnoredEntry],
    dry_run: bool,
) -> Result<Option<WriteReceipt>, AppError> {
    let payload = serde_json::json!({
        "version": 1,
        "ignored": entries
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "dim": entry.dim,
                    "name": entry.name,
                    "type": entry.change_type,
                    "ignored_at": entry.ignored_at.to_rfc3339(),
                })
            })
            .collect::<Vec<_>>(),
    });
    let rendered = emit_yaml_deterministic(&payload)?;
    let rendered = format!("{}\n", rendered.trim_end_matches(['\r', '\n']));
    if dry_run {
        return Ok(None);
    }
    ensure_parent(path)?;
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        path,
        rendered.as_bytes(),
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(Some(receipt))
}

pub fn list_ignored(paths: &AppPaths) -> IgnoredChangesView {
    let items = load_ignored(paths)
        .into_iter()
        .map(|entry| IgnoredChange {
            fingerprint: fingerprint_key(&entry.dim, &entry.name, &entry.change_type),
            ignored_at: entry.ignored_at,
            target: format!("{}/{}", entry.dim, entry.name),
        })
        .collect();
    IgnoredChangesView { items }
}

pub fn filter_snapshot_comparison(
    comparison: SnapshotComparison,
    entries: &[IgnoredEntry],
) -> SnapshotComparison {
    if entries.is_empty() || comparison.status != SnapshotComparisonStatus::Changed {
        return comparison;
    }
    let keys: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|entry| fingerprint_key(&entry.dim, &entry.name, &entry.change_type))
        .collect();
    let dimensions = SnapshotDiff {
        agents: keep_entries("agents", &comparison.dimensions.agents, &keys),
        mcp: keep_entries("mcp", &comparison.dimensions.mcp, &keys),
        skills: keep_entries("skills", &comparison.dimensions.skills, &keys),
    };
    let summary = SnapshotSummary {
        agents: dimensions.agents.len(),
        mcp: dimensions.mcp.len(),
        skills: dimensions.skills.len(),
    };
    let has_changes = summary.agents + summary.mcp + summary.skills > 0;
    SnapshotComparison {
        corrupt_reason: comparison.corrupt_reason,
        dimensions,
        has_changes,
        is_first: comparison.is_first,
        status: if has_changes {
            SnapshotComparisonStatus::Changed
        } else {
            SnapshotComparisonStatus::Unchanged
        },
        summary,
    }
}

pub fn filter_snapshot_diff(diff: &SnapshotDiff, entries: &[IgnoredEntry]) -> SnapshotDiff {
    let keys: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|entry| fingerprint_key(&entry.dim, &entry.name, &entry.change_type))
        .collect();
    SnapshotDiff {
        agents: keep_entries("agents", &diff.agents, &keys),
        mcp: keep_entries("mcp", &diff.mcp, &keys),
        skills: keep_entries("skills", &diff.skills, &keys),
    }
}

pub fn add_ignored(
    paths: &AppPaths,
    dim: &str,
    name: &str,
    change_type: &str,
    dry_run: bool,
) -> Result<IgnoreChangeOutcome, AppError> {
    let mut entries = load_ignored(paths);
    let key = fingerprint_key(dim, name, change_type);
    if entries
        .iter()
        .any(|entry| fingerprint_key(&entry.dim, &entry.name, &entry.change_type) == key)
    {
        return Ok(IgnoreChangeOutcome {
            changed: false,
            entries,
            receipt: None,
        });
    }
    entries.push(IgnoredEntry {
        dim: dim.to_string(),
        name: name.to_string(),
        change_type: change_type.to_string(),
        ignored_at: Utc::now(),
    });
    let receipt = save_ignored(paths, &entries, dry_run)?;
    Ok(IgnoreChangeOutcome {
        changed: true,
        entries,
        receipt,
    })
}

pub fn remove_ignored(
    paths: &AppPaths,
    dim: &str,
    name: &str,
    change_type: &str,
    dry_run: bool,
) -> Result<IgnoreChangeOutcome, AppError> {
    let entries = load_ignored(paths);
    let key = fingerprint_key(dim, name, change_type);
    let kept: Vec<IgnoredEntry> = entries
        .iter()
        .filter(|entry| fingerprint_key(&entry.dim, &entry.name, &entry.change_type) != key)
        .cloned()
        .collect();
    if kept.len() == entries.len() {
        return Ok(IgnoreChangeOutcome {
            changed: false,
            entries: kept,
            receipt: None,
        });
    }
    let receipt = save_ignored(paths, &kept, dry_run)?;
    Ok(IgnoreChangeOutcome {
        changed: true,
        entries: kept,
        receipt,
    })
}

pub fn prune_ignored(
    paths: &AppPaths,
    raw_diff: &SnapshotDiff,
    dry_run: bool,
) -> Result<IgnoreChangeOutcome, AppError> {
    let entries = load_ignored(paths);
    let mut present = std::collections::BTreeSet::new();
    for (dim, changes) in [
        ("agents", &raw_diff.agents),
        ("mcp", &raw_diff.mcp),
        ("skills", &raw_diff.skills),
    ] {
        for change in changes {
            present.insert(change_fingerprint(dim, change));
        }
    }
    let kept: Vec<IgnoredEntry> = entries
        .iter()
        .filter(|entry| {
            present.contains(&fingerprint_key(
                &entry.dim,
                &entry.name,
                &entry.change_type,
            ))
        })
        .cloned()
        .collect();
    if kept.len() == entries.len() {
        return Ok(IgnoreChangeOutcome {
            changed: false,
            entries: kept,
            receipt: None,
        });
    }
    let receipt = save_ignored(paths, &kept, dry_run)?;
    Ok(IgnoreChangeOutcome {
        changed: true,
        entries: kept,
        receipt,
    })
}

pub fn apply_ignore_change(
    paths: &AppPaths,
    request: &IgnoreChangeRequest,
) -> Result<IgnoreChangeOutcome, AppError> {
    let (dim, name, change_type) = parse_fingerprint(&request.fingerprint)?;
    if request.ignore {
        add_ignored(paths, &dim, &name, &change_type, request.dry_run)
    } else {
        remove_ignored(paths, &dim, &name, &change_type, request.dry_run)
    }
}

fn keep_entries(
    dim: &str,
    changes: &[SnapshotChange],
    keys: &std::collections::BTreeSet<String>,
) -> Vec<SnapshotChange> {
    changes
        .iter()
        .filter(|change| !keys.contains(&change_fingerprint(dim, change)))
        .cloned()
        .collect()
}

fn parse_ignored_entry(item: &serde_json::Value) -> Option<IgnoredEntry> {
    let object = item.as_object()?;
    let dim = object
        .get("dim")
        .or_else(|| object.get("dimension"))
        .and_then(serde_json::Value::as_str)?
        .trim();
    let change_type = object
        .get("type")
        .or_else(|| object.get("change_type"))
        .and_then(serde_json::Value::as_str)?
        .trim();
    if dim.is_empty() || change_type.is_empty() {
        return None;
    }
    let name = object
        .get("name")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let ignored_at = object
        .get("ignored_at")
        .and_then(serde_json::Value::as_str)
        .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
        .map(|value| value.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
    Some(IgnoredEntry {
        dim: dim.to_string(),
        name: name.to_string(),
        change_type: change_type.to_string(),
        ignored_at,
    })
}

fn ensure_parent(path: &Path) -> Result<(), AppError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(parent).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!(
                "cannot create parent directory {}: {error}",
                parent.display()
            ),
        )
    })
}
