//! Typed shared-rules and tool-path commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn apply_shared_rules(
    state: State<'_, AppState>,
    request: ApplySharedRulesRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().apply_shared_rules(&request)
}

#[tauri::command]
pub fn audit_shared_rules(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SharedRulesAudit, AppError> {
    state.services().audit_shared_rules()
}

#[tauri::command]
pub fn get_shared_rules(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SharedRulesView, AppError> {
    state.services().get_shared_rules()
}

#[tauri::command]
pub fn list_rules(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<RulesList, AppError> {
    state.services().list_rules()
}

#[tauri::command]
pub fn list_tool_paths(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<ToolPathsView, AppError> {
    state.services().list_tool_paths()
}

#[tauri::command]
pub fn read_rules(
    state: State<'_, AppState>,
    request: ReadRulesRequest,
) -> Result<RuleDocument, AppError> {
    state.services().read_rules(&request)
}

#[tauri::command]
pub fn set_shared_rules(
    state: State<'_, AppState>,
    request: SetSharedRulesRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_shared_rules(&request)
}

#[tauri::command]
pub fn set_tool_path(
    state: State<'_, AppState>,
    request: SetToolPathRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_tool_path(&request)
}

#[tauri::command]
pub fn reset_tool_path(
    state: State<'_, AppState>,
    request: ResetToolPathRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().reset_tool_path(&request)
}

#[tauri::command]
pub fn toggle_shared_rules(
    state: State<'_, AppState>,
    request: ToggleSharedRulesRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().toggle_shared_rules(&request)
}

#[tauri::command]
pub fn write_rules(
    state: State<'_, AppState>,
    request: WriteRulesRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().write_rules(&request)
}
