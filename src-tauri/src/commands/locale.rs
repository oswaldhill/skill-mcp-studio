//! Typed language and locale bundle commands.

use sms_contracts::*;
use tauri::State;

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
    state: State<'_, AppState>,
    request: SetLanguageRequest,
) -> Result<OperationReceipt, AppError> {
    state.services().set_language(&request)
}
