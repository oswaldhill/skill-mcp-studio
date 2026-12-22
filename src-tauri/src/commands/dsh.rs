//! Typed DSH plugin, market and profile commands.

use sms_contracts::*;
use sms_foundation::CancellationToken;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn delete_dsh_profile(
    state: State<'_, AppState>,
    request: DeleteProfileRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().delete_dsh_profile(&request)
}

#[tauri::command]
pub async fn get_dsh_market(
    state: State<'_, AppState>,
    request: DshMarketRequest,
) -> Result<DshMarketResult, AppError> {
    let services = state.services_arc();
    services
        .get_dsh_market(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub fn get_dsh_plugins(
    state: State<'_, AppState>,
    request: DshListRequest,
) -> Result<DshPluginsReport, AppError> {
    state.services().get_dsh_plugins(&request)
}

#[tauri::command]
pub async fn install_dsh_plugin(
    state: State<'_, AppState>,
    request: InstallDshRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services
        .install_dsh_plugin(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub fn preview_delete_dsh_profile(
    state: State<'_, AppState>,
    request: ProfileRequest,
) -> Result<ProfileDeletePreview, AppError> {
    state.services().preview_delete_dsh_profile(&request)
}

#[tauri::command]
pub async fn uninstall_dsh_plugin(
    state: State<'_, AppState>,
    request: UninstallDshRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services
        .uninstall_dsh_plugin(&request, CancellationToken::new())
        .await
}
