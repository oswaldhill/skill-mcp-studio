use std::path::PathBuf;

use sms_contracts::{
    AppError, AppInfo, CancelJobRequest, EmptyRequest, ErrorCode, OpenUrlRequest,
    ReadAiStreamRequest, RevealPathRequest, RunCliRequest, SelectPathRequest, SelectPathResponse,
    ShowMainWindowRequest,
};
use sms_foundation::paths::PathDialog;
use tauri::{AppHandle, Manager, Runtime, State};
use tauri_plugin_dialog::DialogExt;

use crate::app_state::AppState;
use crate::compat;

/// Legacy compatibility command: in-process Rust execution with envelope.
#[tauri::command]
pub async fn run_cli(
    state: State<'_, AppState>,
    request: Option<RunCliRequest>,
    args: Option<Vec<String>>,
) -> Result<String, String> {
    let args = match (request, args) {
        (Some(request), None) => request.args,
        (None, Some(args)) => args,
        (None, None) => return Err("run_cli: 缺少参数".to_string()),
        (Some(_), Some(_)) => return Err("run_cli: 参数重复".to_string()),
    };
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.run_legacy_cli(&args))
        .await
        .map_err(|error| format!("CLI 任务失败: {error}"))?
}

/// Compatibility alias for cancelling the single active legacy CLI job.
#[tauri::command]
pub fn cancel_cli(
    state: State<'_, AppState>,
    _request: Option<EmptyRequest>,
) -> Result<bool, String> {
    Ok(state.cancel_active_legacy())
}

#[tauri::command]
pub fn read_scan_progress(
    state: State<'_, AppState>,
    _request: Option<EmptyRequest>,
) -> Result<String, String> {
    state.read_scan_progress().map_err(|error| error.message)
}

#[tauri::command]
pub fn read_ai_stream(
    state: State<'_, AppState>,
    request: Option<ReadAiStreamRequest>,
    offset: Option<usize>,
) -> Result<sms_contracts::AiStreamChunk, String> {
    let offset = match (request, offset) {
        (Some(request), None) => request.offset,
        (None, Some(offset)) => offset,
        (None, None) => return Err("read_ai_stream: 缺少 offset".to_string()),
        (Some(_), Some(_)) => return Err("read_ai_stream: offset 重复".to_string()),
    };
    Ok(state.read_ai_stream(offset))
}

#[tauri::command]
pub fn diagnose_env(
    state: State<'_, AppState>,
    _request: Option<EmptyRequest>,
) -> Result<String, String> {
    serde_json::to_string(&compat::diagnose_env_result(state.services().paths()))
        .map_err(|error| format!("无法序列化宿主诊断: {error}"))
}

#[tauri::command]
pub fn open_url(request: Option<OpenUrlRequest>, url: Option<String>) -> Result<(), String> {
    let url = match (request, url) {
        (Some(request), None) => request.url,
        (None, Some(url)) => url,
        (None, None) => return Err("open_url: 缺少 URL".to_string()),
        (Some(_), Some(_)) => return Err("open_url: URL 重复".to_string()),
    };
    compat::open_url(&url)
}

#[tauri::command]
pub fn reveal_path(
    state: State<'_, AppState>,
    request: Option<RevealPathRequest>,
    path: Option<String>,
) -> Result<(), String> {
    let path = match (request, path) {
        (Some(request), None) => request.path,
        (None, Some(path)) => path,
        (None, None) => return Err("reveal_path: 缺少路径".to_string()),
        (Some(_), Some(_)) => return Err("reveal_path: 路径重复".to_string()),
    };
    compat::reveal_path(&path, &state.allowed_reveal_roots())
}

#[tauri::command]
pub fn home_dir(
    state: State<'_, AppState>,
    _request: Option<EmptyRequest>,
) -> Result<String, String> {
    Ok(state
        .services()
        .paths()
        .home_root()
        .to_string_lossy()
        .into_owned())
}

#[tauri::command]
pub fn show_main_window(
    app: AppHandle,
    request: Option<ShowMainWindowRequest>,
    page: Option<String>,
) -> Result<(), String> {
    let page = match (request, page) {
        (Some(request), None) => request.page,
        (None, page) => page,
        (Some(_), Some(_)) => return Err("show_main_window: page 重复".to_string()),
    };
    let script = compat::navigation_script(page.as_deref())?;
    if let Some(window) = app.get_webview_window("main") {
        window
            .show()
            .map_err(|error| format!("显示主窗口失败: {error}"))?;
        window
            .set_focus()
            .map_err(|error| format!("聚焦主窗口失败: {error}"))?;
        if let Some(script) = script {
            window
                .eval(&script)
                .map_err(|error| format!("页面导航失败: {error}"))?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn cancel_job(state: State<'_, AppState>, request: CancelJobRequest) -> Result<bool, AppError> {
    Ok(state.cancel_job(&request.job_id))
}

#[tauri::command]
pub fn get_app_info(_request: EmptyRequest) -> Result<AppInfo, AppError> {
    Ok(sms_engine::version::current())
}

struct TauriPathDialog<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> PathDialog for TauriPathDialog<R> {
    fn pick(&self, request: &SelectPathRequest) -> Result<Option<PathBuf>, AppError> {
        let mut builder = self.app.dialog().file();
        if let Some(title) = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
        {
            builder = builder.set_title(title);
        }
        let picked = match request.mode {
            sms_contracts::PathGrantMode::File => builder.blocking_pick_file(),
            sms_contracts::PathGrantMode::Directory => builder.blocking_pick_folder(),
        };
        picked
            .map(|file_path| {
                file_path.into_path().map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("无法读取所选路径：{error}"),
                    )
                })
            })
            .transpose()
    }
}

/// Native file/directory chooser issuing a short-lived `PathGrantToken`.
#[tauri::command]
pub async fn select_path(
    app: AppHandle,
    state: State<'_, AppState>,
    request: SelectPathRequest,
) -> Result<SelectPathResponse, AppError> {
    let services = state.services_arc();
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = TauriPathDialog { app };
        services.select_path(&dialog, &request)
    })
    .await
    .map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("路径选择任务失败：{error}"),
        )
    })?
}

// The following request structs are re-exported for command-contract tests
// without pulling legacy signatures into the typed bridge.
#[allow(dead_code)]
fn _compat_request_types(
    _: Option<OpenUrlRequest>,
    _: Option<ReadAiStreamRequest>,
    _: Option<RevealPathRequest>,
    _: Option<ShowMainWindowRequest>,
) {
}
