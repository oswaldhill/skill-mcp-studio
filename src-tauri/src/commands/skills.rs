//! Typed skill management commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn backup_skill(
    state: State<'_, AppState>,
    request: BackupSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().backup_skill(&request)
}

#[tauri::command]
pub fn delete_skill(
    state: State<'_, AppState>,
    request: DeleteSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().delete_skill(&request)
}

#[tauri::command]
pub fn export_skill(
    state: State<'_, AppState>,
    request: ExportSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().export_skill(&request)
}

#[tauri::command]
pub fn fix_skill_links(
    state: State<'_, AppState>,
    request: FixSkillLinksRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().fix_skill_links(&request)
}

#[tauri::command]
pub fn get_merge_advice(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<MergeAdvice, AppError> {
    state.services().get_merge_advice()
}

#[tauri::command]
pub fn get_skill_backup_stats(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SkillBackupStats, AppError> {
    state.services().get_skill_backup_stats()
}

#[tauri::command]
pub fn get_skill_insight(
    state: State<'_, AppState>,
    request: SkillInsightRequest,
) -> Result<SkillInsightReport, AppError> {
    state.services().get_skill_insight(&request)
}

#[tauri::command]
pub fn get_skill_provenance(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SkillProvenance, AppError> {
    state.services().get_skill_provenance()
}

#[tauri::command]
pub fn get_skill_usage(
    state: State<'_, AppState>,
    request: SkillUsageRequest,
) -> Result<UsageReport, AppError> {
    state.services().get_skill_usage(&request)
}

#[tauri::command]
pub fn list_skill_backups(
    state: State<'_, AppState>,
    request: ListSkillBackupsRequest,
) -> Result<SkillBackupList, AppError> {
    state.services().list_skill_backups(&request)
}

#[tauri::command]
pub fn list_skills(
    state: State<'_, AppState>,
    request: ListSkillsRequest,
) -> Result<SkillsView, AppError> {
    state.services().list_skills(&request)
}

#[tauri::command]
pub fn merge_skills(
    state: State<'_, AppState>,
    request: MergeSkillsRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().merge_skills(&request)
}

#[tauri::command]
pub fn migrate_skill_links(
    state: State<'_, AppState>,
    request: MigrateSkillLinksRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().migrate_skill_links(&request)
}

#[tauri::command]
pub fn preview_fix_skill_links(
    state: State<'_, AppState>,
    request: PreviewFixSkillLinksRequest,
) -> Result<SkillFixPreview, AppError> {
    state.services().preview_fix_skill_links(&request)
}

#[tauri::command]
pub fn prune_skill_backups(
    state: State<'_, AppState>,
    request: PruneSkillBackupsRequest,
) -> Result<SkillBackupMaintenance, AppError> {
    state.services().prune_skill_backups(&request)
}

#[tauri::command]
pub fn prune_skill_lock(
    state: State<'_, AppState>,
    request: PruneSkillLockRequest,
) -> Result<SkillLockPruneResult, AppError> {
    state.services().prune_skill_lock(&request)
}

#[tauri::command]
pub fn rename_skill(
    state: State<'_, AppState>,
    request: RenameSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().rename_skill(&request)
}

#[tauri::command]
pub fn restore_skill_backup(
    state: State<'_, AppState>,
    request: RestoreSkillBackupRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().restore_skill_backup(&request)
}

#[tauri::command]
pub fn rollback_skill(
    state: State<'_, AppState>,
    request: RollbackSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().rollback_skill(&request)
}

#[tauri::command]
pub fn toggle_skill(
    state: State<'_, AppState>,
    request: ToggleSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().toggle_skill(&request)
}

#[tauri::command]
pub fn uninstall_skill(
    state: State<'_, AppState>,
    request: UninstallSkillRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().uninstall_skill(&request)
}
