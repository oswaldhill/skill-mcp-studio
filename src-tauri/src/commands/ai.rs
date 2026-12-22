//! Typed AI configuration, permission, conversation and tool commands.

use sms_contracts::*;
use tauri::{State, WebviewWindow};

use crate::app_state::AppState;

#[tauri::command]
pub fn add_ai_turn_extra(
    state: State<'_, AppState>,
    request: AiTurnExtraRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().add_ai_turn_extra(&request)
}

#[tauri::command]
pub fn ai_vote(
    state: State<'_, AppState>,
    request: AiVoteRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().ai_vote(&request)
}

#[tauri::command]
pub async fn ai_advise(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: AiRunRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.ai_advise(request).await
}

#[tauri::command]
pub async fn ai_feedback(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: AiFeedbackRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.ai_feedback(request).await
}

#[tauri::command]
pub async fn ai_organize(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: AiRunRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.ai_organize(request).await
}

#[tauri::command]
pub fn clear_ai_history(
    state: State<'_, AppState>,
    request: ClearAiHistoryRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().clear_ai_history(&request)
}

#[tauri::command]
pub async fn confirm_ai_egress(
    state: State<'_, AppState>,
    request: ConfirmAiEgressRequest,
) -> Result<AiRemoteOutcome, AppError> {
    let services = state.services_arc();
    services.confirm_ai_egress(request).await
}

#[tauri::command]
pub fn confirm_ai_tool(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: ConfirmAiToolRequest,
) -> Result<ToolRunAccepted, AppError> {
    let caller = state.ai_caller(window.label());
    state.services().confirm_ai_tool(request, &caller)
}

#[tauri::command]
pub fn get_ai_images(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<AiImagesView, AppError> {
    state.services().list_ai_images()
}

#[tauri::command]
pub async fn get_ai_inventory(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<AdvisorInventory, AppError> {
    let services = state.services_arc();
    services.get_ai_inventory().await
}

#[tauri::command]
pub async fn get_ai_model_spec(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: GetAiModelSpecRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.get_ai_model_spec(request).await
}

#[tauri::command]
pub fn get_ai_prefs(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<AiPrefs, AppError> {
    state.services().get_ai_prefs()
}

#[tauri::command]
pub fn get_ai_status(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<AiStatus, AppError> {
    state.services().get_ai_status()
}

#[tauri::command]
pub fn get_ai_stream(
    state: State<'_, AppState>,
    request: GetAiStreamRequest,
) -> Result<AiStreamChunk, AppError> {
    state.services().get_ai_stream(&request)
}

#[tauri::command]
pub fn get_ai_tool_run(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: GetAiToolRunRequest,
) -> Result<AiToolRunStatus, AppError> {
    let caller = state.ai_caller(window.label());
    state.services().get_ai_tool_run(&request, &caller)
}

#[tauri::command]
pub fn get_ai_tools(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<AiToolsView, AppError> {
    Ok(state.services().get_ai_tools())
}

#[tauri::command]
pub async fn list_ai_models(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: GetAiModelsRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.list_ai_models(request).await
}

#[tauri::command]
pub async fn probe_ai_model(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: AiModelProbeRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.probe_ai_model(request).await
}

#[tauri::command]
pub fn reset_ai_prefs(
    state: State<'_, AppState>,
    request: ResetAiPrefsRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().reset_ai_prefs(&request)
}

#[tauri::command]
pub fn save_ai_prefs(
    state: State<'_, AppState>,
    request: SaveAiPrefsRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().save_ai_prefs(&request)
}

#[tauri::command]
pub async fn send_ai_message(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: SendAiMessageRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), Some(&request.session_id));
    let services = state.services_arc();
    services.send_ai_message(request).await
}

#[tauri::command]
pub fn set_ai_config(
    state: State<'_, AppState>,
    request: SetAiConfigRequest,
) -> Result<AiStatus, AppError> {
    state.services().set_ai_config(&request)
}

#[tauri::command]
pub fn set_ai_permissions(
    state: State<'_, AppState>,
    request: SetAiPermissionsRequest,
) -> Result<AiStatus, AppError> {
    state.services().set_ai_permissions(&request)
}

#[tauri::command]
pub async fn test_ai_connection(
    state: State<'_, AppState>,
    window: WebviewWindow,
    request: AiTestRequest,
) -> Result<AiRemoteOutcome, AppError> {
    state.remember_ai_session(window.label(), request.session_id.as_deref());
    let services = state.services_arc();
    services.test_ai_connection(request).await
}
