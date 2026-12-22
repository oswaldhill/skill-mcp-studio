use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use sms_config::yaml_doc::{emit_yaml_deterministic, parse_yaml_tolerant};
use sms_contracts::commands::{GenerateSnapshotRequest, GetSnapshotRequest};
use sms_contracts::snapshot::{
    ManagementSnapshot, SnapshotChange, SnapshotComparison, SnapshotComparisonStatus, SnapshotDiff,
    SnapshotSummary,
};
use sms_contracts::{AppError, ErrorCode, SkillLinkForm};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode, WriteReceipt};

use crate::discovery::parse_only;
use crate::ignored::{filter_snapshot_comparison, load_ignored, IgnoredEntry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineAgent {
    pub name: String,
    pub installed: bool,
    pub install_state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineMcpClient {
    pub name: String,
    pub observed_attach: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineSkillClient {
    pub name: String,
    pub states: BTreeMap<String, String>,
    pub skill_link_form: Option<SkillLinkForm>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotBaseline {
    pub schema_version: u32,
    pub generated_at: Option<DateTime<Utc>>,
    pub agents: Vec<BaselineAgent>,
    pub mcp_clients: Vec<BaselineMcpClient>,
    pub skills: Vec<String>,
    pub clients_states: Vec<BaselineSkillClient>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotBaselineLoad {
    Missing,
    Loaded(SnapshotBaseline),
    Corrupt(String),
}

impl SnapshotBaseline {
    pub fn from_snapshot(snapshot: &ManagementSnapshot) -> Self {
        Self {
            schema_version: snapshot.schema_version,
            generated_at: Some(snapshot.generated_at),
            agents: snapshot
                .agents
                .iter()
                .map(|agent| BaselineAgent {
                    name: agent.name.clone(),
                    installed: agent.installed,
                    install_state: agent.install_state.clone(),
                })
                .collect(),
            mcp_clients: snapshot
                .mcp
                .clients
                .iter()
                .map(|client| BaselineMcpClient {
                    name: client.name.clone(),
                    observed_attach: client.observed_attach.clone(),
                })
                .collect(),
            skills: snapshot.skills.skills.clone(),
            clients_states: snapshot
                .skills
                .clients_states
                .iter()
                .map(|client| BaselineSkillClient {
                    name: client.name.clone(),
                    states: client.states.clone(),
                    skill_link_form: Some(client.skill_link_form),
                })
                .collect(),
        }
    }

    pub fn to_yaml_value(&self) -> serde_json::Value {
        serde_json::json!({
            "schema_version": self.schema_version,
            "kind": "management-snapshot-baseline",
            "generated_at": self.generated_at.map(|value| value.to_rfc3339()),
            "agents": self
                .agents
                .iter()
                .map(|agent| {
                    serde_json::json!({
                        "name": agent.name,
                        "installed": agent.installed,
                        "install_state": agent.install_state,
                    })
                })
                .collect::<Vec<_>>(),
            "mcp": {
                "clients": self
                    .mcp_clients
                    .iter()
                    .map(|client| {
                        serde_json::json!({
                            "name": client.name,
                            "observed_attach": client.observed_attach,
                        })
                    })
                    .collect::<Vec<_>>()
            },
            "skills": {
                "skills": self.skills,
                "clients_states": self
                    .clients_states
                    .iter()
                    .map(|client| {
                        serde_json::json!({
                            "name": client.name,
                            "states": client.states,
                            "skill_link_form": client.skill_link_form,
                        })
                    })
                    .collect::<Vec<_>>()
            },
        })
    }

    pub fn from_value(root: &serde_json::Value) -> Result<Self, String> {
        let object = root
            .as_object()
            .ok_or_else(|| "snapshot root must be a mapping".to_string())?;
        let schema_version = match object.get("schema_version") {
            None | Some(serde_json::Value::Null) => 1,
            Some(value) => {
                let raw = value.as_u64().ok_or_else(|| {
                    "snapshot schema_version must be a positive integer".to_string()
                })?;
                u32::try_from(raw)
                    .map_err(|_| format!("unsupported snapshot schema_version {raw}"))?
            }
        };
        if !matches!(schema_version, 1) {
            return Err(format!(
                "unsupported snapshot schema_version {schema_version}"
            ));
        }
        let generated_at = object
            .get("generated_at")
            .and_then(serde_json::Value::as_str)
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|value| value.with_timezone(&Utc));

        let agents_value = object
            .get("agents")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "snapshot is missing 'agents' list".to_string())?;
        let mut agents = parse_agents(agents_value)?;
        if let Some(extra) = object
            .get("mainstream_tools")
            .and_then(serde_json::Value::as_array)
        {
            agents.extend(parse_agents(extra)?);
        }

        let mcp_object = object
            .get("mcp")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| "snapshot is missing 'mcp' mapping".to_string())?;
        let mcp_clients = mcp_object
            .get("clients")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "snapshot is missing 'mcp.clients' list".to_string())?;
        let mcp_clients = parse_mcp_clients(mcp_clients)?;

        let skills_object = object
            .get("skills")
            .and_then(serde_json::Value::as_object)
            .ok_or_else(|| "snapshot is missing 'skills' mapping".to_string())?;
        let skills_value = skills_object
            .get("skills")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "snapshot is missing 'skills.skills' list".to_string())?;
        let skills = skills_value
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "snapshot 'skills.skills' entries must be strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let clients_states_value = skills_object
            .get("clients_states")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| "snapshot is missing 'skills.clients_states' list".to_string())?;
        let clients_states = parse_skill_clients(clients_states_value)?;

        Ok(Self {
            schema_version,
            generated_at,
            agents,
            mcp_clients,
            skills,
            clients_states,
        })
    }
}

pub fn compare_snapshot(
    previous: Option<&ManagementSnapshot>,
    current: &ManagementSnapshot,
) -> SnapshotComparison {
    match previous {
        None => fresh_comparison(),
        Some(previous) => {
            let previous = SnapshotBaseline::from_snapshot(previous);
            compare_baseline_to_snapshot(&previous, current)
        }
    }
}

pub fn compare_snapshot_with_ignored(
    previous: Option<&ManagementSnapshot>,
    current: &ManagementSnapshot,
    ignored: &[IgnoredEntry],
) -> SnapshotComparison {
    filter_snapshot_comparison(compare_snapshot(previous, current), ignored)
}

pub fn inspect_last_snapshot(paths: &AppPaths) -> SnapshotBaselineLoad {
    let path = paths.last_snapshot_path();
    match fs::symlink_metadata(&path) {
        Ok(metadata) if is_link_like(&metadata) || !metadata.is_file() => {
            return SnapshotBaselineLoad::Corrupt(
                "last snapshot must be a regular non-symlink file".to_string(),
            );
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SnapshotBaselineLoad::Missing;
        }
        Err(error) => {
            return SnapshotBaselineLoad::Corrupt(format!("cannot inspect last snapshot: {error}"));
        }
    }
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) => {
            return SnapshotBaselineLoad::Corrupt(format!("cannot read last snapshot: {error}"));
        }
    };
    let value = match parse_yaml_tolerant(&raw) {
        Ok(value) => value,
        Err(error) => {
            return SnapshotBaselineLoad::Corrupt(format!("cannot parse last snapshot: {error}"));
        }
    };
    match SnapshotBaseline::from_value(&value) {
        Ok(baseline) => SnapshotBaselineLoad::Loaded(baseline),
        Err(reason) => SnapshotBaselineLoad::Corrupt(reason),
    }
}

pub fn load_last_snapshot(paths: &AppPaths) -> Result<Option<SnapshotBaseline>, AppError> {
    match inspect_last_snapshot(paths) {
        SnapshotBaselineLoad::Missing => Ok(None),
        SnapshotBaselineLoad::Loaded(baseline) => Ok(Some(baseline)),
        SnapshotBaselineLoad::Corrupt(reason) => Err(snapshot_corrupt_error(reason)),
    }
}

pub fn save_last_snapshot(
    paths: &AppPaths,
    snapshot: &ManagementSnapshot,
) -> Result<WriteReceipt, AppError> {
    let path = paths.last_snapshot_path();
    match inspect_last_snapshot(paths) {
        SnapshotBaselineLoad::Corrupt(reason) => {
            return Err(snapshot_corrupt_error(reason));
        }
        SnapshotBaselineLoad::Missing | SnapshotBaselineLoad::Loaded(_) => {}
    }
    let baseline = SnapshotBaseline::from_snapshot(snapshot);
    let rendered = emit_yaml_deterministic(&baseline.to_yaml_value())?;
    ensure_parent(&path)?;
    AtomicFileStore::always().atomic_write_with_options(
        &path,
        rendered.as_bytes(),
        FileMode::Exact(0o600),
        AtomicWriteOptions { backup: true },
    )
}

pub fn get_snapshot_comparison(
    paths: &AppPaths,
    request: &GetSnapshotRequest,
    current: &ManagementSnapshot,
) -> Result<SnapshotComparison, AppError> {
    if !request.only.is_empty() {
        let _ = parse_only(&request.only)?;
    }
    match inspect_last_snapshot(paths) {
        SnapshotBaselineLoad::Missing => Ok(fresh_comparison()),
        SnapshotBaselineLoad::Corrupt(reason) => Ok(corrupt_comparison(reason)),
        SnapshotBaselineLoad::Loaded(previous) => {
            let comparison = compare_baseline_to_snapshot(&previous, current);
            Ok(filter_snapshot_comparison(comparison, &load_ignored(paths)))
        }
    }
}

pub fn generate_snapshot_and_compare(
    paths: &AppPaths,
    request: &GenerateSnapshotRequest,
    current: &ManagementSnapshot,
) -> Result<SnapshotComparison, AppError> {
    let comparison = match inspect_last_snapshot(paths) {
        SnapshotBaselineLoad::Missing => fresh_comparison(),
        SnapshotBaselineLoad::Corrupt(reason) => return Err(snapshot_corrupt_error(reason)),
        SnapshotBaselineLoad::Loaded(previous) => {
            let comparison = compare_baseline_to_snapshot(&previous, current);
            filter_snapshot_comparison(comparison, &load_ignored(paths))
        }
    };
    if request.dry_run {
        return Ok(comparison);
    }
    save_last_snapshot(paths, current)?;
    Ok(comparison)
}

fn compare_baseline_to_snapshot(
    previous: &SnapshotBaseline,
    current: &ManagementSnapshot,
) -> SnapshotComparison {
    let current_baseline = SnapshotBaseline::from_snapshot(current);
    compare_baselines(previous, &current_baseline)
}

fn compare_baselines(
    previous: &SnapshotBaseline,
    current: &SnapshotBaseline,
) -> SnapshotComparison {
    let mut dimensions = SnapshotDiff {
        agents: Vec::new(),
        mcp: Vec::new(),
        skills: Vec::new(),
    };

    let old_agents: BTreeMap<&str, &BaselineAgent> = previous
        .agents
        .iter()
        .map(|agent| (agent.name.as_str(), agent))
        .collect();
    let new_agents: BTreeMap<&str, &BaselineAgent> = current
        .agents
        .iter()
        .map(|agent| (agent.name.as_str(), agent))
        .collect();
    let agent_names: BTreeSet<&str> = old_agents
        .keys()
        .chain(new_agents.keys())
        .copied()
        .collect();
    for name in agent_names {
        match (old_agents.get(name), new_agents.get(name)) {
            (None, Some(_)) => {
                dimensions
                    .agents
                    .push(change("added", name, "新增客户端", Vec::new(), None, None))
            }
            (Some(_), None) => dimensions.agents.push(change(
                "removed",
                name,
                "客户端消失",
                Vec::new(),
                None,
                None,
            )),
            (Some(old), Some(new))
                if old.install_state != new.install_state || old.installed != new.installed =>
            {
                let (old_value, new_value, detail) = if old.install_state != new.install_state {
                    (
                        serde_json::Value::String(old.install_state.clone()),
                        serde_json::Value::String(new.install_state.clone()),
                        format!("安装状态 {} -> {}", old.install_state, new.install_state),
                    )
                } else {
                    (
                        serde_json::Value::Bool(old.installed),
                        serde_json::Value::Bool(new.installed),
                        format!("安装标志 {} -> {}", old.installed, new.installed),
                    )
                };
                dimensions.agents.push(change(
                    "install_state_changed",
                    name,
                    &detail,
                    Vec::new(),
                    Some(old_value),
                    Some(new_value),
                ));
            }
            _ => {}
        }
    }

    let old_mcp: BTreeMap<&str, &BaselineMcpClient> = previous
        .mcp_clients
        .iter()
        .map(|client| (client.name.as_str(), client))
        .collect();
    let new_mcp: BTreeMap<&str, &BaselineMcpClient> = current
        .mcp_clients
        .iter()
        .map(|client| (client.name.as_str(), client))
        .collect();
    let mcp_names: BTreeSet<&str> = old_mcp.keys().chain(new_mcp.keys()).copied().collect();
    for name in mcp_names {
        match (old_mcp.get(name), new_mcp.get(name)) {
            (None, Some(_)) => dimensions.mcp.push(change(
                "added",
                name,
                "新增 MCP 客户端",
                Vec::new(),
                None,
                None,
            )),
            (Some(_), None) => dimensions.mcp.push(change(
                "removed",
                name,
                "MCP 客户端消失",
                Vec::new(),
                None,
                None,
            )),
            (Some(old), Some(new)) => {
                let old_keys: BTreeSet<&str> =
                    old.observed_attach.iter().map(String::as_str).collect();
                let new_keys: BTreeSet<&str> =
                    new.observed_attach.iter().map(String::as_str).collect();
                let added: Vec<String> = new_keys
                    .difference(&old_keys)
                    .map(|key| (*key).to_string())
                    .collect();
                let removed: Vec<String> = old_keys
                    .difference(&new_keys)
                    .map(|key| (*key).to_string())
                    .collect();
                if !added.is_empty() {
                    dimensions.mcp.push(change(
                        "mcp_added",
                        name,
                        &format!("新增端点: {}", added.join(", ")),
                        added,
                        None,
                        None,
                    ));
                }
                if !removed.is_empty() {
                    dimensions.mcp.push(change(
                        "mcp_removed",
                        name,
                        &format!("移除端点: {}", removed.join(", ")),
                        removed,
                        None,
                        None,
                    ));
                }
            }
            (None, None) => {}
        }
    }

    let old_skills: BTreeSet<&str> = previous.skills.iter().map(String::as_str).collect();
    let new_skills: BTreeSet<&str> = current.skills.iter().map(String::as_str).collect();
    for name in old_skills.union(&new_skills) {
        let name = *name;
        if !old_skills.contains(name) {
            dimensions
                .skills
                .push(change("added", name, "新增技能", Vec::new(), None, None));
        } else if !new_skills.contains(name) {
            dimensions
                .skills
                .push(change("removed", name, "删除技能", Vec::new(), None, None));
        }
    }

    let old_clients: BTreeMap<&str, &BaselineSkillClient> = previous
        .clients_states
        .iter()
        .map(|client| (client.name.as_str(), client))
        .collect();
    let new_clients: BTreeMap<&str, &BaselineSkillClient> = current
        .clients_states
        .iter()
        .map(|client| (client.name.as_str(), client))
        .collect();
    for (name, old) in &old_clients {
        let name = *name;
        let Some(new) = new_clients.get(name) else {
            continue;
        };
        let old_enabled = enabled_count(&old.states);
        let new_enabled = enabled_count(&new.states);
        if old_enabled != new_enabled {
            dimensions.skills.push(change(
                "enabled_count_changed",
                name,
                &format!("启用技能数 {old_enabled} -> {new_enabled}"),
                Vec::new(),
                Some(serde_json::Value::from(old_enabled)),
                Some(serde_json::Value::from(new_enabled)),
            ));
        }
        if let (Some(old_form), Some(new_form)) = (old.skill_link_form, new.skill_link_form) {
            if old_form != new_form {
                dimensions.skills.push(change(
                    "skill_link_form_changed",
                    name,
                    &format!(
                        "链接形态 {} -> {}",
                        link_form_label(old_form),
                        link_form_label(new_form)
                    ),
                    Vec::new(),
                    Some(link_form_value(old_form)),
                    Some(link_form_value(new_form)),
                ));
            }
        }
    }

    let summary = SnapshotSummary {
        agents: dimensions.agents.len(),
        mcp: dimensions.mcp.len(),
        skills: dimensions.skills.len(),
    };
    let has_changes = summary.agents + summary.mcp + summary.skills > 0;
    SnapshotComparison {
        corrupt_reason: None,
        dimensions,
        has_changes,
        is_first: false,
        status: if has_changes {
            SnapshotComparisonStatus::Changed
        } else {
            SnapshotComparisonStatus::Unchanged
        },
        summary,
    }
}

fn fresh_comparison() -> SnapshotComparison {
    SnapshotComparison {
        corrupt_reason: None,
        dimensions: empty_diff(),
        has_changes: false,
        is_first: true,
        status: SnapshotComparisonStatus::Fresh,
        summary: SnapshotSummary {
            agents: 0,
            mcp: 0,
            skills: 0,
        },
    }
}

fn corrupt_comparison(reason: String) -> SnapshotComparison {
    SnapshotComparison {
        corrupt_reason: Some(reason),
        dimensions: empty_diff(),
        has_changes: false,
        is_first: false,
        status: SnapshotComparisonStatus::Corrupt,
        summary: SnapshotSummary {
            agents: 0,
            mcp: 0,
            skills: 0,
        },
    }
}

fn empty_diff() -> SnapshotDiff {
    SnapshotDiff {
        agents: Vec::new(),
        mcp: Vec::new(),
        skills: Vec::new(),
    }
}

fn snapshot_corrupt_error(reason: String) -> AppError {
    AppError::new(
        ErrorCode::SnapshotCorrupt,
        "last snapshot is corrupt and was not overwritten",
    )
    .with_detail(reason)
}

fn change(
    change_type: &str,
    name: &str,
    detail: &str,
    keys: Vec<String>,
    old: Option<serde_json::Value>,
    new: Option<serde_json::Value>,
) -> SnapshotChange {
    SnapshotChange {
        detail: detail.to_string(),
        keys,
        name: name.to_string(),
        new,
        old,
        r#type: change_type.to_string(),
    }
}

fn enabled_count(states: &BTreeMap<String, String>) -> usize {
    states
        .values()
        .filter(|state| state.as_str() == "enabled")
        .count()
}

fn link_form_label(form: SkillLinkForm) -> &'static str {
    match form {
        SkillLinkForm::PerSkill => "per_skill",
        SkillLinkForm::Root => "root",
        SkillLinkForm::Mixed => "mixed",
        SkillLinkForm::Unknown => "unknown",
        SkillLinkForm::NotApplicable => "n/a",
    }
}

fn link_form_value(form: SkillLinkForm) -> serde_json::Value {
    serde_json::Value::String(link_form_label(form).to_string())
}

fn parse_agents(items: &[serde_json::Value]) -> Result<Vec<BaselineAgent>, String> {
    items
        .iter()
        .map(|item| {
            let object = item
                .as_object()
                .ok_or_else(|| "snapshot agent entries must be mappings".to_string())?;
            let name = object
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "snapshot agent entry is missing name".to_string())?;
            let installed = object
                .get("installed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let install_state = object
                .get("install_state")
                .and_then(serde_json::Value::as_str)
                .filter(|state| !state.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if installed {
                        "installed".to_string()
                    } else {
                        "none".to_string()
                    }
                });
            Ok(BaselineAgent {
                name: name.to_string(),
                installed,
                install_state,
            })
        })
        .collect()
}

fn parse_mcp_clients(items: &[serde_json::Value]) -> Result<Vec<BaselineMcpClient>, String> {
    items
        .iter()
        .map(|item| {
            let object = item
                .as_object()
                .ok_or_else(|| "snapshot MCP client entries must be mappings".to_string())?;
            let name = object
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "snapshot MCP client entry is missing name".to_string())?;
            let observed = match object.get("observed_attach") {
                Some(serde_json::Value::Null) | None => object.get("inventory_keys"),
                Some(value) => Some(value),
            };
            let observed_attach = match observed {
                Some(serde_json::Value::Array(items)) => items
                    .iter()
                    .map(|value| {
                        value.as_str().map(str::to_string).ok_or_else(|| {
                            "snapshot MCP attachment entries must be strings".to_string()
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                None | Some(serde_json::Value::Null) => Vec::new(),
                Some(_) => {
                    return Err("snapshot MCP attachments must be a list of strings".to_string())
                }
            };
            Ok(BaselineMcpClient {
                name: name.to_string(),
                observed_attach,
            })
        })
        .collect()
}

fn parse_skill_clients(items: &[serde_json::Value]) -> Result<Vec<BaselineSkillClient>, String> {
    items
        .iter()
        .map(|item| {
            let object = item
                .as_object()
                .ok_or_else(|| "snapshot skill client entries must be mappings".to_string())?;
            let name = object
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or_else(|| "snapshot skill client entry is missing name".to_string())?;
            let states = match object.get("states") {
                Some(serde_json::Value::Object(map)) => map
                    .iter()
                    .map(|(skill, state)| {
                        state
                            .as_str()
                            .map(|value| (skill.clone(), value.to_string()))
                            .ok_or_else(|| "snapshot skill states must be strings".to_string())
                    })
                    .collect::<Result<BTreeMap<_, _>, _>>()?,
                None | Some(serde_json::Value::Null) => BTreeMap::new(),
                Some(_) => return Err("snapshot skill states must be a mapping".to_string()),
            };
            let skill_link_form = match object.get("skill_link_form") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => Some(
                    serde_json::from_value::<SkillLinkForm>(value.clone())
                        .map_err(|_| "snapshot skill_link_form is invalid".to_string())?,
                ),
            };
            Ok(BaselineSkillClient {
                name: name.to_string(),
                states,
                skill_link_form,
            })
        })
        .collect()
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
