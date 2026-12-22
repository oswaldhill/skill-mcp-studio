//! Typed client management commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn add_client(
    state: State<'_, AppState>,
    request: AddClientRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().add_client(&request)
}

#[tauri::command]
pub fn reset_client_path(
    state: State<'_, AppState>,
    request: ResetClientPathRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().reset_client_path(&request)
}

#[tauri::command]
pub fn remove_client(
    state: State<'_, AppState>,
    request: RemoveClientRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_client(&request)
}

#[tauri::command]
pub fn set_client_disabled(
    state: State<'_, AppState>,
    request: SetClientDisabledRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_client_disabled(&request)
}

#[tauri::command]
pub fn set_client_path(
    state: State<'_, AppState>,
    request: SetClientPathRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_client_path(&request)
}

#[tauri::command]
pub fn update_client(
    state: State<'_, AppState>,
    request: UpdateClientRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().update_client(&request)
}
