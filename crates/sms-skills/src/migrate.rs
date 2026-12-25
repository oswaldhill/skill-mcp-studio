use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::cleanup::SkillLinkForm;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

use crate::discover::repo_skill_names;
use crate::links::{
    classify_skill_state, is_symlink, make_symlink, read_skill_states, remove_link,
    remove_tree_no_follow, skill_link_form_paths,
};
use crate::toggle::SkillClientTarget;

pub const STAGING_MARKER: &str = ".sms-staging-token";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationResult {
    pub name: String,
    pub path: String,
    pub status: String,
    pub message: String,
}

fn result(name: &str, path: &Path, status: &str, message: impl Into<String>) -> MigrationResult {
    MigrationResult {
        name: name.to_string(),
        path: path.to_string_lossy().into_owned(),
        status: status.to_string(),
        message: message.into(),
    }
}

pub fn migrate_client_links(
    tool: &SkillClientTarget,
    unified_dir: &Path,
    dry_run: bool,
) -> MigrationResult {
    let paths = tool.expanded_skills_paths(unified_dir);
    let Some(skills_dir) = paths.first().cloned() else {
        return result(
            &tool.name,
            Path::new(""),
            "error",
            "tool has no skills_paths; cannot migrate",
        );
    };
    if !tool.fix_supported {
        return result(
            &tool.name,
            &skills_dir,
            "unsupported",
            "link migration is not supported for this client",
        );
    }
    let form = skill_link_form_paths(&skills_dir);
    if form == SkillLinkForm::PerSkill {
        return result(
            &tool.name,
            &skills_dir,
            "unchanged",
            "already in per-skill symlink form",
        );
    }
    if form == SkillLinkForm::Mixed {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "mixed form needs manual cleanup before migration",
        );
    }
    if form != SkillLinkForm::Root {
        return result(
            &tool.name,
            &skills_dir,
            "skip",
            "client is not in root symlink form",
        );
    }
    let skills = repo_skill_names(unified_dir);
    if skills.is_empty() {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            "repo has no skills; refusing to migrate",
        );
    }
    if dry_run {
        return result(
            &tool.name,
            &skills_dir,
            "dry-run",
            format!(
                "would migrate root symlink to {} per-skill symlinks",
                skills.len()
            ),
        );
    }
    let parent = skills_dir.parent().unwrap_or_else(|| Path::new("."));
    if let Err(error) = fs::create_dir_all(parent) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("staging build failed: {error}"),
        );
    }
    let staging = parent.join(format!(".skill-migrate-{}", uuid::Uuid::new_v4().simple()));
    if let Err(error) = fs::create_dir(&staging) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("staging build failed: {error}"),
        );
    }
    let staging_real = fs::canonicalize(&staging).unwrap_or_else(|_| staging.clone());
    for skill in &skills {
        let repo_skill = unified_dir.join(skill);
        let target = relative_target(&repo_skill, &staging_real);
        if let Err(error) = make_symlink(&staging.join(skill), &target) {
            let _ = remove_tree_no_follow(&staging);
            return result(
                &tool.name,
                &skills_dir,
                "error",
                format!("staging build failed: {}", error.message),
            );
        }
    }
    let staging_token = uuid::Uuid::new_v4().simple().to_string();
    let marker = staging.join(STAGING_MARKER);
    if let Err(error) = AtomicFileStore::always().atomic_write_with_options(
        &marker,
        staging_token.as_bytes(),
        FileMode::Exact(0o600),
        AtomicWriteOptions { backup: false },
    ) {
        let _ = remove_tree_no_follow(&staging);
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("staging marker failed: {}", error.message),
        );
    }
    let backup = parent.join(format!(
        "{}.bak-{}",
        skills_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("skills"),
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(error) = fs::rename(&skills_dir, &backup) {
        let _ = remove_tree_no_follow(&staging);
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("migration swap failed: {error}"),
        );
    }
    if let Err(error) = fs::rename(&staging, &skills_dir) {
        let _ = fs::rename(&backup, &skills_dir);
        let _ = remove_tree_no_follow(&staging);
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!("migration swap failed: {error}"),
        );
    }
    if validate_migration(&skills_dir, unified_dir, &skills) {
        if is_symlink(&backup) {
            let _ = remove_link(&backup);
        } else if backup.is_file() {
            let _ = fs::remove_file(&backup);
        }
        let _ = fs::remove_file(skills_dir.join(STAGING_MARKER));
        return result(
            &tool.name,
            &skills_dir,
            "migrated",
            format!(
                "migrated root symlink to {} per-skill symlinks",
                skills.len()
            ),
        );
    }
    let same_as_staging = fs::read_to_string(skills_dir.join(STAGING_MARKER))
        .map(|text| text.trim() == staging_token)
        .unwrap_or(false);
    if same_as_staging {
        if let Err(error) = remove_tree_no_follow(&skills_dir) {
            return result(
                &tool.name,
                &skills_dir,
                "error",
                format!(
                    "validate failed; rollback failed (backup at {}): {error}",
                    backup.display()
                ),
            );
        }
    } else if skills_dir.exists() || is_symlink(&skills_dir) {
        return result(
            &tool.name,
            &skills_dir,
            "error",
            format!(
                "validate failed; skills_dir was replaced by another process, refusing to delete it (backup at {})",
                backup.display()
            ),
        );
    }
    match fs::rename(&backup, &skills_dir) {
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
    }
}

fn validate_migration(skills_dir: &Path, unified_dir: &Path, expected: &[String]) -> bool {
    if skill_link_form_paths(skills_dir) != SkillLinkForm::PerSkill {
        return false;
    }
    let states = read_skill_states(skills_dir, unified_dir, &Default::default());
    states.len() == expected.len()
        && states.values().all(|state| state == "enabled")
        && expected
            .iter()
            .all(|skill| classify_skill_state(skills_dir, unified_dir, skill) == "enabled")
}

fn relative_target(repo_skill: &Path, staging_dir: &Path) -> PathBuf {
    let repo_real = fs::canonicalize(repo_skill).unwrap_or_else(|_| repo_skill.to_path_buf());
    let staging_real = fs::canonicalize(staging_dir).unwrap_or_else(|_| staging_dir.to_path_buf());
    if let Ok(relative) = pathdiff(&staging_real, &repo_real) {
        return relative;
    }
    repo_real
}

fn pathdiff(base: &Path, target: &Path) -> Result<PathBuf, ()> {
    use std::path::Component;
    let base_components: Vec<Component<'_>> = base.components().collect();
    let target_components: Vec<Component<'_>> = target.components().collect();
    let mut common = 0usize;
    while common < base_components.len()
        && common < target_components.len()
        && base_components[common] == target_components[common]
    {
        common += 1;
    }
    if common == 0 {
        return Err(());
    }
    let mut result = PathBuf::new();
    for _ in common..base_components.len() {
        result.push("..");
    }
    for component in &target_components[common..] {
        result.push(component.as_os_str());
    }
    Ok(result)
}
