//! Typed Git source commands.

use sms_contracts::*;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub async fn add_git_source(
    state: State<'_, AppState>,
    request: AddGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.add_git_source(&request).await
}

#[tauri::command]
pub async fn adopt_git_source(
    state: State<'_, AppState>,
    request: AdoptGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.adopt_git_source(&request).await
}

#[tauri::command]
pub async fn check_git_sources(
    state: State<'_, AppState>,
    request: CheckGitSourcesRequest,
) -> Result<GitSourcesResult, AppError> {
    let services = state.services_arc();
    services.check_git_sources(&request).await
}

#[tauri::command]
pub async fn clone_git_source(
    state: State<'_, AppState>,
    request: CloneGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.clone_git_source(&request).await
}

#[tauri::command]
pub async fn commit_git_sources(
    state: State<'_, AppState>,
    request: CommitGitSourcesRequest,
) -> Result<GitSourcesResult, AppError> {
    let services = state.services_arc();
    services.commit_git_sources(&request).await
}

#[tauri::command]
pub async fn discover_git_source(
    state: State<'_, AppState>,
    request: DiscoverGitSourceRequest,
) -> Result<GitSourceDiscovery, AppError> {
    let services = state.services_arc();
    services.discover_git_source(&request).await
}

#[tauri::command]
pub async fn list_git_sources(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<GitSourcesView, AppError> {
    let services = state.services_arc();
    services.list_git_sources().await
}

#[tauri::command]
pub async fn pull_git_sources(
    state: State<'_, AppState>,
    request: PullGitSourcesRequest,
) -> Result<GitSourcesResult, AppError> {
    let services = state.services_arc();
    services.pull_git_sources(&request).await
}

#[tauri::command]
pub async fn push_git_sources(
    state: State<'_, AppState>,
    request: PushGitSourcesRequest,
) -> Result<GitSourcesResult, AppError> {
    let services = state.services_arc();
    services.push_git_sources(&request).await
}

#[tauri::command]
pub fn remove_git_source(
    state: State<'_, AppState>,
    request: RemoveGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_git_source(&request)
}

#[tauri::command]
pub fn set_primary_git_source(
    state: State<'_, AppState>,
    request: SetPrimaryGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_primary_git_source(&request)
}

#[tauri::command]
pub async fn update_git_source(
    state: State<'_, AppState>,
    request: UpdateGitSourceRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services.update_git_source(&request).await
}
