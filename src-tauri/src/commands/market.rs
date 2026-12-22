//! Typed skill market commands.

use sms_contracts::*;
use sms_foundation::CancellationToken;
use tauri::State;

use crate::app_state::AppState;

#[tauri::command]
pub async fn check_market_updates(
    state: State<'_, AppState>,
    request: CheckMarketUpdatesRequest,
) -> Result<SkillUpdateCheck, AppError> {
    let services = state.services_arc();
    services
        .check_market_updates(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub async fn get_market_featured(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SkillMarketPage, AppError> {
    let services = state.services_arc();
    services.get_market_featured().await
}

#[tauri::command]
pub fn get_skill_market_installed(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<SkillMarketInstalledView, AppError> {
    state.services().get_skill_market_installed()
}

#[tauri::command]
pub fn get_skill_market_sources(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<MarketSourcesView, AppError> {
    state.services().get_skill_market_sources()
}

#[tauri::command]
pub async fn install_market_skill(
    state: State<'_, AppState>,
    request: InstallMarketSkillRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services
        .install_market_skill(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub async fn preview_market_install(
    state: State<'_, AppState>,
    request: PreviewMarketInstallRequest,
) -> Result<SkillMarketPreview, AppError> {
    let services = state.services_arc();
    services
        .preview_market_install(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub fn remove_market_source(
    state: State<'_, AppState>,
    request: RemoveMarketSourceRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().remove_market_source(&request)
}

#[tauri::command]
pub async fn search_skill_market(
    state: State<'_, AppState>,
    request: SearchSkillMarketRequest,
) -> Result<SkillMarketPage, AppError> {
    let services = state.services_arc();
    services
        .search_skill_market(&request, CancellationToken::new())
        .await
}

#[tauri::command]
pub fn set_market_source(
    state: State<'_, AppState>,
    request: SetMarketSourceRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_market_source(&request)
}

#[tauri::command]
pub async fn upgrade_market_skill(
    state: State<'_, AppState>,
    request: UpgradeMarketSkillRequest,
) -> Result<OperationReceipt, AppError> {
    let services = state.services_arc();
    services
        .upgrade_market_skill(&request, CancellationToken::new())
        .await
}
