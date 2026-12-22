//! Typed unused-skill cleanup commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn apply_skill_cleanup(
    state: State<'_, AppState>,
    request: ApplyCleanupRequest,
) -> Result<ApplyCleanupResult, AppError> {
    state.services().apply_skill_cleanup(&request)
}

#[tauri::command]
pub fn preview_skill_cleanup(
    state: State<'_, AppState>,
    request: PreviewRequest,
) -> Result<CleanupPreview, AppError> {
    state.services().preview_skill_cleanup(&request)
}

#[tauri::command]
pub fn set_skill_cleanup_snooze(
    state: State<'_, AppState>,
    request: SetSnoozeRequest,
) -> Result<CleanupStateReceipt, AppError> {
    state.services().set_skill_cleanup_snooze(&request)
}
