//! Typed settings, discovery, profile and credential-metadata commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub async fn get_external_tool_status(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<ExternalToolsStatus, AppError> {
    let services = state.services_arc();
    services.get_external_tool_status().await
}

#[tauri::command]
pub fn get_github_token_status(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<CredentialMetadata, AppError> {
    Ok(state.services().get_github_token_status())
}

#[tauri::command]
pub fn get_setting(
    state: State<'_, AppState>,
    request: GetSettingRequest,
) -> Result<SettingValue, AppError> {
    state.services().get_setting(&request)
}

#[tauri::command]
pub fn get_settings(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SettingsView, AppError> {
    state.services().get_settings()
}

#[tauri::command]
pub fn set_active_profile(
    state: State<'_, AppState>,
    request: SetActiveProfileRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_active_profile(&request)
}

#[tauri::command]
pub fn set_auto_discover(
    state: State<'_, AppState>,
    request: SetAutoDiscoverRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_auto_discover(&request)
}

#[tauri::command]
pub fn set_github_token(
    state: State<'_, AppState>,
    request: SetGithubTokenRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_github_token(&request)
}

#[tauri::command]
pub fn set_setting(
    state: State<'_, AppState>,
    request: SetSettingRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_setting(&request)
}

#[tauri::command]
pub fn set_skill_usage_auto_refresh(
    state: State<'_, AppState>,
    request: SetSkillUsageAutoRefreshRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_skill_usage_auto_refresh(&request)
}

#[tauri::command]
pub fn set_unified_dir(
    state: State<'_, AppState>,
    request: SetUnifiedDirRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_unified_dir(&request)
}
