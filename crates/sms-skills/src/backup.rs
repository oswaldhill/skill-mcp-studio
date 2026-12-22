use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sms_contracts::backup::{BackupSource, BackupSourceDescriptor};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use walkdir::WalkDir;

pub const DEFAULT_BACKUP_KEEP: usize = 1;

static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillOperationStep {
    pub step: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillOperationResult {
    pub status: String,
    pub message: String,
    pub path: String,
    pub backup: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SkillOperationStep>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeBackupResult {
    pub status: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupPruneResult {
    pub status: String,
    pub skills: usize,
    pub kept: usize,
    pub removed: usize,
    pub freed: u64,
    pub names: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeBackupStats {
    pub skills: usize,
    pub snapshots: usize,
    pub duplicates: usize,
    pub bytes: u64,
    pub root: String,
    pub keep: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeBackupEntry {
    pub path: String,
    pub name: String,
    pub mtime: Option<DateTime<Utc>>,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeRestoreResult {
    pub ok: bool,
    pub restored_from: String,
    pub previous_saved_at: Option<String>,
    pub reason: Option<String>,
}

fn operation_error(message: impl Into<String>) -> SkillOperationResult {
    SkillOperationResult {
        status: "error".to_string(),
        message: message.into(),
        path: String::new(),
        backup: String::new(),
        steps: Vec::new(),
    }
}

fn valid_skill_name(skill: &str) -> bool {
    !skill.is_empty()
        && !matches!(skill, "." | "..")
        && !skill.contains('/')
        && !skill.contains('\\')
}

fn stamp() -> String {
    let sequence = BACKUP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}-{:04}",
        Utc::now().format("%Y%m%d-%H%M%S%.6f"),
        sequence % 10000
    )
}

fn unique_path(base: &Path) -> PathBuf {
    if !base.exists() {
        return base.to_path_buf();
    }
    let name = base
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("backup");
    let parent = base.parent().unwrap_or_else(|| Path::new("."));
    for index in 1..10000 {
        let candidate = parent.join(format!("{name}-{index}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!("{name}-{}", uuid::Uuid::new_v4().simple()))
}

pub fn copy_tree(source: &Path, destination: &Path) -> std::io::Result<()> {
    if !source.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "source directory does not exist",
        ));
    }
    fs::create_dir_all(destination)?;
    for entry in WalkDir::new(source).follow_links(false).min_depth(1) {
        let entry = entry.map_err(|error| std::io::Error::other(error.to_string()))?;
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let target = destination.join(relative);
        let file_type = entry.file_type();
        if file_type.is_dir() {
            fs::create_dir_all(&target)?;
        } else if file_type.is_symlink() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let link_target = fs::read_link(entry.path())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(&link_target, &target)?;
            #[cfg(windows)]
            {
                if fs::metadata(entry.path())
                    .map(|meta| meta.is_dir())
                    .unwrap_or(false)
                {
                    std::os::windows::fs::symlink_dir(&link_target, &target)?;
                } else {
                    std::os::windows::fs::symlink_file(&link_target, &target)?;
                }
            }
        } else if file_type.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

pub fn backup_workspace_skill(
    unified_dir: &Path,
    skill: &str,
    dry_run: bool,
) -> SkillOperationResult {
    if !valid_skill_name(skill) {
        return operation_error(format!("非法 skill 名：{skill:?}"));
    }
    let source = unified_dir.join(skill);
    if !source.is_dir() {
        return operation_error(format!("未找到 skill 目录：{}", source.display()));
    }
    let backup = unified_dir
        .join("_backup")
        .join(format!("{skill}-{}", stamp()));
    let backup = unique_path(&backup);
    if dry_run {
        return SkillOperationResult {
            status: "dry-run".to_string(),
            message: format!("将备份 {skill} → {}", backup.display()),
            path: source.to_string_lossy().into_owned(),
            backup: backup.to_string_lossy().into_owned(),
            steps: Vec::new(),
        };
    }
    match copy_tree(&source, &backup) {
        Ok(()) => SkillOperationResult {
            status: "ok".to_string(),
            message: format!("已备份 {skill}"),
            path: source.to_string_lossy().into_owned(),
            backup: backup.to_string_lossy().into_owned(),
            steps: Vec::new(),
        },
        Err(error) => operation_error(format!("备份失败：{error}")),
    }
}

pub fn export_workspace_skill(
    unified_dir: &Path,
    skill: &str,
    dry_run: bool,
) -> SkillOperationResult {
    if !valid_skill_name(skill) {
        return operation_error(format!("非法 skill 名：{skill:?}"));
    }
    let source = unified_dir.join(skill);
    if !source.is_dir() {
        return operation_error(format!("未找到 skill 目录：{}", source.display()));
    }
    let backup_root = unified_dir.join("_backup");
    let zip_path = unique_path(&backup_root.join(format!("{skill}-{}.zip", stamp())));
    if dry_run {
        return SkillOperationResult {
            status: "dry-run".to_string(),
            message: format!("将导出 {skill} → {}", zip_path.display()),
            path: zip_path.to_string_lossy().into_owned(),
            backup: String::new(),
            steps: Vec::new(),
        };
    }
    let result = (|| -> Result<(), AppError> {
        fs::create_dir_all(&backup_root).map_err(|error| {
            AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
        })?;
        let file = fs::File::create(&zip_path).map_err(|error| {
            AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
        })?;
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for entry in WalkDir::new(&source)
            .follow_links(false)
            .min_depth(1)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !(entry.file_type().is_dir()
                        && entry.file_name().to_string_lossy().starts_with('.'))
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let relative = entry
                .path()
                .strip_prefix(&source)
                .map_err(|error| AppError::new(ErrorCode::ConfigError, error.to_string()))?;
            let archive_name = format!(
                "{}/{}",
                skill,
                relative.to_string_lossy().replace('\\', "/")
            );
            writer.start_file(archive_name, options).map_err(|error| {
                AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
            })?;
            let mut input = fs::File::open(entry.path()).map_err(|error| {
                AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
            })?;
            std::io::copy(&mut input, &mut writer).map_err(|error| {
                AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
            })?;
        }
        writer.finish().map_err(|error| {
            AppError::new(ErrorCode::ExecutionError, format!("导出失败：{error}"))
        })?;
        Ok(())
    })();
    match result {
        Ok(()) => SkillOperationResult {
            status: "ok".to_string(),
            message: format!("已导出 {skill}"),
            path: zip_path.to_string_lossy().into_owned(),
            backup: String::new(),
            steps: Vec::new(),
        },
        Err(error) => operation_error(error.message),
    }
}

pub fn soft_delete_workspace_skill(
    unified_dir: &Path,
    skill: &str,
    dry_run: bool,
) -> SkillOperationResult {
    if !valid_skill_name(skill) {
        return operation_error(format!("非法 skill 名：{skill:?}"));
    }
    let source = unified_dir.join(skill);
    if !source.is_dir() {
        return operation_error(format!("未找到 skill 目录：{}", source.display()));
    }
    let backup = unique_path(
        &unified_dir
            .join("_backup")
            .join(format!("{skill}-{}", stamp())),
    );
    let trash = unique_path(
        &unified_dir
            .join("_trash")
            .join(format!("{skill}-{}", stamp())),
    );
    let steps = vec![
        SkillOperationStep {
            step: "备份".to_string(),
            status: "ok".to_string(),
            message: backup.to_string_lossy().into_owned(),
        },
        SkillOperationStep {
            step: "移入回收".to_string(),
            status: "ok".to_string(),
            message: trash.to_string_lossy().into_owned(),
        },
    ];
    if dry_run {
        return SkillOperationResult {
            status: "dry-run".to_string(),
            message: format!("将软删除 {skill}"),
            path: trash.to_string_lossy().into_owned(),
            backup: backup.to_string_lossy().into_owned(),
            steps,
        };
    }
    if let Err(error) = copy_tree(&source, &backup) {
        return operation_error(format!("软删除失败：{error}"));
    }
    if let Some(parent) = trash.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            return operation_error(format!("软删除失败：{error}"));
        }
    }
    if let Err(error) = fs::rename(&source, &trash) {
        return operation_error(format!("软删除失败：{error}"));
    }
    SkillOperationResult {
        status: "ok".to_string(),
        message: format!("已软删除 {skill}"),
        path: trash.to_string_lossy().into_owned(),
        backup: backup.to_string_lossy().into_owned(),
        steps,
    }
}

pub fn rename_workspace_skill_meta(
    unified_dir: &Path,
    skill: &str,
    new_name: Option<&str>,
    new_description: Option<&str>,
    dry_run: bool,
) -> SkillOperationResult {
    if !valid_skill_name(skill) {
        return operation_error(format!("非法 skill 名：{skill:?}"));
    }
    let markdown = unified_dir.join(skill).join("SKILL.md");
    if !markdown.is_file() {
        return operation_error(format!("未找到 SKILL.md：{}", markdown.display()));
    }
    match crate::frontmatter::update_frontmatter_metadata(
        &markdown,
        new_name,
        new_description,
        dry_run,
    ) {
        Ok(update) => SkillOperationResult {
            status: update.status,
            message: update.message,
            path: update.path,
            backup: update.backup.unwrap_or_default(),
            steps: Vec::new(),
        },
        Err(error) => operation_error(error.message),
    }
}

pub fn tree_hash(root: &Path) -> std::io::Result<String> {
    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file() || entry.file_type().is_symlink())
        .map(|entry| entry.path().to_path_buf())
        .collect();
    files.sort_by(|left, right| {
        left.strip_prefix(root)
            .unwrap_or(left)
            .cmp(right.strip_prefix(root).unwrap_or(right))
    });
    let mut hasher = Sha256::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(&path);
        hasher.update(relative.to_string_lossy().replace('\\', "/").as_bytes());
        hasher.update(b"\0");
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)?;
            hasher.update(b"symlink:");
            hasher.update(target.to_string_lossy().as_bytes());
        } else {
            let mut file = fs::File::open(&path)?;
            let mut buffer = [0u8; 8192];
            loop {
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
            }
        }
        hasher.update(b"\0");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn directory_size(root: &Path) -> u64 {
    WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .sum()
}

fn backup_dirs(root: &Path, name: &str) -> Vec<PathBuf> {
    let skill_root = root.join(name);
    let Ok(entries) = fs::read_dir(skill_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    dirs
}

fn prune_skill_dir(skill_root: &Path, keep: usize, dry_run: bool) -> (usize, usize, u64) {
    let Ok(entries) = fs::read_dir(skill_root) else {
        return (0, 0, 0);
    };
    let mut snaps: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    snaps.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
    let mut seen = BTreeSet::new();
    let mut kept = 0usize;
    let mut removed = 0usize;
    let mut freed = 0u64;
    for snapshot in snaps {
        let Ok(hash) = tree_hash(&snapshot) else {
            continue;
        };
        let duplicate = seen.contains(&hash);
        let over = kept >= keep;
        if duplicate || over {
            let size = directory_size(&snapshot);
            if !dry_run && fs::remove_dir_all(&snapshot).is_err() {
                continue;
            }
            removed += 1;
            freed += size;
            continue;
        }
        seen.insert(hash);
        kept += 1;
    }
    (kept, removed, freed)
}

pub fn upgrade_backup_skill(
    paths: &AppPaths,
    skills_dir: &Path,
    name: &str,
    keep: usize,
) -> UpgradeBackupResult {
    if !valid_skill_name(name) {
        return UpgradeBackupResult {
            status: "failed".to_string(),
            path: String::new(),
            reason: "非法技能名".to_string(),
        };
    }
    let source = skills_dir.join(name);
    if !source.is_dir() {
        return UpgradeBackupResult {
            status: "failed".to_string(),
            path: String::new(),
            reason: "技能目录不存在".to_string(),
        };
    }
    let root = paths.skill_upgrade_backups_dir();
    let existing = backup_dirs(&root, name);
    if let Some(latest) = existing.first() {
        if tree_hash(latest).ok() == tree_hash(&source).ok() {
            return UpgradeBackupResult {
                status: "skipped".to_string(),
                path: latest.to_string_lossy().into_owned(),
                reason: "与最近一份备份内容相同，跳过重复备份".to_string(),
            };
        }
    }
    let dest = unique_path(&root.join(name).join(stamp()));
    if let Some(parent) = dest.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            return UpgradeBackupResult {
                status: "failed".to_string(),
                path: String::new(),
                reason: format!("备份失败：{error}"),
            };
        }
    }
    if let Err(error) = copy_tree(&source, &dest) {
        return UpgradeBackupResult {
            status: "failed".to_string(),
            path: String::new(),
            reason: format!("备份失败：{error}"),
        };
    }
    let (_, removed, _) = prune_skill_dir(dest.parent().unwrap_or(&root), keep, false);
    UpgradeBackupResult {
        status: "ok".to_string(),
        path: dest.to_string_lossy().into_owned(),
        reason: if removed > 0 {
            format!("已清理 {removed} 份旧备份（超过每技能 {keep} 份上限或内容重复）")
        } else {
            String::new()
        },
    }
}

pub fn prune_upgrade_backups(paths: &AppPaths, keep: usize, dry_run: bool) -> BackupPruneResult {
    let root = paths.skill_upgrade_backups_dir();
    let mut stats = BackupPruneResult {
        status: "nothing-to-prune".to_string(),
        skills: 0,
        kept: 0,
        removed: 0,
        freed: 0,
        names: Vec::new(),
        message: String::new(),
    };
    if !root.is_dir() {
        stats.message = "没有升级备份目录（还没发生过升级）".to_string();
        return stats;
    }
    let Ok(entries) = fs::read_dir(&root) else {
        stats.message = "无法读取升级备份目录".to_string();
        return stats;
    };
    let mut skill_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    skill_dirs.sort();
    for skill_dir in skill_dirs {
        let has_snapshots = fs::read_dir(&skill_dir)
            .map(|entries| entries.flatten().any(|entry| entry.path().is_dir()))
            .unwrap_or(false);
        if !has_snapshots {
            continue;
        }
        stats.skills += 1;
        let (kept, removed, freed) = prune_skill_dir(&skill_dir, keep, dry_run);
        stats.kept += kept;
        stats.removed += removed;
        stats.freed += freed;
        if removed > 0 {
            if let Some(name) = skill_dir.file_name().and_then(|name| name.to_str()) {
                stats.names.push(name.to_string());
            }
        }
    }
    if stats.removed == 0 {
        stats.message = format!("备份已是最简（无重复、未超过每技能 {keep} 份上限）");
        return stats;
    }
    stats.status = if dry_run { "dry-run" } else { "ok" }.to_string();
    let freed_mb = stats.freed as f64 / 1024.0 / 1024.0;
    let action = if dry_run { "将删除" } else { "已删除" };
    stats.message = format!(
        "{action} {} 份重复/超限备份（保留 {} 份，涉及 {} 个技能），释放约 {freed_mb:.1} MB",
        stats.removed,
        stats.kept,
        stats.names.len()
    );
    stats
}

pub fn upgrade_backup_stats(paths: &AppPaths, keep: usize) -> UpgradeBackupStats {
    let root = paths.skill_upgrade_backups_dir();
    let mut stats = UpgradeBackupStats {
        skills: 0,
        snapshots: 0,
        duplicates: 0,
        bytes: 0,
        root: root.to_string_lossy().into_owned(),
        keep,
    };
    let Ok(entries) = fs::read_dir(&root) else {
        return stats;
    };
    let mut skill_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    skill_dirs.sort();
    for skill_dir in skill_dirs {
        let Ok(snap_entries) = fs::read_dir(&skill_dir) else {
            continue;
        };
        let mut snaps: Vec<PathBuf> = snap_entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .collect();
        if snaps.is_empty() {
            continue;
        }
        snaps.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
        stats.skills += 1;
        stats.snapshots += snaps.len();
        let mut seen = BTreeSet::new();
        let mut kept = 0usize;
        for snapshot in snaps {
            stats.bytes += directory_size(&snapshot);
            let Ok(hash) = tree_hash(&snapshot) else {
                continue;
            };
            if seen.contains(&hash) || kept >= keep {
                stats.duplicates += 1;
            } else {
                seen.insert(hash);
                kept += 1;
            }
        }
    }
    stats
}

pub fn list_upgrade_backups(paths: &AppPaths, name: &str) -> Vec<UpgradeBackupEntry> {
    let root = paths.skill_upgrade_backups_dir();
    backup_dirs(&root, name)
        .into_iter()
        .map(|path| {
            let metadata = fs::metadata(&path).ok();
            UpgradeBackupEntry {
                path: path.to_string_lossy().into_owned(),
                name: path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_string(),
                mtime: metadata
                    .and_then(|metadata| metadata.modified().ok())
                    .map(DateTime::<Utc>::from),
                size: directory_size(&path),
            }
        })
        .collect()
}

pub fn restore_upgrade_backup(
    paths: &AppPaths,
    skills_dir: &Path,
    name: &str,
    backup_path: &Path,
    dry_run: bool,
) -> UpgradeRestoreResult {
    if !valid_skill_name(name) {
        return UpgradeRestoreResult {
            ok: false,
            restored_from: String::new(),
            previous_saved_at: None,
            reason: Some("非法技能名".to_string()),
        };
    }
    if !backup_path.is_dir() {
        return UpgradeRestoreResult {
            ok: false,
            restored_from: String::new(),
            previous_saved_at: None,
            reason: Some("备份路径不存在".to_string()),
        };
    }
    let root = paths.skill_upgrade_backups_dir();
    let root_real = fs::canonicalize(&root).unwrap_or(root.clone());
    let backup_real = fs::canonicalize(backup_path).unwrap_or_else(|_| backup_path.to_path_buf());
    if !backup_real.starts_with(root_real.join(name)) {
        return UpgradeRestoreResult {
            ok: false,
            restored_from: String::new(),
            previous_saved_at: None,
            reason: Some("备份路径不在受管备份目录内".to_string()),
        };
    }
    if dry_run {
        return UpgradeRestoreResult {
            ok: true,
            restored_from: backup_real.to_string_lossy().into_owned(),
            previous_saved_at: None,
            reason: None,
        };
    }
    let dest = skills_dir.join(name);
    let safety = if dest.is_dir() {
        let safety = unique_path(
            &skills_dir
                .join("_backup")
                .join(format!("{name}-before-restore-{}", stamp())),
        );
        if let Some(parent) = safety.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                return UpgradeRestoreResult {
                    ok: false,
                    restored_from: String::new(),
                    previous_saved_at: None,
                    reason: Some(format!("暂存当前版本失败：{error}")),
                };
            }
        }
        if let Err(error) = fs::rename(&dest, &safety) {
            return UpgradeRestoreResult {
                ok: false,
                restored_from: String::new(),
                previous_saved_at: None,
                reason: Some(format!("暂存当前版本失败：{error}")),
            };
        }
        Some(safety)
    } else {
        None
    };
    let staging = unique_path(&skills_dir.join(format!(".skill-restore-{}", stamp())));
    let restore_result =
        copy_tree(&backup_real, &staging).and_then(|_| fs::rename(&staging, &dest));
    if let Err(error) = restore_result {
        let _ = fs::remove_dir_all(&staging);
        if let Some(safety) = &safety {
            let _ = fs::rename(safety, &dest);
        }
        return UpgradeRestoreResult {
            ok: false,
            restored_from: String::new(),
            previous_saved_at: safety
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            reason: Some(format!("覆盖失败：{error}")),
        };
    }
    UpgradeRestoreResult {
        ok: true,
        restored_from: backup_real.to_string_lossy().into_owned(),
        previous_saved_at: safety.map(|path| path.to_string_lossy().into_owned()),
        reason: None,
    }
}

pub struct SkillBackupSource {
    paths: AppPaths,
}

impl SkillBackupSource {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths }
    }
}

impl BackupSource for SkillBackupSource {
    fn describe(&self) -> Vec<BackupSourceDescriptor> {
        vec![
            BackupSourceDescriptor {
                cloud_allowed: false,
                contains_secrets: false,
                cross_device_restore: true,
                id: "skill_backups".to_string(),
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: "技能升级备份".to_string(),
                path: self
                    .paths
                    .skill_upgrade_backups_dir()
                    .to_string_lossy()
                    .into_owned(),
                restore_kind: "skill_backup".to_string(),
                retention: format!("per-skill keep {DEFAULT_BACKUP_KEEP}"),
                scope: "skill_backups".to_string(),
                sensitive: false,
            },
            BackupSourceDescriptor {
                cloud_allowed: false,
                contains_secrets: false,
                cross_device_restore: true,
                id: "skill_workspace".to_string(),
                included_in_sync: false,
                key_location: "local_filesystem".to_string(),
                label: "技能工作区备份".to_string(),
                path: "<unified>/_backup".to_string(),
                restore_kind: "skill_workspace".to_string(),
                retention: "manual".to_string(),
                scope: "skill_workspace".to_string(),
                sensitive: false,
            },
        ]
    }
}
