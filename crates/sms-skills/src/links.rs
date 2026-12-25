use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::cleanup::{ConfigView, ScanResult, SkillClientRow, SkillLinkForm};
use sms_contracts::snapshot::ClientCandidate;
pub use sms_foundation::links::{read_link_target, remove_link, remove_tree_no_follow};

use crate::discover::{is_reserved_skill_dir, repo_skill_names};
use crate::toggle::{disable_skill, enable_skill, SkillClientTarget};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStateMatrix {
    pub skills: Vec<String>,
    pub clients: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStateDrift {
    pub skill: String,
    pub states: BTreeMap<String, String>,
    pub consistent: bool,
    pub drift_clients: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillStateAudit {
    pub skill_state_drift: Vec<SkillStateDrift>,
    pub skill_state_consistent: bool,
}

pub fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| sms_foundation::paths::is_link_like(&metadata))
        .unwrap_or(false)
}

pub fn infer_home_root(unified_dir: &Path) -> PathBuf {
    let components: Vec<_> = unified_dir.components().collect();
    if components.len() >= 3 && unified_dir.ends_with(Path::new(".skills-manager").join("skills")) {
        return unified_dir
            .parent()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| unified_dir.to_path_buf());
    }
    unified_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| unified_dir.to_path_buf())
}

pub fn skill_link_form_paths(client_dir: &Path) -> SkillLinkForm {
    if is_symlink(client_dir) {
        return SkillLinkForm::Root;
    }
    let Ok(metadata) = fs::metadata(client_dir) else {
        return SkillLinkForm::PerSkill;
    };
    if !metadata.is_dir() {
        return SkillLinkForm::Unknown;
    }
    let Ok(entries) = fs::read_dir(client_dir) else {
        return SkillLinkForm::Unknown;
    };
    let entries: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
        })
        .collect();
    if entries.is_empty() {
        return SkillLinkForm::PerSkill;
    }
    let has_other = entries.iter().any(|path| !is_symlink(path));
    if has_other {
        SkillLinkForm::Mixed
    } else {
        SkillLinkForm::PerSkill
    }
}

pub fn link_form_for_paths(paths: &[PathBuf], unified_dir: Option<&Path>) -> SkillLinkForm {
    if paths.is_empty() || unified_dir.is_none() {
        return SkillLinkForm::NotApplicable;
    }
    let mut forms = BTreeSet::new();
    let mut unknown = false;
    for path in paths {
        let form = skill_link_form_paths(path);
        match form {
            SkillLinkForm::Unknown => unknown = true,
            other => {
                forms.insert(link_form_code(other));
            }
        }
    }
    if forms.len() > 1 {
        SkillLinkForm::Mixed
    } else if let Some(code) = forms.into_iter().next() {
        link_form_from_code(code)
    } else if unknown {
        SkillLinkForm::Unknown
    } else {
        SkillLinkForm::NotApplicable
    }
}

fn link_form_code(form: SkillLinkForm) -> &'static str {
    match form {
        SkillLinkForm::PerSkill => "per_skill",
        SkillLinkForm::Root => "root",
        SkillLinkForm::Mixed => "mixed",
        SkillLinkForm::Unknown => "unknown",
        SkillLinkForm::NotApplicable => "n/a",
    }
}

fn link_form_from_code(code: &str) -> SkillLinkForm {
    match code {
        "per_skill" => SkillLinkForm::PerSkill,
        "root" => SkillLinkForm::Root,
        "mixed" => SkillLinkForm::Mixed,
        "unknown" => SkillLinkForm::Unknown,
        _ => SkillLinkForm::NotApplicable,
    }
}

fn real_or_absolute(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_repo_skill(unified_dir: &Path, skill: &str) -> bool {
    if skill.is_empty() || skill.starts_with('.') || is_reserved_skill_dir(skill) {
        return false;
    }
    let mut components = Path::new(skill).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    ) && unified_dir.join(skill).is_dir()
}

pub fn classify_skill_state(client_dir: &Path, unified_dir: &Path, skill: &str) -> String {
    if !is_repo_skill(unified_dir, skill) {
        return "not_in_repo".to_string();
    }
    let repo_real = real_or_absolute(unified_dir);
    let skill_real = real_or_absolute(&unified_dir.join(skill));
    if is_symlink(client_dir) {
        return if fs::canonicalize(client_dir)
            .ok()
            .is_some_and(|target| target == repo_real)
        {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
    }
    let link = client_dir.join(skill);
    if is_symlink(&link) {
        return if fs::canonicalize(&link)
            .ok()
            .is_some_and(|target| target == skill_real)
        {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
    }
    "disabled".to_string()
}

pub fn read_skill_states(
    client_dir: &Path,
    unified_dir: &Path,
    native_disabled: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let skills = repo_skill_names(unified_dir);
    let mut states = BTreeMap::new();
    if skills.is_empty() {
        return states;
    }
    let repo_real = real_or_absolute(unified_dir);
    let root_client = is_symlink(client_dir);
    let root_enabled = root_client
        && fs::canonicalize(client_dir)
            .ok()
            .is_some_and(|target| target == repo_real);
    for skill in skills {
        let mut state = if root_client {
            if root_enabled { "enabled" } else { "disabled" }.to_string()
        } else {
            let link = client_dir.join(&skill);
            if is_symlink(&link) {
                let skill_real = real_or_absolute(&unified_dir.join(&skill));
                if fs::canonicalize(&link)
                    .ok()
                    .is_some_and(|target| target == skill_real)
                {
                    "enabled".to_string()
                } else {
                    "disabled".to_string()
                }
            } else {
                "disabled".to_string()
            }
        };
        if native_disabled.contains(&skill) {
            state = "disabled".to_string();
        }
        states.insert(skill, state);
    }
    states
}

pub fn write_skill_state(
    tool: &SkillClientTarget,
    skill: &str,
    state: &str,
    unified_dir: &Path,
    dry_run: bool,
) -> Result<crate::toggle::SkillToggleResult, sms_contracts::AppError> {
    match state {
        "enabled" => Ok(enable_skill(tool, skill, unified_dir, dry_run)),
        "disabled" => Ok(disable_skill(tool, skill, unified_dir, dry_run)),
        other => Err(sms_contracts::AppError::new(
            sms_contracts::ErrorCode::InvalidArgument,
            format!("unknown skill state {other:?}; expected 'enabled' or 'disabled'"),
        )),
    }
}

pub fn build_skill_client_rows(
    config: &ConfigView,
    scan_result: &ScanResult,
    unified_dir: Option<&Path>,
) -> Vec<SkillClientRow> {
    build_skill_client_rows_with_states(config, scan_result, unified_dir, &BTreeMap::new())
}

pub fn build_skill_client_rows_with_states(
    config: &ConfigView,
    scan_result: &ScanResult,
    unified_dir: Option<&Path>,
    install_states: &BTreeMap<String, String>,
) -> Vec<SkillClientRow> {
    let mut clients: Vec<ClientCandidate> = config.clients.clone();
    for candidate in &scan_result.clients {
        if !clients
            .iter()
            .any(|existing| existing.name.eq_ignore_ascii_case(&candidate.name))
        {
            clients.push(candidate.clone());
        }
    }
    clients.sort_by(|left, right| left.name.cmp(&right.name));
    clients
        .into_iter()
        .map(|client| {
            let home_root = unified_dir
                .map(infer_home_root)
                .unwrap_or_else(|| PathBuf::from("."));
            let expanded_paths: Vec<PathBuf> = client
                .skills_paths
                .iter()
                .map(|raw| sms_config::registry::expand_registry_path(raw, &home_root))
                .collect();
            let form = link_form_for_paths(&expanded_paths, unified_dir);
            let mut states = BTreeMap::new();
            for skill in &scan_result.skills {
                states.insert(
                    skill.name.clone(),
                    if skill
                        .enabled_clients
                        .iter()
                        .any(|name| name == &client.name)
                    {
                        "enabled".to_string()
                    } else {
                        "disabled".to_string()
                    },
                );
            }
            let normalized = sms_config::registry::normalized_name(&client.name);
            let install_state = install_states.get(&normalized).cloned().unwrap_or_else(|| {
                if client.skills_paths.is_empty() {
                    "none".to_string()
                } else {
                    "installed".to_string()
                }
            });
            SkillClientRow {
                fix_supported: matches!(form, SkillLinkForm::PerSkill | SkillLinkForm::Root),
                install_state,
                name: client.name,
                skill_link_form: form,
                skills_paths: client.skills_paths,
                states,
            }
        })
        .collect()
}

pub fn read_skill_state_matrix(
    config: &ConfigView,
    scan_result: &ScanResult,
    unified_dir: Option<&Path>,
) -> SkillStateMatrix {
    let rows = build_skill_client_rows(config, scan_result, unified_dir);
    let skills: Vec<String> = scan_result
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    let clients = rows.into_iter().map(|row| (row.name, row.states)).collect();
    SkillStateMatrix { skills, clients }
}

pub fn audit_skill_states(records: &[(String, bool, BTreeMap<String, String>)]) -> SkillStateAudit {
    let mut per_skill: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (name, installed, states) in records {
        if !*installed || states.is_empty() {
            continue;
        }
        for (skill, state) in states {
            per_skill
                .entry(skill.clone())
                .or_default()
                .insert(name.clone(), state.clone());
        }
    }
    let mut drift = Vec::new();
    for (skill, states) in per_skill {
        let unique: BTreeSet<&String> = states.values().collect();
        if unique.len() <= 1 {
            continue;
        }
        let mut counts: BTreeMap<&String, usize> = BTreeMap::new();
        for state in states.values() {
            *counts.entry(state).or_default() += 1;
        }
        let mode = counts
            .into_iter()
            .max_by(|left, right| left.1.cmp(&right.1).then_with(|| right.0.cmp(left.0)))
            .map(|(state, _)| state.to_string())
            .unwrap_or_default();
        let drift_clients = states
            .iter()
            .filter(|(_, state)| state.as_str() != mode)
            .map(|(client, _)| client.clone())
            .collect();
        drift.push(SkillStateDrift {
            skill,
            states,
            consistent: false,
            drift_clients,
        });
    }
    SkillStateAudit {
        skill_state_consistent: drift.is_empty(),
        skill_state_drift: drift,
    }
}

pub fn verify_disable_effective(client_dir: &Path, unified_dir: &Path, skill: &str) -> bool {
    let state = classify_skill_state(client_dir, unified_dir, skill);
    if state != "disabled" {
        return true;
    }
    !is_symlink(&client_dir.join(skill)) && !client_dir.join(skill).exists()
}

pub fn verify_rollback_idempotent(
    tool: &SkillClientTarget,
    skill: &str,
    unified_dir: &Path,
) -> Result<bool, sms_contracts::AppError> {
    let Some(first) = tool.expanded_skills_paths(unified_dir).into_iter().next() else {
        return Ok(false);
    };
    let start_state = classify_skill_state(&first, unified_dir, skill);
    if start_state == "not_in_repo" {
        return Ok(false);
    }
    let scratch = tempfile::tempdir().map_err(|error| {
        sms_contracts::AppError::new(
            sms_contracts::ErrorCode::ExecutionError,
            format!("cannot create sandbox: {error}"),
        )
    })?;
    let sandbox_dir = scratch.path().join("skills");
    fs::create_dir_all(&sandbox_dir).map_err(|error| {
        sms_contracts::AppError::new(
            sms_contracts::ErrorCode::ExecutionError,
            format!("cannot create sandbox skills dir: {error}"),
        )
    })?;
    let real_link = first.join(skill);
    if is_symlink(&real_link) {
        if let Ok(target) = read_link_target(&real_link) {
            make_symlink(&sandbox_dir.join(skill), &target)?;
        }
    }
    let sandbox = SkillClientTarget {
        name: tool.name.clone(),
        skills_paths: vec![sandbox_dir.to_string_lossy().into_owned()],
        fix_supported: tool.fix_supported,
    };
    let enable = enable_skill(&sandbox, skill, unified_dir, false);
    if !matches!(enable.status.as_str(), "updated" | "unchanged")
        || classify_skill_state(&sandbox_dir, unified_dir, skill) != "enabled"
    {
        return Ok(false);
    }
    if enable_skill(&sandbox, skill, unified_dir, false).status != "unchanged" {
        return Ok(false);
    }
    let disable = disable_skill(&sandbox, skill, unified_dir, false);
    if !matches!(disable.status.as_str(), "updated" | "unchanged")
        || classify_skill_state(&sandbox_dir, unified_dir, skill) != "disabled"
    {
        return Ok(false);
    }
    if disable_skill(&sandbox, skill, unified_dir, false).status != "unchanged" {
        return Ok(false);
    }
    if classify_skill_state(&first, unified_dir, skill) != start_state {
        return Ok(false);
    }
    Ok(true)
}

pub fn make_symlink(link: &Path, target: &Path) -> Result<(), sms_contracts::AppError> {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            sms_contracts::AppError::new(
                sms_contracts::ErrorCode::ExecutionError,
                format!("cannot create symlink parent: {error}"),
            )
        })?;
    }
    let is_dir = sms_foundation::links::resolve_link_target(link, target)
        .ok()
        .and_then(|resolved| fs::metadata(resolved).ok())
        .map(|metadata| metadata.is_dir())
        .unwrap_or(true);
    let result = if is_dir {
        sms_foundation::links::create_dir_link(link, target)
    } else {
        sms_foundation::links::create_file_link(link, target)
    };
    result.map_err(|error| {
        sms_contracts::AppError::new(
            sms_contracts::ErrorCode::ExecutionError,
            format!("cannot create link: {error}"),
        )
    })
}

#[cfg(any(windows, test))]
pub(crate) fn replace_via_backup_with_ops<FR, FM>(
    temp: &Path,
    link_path: &Path,
    backup: &Path,
    rename: &FR,
    remove: &FM,
) -> std::io::Result<()>
where
    FR: Fn(&Path, &Path) -> std::io::Result<()>,
    FM: Fn(&Path) -> std::io::Result<()>,
{
    rename(link_path, backup)?;
    match rename(temp, link_path) {
        Ok(()) => {
            let _ = remove(backup);
            Ok(())
        }
        Err(error) => match rename(backup, link_path) {
            Ok(()) => Err(error),
            Err(rollback_error) => Err(std::io::Error::new(
                error.kind(),
                format!("{error}; rollback failed: {rollback_error}"),
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn backup_replacement_cleans_the_backup_after_success() {
        let calls = RefCell::new(Vec::new());
        let rename = |from: &Path, to: &Path| {
            calls
                .borrow_mut()
                .push(format!("rename:{}->{}", from.display(), to.display()));
            Ok(())
        };
        let remove = |path: &Path| {
            calls
                .borrow_mut()
                .push(format!("remove:{}", path.display()));
            Ok(())
        };
        replace_via_backup_with_ops(
            Path::new("temp"),
            Path::new("link"),
            Path::new("backup"),
            &rename,
            &remove,
        )
        .unwrap();
        assert_eq!(
            calls.into_inner(),
            vec!["rename:link->backup", "rename:temp->link", "remove:backup",]
        );
    }

    #[test]
    fn backup_replacement_rolls_back_when_the_swap_fails() {
        let calls = RefCell::new(Vec::new());
        let rename = |from: &Path, to: &Path| {
            calls
                .borrow_mut()
                .push(format!("rename:{}->{}", from.display(), to.display()));
            if from == Path::new("temp") && to == Path::new("link") {
                Err(std::io::Error::other("swap failed"))
            } else {
                Ok(())
            }
        };
        let remove = |_: &Path| Ok(());
        let error = replace_via_backup_with_ops(
            Path::new("temp"),
            Path::new("link"),
            Path::new("backup"),
            &rename,
            &remove,
        )
        .unwrap_err();
        assert!(error.to_string().contains("swap failed"));
        assert_eq!(
            calls.into_inner(),
            vec![
                "rename:link->backup",
                "rename:temp->link",
                "rename:backup->link",
            ]
        );
    }

    #[test]
    fn backup_replacement_reports_a_failed_rollback() {
        let rename = |from: &Path, _to: &Path| {
            if from == Path::new("temp") {
                Err(std::io::Error::other("swap failed"))
            } else if from == Path::new("backup") {
                Err(std::io::Error::other("rollback failed"))
            } else {
                Ok(())
            }
        };
        let remove = |_: &Path| Ok(());
        let error = replace_via_backup_with_ops(
            Path::new("temp"),
            Path::new("link"),
            Path::new("backup"),
            &rename,
            &remove,
        )
        .unwrap_err();
        assert!(error.to_string().contains("rollback failed"));
    }
}
