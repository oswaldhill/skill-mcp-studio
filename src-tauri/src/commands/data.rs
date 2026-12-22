//! Typed backup, recovery, import/export and WebDAV commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

fn make_receipt(
    action: &str,
    targets: Vec<String>,
    status: ReceiptStatus,
    changed: Vec<String>,
    backup: Option<BackupRecord>,
) -> OperationReceipt {
    let verification = match status {
        ReceiptStatus::Planned => VerificationState::Planned,
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Partial | ReceiptStatus::Blocked | ReceiptStatus::Failed => {
            VerificationState::Failed
        }
    };
    let items = targets
        .iter()
        .map(|target| OperationTargetReceipt {
            backup: backup.clone(),
            changed: changed.iter().any(|value| value == target),
            error: None,
            recovery: None,
            status,
            target: target.clone(),
            verification,
        })
        .collect();
    OperationReceipt {
        action: action.to_string(),
        backup,
        changed,
        id: uuid::Uuid::new_v4().to_string(),
        items,
        occurred_at: chrono::Utc::now(),
        recovery: None,
        sensitivity: Sensitivity::Internal,
        status,
        targets,
        verification,
    }
}

#[tauri::command]
pub fn create_backup(
    state: State<'_, AppState>,
    request: CreateBackupRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().create_backup(&request)
}

#[tauri::command]
pub fn export_config_bundle(
    state: State<'_, AppState>,
    request: ExportConfigRequest,
) -> Result<OperationReceipt, AppError> {
    let outcome = state.services().export_config_bundle(&request)?;
    let dry_run = outcome.status == "dry-run";
    let status = if dry_run {
        ReceiptStatus::Planned
    } else {
        ReceiptStatus::Succeeded
    };
    let changed = if dry_run {
        Vec::new()
    } else {
        vec![outcome.path.clone()]
    };
    Ok(make_receipt(
        "export_config_bundle",
        vec![outcome.path],
        status,
        changed,
        outcome.backup,
    ))
}

#[tauri::command]
pub fn get_data_recovery_overview(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<DataRecoveryOverview, AppError> {
    state.services().get_data_recovery_overview()
}

#[tauri::command]
pub fn get_icloud_status(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<ICloudBackupStatus, AppError> {
    Ok(state.services().get_icloud_status())
}

#[tauri::command]
pub fn get_webdav_status(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<WebdavStatus, AppError> {
    state.services().get_webdav_status()
}

#[tauri::command]
pub fn import_config_bundle(
    state: State<'_, AppState>,
    request: ImportConfigRequest,
) -> Result<OperationReceipt, AppError> {
    let outcome = state.services().import_config_bundle(&request)?;
    let backup = outcome.backups.values().next().cloned();
    let mut targets = outcome.changes.clone();
    if targets.is_empty() {
        targets.extend(outcome.backups.keys().cloned());
    }
    let status = if outcome.dry_run {
        ReceiptStatus::Planned
    } else if outcome.changes.is_empty() {
        ReceiptStatus::Unchanged
    } else {
        ReceiptStatus::Succeeded
    };
    let changed = if outcome.dry_run {
        Vec::new()
    } else {
        outcome.changes
    };
    Ok(make_receipt(
        "import_config_bundle",
        targets,
        status,
        changed,
        backup,
    ))
}

#[tauri::command]
pub fn import_legacy_backup_key(
    state: State<'_, AppState>,
    request: LegacyBackupKeyImportRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().import_legacy_backup_key(&request)
}

#[tauri::command]
pub fn list_config_backups(
    state: State<'_, AppState>,
    request: ListConfigBackupsRequest,
) -> Result<ConfigBackupList, AppError> {
    state.services().list_config_backups(&request)
}

#[tauri::command]
pub fn list_operations(
    state: State<'_, AppState>,
    request: ListOperationsRequest,
) -> Result<OperationPage, AppError> {
    state.services().list_operations(&request)
}

#[tauri::command]
pub fn prune_icloud_backups(
    state: State<'_, AppState>,
    request: PruneICloudBackupsRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().prune_icloud_backups(&request)
}

#[tauri::command]
pub fn restore_backup(
    state: State<'_, AppState>,
    request: RestoreBackupRequest,
) -> Result<OperationReceipt, AppError> {
    Ok(state.services().restore_backup(&request)?.receipt)
}

#[tauri::command]
pub fn restore_config_backup(
    state: State<'_, AppState>,
    request: RestoreConfigBackupRequest,
) -> Result<OperationReceipt, AppError> {
    Ok(state.services().restore_config_backup(&request)?.receipt)
}

#[tauri::command]
pub fn set_webdav_credential(
    state: State<'_, AppState>,
    request: SetWebdavCredentialRequest,
) -> Result<WebdavStatus, AppError> {
    state.services().set_webdav_credential(&request)
}

#[tauri::command]
pub fn set_webdav_url(
    state: State<'_, AppState>,
    request: SetWebdavUrlRequest,
) -> Result<WebdavStatus, AppError> {
    state.services().set_webdav_url(&request)
}

#[tauri::command]
pub async fn sync_webdav(
    state: State<'_, AppState>,
    request: SyncWebdavRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.sync_webdav(&request).await
}
