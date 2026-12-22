//! Domain adapters used by `AppServices` to route backup restores.
//!
//! Domain crates own planning and expansion. `sms-data::DataRestoreExecutor`
//! owns the actual safety backup, transaction, rollback and verification.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use sms_contracts::{
    AppError, BackupRecord, BackupRestorer, BackupSource, BackupSourceDescriptor,
    BackupSourceEntry, BackupSourceKind, ConfigBackupEntry, ConfigBackupList, ErrorCode,
    PolicyPath, RecoveryPlan, RestoreBackupRequest, RestoreFile,
};
use sms_data::config_backups::{list_config_backups, ConfigFormat};
use sms_data::{CloudBackupService, LoadedBackup};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_skills::backup::{backup_workspace_skill, tree_hash, SkillOperationResult};

use crate::services::{load_config_with_tool_paths, resolve_unified_dir};

fn blocked(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, message)
}

fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, message)
}

fn integrity(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::IntegrityMismatch, message)
}

fn is_regular_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| !is_link_like(&metadata) && metadata.is_dir())
        .unwrap_or(false)
}

fn is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| !is_link_like(&metadata) && metadata.is_file())
        .unwrap_or(false)
}

fn valid_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && !name.chars().any(char::is_control)
}

fn split_backup_id(backup_id: &str) -> Result<(&str, &str), AppError> {
    let mut parts = backup_id.split('/');
    let first = parts.next().unwrap_or_default();
    let second = parts.next().unwrap_or_default();
    if parts.next().is_some() || !valid_component(first) || !valid_component(second) {
        return Err(invalid("invalid backup id"));
    }
    Ok((first, second))
}

fn canonical_directory(path: &Path, label: &str) -> Result<PathBuf, AppError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|_| invalid(format!("{label} is missing")))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(blocked(format!("{label} must be a regular directory")));
    }
    fs::canonicalize(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot resolve {label}: {error}"),
        )
    })
}

fn ensure_within(root: &Path, candidate: &Path, label: &str) -> Result<PathBuf, AppError> {
    let root = canonical_directory(root, "backup root")?;
    let candidate = canonical_directory(candidate, label)?;
    if !candidate.starts_with(&root) {
        return Err(blocked(format!("{label} escapes the managed backup root")));
    }
    Ok(candidate)
}

fn directory_size_and_files(path: &Path) -> Result<(u64, Vec<PathBuf>), AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| invalid("backup entry is missing"))?;
    if is_link_like(&metadata) {
        return Err(blocked("backup entries must not contain symlinks"));
    }
    if metadata.is_file() {
        return Ok((metadata.len(), vec![path.to_path_buf()]));
    }
    if !metadata.is_dir() {
        return Err(blocked("backup entry has an unsupported file type"));
    }
    let mut bytes = 0_u64;
    let mut files = Vec::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let mut entries: Vec<PathBuf> = fs::read_dir(&current)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read backup directory: {error}"),
                )
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        for entry in entries.into_iter().rev() {
            let metadata = fs::symlink_metadata(&entry).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect backup entry: {error}"),
                )
            })?;
            if is_link_like(&metadata) {
                return Err(blocked("backup entries must not contain symlinks"));
            }
            if metadata.is_dir() {
                stack.push(entry);
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
                files.push(entry);
            } else {
                return Err(blocked("backup entry has an unsupported file type"));
            }
        }
    }
    files.sort();
    Ok((bytes, files))
}

fn collect_files(
    root: &Path,
    current: &Path,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), AppError> {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read backup directory: {error}"),
            )
        })?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for entry in entries {
        let metadata = fs::symlink_metadata(&entry).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect backup file: {error}"),
            )
        })?;
        if is_link_like(&metadata) {
            return Err(blocked("backup must not contain symlinks"));
        }
        if metadata.is_dir() {
            collect_files(root, &entry, out)?;
        } else if metadata.is_file() {
            let relative = entry
                .strip_prefix(root)
                .map_err(|_| blocked("backup file escapes its root"))?
                .to_path_buf();
            if relative
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
            {
                return Err(blocked("backup contains an unsafe relative path"));
            }
            out.push((relative, entry));
        } else {
            return Err(blocked("backup contains an unsupported file type"));
        }
    }
    Ok(())
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn mtime(path: &Path) -> Option<DateTime<Utc>> {
    fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .map(DateTime::<Utc>::from)
}

fn backup_record_for_directory(path: &Path, sensitive: bool) -> Result<BackupRecord, AppError> {
    let (bytes, _) = directory_size_and_files(path)?;
    let digest = tree_hash(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot hash backup directory: {error}"),
        )
    })?;
    Ok(BackupRecord {
        bytes,
        mode: if sensitive { 0o600 } else { 0o700 },
        path: display_path(path),
        sensitive,
        sha256: digest,
        windows_acl: cfg!(windows).then(|| "protected-current-user-dacl".to_string()),
    })
}

// ---------------------------------------------------------------------------
// Skill upgrade backups and workspace _backup/_trash
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceArea {
    Backup,
    Trash,
}

impl WorkspaceArea {
    fn directory_name(self) -> &'static str {
        match self {
            Self::Backup => "_backup",
            Self::Trash => "_trash",
        }
    }

    fn id_prefix(self) -> &'static str {
        match self {
            Self::Backup => "backup",
            Self::Trash => "trash",
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Backup => "skill_workspace_backup",
            Self::Trash => "skill_workspace_trash",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Backup => "技能工作区备份",
            Self::Trash => "技能工作区回收站",
        }
    }
}

#[derive(Clone)]
pub struct SkillBackupStore {
    paths: AppPaths,
}

impl SkillBackupStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    fn upgrade_entries(&self) -> Result<Vec<BackupSourceEntry>, AppError> {
        let root = self.paths.skill_upgrade_backups_dir();
        if !root.exists() {
            return Ok(Vec::new());
        }
        if !is_regular_dir(&root) {
            return Err(blocked(
                "skill upgrade backup root must be a regular directory",
            ));
        }
        let mut entries = Vec::new();
        let mut skills: Vec<PathBuf> = fs::read_dir(&root)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot list skill upgrade backups: {error}"),
                )
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        skills.sort();
        for skill_dir in skills {
            if !is_regular_dir(&skill_dir) {
                continue;
            }
            let Some(skill_name) = skill_dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !valid_component(skill_name) {
                continue;
            }
            let mut snapshots: Vec<PathBuf> = fs::read_dir(&skill_dir)
                .map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot list skill snapshots: {error}"),
                    )
                })?
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .collect();
            snapshots.sort();
            for snapshot in snapshots {
                if !is_regular_dir(&snapshot) {
                    continue;
                }
                let Some(snapshot_name) = snapshot.file_name().and_then(|name| name.to_str())
                else {
                    continue;
                };
                if !valid_component(snapshot_name) {
                    continue;
                }
                let (bytes, _) = directory_size_and_files(&snapshot)?;
                entries.push(BackupSourceEntry {
                    backup_id: format!("{skill_name}/{snapshot_name}"),
                    bytes,
                    cloud_allowed: false,
                    contains_secrets: false,
                    created_at: mtime(&snapshot),
                    cross_device_restore: true,
                    included_in_sync: false,
                    key_location: "local_filesystem".to_string(),
                    label: format!("技能升级备份（{skill_name}）"),
                    path: display_path(&snapshot),
                    restore_kind: "skill_backup".to_string(),
                    retention: "per-skill keep 1".to_string(),
                    scope: "skill_backups".to_string(),
                    sensitive: false,
                });
            }
        }
        entries.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.backup_id.cmp(&left.backup_id))
        });
        Ok(entries)
    }

    fn workspace_entries(&self, area: WorkspaceArea) -> Result<Vec<BackupSourceEntry>, AppError> {
        let unified = resolve_unified_dir(&self.paths)?;
        let root = unified.join(area.directory_name());
        if !root.exists() {
            return Ok(Vec::new());
        }
        if !is_regular_dir(&root) {
            return Err(blocked(
                "skill workspace backup path must be a regular directory",
            ));
        }
        let mut children: Vec<PathBuf> = fs::read_dir(&root)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot list skill workspace backups: {error}"),
                )
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        children.sort();
        let mut entries = Vec::new();
        for child in children {
            if !is_regular_dir(&child) {
                continue;
            }
            let Some(name) = child.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !valid_component(name) {
                continue;
            }
            let (bytes, _) = directory_size_and_files(&child)?;
            entries.push(BackupSourceEntry {
                backup_id: format!("{}/{}", area.id_prefix(), name),
                bytes,
                cloud_allowed: false,
                contains_secrets: false,
                created_at: mtime(&child),
                cross_device_restore: false,
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: format!("{}（{name}）", area.label()),
                path: display_path(&child),
                restore_kind: "skill_workspace".to_string(),
                retention: "manual".to_string(),
                scope: area.scope().to_string(),
                sensitive: false,
            });
        }
        entries.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.backup_id.cmp(&left.backup_id))
        });
        Ok(entries)
    }

    pub fn upgrade_backup_entries(&self) -> Result<Vec<BackupSourceEntry>, AppError> {
        self.upgrade_entries()
    }

    pub fn workspace_backup_entries(&self) -> Result<Vec<BackupSourceEntry>, AppError> {
        self.workspace_entries(WorkspaceArea::Backup)
    }

    pub fn workspace_trash_entries(&self) -> Result<Vec<BackupSourceEntry>, AppError> {
        self.workspace_entries(WorkspaceArea::Trash)
    }

    pub fn create_workspace_backup(
        &self,
        skill: &str,
        dry_run: bool,
    ) -> Result<SkillOperationResult, AppError> {
        let unified = resolve_unified_dir(&self.paths)?;
        Ok(backup_workspace_skill(&unified, skill, dry_run))
    }

    pub fn backup_record_from_result(&self, result: &SkillOperationResult) -> Option<BackupRecord> {
        if result.backup.trim().is_empty() {
            return None;
        }
        let path = PathBuf::from(&result.backup);
        backup_record_for_directory(&path, false).ok()
    }
}

impl BackupSource for SkillBackupStore {
    fn describe(&self) -> Vec<BackupSourceDescriptor> {
        let unified = resolve_unified_dir(&self.paths).unwrap_or_else(|_| {
            self.paths
                .home_root()
                .join(".skills-manager")
                .join("skills")
        });
        vec![
            BackupSourceDescriptor {
                cloud_allowed: false,
                contains_secrets: false,
                cross_device_restore: true,
                id: "skill_backup".to_string(),
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: "技能升级备份".to_string(),
                path: display_path(&self.paths.skill_upgrade_backups_dir()),
                restore_kind: "skill_backup".to_string(),
                retention: "per-skill keep 1".to_string(),
                scope: "skill_backups".to_string(),
                sensitive: false,
            },
            BackupSourceDescriptor {
                cloud_allowed: false,
                contains_secrets: false,
                cross_device_restore: false,
                id: "skill_workspace_backup".to_string(),
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: "技能工作区备份".to_string(),
                path: display_path(&unified.join("_backup")),
                restore_kind: "skill_workspace".to_string(),
                retention: "manual".to_string(),
                scope: "skill_workspace_backup".to_string(),
                sensitive: false,
            },
            BackupSourceDescriptor {
                cloud_allowed: false,
                contains_secrets: false,
                cross_device_restore: false,
                id: "skill_workspace_trash".to_string(),
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: "技能工作区回收站".to_string(),
                path: display_path(&unified.join("_trash")),
                restore_kind: "skill_workspace".to_string(),
                retention: "manual".to_string(),
                scope: "skill_workspace_trash".to_string(),
                sensitive: false,
            },
        ]
    }
}

impl BackupRestorer for SkillBackupStore {
    fn supports(&self, source_kind: BackupSourceKind) -> bool {
        matches!(
            source_kind,
            BackupSourceKind::SkillBackup | BackupSourceKind::SkillWorkspace
        )
    }

    fn plan_restore(&self, request: &RestoreBackupRequest) -> Result<RecoveryPlan, AppError> {
        if !self.supports(request.source_kind) {
            return Err(blocked(
                "skill backup store does not support this source kind",
            ));
        }
        let unified = resolve_unified_dir(&self.paths)?;
        let (parts, source_dir, default_skill) = match request.source_kind {
            BackupSourceKind::SkillBackup => {
                let (skill, snapshot) = split_backup_id(&request.backup_id)?;
                let root = self.paths.skill_upgrade_backups_dir();
                let source = self
                    .paths
                    .skill_upgrade_backups_dir()
                    .join(skill)
                    .join(snapshot);
                let source = ensure_within(&root, &source, "skill upgrade backup")?;
                (
                    (skill.to_string(), snapshot.to_string()),
                    source,
                    skill.to_string(),
                )
            }
            BackupSourceKind::SkillWorkspace => {
                let (prefix, name) = split_backup_id(&request.backup_id)?;
                let area = match prefix {
                    "backup" => WorkspaceArea::Backup,
                    "trash" => WorkspaceArea::Trash,
                    _ => return Err(invalid("invalid skill workspace backup id")),
                };
                let root = unified.join(area.directory_name());
                let source = ensure_within(&root, &root.join(name), "skill workspace backup")?;
                (
                    (prefix.to_string(), name.to_string()),
                    source,
                    derive_workspace_skill_name(name),
                )
            }
            _ => unreachable!(),
        };
        let target_name = request
            .target_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&default_skill)
            .to_string();
        if !valid_component(&target_name) {
            return Err(invalid("invalid skill restore target name"));
        }
        let target_dir = unified.join(&target_name);
        if fs::symlink_metadata(&unified)
            .map(|metadata| is_link_like(&metadata))
            .unwrap_or(false)
        {
            return Err(blocked("unified skills directory must not be a symlink"));
        }
        let mut preconditions = vec![
            format!(
                "backup id {} resolved inside managed storage",
                request.backup_id
            ),
            format!("backup source {}", display_path(&source_dir)),
            "target remains inside the unified skills directory".to_string(),
        ];
        if request.source_kind == BackupSourceKind::SkillBackup {
            preconditions.push("skill upgrade snapshot retains its file tree".to_string());
        } else if parts.0 == "trash" {
            preconditions.push("workspace trash restore keeps a safety backup".to_string());
        }
        Ok(RecoveryPlan {
            backup_id: request.backup_id.clone(),
            preconditions,
            rollback_available: true,
            source_kind: match request.source_kind {
                BackupSourceKind::SkillBackup => "skill_backup",
                BackupSourceKind::SkillWorkspace => "skill_workspace",
                _ => unreachable!(),
            }
            .to_string(),
            targets: vec![display_path(&target_dir)],
        })
    }

    fn expand_restore(&self, plan: &RecoveryPlan) -> Result<Vec<RestoreFile>, AppError> {
        let (source_dir, target_dir) = self.plan_paths(plan)?;
        let mut files = Vec::new();
        collect_files(&source_dir, &source_dir, &mut files)?;
        if files.is_empty() {
            return Err(integrity("skill backup contains no regular files"));
        }
        files
            .into_iter()
            .map(|(relative, path)| {
                let bytes = fs::read(&path).map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot read skill backup file: {error}"),
                    )
                })?;
                Ok(RestoreFile {
                    target: PolicyPath::from_backend_path(target_dir.join(relative)),
                    bytes,
                    sensitive: false,
                })
            })
            .collect()
    }

    fn validate_restore(&self, plan: &RecoveryPlan, files: &[RestoreFile]) -> Result<(), AppError> {
        let (source_dir, target_dir) = self.plan_paths(plan)?;
        let mut expected_paths = Vec::new();
        collect_files(&source_dir, &source_dir, &mut expected_paths)?;
        if files.len() != expected_paths.len() && plan.source_kind == "skill_backup" {
            return Err(integrity(
                "restore files do not match the skill backup snapshot",
            ));
        }
        let mut seen = BTreeSet::new();
        for file in files {
            let target = file.target.as_path();
            let relative = target
                .strip_prefix(&target_dir)
                .map_err(|_| blocked("skill restore target escapes the planned skill directory"))?;
            if relative
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
            {
                return Err(blocked("skill restore target contains an unsafe component"));
            }
            if !seen.insert(relative.to_path_buf()) {
                return Err(invalid("duplicate skill restore target"));
            }
            let source = source_dir.join(relative);
            if !is_regular_file(&source) {
                return Err(integrity(
                    "skill backup does not contain a planned restore file",
                ));
            }
            let expected = fs::read(&source).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read skill backup for verification: {error}"),
                )
            })?;
            if file.bytes != expected {
                return Err(integrity(
                    "restore file contents do not match the skill backup",
                ));
            }
        }
        if seen.len() != expected_paths.len() && plan.source_kind == "skill_backup" {
            return Err(integrity("restore files are incomplete"));
        }
        Ok(())
    }
}

impl SkillBackupStore {
    fn plan_paths(&self, plan: &RecoveryPlan) -> Result<(PathBuf, PathBuf), AppError> {
        let target = plan
            .targets
            .first()
            .ok_or_else(|| invalid("skill recovery plan has no target"))?;
        let target_dir =
            validate_target_dir(Path::new(target), &resolve_unified_dir(&self.paths)?)?;
        let (source_root, source_candidate) = match plan.source_kind.as_str() {
            "skill_backup" => {
                let (skill, snapshot) = split_backup_id(&plan.backup_id)?;
                let root = self.paths.skill_upgrade_backups_dir();
                (root.clone(), root.join(skill).join(snapshot))
            }
            "skill_workspace" => {
                let (prefix, name) = split_backup_id(&plan.backup_id)?;
                let area = match prefix {
                    "backup" => WorkspaceArea::Backup,
                    "trash" => WorkspaceArea::Trash,
                    _ => return Err(invalid("invalid skill workspace backup id")),
                };
                let root = resolve_unified_dir(&self.paths)?.join(area.directory_name());
                (root.clone(), root.join(name))
            }
            _ => return Err(blocked("unsupported skill recovery plan")),
        };
        let source_dir = ensure_within(&source_root, &source_candidate, "skill backup")?;
        Ok((source_dir, target_dir))
    }
}

fn validate_target_dir(target: &Path, unified: &Path) -> Result<PathBuf, AppError> {
    if !target.is_absolute()
        || target
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(blocked("restore target must be a clean absolute path"));
    }
    if !target.starts_with(unified) || target == unified {
        return Err(blocked(
            "restore target escapes the unified skills directory",
        ));
    }
    let name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid("restore target has no file name"))?;
    if !valid_component(name) {
        return Err(blocked("restore target contains unsafe characters"));
    }
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(blocked("skill restore target must be a regular directory"));
        }
    }
    Ok(target.to_path_buf())
}

fn derive_workspace_skill_name(entry_name: &str) -> String {
    let bytes = entry_name.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'-' {
            continue;
        }
        let rest = &entry_name[index + 1..];
        if rest.len() >= 9
            && rest.as_bytes()[..8].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[8] == b'-'
            && index > 0
        {
            return entry_name[..index].to_string();
        }
    }
    for suffix in ["-backup", "-trash"] {
        if let Some(name) = entry_name.strip_suffix(suffix) {
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    entry_name.to_string()
}

// ---------------------------------------------------------------------------
// Client configuration backups
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub(crate) struct ClientConfigTarget {
    pub client: String,
    pub path: PathBuf,
    pub format: ConfigFormat,
}

#[derive(Clone)]
pub struct ConfigBackupStore {
    paths: AppPaths,
}

impl ConfigBackupStore {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }

    pub(crate) fn client_targets(&self) -> Result<Vec<ClientConfigTarget>, AppError> {
        let config = load_config_with_tool_paths(&self.paths)?;
        let tools = sms_audit::load_effective_tools(&self.paths, &config)?;
        let home = self.paths.user_home();
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for tool in tools {
            let Some(raw) = tool
                .config_path
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            let path = sms_config::expand_registry_path(raw, home);
            if !is_regular_file(&path) {
                continue;
            }
            let resolved = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen.insert(resolved.clone()) {
                continue;
            }
            let format = config_format_for(&path, tool.format.as_deref());
            targets.push(ClientConfigTarget {
                client: tool.name,
                path,
                format,
            });
        }
        targets.sort_by(|left, right| left.client.cmp(&right.client));
        Ok(targets)
    }

    pub(crate) fn list_all(
        &self,
    ) -> Result<Vec<(ClientConfigTarget, Vec<ConfigBackupEntry>)>, AppError> {
        let mut out = Vec::new();
        for target in self.client_targets()? {
            let entries = list_config_backups(&target.path, target.format)?;
            out.push((target, entries));
        }
        Ok(out)
    }

    pub fn list_for_client(&self, client: &str) -> Result<ConfigBackupList, AppError> {
        let targets = self.client_targets()?;
        let target = targets
            .iter()
            .find(|target| target.client.eq_ignore_ascii_case(client.trim()))
            .ok_or_else(|| invalid(format!("unknown client configuration: {client}")))?;
        Ok(ConfigBackupList {
            backups: list_config_backups(&target.path, target.format)?,
            client: target.client.clone(),
        })
    }

    fn lookup(&self, backup_id: &str) -> Result<(ClientConfigTarget, ConfigBackupEntry), AppError> {
        if backup_id.trim().is_empty()
            || backup_id.contains('/')
            || backup_id.contains('\\')
            || backup_id.contains("..")
        {
            return Err(invalid("invalid configuration backup id"));
        }
        let mut matches = Vec::new();
        for (target, entries) in self.list_all()? {
            for entry in entries {
                if entry.backup_id == backup_id {
                    matches.push((target.clone(), entry));
                }
            }
        }
        match matches.len() {
            0 => Err(AppError::new(
                ErrorCode::InvalidArgument,
                "configuration backup id is not present for any managed client",
            )),
            1 => Ok(matches.remove(0)),
            _ => Err(blocked(
                "configuration backup id is ambiguous across managed clients",
            )),
        }
    }

    fn planned_config_path(&self, plan: &RecoveryPlan) -> Result<PathBuf, AppError> {
        let target = plan
            .targets
            .first()
            .ok_or_else(|| invalid("configuration recovery plan has no target"))?;
        let path = PathBuf::from(target);
        if !path.is_absolute() || !is_regular_file(&path) {
            return Err(blocked(
                "configuration restore target must be an existing regular file",
            ));
        }
        Ok(path)
    }

    fn restore_files(&self, plan: &RecoveryPlan) -> Result<Vec<RestoreFile>, AppError> {
        let (target, entry) = self.lookup(&plan.backup_id)?;
        let planned = self.planned_config_path(plan)?;
        if planned != target.path {
            return Err(blocked(
                "configuration restore plan target does not match the backup owner",
            ));
        }
        if !entry.verified {
            return Err(integrity("configuration backup failed format verification"));
        }
        let bytes = fs::read(&entry.path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read configuration backup: {error}"),
            )
        })?;
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            AppError::new(ErrorCode::ConfigError, "configuration backup is not UTF-8")
        })?;
        sms_data::config_backups::validate_config_text(target.format, text)?;
        Ok(vec![RestoreFile {
            target: PolicyPath::from_backend_path(target.path),
            bytes,
            sensitive: true,
        }])
    }
}

impl BackupRestorer for ConfigBackupStore {
    fn supports(&self, source_kind: BackupSourceKind) -> bool {
        source_kind == BackupSourceKind::ConfigBackup
    }

    fn plan_restore(&self, request: &RestoreBackupRequest) -> Result<RecoveryPlan, AppError> {
        if !self.supports(request.source_kind) {
            return Err(blocked(
                "configuration backup store only supports config_backup restores",
            ));
        }
        let (target, entry) = self.lookup(&request.backup_id)?;
        if !is_regular_file(&target.path) {
            return Err(invalid(
                "configuration file is missing or is not a regular file",
            ));
        }
        if !entry.verified {
            return Err(integrity("configuration backup failed format verification"));
        }
        Ok(RecoveryPlan {
            backup_id: request.backup_id.clone(),
            preconditions: vec![
                format!("configuration backup belongs to client {}", target.client),
                "backup id resolves inside the client's configuration directory".to_string(),
                "configuration backup parses with the target client's format".to_string(),
                "restore writes a fresh safety .bak before replacement".to_string(),
            ],
            rollback_available: true,
            source_kind: "config_backup".to_string(),
            targets: vec![display_path(&target.path)],
        })
    }

    fn expand_restore(&self, plan: &RecoveryPlan) -> Result<Vec<RestoreFile>, AppError> {
        self.restore_files(plan)
    }

    fn validate_restore(&self, plan: &RecoveryPlan, files: &[RestoreFile]) -> Result<(), AppError> {
        let expected = self.restore_files(plan)?;
        if expected.len() != files.len()
            || expected.iter().zip(files).any(|(left, right)| {
                left.target != right.target
                    || left.bytes != right.bytes
                    || left.sensitive != right.sensitive
            })
        {
            return Err(integrity(
                "configuration restore files do not match the verified backup",
            ));
        }
        Ok(())
    }
}

pub(crate) fn config_format_for(path: &Path, declared: Option<&str>) -> ConfigFormat {
    if let Some(format) = declared.and_then(ConfigFormat::from_name) {
        return format;
    }
    if let Some(format) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(ConfigFormat::from_name)
    {
        return format;
    }
    match path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
    {
        name if name.contains("cordis") => ConfigFormat::CordisYaml,
        name if name.ends_with(".md") || name.ends_with(".txt") => ConfigFormat::PlainText,
        _ => ConfigFormat::Yaml,
    }
}

pub(crate) fn external_config_restore(
    paths: &AppPaths,
    client: &str,
    backup_path: &Path,
    backup_id: &str,
) -> Result<(RecoveryPlan, Vec<RestoreFile>), AppError> {
    if !is_regular_file(backup_path) {
        return Err(blocked(
            "external configuration backup must be a regular file",
        ));
    }
    let file_name = backup_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if !file_name.contains(".bak") && !file_name.ends_with(".bak") {
        return Err(invalid(
            "external configuration restore requires a .bak backup file",
        ));
    }
    let store = ConfigBackupStore::new(paths.clone());
    let targets = store.client_targets()?;
    let target = targets
        .iter()
        .find(|target| target.client.eq_ignore_ascii_case(client.trim()))
        .ok_or_else(|| invalid(format!("unknown client configuration: {client}")))?;
    if !is_regular_file(&target.path) {
        return Err(invalid(
            "configuration file is missing or is not a regular file",
        ));
    }
    let bytes = fs::read(backup_path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read external configuration backup: {error}"),
        )
    })?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| AppError::new(ErrorCode::ConfigError, "configuration backup is not UTF-8"))?;
    sms_data::config_backups::validate_config_text(target.format, text)?;
    let plan = RecoveryPlan {
        backup_id: backup_id.to_string(),
        preconditions: vec![
            format!("external backup selected for client {}", target.client),
            "selected path is a regular .bak file within its granted directory".to_string(),
            "configuration backup parses with the target client's format".to_string(),
            "restore writes a fresh safety .bak before replacement".to_string(),
        ],
        rollback_available: true,
        source_kind: "config_backup".to_string(),
        targets: vec![display_path(&target.path)],
    };
    let files = vec![RestoreFile {
        target: PolicyPath::from_backend_path(target.path.clone()),
        bytes,
        sensitive: true,
    }];
    Ok((plan, files))
}

// ---------------------------------------------------------------------------
// Encrypted iCloud backups
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ICloudBackupStore {
    paths: AppPaths,
    cloud: CloudBackupService,
}

impl ICloudBackupStore {
    pub fn new(paths: AppPaths, cloud: CloudBackupService) -> Self {
        Self { paths, cloud }
    }

    fn load_and_expand(
        &self,
        backup_id: &str,
    ) -> Result<(LoadedBackup, Vec<RestoreFile>), AppError> {
        let loaded = self.cloud.load_backup(backup_id)?;
        let files = self.expand_loaded(&loaded)?;
        Ok((loaded, files))
    }

    fn expand_loaded(&self, loaded: &LoadedBackup) -> Result<Vec<RestoreFile>, AppError> {
        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        for (logical, content) in &loaded.files {
            if content.contains('\0') {
                return Err(invalid(format!(
                    "backup file contains NUL bytes: {logical}"
                )));
            }
            let (target, secret) = map_icloud_target(&self.paths, logical).ok_or_else(|| {
                blocked(format!("backup contains a non-whitelisted file: {logical}"))
            })?;
            if !seen.insert(target.clone()) {
                return Err(invalid(format!(
                    "backup contains duplicate target mapping for {logical}"
                )));
            }
            if secret && content.trim().is_empty() {
                return Err(invalid(format!("backup secret file is empty: {logical}")));
            }
            if matches!(logical.as_str(), "config.yaml" | "config_path")
                && content.trim().is_empty()
            {
                return Err(invalid("backup configuration file is empty"));
            }
            files.push(RestoreFile {
                target: PolicyPath::from_backend_path(target),
                bytes: content.as_bytes().to_vec(),
                sensitive: secret,
            });
        }
        if files.is_empty() {
            return Err(integrity("backup contains no restorable files"));
        }
        Ok(files)
    }

    fn plan_from_loaded(
        &self,
        backup_id: &str,
        loaded: &LoadedBackup,
        files: &[RestoreFile],
    ) -> Result<RecoveryPlan, AppError> {
        let mut roots = Vec::new();
        for file in files {
            let parent = file
                .target
                .as_path()
                .parent()
                .ok_or_else(|| invalid("restore target has no parent"))?;
            if !roots.iter().any(|existing: &PathBuf| existing == parent) {
                roots.push(parent.to_path_buf());
            }
        }
        Ok(RecoveryPlan {
            backup_id: backup_id.to_string(),
            preconditions: vec![
                "encrypted backup integrity HMAC verified".to_string(),
                "backup key resolved from the local OS keychain".to_string(),
                "all backup members map to whitelisted application files".to_string(),
                "cross-device restore is unavailable".to_string(),
                if loaded.has_integrity {
                    "backup schema uses authenticated encryption".to_string()
                } else {
                    "legacy plaintext backup accepted read-only".to_string()
                },
            ],
            rollback_available: true,
            source_kind: "icloud".to_string(),
            targets: roots.iter().map(|path| display_path(path)).collect(),
        })
    }
}

impl BackupRestorer for ICloudBackupStore {
    fn supports(&self, source_kind: BackupSourceKind) -> bool {
        source_kind == BackupSourceKind::ICloud
    }

    fn plan_restore(&self, request: &RestoreBackupRequest) -> Result<RecoveryPlan, AppError> {
        if !self.supports(request.source_kind) {
            return Err(blocked("iCloud backup store only supports icloud restores"));
        }
        let (loaded, files) = self.load_and_expand(&request.backup_id)?;
        self.plan_from_loaded(&request.backup_id, &loaded, &files)
    }

    fn expand_restore(&self, plan: &RecoveryPlan) -> Result<Vec<RestoreFile>, AppError> {
        let (_, files) = self.load_and_expand(&plan.backup_id)?;
        Ok(files)
    }

    fn validate_restore(&self, plan: &RecoveryPlan, files: &[RestoreFile]) -> Result<(), AppError> {
        let (_, expected) = self.load_and_expand(&plan.backup_id)?;
        if expected.len() != files.len()
            || expected.iter().zip(files).any(|(left, right)| {
                left.target != right.target
                    || left.bytes != right.bytes
                    || left.sensitive != right.sensitive
            })
        {
            return Err(integrity(
                "restore files do not match the verified iCloud backup",
            ));
        }
        Ok(())
    }
}

fn map_icloud_target(paths: &AppPaths, key: &str) -> Option<(PathBuf, bool)> {
    let target = match key {
        "config.yaml" | "config_path" => (paths.config_path(), false),
        "data/local_overrides.yaml" | "local_overrides.yaml" | "local_overrides_path" => {
            (paths.local_overrides_path(), false)
        }
        "data/discovered_tools.yaml" | "discovered_tools.yaml" | "discovered_tools_path" => {
            (paths.discovered_tools_path(), false)
        }
        "data/git_sources.yaml" | "git_sources.yaml" | "git_sources_path" => {
            (paths.git_sources_path(), false)
        }
        "data/market_sources.yaml" | "market_sources.yaml" | "market_sources_path" => {
            (paths.market_sources_path(), false)
        }
        "data/github_token" | "github_token" | "github_token_path" => {
            (paths.github_token_path(), true)
        }
        _ => return None,
    };
    Some(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_name_derivation_handles_timestamps_and_manual_names() {
        assert_eq!(
            derive_workspace_skill_name("alpha-20261222-040000.123456-0001"),
            "alpha"
        );
        assert_eq!(
            derive_workspace_skill_name("team-skill-20261222-040000.123456-0001"),
            "team-skill"
        );
        assert_eq!(derive_workspace_skill_name("manual-backup"), "manual");
    }

    #[test]
    fn config_backup_id_paths_are_rejected() {
        assert!(split_backup_id("../escape").is_err());
        assert!(split_backup_id("a/b/c").is_err());
        assert!(split_backup_id("").is_err());
    }
}
