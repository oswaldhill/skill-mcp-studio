use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};

use crate::discover::repo_skill_names;
use crate::links::{
    classify_skill_state, infer_home_root, is_symlink, make_symlink, skill_link_form_paths,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillClientTarget {
    pub name: String,
    pub skills_paths: Vec<String>,
    #[serde(default = "default_true")]
    pub fix_supported: bool,
}

fn default_true() -> bool {
    true
}

impl SkillClientTarget {
    pub fn expanded_skills_paths(&self, unified_dir: &Path) -> Vec<PathBuf> {
        let home = infer_home_root(unified_dir);
        self.skills_paths
            .iter()
            .map(|raw| sms_config::registry::expand_registry_path(raw, &home))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillToggleResult {
    pub name: String,
    pub path: String,
    pub status: String,
    pub message: String,
}

fn result(name: &str, path: &Path, status: &str, message: impl Into<String>) -> SkillToggleResult {
    SkillToggleResult {
        name: name.to_string(),
        path: path.to_string_lossy().into_owned(),
        status: status.to_string(),
        message: message.into(),
    }
}

pub fn enable_skill(
    tool: &SkillClientTarget,
    skill: &str,
    unified_dir: &Path,
    dry_run: bool,
) -> SkillToggleResult {
    let paths = tool.expanded_skills_paths(unified_dir);
    let Some(skills_dir) = paths.first().cloned() else {
        return result(
            &tool.name,
            Path::new(""),
            "error",
            "tool has no skills_paths; cannot toggle",
        );
    };
    if !tool.fix_supported {
        return result(
            &tool.name,
            &skills_dir,
            "unsupported",
            "skill toggle is not supported for this client",
        );
    }
    if !repo_skill_names(unified_dir)
        .iter()
        .any(|name| name == skill)
    {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("skill {skill:?} not in repo"),
        );
    }
    let form = skill_link_form_paths(&skills_dir);
    if form == sms_contracts::cleanup::SkillLinkForm::Root {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "root-symlink form: enable whole repo instead of per-skill",
        );
    }
    if form == sms_contracts::cleanup::SkillLinkForm::Mixed {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "mixed form: migrate to per-skill links first",
        );
    }
    if classify_skill_state(&skills_dir, unified_dir, skill) == "enabled" {
        return result(
            &tool.name,
            &skills_dir,
            "unchanged",
            "skill is already enabled",
        );
    }
    if dry_run {
        return result(
            &tool.name,
            &skills_dir,
            "dry-run",
            format!("would enable {skill} via per-skill symlink"),
        );
    }
    let link_path = skills_dir.join(skill);
    let repo_skill = unified_dir.join(skill);
    let previous_target = if is_symlink(&link_path) {
        fs::read_link(&link_path).ok()
    } else if link_path.exists() {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            "cannot replace a real file or directory with a skill link",
        );
    } else {
        None
    };
    if let Err(error) = fs::create_dir_all(&skills_dir) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("atomic symlink failed: {error}"),
        );
    }
    let target = relative_target(&repo_skill, &skills_dir);
    if let Err(error) = atomic_replace_symlink(&target, &link_path) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("atomic symlink failed: {error}"),
        );
    }
    if classify_skill_state(&skills_dir, unified_dir, skill) != "enabled" {
        let rollback = if let Some(previous) = previous_target {
            atomic_replace_symlink(&previous, &link_path)
        } else if is_symlink(&link_path) {
            fs::remove_file(&link_path)
        } else {
            Ok(())
        };
        return match rollback {
            Ok(()) => result(
                &tool.name,
                &skills_dir,
                "error",
                "post-write validate failed; rolled back",
            ),
            Err(error) => result(
                &tool.name,
                &skills_dir,
                "error",
                format!("validate failed; rollback failed: {error}"),
            ),
        };
    }
    result(
        &tool.name,
        &skills_dir,
        "updated",
        format!("enabled {skill}"),
    )
}

pub fn disable_skill(
    tool: &SkillClientTarget,
    skill: &str,
    unified_dir: &Path,
    dry_run: bool,
) -> SkillToggleResult {
    let paths = tool.expanded_skills_paths(unified_dir);
    let Some(skills_dir) = paths.first().cloned() else {
        return result(
            &tool.name,
            Path::new(""),
            "error",
            "tool has no skills_paths; cannot toggle",
        );
    };
    if !tool.fix_supported {
        return result(
            &tool.name,
            &skills_dir,
            "unsupported",
            "skill toggle is not supported for this client",
        );
    }
    if !repo_skill_names(unified_dir)
        .iter()
        .any(|name| name == skill)
    {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("skill {skill:?} not in repo"),
        );
    }
    let form = skill_link_form_paths(&skills_dir);
    if form == sms_contracts::cleanup::SkillLinkForm::Root {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "root-symlink form: disable whole repo instead of per-skill",
        );
    }
    if form == sms_contracts::cleanup::SkillLinkForm::Mixed {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "mixed form: migrate to per-skill links first",
        );
    }
    let link_path = skills_dir.join(skill);
    let already_disabled = classify_skill_state(&skills_dir, unified_dir, skill) == "disabled";
    if already_disabled && !is_symlink(&link_path) {
        return result(
            &tool.name,
            &skills_dir,
            "unchanged",
            "skill is already disabled",
        );
    }
    if dry_run {
        return result(
            &tool.name,
            &skills_dir,
            "dry-run",
            format!("would disable {skill} by removing its symlink"),
        );
    }
    let Ok(metadata) = fs::symlink_metadata(&link_path) else {
        return result(&tool.name, &skills_dir, "unchanged", "no symlink to remove");
    };
    if !metadata.file_type().is_symlink() {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            "refusing to remove a non-symlink skill entry",
        );
    }
    let backup = unique_backup_path(&link_path);
    if let Err(error) = fs::rename(&link_path, &backup) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("disable failed: {error}"),
        );
    }
    if classify_skill_state(&skills_dir, unified_dir, skill) != "disabled" {
        return match fs::rename(&backup, &link_path) {
            Ok(()) => result(
                &tool.name,
                &skills_dir,
                "error",
                "post-write validate failed; rolled back",
            ),
            Err(error) => result(
                &tool.name,
                &skills_dir,
                "error",
                format!(
                    "validate failed; rollback failed (backup at {}): {error}",
                    backup.display()
                ),
            ),
        };
    }
    let _ = fs::remove_file(&backup);
    result(
        &tool.name,
        &skills_dir,
        "updated",
        format!("disabled {skill}"),
    )
}

fn unique_backup_path(link: &Path) -> PathBuf {
    let name = link
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("skill");
    let parent = link.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!("{name}.bak-{}", uuid::Uuid::new_v4().simple()))
}

fn atomic_replace_symlink(target: &Path, link_path: &Path) -> std::io::Result<()> {
    let parent = link_path.parent().unwrap_or_else(|| Path::new("."));
    let name = link_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("skill");
    let temp = parent.join(format!(
        ".{name}.symlink-{}-{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    make_symlink(&temp, target).map_err(|error| std::io::Error::other(error.message))?;
    let result = if link_path.exists() || is_symlink(link_path) {
        #[cfg(unix)]
        {
            fs::rename(&temp, link_path)
        }
        #[cfg(windows)]
        {
            let backup = unique_backup_path(link_path);
            match fs::rename(link_path, &backup) {
                Ok(()) => match fs::rename(&temp, link_path) {
                    Ok(()) => {
                        if is_symlink(&backup) {
                            let _ = fs::remove_file(&backup);
                        }
                        Ok(())
                    }
                    Err(error) => {
                        let _ = fs::rename(&backup, link_path);
                        Err(error)
                    }
                },
                Err(error) => Err(error),
            }
        }
    } else {
        fs::rename(&temp, link_path)
    };
    if result.is_err() && (is_symlink(&temp) || temp.exists()) {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn relative_target(repo_skill: &Path, skills_dir: &Path) -> PathBuf {
    let repo_real = fs::canonicalize(repo_skill).unwrap_or_else(|_| repo_skill.to_path_buf());
    let dir_real = fs::canonicalize(skills_dir).unwrap_or_else(|_| skills_dir.to_path_buf());
    relative_path(&dir_real, &repo_real)
}

fn relative_path(base: &Path, target_path: &Path) -> PathBuf {
    let base: Vec<Component<'_>> = base.components().collect();
    let target: Vec<Component<'_>> = target_path.components().collect();
    let mut common = 0usize;
    while common < base.len() && common < target.len() && base[common] == target[common] {
        common += 1;
    }
    if common == 0 {
        return target_path.to_path_buf();
    }
    let mut result = PathBuf::new();
    for _ in common..base.len() {
        result.push("..");
    }
    for component in &target[common..] {
        result.push(component.as_os_str());
    }
    result
}

pub fn validate_skill_toggle_result(result: &SkillToggleResult) -> Result<(), AppError> {
    if result.status == "error" {
        Err(AppError::new(
            ErrorCode::ExecutionError,
            result.message.clone(),
        ))
    } else {
        Ok(())
    }
}
