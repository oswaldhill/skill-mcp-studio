//! Typed MCP endpoint, inventory and fix commands.

use sms_contracts::*;
use sms_foundation::CancellationToken;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn attach_endpoints(
    state: State<'_, AppState>,
    request: AttachRequest,
) -> Result<AttachmentReceipt, AppError> {
    state.services().attach_endpoints(&request)
}

#[tauri::command]
pub fn cleanup_config(
    state: State<'_, AppState>,
    request: CleanupConfigRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().cleanup_config(&request)
}

#[tauri::command]
pub fn fix_mcp(
    state: State<'_, AppState>,
    request: FixRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().fix_mcp(&request)
}

#[tauri::command]
pub fn get_auth_secret_status(
    state: State<'_, AppState>,
    request: AuthStatusRequest,
) -> Result<AuthSecretStatus, AppError> {
    state.services().get_auth_secret_status(&request)
}

#[tauri::command]
pub fn get_mcp_workspace(
    state: State<'_, AppState>,
    request: WorkspaceRequest,
) -> Result<McpWorkspace, AppError> {
    state.services().get_mcp_workspace(&request)
}

#[tauri::command]
pub fn list_endpoints(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<EndpointList, AppError> {
    state.services().list_endpoints()
}

#[tauri::command]
pub fn list_mcp_inventory(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<McpInventory, AppError> {
    state.services().get_mcp_inventory()
}

#[tauri::command]
pub fn remove_endpoint(
    state: State<'_, AppState>,
    request: RemoveEndpointRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_endpoint(&request)
}

#[tauri::command]
pub fn set_endpoint_auth_secret(
    state: State<'_, AppState>,
    request: SetEndpointSecretRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_endpoint_auth_secret(&request)
}

#[tauri::command]
pub async fn test_endpoint(
    state: State<'_, AppState>,
    request: TestEndpointRequest,
) -> Result<EndpointProbeResult, AppError> {
    let services = state.services_arc();
    services
        .test_endpoint(&request, CancellationToken::new(), None)
        .await
}

#[tauri::command]
pub async fn get_mcp_market(
    state: State<'_, AppState>,
    request: McpMarketRequest,
) -> Result<McpMarketPage, AppError> {
    let services = state.services_arc();
    services.get_mcp_market(&request).await
}

#[tauri::command]
pub async fn mcp_market_install(
    state: State<'_, AppState>,
    request: McpMarketInstallRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.mcp_market_install(&request).await
}

#[tauri::command]
pub fn remove_legacy_mcp(
    state: State<'_, AppState>,
    request: RemoveLegacyMcpRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_legacy_mcp(&request)
}

#[tauri::command]
pub fn remove_mcp_class(
    state: State<'_, AppState>,
    request: RemoveMcpClassRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_mcp_class(&request)
}

#[tauri::command]
pub fn remove_mcp_entry(
    state: State<'_, AppState>,
    request: RemoveMcpEntryRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_mcp_entry(&request)
}

#[tauri::command]
pub fn update_endpoint(
    state: State<'_, AppState>,
    request: UpdateEndpointRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().update_endpoint(&request)
}

#[tauri::command]
pub fn upsert_endpoint(
    state: State<'_, AppState>,
    request: UpsertEndpointRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().upsert_endpoint(&request)
}
