use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sms_contracts::{
    AppError, DeleteProfileRequest, ErrorCode, OperationReceipt, OperationTargetReceipt,
    ProfileDeletePreview, ReceiptStatus, RecoveryHint, RecoveryKind, Sensitivity,
    VerificationState,
};
use sms_foundation::paths::is_link_like;
use sms_foundation::permissions::sync_parent_dir;
use sms_foundation::{Clock, FileLock};
use uuid::Uuid;

use crate::backup::{profile_file_count, DshBackupStore};
use crate::plugins::{
    is_protected_profile, scan_profile, DshPaths, CORDIS_PATCH_FILE, NON_PROFILE_DIRS,
};

pub fn validate_profile_name(name: &str) -> Result<(), AppError> {
    if name.is_empty() || name.len() > 128 || name != name.trim() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "DSH profile name must be a non-empty single path segment",
        ));
    }
    if name == "."
        || name == ".."
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains(':')
        || name.chars().any(char::is_control)
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH profile name cannot contain path traversal or separators",
        ));
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(component)), None) if component == name => Ok(()),
        _ => Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH profile name must be exactly one normal path component",
        )),
    }
}

fn ensure_profiles_root(paths: &DshPaths) -> Result<(), AppError> {
    let root = paths.profiles_dir();
    let metadata = fs::symlink_metadata(root).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "DSH profiles directory does not exist",
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH profiles directory is not a regular directory",
        ));
    }
    Ok(())
}

fn profile_directory(paths: &DshPaths, name: &str) -> Result<PathBuf, AppError> {
    ensure_profiles_root(paths)?;
    let directory = paths.profile_dir(name)?;
    let metadata = fs::symlink_metadata(&directory).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "requested DSH profile does not exist",
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "requested DSH profile is not a regular directory",
        ));
    }
    Ok(directory)
}

fn visible_profile_names(paths: &DshPaths) -> Vec<String> {
    let Ok(entries) = fs::read_dir(paths.profiles_dir()) else {
        return Vec::new();
    };
    let mut names = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || NON_PROFILE_DIRS.contains(&name.as_str()) {
                return None;
            }
            let metadata = fs::symlink_metadata(entry.path()).ok()?;
            (metadata.is_dir() && !is_link_like(&metadata)).then_some(name)
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn manifest_is_readable_for_delete(profile_dir: &Path) -> bool {
    let package = profile_dir.join("package.json");
    match fs::symlink_metadata(&package) {
        Ok(metadata) if is_link_like(&metadata) || !metadata.is_file() => false,
        Ok(_) => fs::read(&package)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .is_some_and(|value| value.is_object()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

pub fn preview_delete_dsh_profile(
    paths: &DshPaths,
    name: &str,
) -> Result<ProfileDeletePreview, AppError> {
    // These restrictions preserve v0.60 delete_dsh_profile behavior. They are
    // intentionally scoped to profile deletion and are not reused by plugin
    // uninstall or by the independent built-in-profile restore guard.
    validate_profile_name(name)?;
    match ensure_profiles_root(paths) {
        Ok(()) => {}
        Err(error) if error.code == ErrorCode::InvalidArgument => {
            return Ok(ProfileDeletePreview {
                allowed: false,
                backup_required: false,
                name: name.to_string(),
                plugin_count: 0,
                reason: "profile 不存在 (profile does not exist)".to_string(),
            });
        }
        Err(error) => return Err(error),
    }
    let directory = paths.profiles_dir().join(name);
    let metadata = match fs::symlink_metadata(&directory) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProfileDeletePreview {
                allowed: false,
                backup_required: false,
                name: name.to_string(),
                plugin_count: 0,
                reason: "profile 不存在 (profile does not exist)".to_string(),
            });
        }
        Err(_) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect DSH profile",
            ));
        }
    };
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "requested DSH profile is not a regular directory",
        ));
    }

    let manifest_ok = manifest_is_readable_for_delete(&directory);
    let plugin_count = if manifest_ok {
        scan_profile(&directory).plugin_count
    } else {
        0
    };
    let backup_file_count = profile_file_count(&directory);
    let mut reasons = Vec::new();
    if !manifest_ok {
        reasons.push(
            "无法统计该 profile 的插件数，为安全起见不允许删除 (cannot verify profile manifest)"
                .to_string(),
        );
    }
    match backup_file_count {
        Ok(0) => reasons.push(
            "profile 目录为空（没有可备份文件），不允许删除 (profile has no files to back up)"
                .to_string(),
        ),
        Ok(_) => {}
        Err(error) => reasons.push(format!(
            "无法备份该 profile，不允许删除 (profile cannot be backed up safely)：{}",
            error.message
        )),
    }
    if is_protected_profile(name) {
        reasons.push(format!(
            "「{name}」是受保护的内置 profile (protected built-in profile)，不允许删除"
        ));
    }
    if manifest_ok && plugin_count > 0 {
        reasons.push(format!(
            "该 profile 含 {plugin_count} 个插件，请先卸载插件 (uninstall plugins first)，再删除 profile"
        ));
    }
    if visible_profile_names(paths).len() <= 1 {
        reasons.push("这是最后一个 profile (last profile)，不允许删除".to_string());
    }

    let allowed = reasons.is_empty();
    Ok(ProfileDeletePreview {
        allowed,
        backup_required: true,
        name: name.to_string(),
        plugin_count,
        reason: reasons.join("；"),
    })
}

fn new_receipt(
    name: &str,
    status: ReceiptStatus,
    verification: VerificationState,
    changed: Vec<String>,
    sensitivity: Sensitivity,
    receipt_time: DateTime<Utc>,
) -> OperationReceipt {
    OperationReceipt {
        action: "delete_dsh_profile".to_string(),
        backup: None,
        changed,
        id: Uuid::new_v4().to_string(),
        items: Vec::new(),
        occurred_at: receipt_time,
        recovery: None,
        sensitivity,
        status,
        targets: vec![format!("dsh_profile:{name}")],
        verification,
    }
}

fn delete_plan_receipt(
    name: &str,
    sensitivity: Sensitivity,
    receipt_time: DateTime<Utc>,
) -> OperationReceipt {
    let target = format!("dsh_profile:{name}");
    let mut receipt = new_receipt(
        name,
        ReceiptStatus::Planned,
        VerificationState::Planned,
        Vec::new(),
        sensitivity,
        receipt_time,
    );
    receipt.items.push(OperationTargetReceipt {
        backup: None,
        changed: false,
        error: None,
        recovery: None,
        status: ReceiptStatus::Planned,
        target,
        verification: VerificationState::Planned,
    });
    receipt
}

fn delete_result_receipt(
    name: &str,
    backup: &crate::backup::ProfileBackup,
    status: ReceiptStatus,
    verification: VerificationState,
    changed: Vec<String>,
    error: Option<AppError>,
    receipt_time: DateTime<Utc>,
) -> OperationReceipt {
    let target = format!("dsh_profile:{name}");
    let recovery = RecoveryHint {
        clients: Vec::new(),
        kind: RecoveryKind::RestoreBackup,
        message: Some(format!(
            "restore_backup(source_kind=dsh_profile, backup_id={})",
            backup.backup_id
        )),
        path: Some(backup.record.path.clone()),
        skill: Some(name.to_string()),
    };
    let mut receipt = new_receipt(
        name,
        status,
        verification,
        changed.clone(),
        backup.sensitivity,
        receipt_time,
    );
    receipt.backup = Some(backup.record.clone());
    receipt.recovery = Some(recovery.clone());
    receipt.items.push(OperationTargetReceipt {
        backup: Some(backup.record.clone()),
        changed: !changed.is_empty(),
        error,
        recovery: Some(recovery),
        status,
        target,
        verification,
    });
    receipt
}

pub fn delete_dsh_profile(
    paths: &DshPaths,
    request: &DeleteProfileRequest,
    clock: &dyn Clock,
) -> Result<OperationReceipt, AppError> {
    validate_profile_name(&request.name)?;
    if request.confirm_name != request.name {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "confirmation name does not match profile name (二次确认不匹配)",
        ));
    }
    let preview = preview_delete_dsh_profile(paths, &request.name)?;
    if !preview.allowed {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            if preview.reason.is_empty() {
                "DSH profile cannot be deleted".to_string()
            } else {
                preview.reason
            },
        ));
    }

    let receipt_time = clock.now();
    let profile_dir = profile_directory(paths, &request.name)?;
    let planned_sensitivity = if fs::symlink_metadata(profile_dir.join(CORDIS_PATCH_FILE)).is_ok() {
        Sensitivity::Secret
    } else {
        Sensitivity::Internal
    };
    if request.dry_run {
        return Ok(delete_plan_receipt(
            &request.name,
            planned_sensitivity,
            receipt_time,
        ));
    }

    let backup_dir = paths.backups_dir();
    if let Ok(metadata) = fs::symlink_metadata(backup_dir) {
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH backup directory is not a regular directory",
            ));
        }
    } else {
        fs::create_dir_all(backup_dir).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot create DSH backup directory",
            )
        })?;
    }
    let _lock = FileLock::acquire(&paths.dsh_home().join(".dsh.lock"))?;

    let store = DshBackupStore::new(paths);
    let backup = store.create_profile_backup_locked(&request.name, clock)?;

    match remove_tree(&profile_dir) {
        Ok(()) => {
            if let Err(error) = sync_parent_dir(paths.profiles_dir()) {
                return Ok(delete_result_receipt(
                    &request.name,
                    &backup,
                    ReceiptStatus::Failed,
                    VerificationState::Verified,
                    Vec::new(),
                    Some(error),
                    receipt_time,
                ));
            }
            Ok(delete_result_receipt(
                &request.name,
                &backup,
                ReceiptStatus::Succeeded,
                VerificationState::Verified,
                vec![format!("profile:{}", request.name)],
                None,
                receipt_time,
            ))
        }
        Err(delete_error) => {
            match store.restore_archive_to_directory(&backup.backup_id, &request.name) {
                Ok(()) => Ok(delete_result_receipt(
                    &request.name,
                    &backup,
                    ReceiptStatus::Failed,
                    VerificationState::Verified,
                    Vec::new(),
                    Some(delete_error),
                    receipt_time,
                )),
                Err(rollback_error) => Err(AppError::new(
                    ErrorCode::ExecutionError,
                    "DSH profile deletion failed and rollback also failed",
                )
                .with_detail(rollback_error.message)),
            }
        }
    }
}

pub fn remove_tree(path: &Path) -> Result<(), AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect path for removal: {error}"),
        )
    })?;
    if is_link_like(&metadata) {
        let removal = fs::remove_file(path);
        #[cfg(windows)]
        let removal = removal.or_else(|_| fs::remove_dir(path));
        return removal.map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot remove symlink: {error}"),
            )
        });
    }
    if !metadata.is_dir() {
        return fs::remove_file(path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot remove file: {error}"),
            )
        });
    }
    let mut children = fs::read_dir(path)
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read directory for removal: {error}"),
            )
        })?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot enumerate directory for removal: {error}"),
            )
        })?;
    children.sort();
    for child in children {
        remove_tree(&child)?;
    }
    fs::remove_dir(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot remove directory: {error}"),
        )
    })
}

/// Convenience service used by the shared application layer.
pub struct DshProfileService {
    paths: DshPaths,
    clock: Arc<dyn Clock>,
}

impl DshProfileService {
    pub fn new(paths: DshPaths, clock: Arc<dyn Clock>) -> Self {
        Self { paths, clock }
    }

    pub fn preview_delete(&self, name: &str) -> Result<ProfileDeletePreview, AppError> {
        preview_delete_dsh_profile(&self.paths, name)
    }

    pub fn delete(&self, request: &DeleteProfileRequest) -> Result<OperationReceipt, AppError> {
        delete_dsh_profile(&self.paths, request, self.clock.as_ref())
    }
}
