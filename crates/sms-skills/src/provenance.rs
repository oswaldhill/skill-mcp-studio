use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const UNKNOWN_SOURCE: &str = "(未记录来源)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceRecord {
    pub name: String,
    pub source: String,
    pub source_url: String,
    pub source_type: String,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceGroup {
    pub source: String,
    pub source_url: String,
    pub count: usize,
    pub skills: Vec<ProvenanceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceSummary {
    pub recorded: usize,
    pub sources: usize,
    pub installed_total: Option<usize>,
    pub unrecorded: Option<usize>,
    pub complete: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenancePayload {
    pub kind: String,
    pub groups: Vec<ProvenanceGroup>,
    pub summary: ProvenanceSummary,
}

pub fn default_lock_path(home_root: &Path) -> std::path::PathBuf {
    home_root.join(".agents").join(".skill-lock.json")
}

pub fn read_skills(lock_path: &Path) -> Vec<ProvenanceRecord> {
    let Ok(text) = fs::read_to_string(lock_path) else {
        return Vec::new();
    };
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    let Some(records) = payload.get("skills").unwrap_or(&payload).as_object() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (name, record) in records {
        let Some(record) = record.as_object() else {
            continue;
        };
        let text = |key: &str| {
            record
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        rows.push(ProvenanceRecord {
            name: name.clone(),
            source: text("source"),
            source_url: text("sourceUrl"),
            source_type: text("sourceType"),
            installed_at: text("installedAt"),
            updated_at: text("updatedAt"),
        });
    }
    rows.sort_by(|left, right| left.name.cmp(&right.name));
    rows
}

pub fn group_by_source(rows: &[ProvenanceRecord]) -> Vec<ProvenanceGroup> {
    let mut buckets: BTreeMap<String, ProvenanceGroup> = BTreeMap::new();
    for row in rows {
        let key = if row.source.is_empty() {
            UNKNOWN_SOURCE.to_string()
        } else {
            row.source.clone()
        };
        let group = buckets
            .entry(key.clone())
            .or_insert_with(|| ProvenanceGroup {
                source: key,
                source_url: String::new(),
                count: 0,
                skills: Vec::new(),
            });
        if group.source_url.is_empty() && !row.source_url.is_empty() {
            group.source_url = row.source_url.clone();
        }
        group.skills.push(row.clone());
    }
    let mut groups: Vec<ProvenanceGroup> = buckets.into_values().collect();
    for group in &mut groups {
        group
            .skills
            .sort_by(|left, right| right.installed_at.cmp(&left.installed_at));
        group.count = group.skills.len();
    }
    groups.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.source.cmp(&right.source))
    });
    groups
}

pub fn summarize(rows: &[ProvenanceRecord], installed_total: Option<usize>) -> ProvenanceSummary {
    let sources: BTreeSet<String> = rows
        .iter()
        .map(|row| {
            if row.source.is_empty() {
                UNKNOWN_SOURCE.to_string()
            } else {
                row.source.clone()
            }
        })
        .collect();
    let (unrecorded, complete) = match installed_total {
        Some(total) => {
            let unrecorded = total.saturating_sub(rows.len());
            (Some(unrecorded), Some(unrecorded == 0))
        }
        None => (None, None),
    };
    ProvenanceSummary {
        recorded: rows.len(),
        sources: sources.len(),
        installed_total,
        unrecorded,
        complete,
    }
}

pub fn provenance_payload(lock_path: &Path, installed_total: Option<usize>) -> ProvenancePayload {
    let rows = read_skills(lock_path);
    ProvenancePayload {
        kind: "skill-provenance".to_string(),
        groups: group_by_source(&rows),
        summary: summarize(&rows, installed_total),
    }
}
