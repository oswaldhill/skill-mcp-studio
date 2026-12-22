use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sms_config::registry::normalized_name;
use sms_config::yaml_doc::{emit_yaml_deterministic, parse_yaml_tolerant};
use sms_contracts::cleanup::ScanResult;
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode, WriteReceipt};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackedTool {
    pub is_installed: bool,
    pub name: String,
    pub path: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolStatusChange {
    pub from: String,
    pub is_installed: bool,
    pub name: String,
    pub path: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryChange {
    pub diff: i64,
    pub from: i64,
    pub to: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ChangeReport {
    pub changed_count: usize,
    pub first_run: bool,
    pub has_changes: bool,
    pub last_scan_time: String,
    pub new_count: usize,
    pub removed_count: usize,
    pub summary_changes: BTreeMap<String, SummaryChange>,
    pub tools_added: Vec<TrackedTool>,
    pub tools_removed: Vec<TrackedTool>,
    pub tools_status_changed: Vec<ToolStatusChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanChangeState {
    pub last_scan_time: Option<String>,
    pub last_scan_timestamp: Option<i64>,
    pub skills_count: usize,
    pub summary: BTreeMap<String, i64>,
    pub tools: Vec<TrackedTool>,
    pub tools_count: usize,
    pub unified_dir: String,
    pub version: u32,
}

impl Default for ScanChangeState {
    fn default() -> Self {
        Self {
            last_scan_time: None,
            last_scan_timestamp: None,
            skills_count: 0,
            summary: BTreeMap::new(),
            tools: Vec::new(),
            tools_count: 0,
            unified_dir: String::new(),
            version: 1,
        }
    }
}

pub fn state_file_path(paths: &AppPaths) -> PathBuf {
    paths.state_path()
}

pub fn load_previous_state(paths: &AppPaths) -> ScanChangeState {
    let Ok(raw) = fs::read_to_string(paths.state_path()) else {
        return ScanChangeState::default();
    };
    let Ok(value) = parse_yaml_tolerant(&raw) else {
        return ScanChangeState::default();
    };
    let Some(object) = value.as_object() else {
        return ScanChangeState::default();
    };
    let last_scan_time = object
        .get("last_scan_time")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);
    let last_scan_timestamp = object
        .get("last_scan_timestamp")
        .and_then(serde_json::Value::as_i64);
    let tools: Vec<TrackedTool> = object
        .get("tools")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let tool = item.as_object()?;
                    let name = tool.get("name")?.as_str()?.to_string();
                    Some(TrackedTool {
                        name,
                        path: tool
                            .get("path")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        status: tool
                            .get("status")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        is_installed: tool
                            .get("is_installed")
                            .and_then(serde_json::Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let summary = object
        .get("summary")
        .and_then(serde_json::Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| value.as_i64().map(|number| (key.clone(), number)))
                .collect()
        })
        .unwrap_or_default();
    if last_scan_time.is_none() && tools.is_empty() {
        return ScanChangeState::default();
    }
    ScanChangeState {
        version: object
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1) as u32,
        last_scan_time,
        last_scan_timestamp,
        tools_count: object
            .get("tools_count")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as usize)
            .unwrap_or(tools.len()),
        skills_count: object
            .get("skills_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as usize,
        unified_dir: object
            .get("unified_dir")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        tools,
        summary,
    }
}

pub fn save_current_state(
    paths: &AppPaths,
    scan_result: &ScanResult,
    dry_run: bool,
) -> Result<Option<WriteReceipt>, AppError> {
    save_current_state_with_unified_dir(paths, scan_result, "", dry_run)
}

pub fn save_current_state_with_unified_dir(
    paths: &AppPaths,
    scan_result: &ScanResult,
    unified_dir: &str,
    dry_run: bool,
) -> Result<Option<WriteReceipt>, AppError> {
    if dry_run {
        return Ok(None);
    }
    let path = paths.state_path();
    let mut document = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| parse_yaml_tolerant(&raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let tools = tracked_tools(scan_result);
    let now = Utc::now();
    document.insert("version".to_string(), serde_json::json!(1));
    document.insert(
        "last_scan_time".to_string(),
        serde_json::Value::String(now.format("%Y-%m-%d %H:%M:%S").to_string()),
    );
    document.insert(
        "last_scan_timestamp".to_string(),
        serde_json::json!(now.timestamp()),
    );
    document.insert(
        "tools".to_string(),
        serde_json::to_value(&tools)
            .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?,
    );
    document.insert("tools_count".to_string(), serde_json::json!(tools.len()));
    document.insert(
        "skills_count".to_string(),
        serde_json::json!(unique_skill_count(scan_result)),
    );
    document.insert(
        "summary".to_string(),
        serde_json::to_value(summary_for(scan_result)).unwrap_or_default(),
    );
    if !unified_dir.is_empty() {
        document.insert(
            "unified_dir".to_string(),
            serde_json::Value::String(unified_dir.to_string()),
        );
    }
    let rendered = emit_yaml_deterministic(&serde_json::Value::Object(document))?;
    ensure_parent(&path)?;
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        &path,
        rendered.as_bytes(),
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(Some(receipt))
}

pub fn compute_changes(paths: &AppPaths, scan_result: &ScanResult) -> ChangeReport {
    let previous = load_previous_state(paths);
    let current_tools = tracked_tools(scan_result);
    let current_summary = summary_for(scan_result);
    compute_changes_between(&previous, &current_tools, &current_summary)
}

pub fn compute_changes_from_state(
    previous: &ScanChangeState,
    scan_result: &ScanResult,
) -> ChangeReport {
    compute_changes_between(
        previous,
        &tracked_tools(scan_result),
        &summary_for(scan_result),
    )
}

pub fn format_change_report(report: &ChangeReport) -> String {
    let mut lines = vec![
        "=".repeat(60),
        "  变更报告（Skills 扫描维度）".to_string(),
        "=".repeat(60),
        String::new(),
    ];
    if report.first_run {
        lines.push("  首次运行，无历史对比数据".to_string());
        lines.push(String::new());
        return lines.join("\n");
    }
    lines.push(format!("  上次扫描: {}", report.last_scan_time));
    lines.push(String::new());
    if !report.has_changes {
        lines.push("  无变化".to_string());
        lines.push(String::new());
        return lines.join("\n");
    }
    if !report.tools_added.is_empty() {
        lines.push(format!("  新增工具 ({}):", report.new_count));
        for tool in &report.tools_added {
            let label = if tool.is_installed {
                "已安装"
            } else {
                "未安装"
            };
            lines.push(format!(
                "    {} {} ({}) → {}",
                label, tool.name, tool.path, tool.status
            ));
        }
        lines.push(String::new());
    }
    if !report.tools_removed.is_empty() {
        lines.push(format!("  移除工具 ({}):", report.removed_count));
        for tool in &report.tools_removed {
            lines.push(format!("    - {} ({})", tool.name, tool.path));
        }
        lines.push(String::new());
    }
    if !report.tools_status_changed.is_empty() {
        lines.push(format!("  状态变化 ({}):", report.changed_count));
        for tool in &report.tools_status_changed {
            lines.push(format!("    {}: {} → {}", tool.name, tool.from, tool.to));
        }
        lines.push(String::new());
    }
    if !report.summary_changes.is_empty() {
        lines.push("  统计变化:".to_string());
        for (key, change) in &report.summary_changes {
            let arrow = if change.diff >= 0 { "↑" } else { "↓" };
            lines.push(format!(
                "    {key}: {} → {} {}{}",
                change.from,
                change.to,
                arrow,
                change.diff.abs()
            ));
        }
        lines.push(String::new());
    }
    lines.join("\n")
}

fn compute_changes_between(
    previous: &ScanChangeState,
    current_tools: &[TrackedTool],
    current_summary: &BTreeMap<String, i64>,
) -> ChangeReport {
    let previous_map: BTreeMap<String, &TrackedTool> = previous
        .tools
        .iter()
        .map(|tool| (tool_key(tool), tool))
        .collect();
    let current_map: BTreeMap<String, &TrackedTool> = current_tools
        .iter()
        .map(|tool| (tool_key(tool), tool))
        .collect();

    let mut tools_added = Vec::new();
    let mut tools_removed = Vec::new();
    let mut tools_status_changed = Vec::new();
    for (key, tool) in &current_map {
        match previous_map.get(key) {
            None => tools_added.push((*tool).clone()),
            Some(old) if old.status != tool.status => {
                tools_status_changed.push(ToolStatusChange {
                    from: old.status.clone(),
                    is_installed: tool.is_installed,
                    name: tool.name.clone(),
                    path: tool.path.clone(),
                    to: tool.status.clone(),
                });
            }
            Some(_) => {}
        }
    }
    for (key, tool) in &previous_map {
        if !current_map.contains_key(key) {
            tools_removed.push((*tool).clone());
        }
    }
    let mut summary_changes = BTreeMap::new();
    let keys: BTreeSet<&String> = previous
        .summary
        .keys()
        .chain(current_summary.keys())
        .collect();
    for key in keys {
        let from = previous.summary.get(key).copied().unwrap_or(0);
        let to = current_summary.get(key).copied().unwrap_or(0);
        if from != to {
            summary_changes.insert(
                key.clone(),
                SummaryChange {
                    diff: to - from,
                    from,
                    to,
                },
            );
        }
    }
    let has_changes = !tools_added.is_empty()
        || !tools_removed.is_empty()
        || !tools_status_changed.is_empty()
        || !summary_changes.is_empty();
    ChangeReport {
        changed_count: tools_status_changed.len(),
        first_run: previous.last_scan_time.is_none(),
        has_changes,
        last_scan_time: previous
            .last_scan_time
            .clone()
            .unwrap_or_else(|| "无历史记录".to_string()),
        new_count: tools_added.len(),
        removed_count: tools_removed.len(),
        summary_changes,
        tools_added,
        tools_removed,
        tools_status_changed,
    }
}

fn tracked_tools(scan_result: &ScanResult) -> Vec<TrackedTool> {
    let mut tools = Vec::new();
    for client in &scan_result.clients {
        let key = normalized_name(&client.name);
        let enabled_rows: Vec<&str> = scan_result
            .skills
            .iter()
            .filter(|row| {
                row.enabled_clients
                    .iter()
                    .any(|name| normalized_name(name) == key)
            })
            .map(|row| row.link_state.as_str())
            .collect();
        let status = if let Some(first) = enabled_rows.first() {
            if enabled_rows.iter().all(|state| state == first) {
                (*first).to_string()
            } else {
                "mixed".to_string()
            }
        } else if client.skills_paths.is_empty() {
            "no_skills_path".to_string()
        } else {
            "configured".to_string()
        };
        let paths: Vec<String> = if client.skills_paths.is_empty() {
            vec![client.config_path.clone().unwrap_or_default()]
        } else {
            client.skills_paths.clone()
        };
        for path in paths {
            tools.push(TrackedTool {
                is_installed: !client.skills_paths.is_empty() || !enabled_rows.is_empty(),
                name: client.name.clone(),
                path,
                status: status.clone(),
            });
        }
    }
    tools
}

fn summary_for(scan_result: &ScanResult) -> BTreeMap<String, i64> {
    let mut summary = BTreeMap::new();
    summary.insert("clients".to_string(), scan_result.clients.len() as i64);
    summary.insert("skills".to_string(), unique_skill_count(scan_result) as i64);
    summary
}

fn unique_skill_count(scan_result: &ScanResult) -> usize {
    scan_result
        .skills
        .iter()
        .map(|skill| skill.name.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

fn tool_key(tool: &TrackedTool) -> String {
    format!("{}|{}", tool.name, tool.path)
}

fn ensure_parent(path: &std::path::Path) -> Result<(), AppError> {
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
