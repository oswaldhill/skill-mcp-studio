//! Typed language and locale bundle commands.

use sms_contracts::*;
use tauri::{State, WebviewWindow};

use crate::app_state::AppState;

#[tauri::command]
pub fn get_locale_bundle(
    state: State<'_, AppState>,
    request: GetLocaleBundleRequest,
) -> Result<LocaleBundle, AppError> {
    state.services().get_locale_bundle(&request)
}

#[tauri::command]
pub fn get_locale_template(
    state: State<'_, AppState>,
    request: GetLocaleTemplateRequest,
) -> Result<LocaleTemplate, AppError> {
    state.services().get_locale_template(&request)
}

#[tauri::command]
pub fn import_locale(
    state: State<'_, AppState>,
    request: ImportLocaleRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().import_locale(&request)
}

#[tauri::command]
pub fn list_languages(
    state: State<'_, AppState>,
    _request: EmptyRequest,
) -> Result<LanguagesView, AppError> {
    state.services().list_languages()
}

#[tauri::command]
pub fn set_language(
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: SetLanguageRequest,
) -> Result<OperationReceipt, AppError> {
    let receipt = state.services().set_language(&request)?;
    if !request.dry_run {
        let _ = window.set_title(crate::compat::window_title_for_language(&request.code));
    }
    Ok(receipt)
}
