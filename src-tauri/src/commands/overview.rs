//! Typed overview and snapshot commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub fn discover_clients(
    state: State<'_, AppState>,
    request: DiscoverClientsRequest,
) -> Result<DiscoveryResult, AppError> {
    state.services().discover_clients(&request)
}

#[tauri::command]
pub fn get_click_log_summary(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<ClickLogSummary, AppError> {
    state.services().get_click_log_summary()
}

#[tauri::command]
pub fn generate_snapshot_and_compare(
    state: State<'_, AppState>,
    request: GenerateSnapshotRequest,
) -> Result<SnapshotComparison, AppError> {
    state.services().generate_snapshot_and_compare(&request)
}

#[tauri::command]
pub fn get_priority_queue(
    state: State<'_, AppState>,
    request: GetPriorityQueueRequest,
) -> Result<PriorityQueue, AppError> {
    state.services().get_priority_queue(&request)
}

#[tauri::command]
pub fn get_snapshot(
    state: State<'_, AppState>,
    request: GetSnapshotRequest,
) -> Result<ManagementSnapshot, AppError> {
    state.services().get_snapshot(&request)
}

#[tauri::command]
pub fn get_snapshot_comparison(
    state: State<'_, AppState>,
    request: GetSnapshotRequest,
) -> Result<SnapshotComparison, AppError> {
    state.services().get_snapshot_comparison(&request)
}

#[tauri::command]
pub fn ignore_change(
    state: State<'_, AppState>,
    request: IgnoreChangeRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().ignore_change(&request)
}

#[tauri::command]
pub fn list_ignored(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<IgnoredChangesView, AppError> {
    state.services().list_ignored()
}

#[tauri::command]
pub async fn probe_endpoints(
    state: State<'_, AppState>,
    request: ProbeRequest,
) -> Result<EndpointProbeSummary, AppError> {
    let services = state.services_arc();
    services.probe_endpoints(&request).await
}

#[tauri::command]
pub fn prune_ignored(
    state: State<'_, AppState>,
    request: PruneIgnoredRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().prune_ignored(&request)
}

#[tauri::command]
pub fn record_click_events(
    state: State<'_, AppState>,
    request: RecordClickEventsRequest,
) -> Result<ClickLogReceipt, AppError> {
    state.services().record_click_events(&request)
}

#[tauri::command]
pub fn refresh_snapshot(
    state: State<'_, AppState>,
    request: GetSnapshotRequest,
) -> Result<ManagementSnapshot, AppError> {
    state.services().refresh_snapshot(&request)
}

#[tauri::command]
pub fn run_audit(
    state: State<'_, AppState>,
    request: RunAuditRequest,
) -> Result<AuditReport, AppError> {
    state.services().run_audit(&request)
}

#[tauri::command]
pub fn run_diagnostics(
    state: State<'_, AppState>,
    request: DiagnosticsRequest,
) -> Result<DiagnosticReport, AppError> {
    Ok(state.services().run_diagnostics(&request))
}

#[tauri::command]
pub fn unignore_change(
    state: State<'_, AppState>,
    request: IgnoreChangeRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().unignore_change(&request)
}
