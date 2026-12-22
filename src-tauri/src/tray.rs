//! System tray, popover positioning and background-patrol integration.

use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use sms_contracts::{GetSettingRequest, GetSnapshotRequest, SetSettingRequest};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::app_state::AppState;
use crate::EXITING;

static POPOVER_SHOWN_AT: Mutex<Option<Instant>> = Mutex::new(None);
const POPOVER_FOCUS_GRACE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Alert,
    AlertDark,
    Scanning,
}

pub fn mark_popover_shown() {
    if let Ok(mut guard) = POPOVER_SHOWN_AT.lock() {
        *guard = Some(Instant::now());
    }
}

pub fn popover_within_focus_grace() -> bool {
    POPOVER_SHOWN_AT
        .lock()
        .ok()
        .and_then(|guard| *guard)
        .map(|shown| shown.elapsed() < POPOVER_FOCUS_GRACE)
        .unwrap_or(false)
}

pub fn position_popover(window: &tauri::WebviewWindow, anchor: Option<&tauri::Rect>) {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return;
    };
    let scale = monitor.scale_factor();
    let screen = monitor.size().to_logical::<f64>(scale);
    let win = window
        .outer_size()
        .map(|size| size.to_logical::<f64>(scale))
        .unwrap_or_else(|_| tauri::LogicalSize::new(300.0, 300.0));
    let bar_height = if cfg!(target_os = "macos") { 25.0 } else { 8.0 };
    let x = match anchor {
        Some(rect) => {
            let position = rect.position.to_logical::<f64>(scale);
            let size = rect.size.to_logical::<f64>(scale);
            position.x + size.width / 2.0 - win.width / 2.0
        }
        None => screen.width - win.width - 8.0,
    };
    let max_x = (screen.width - win.width - 8.0).max(0.0);
    let x = x.min(max_x).max(8.0);
    let y = match anchor {
        Some(rect) => {
            let position = rect.position.to_logical::<f64>(scale);
            let size = rect.size.to_logical::<f64>(scale);
            (position.y + size.height).max(bar_height)
        }
        None => bar_height,
    };
    let _ = window.set_position(tauri::LogicalPosition::new(x, y));
}

fn tray_icon(state: TrayState) -> tauri::image::Image<'static> {
    const TEMPLATE_2X: &[u8] = include_bytes!("../icons/trayTemplate@2x.png");
    const ALERT_2X: &[u8] = include_bytes!("../icons/trayAlert@2x.png");
    const ALERT_DARK_2X: &[u8] = include_bytes!("../icons/trayAlertDark@2x.png");
    const FALLBACK: &[u8] = include_bytes!("../icons/32x32.png");
    let bytes = match state {
        TrayState::Idle | TrayState::Scanning => TEMPLATE_2X,
        TrayState::Alert => ALERT_2X,
        TrayState::AlertDark => ALERT_DARK_2X,
    };
    tauri::image::Image::from_bytes(bytes)
        .or_else(|_| tauri::image::Image::from_bytes(FALLBACK))
        .expect("tray icon resources are embedded")
}

fn apply_tray_state(tray: &tauri::tray::TrayIcon, state: TrayState, has_changes: bool) {
    let is_template = matches!(state, TrayState::Idle | TrayState::Scanning);
    let _ = tray.set_icon(Some(tray_icon(state)));
    let _ = tray.set_icon_as_template(is_template);
    let _ = tray.set_tooltip(Some(match state {
        TrayState::Scanning => "Skill MCP Studio（正在巡检…）",
        _ if has_changes => "Skill MCP Studio（检测到变更，点击查看）",
        _ => "Skill MCP Studio",
    }));
}

fn alert_state_for_app(app: &AppHandle) -> TrayState {
    let dark = app
        .get_webview_window("main")
        .and_then(|window| window.theme().ok())
        .map(|theme| theme == tauri::Theme::Dark)
        .unwrap_or(false);
    if dark {
        TrayState::AlertDark
    } else {
        TrayState::Alert
    }
}

fn patrol_enabled(state: &AppState) -> bool {
    state
        .services()
        .get_setting(&GetSettingRequest {
            key: "patrol_enabled".to_string(),
        })
        .ok()
        .and_then(|setting| setting.value.as_bool())
        .unwrap_or(false)
}

fn set_patrol_enabled(state: &AppState, enabled: bool) -> bool {
    let result = state.services().set_setting(&SetSettingRequest {
        dry_run: false,
        key: "patrol_enabled".to_string(),
        value: serde_json::Value::Bool(enabled),
    });
    if result.is_err() {
        return patrol_enabled(state);
    }
    if enabled {
        let _ = state.start_background_patrol();
    }
    patrol_enabled(state)
}

fn show_popover(app: &AppHandle, anchor: Option<&tauri::Rect>) {
    if let Some(popover) = app.get_webview_window("popover") {
        position_popover(&popover, anchor);
        mark_popover_shown();
        let _ = popover.show();
        let _ = popover.set_focus();
        let _ = popover.eval("window.__reloadPopover && window.__reloadPopover()");
    }
}

fn read_only_check(app: &AppHandle) {
    let state = app.state::<AppState>();
    let comparison = state
        .services()
        .get_snapshot_comparison(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .ok();
    let has_changes = comparison.as_ref().is_some_and(|value| value.has_changes);
    if let Some(tray) = app.tray_by_id("main") {
        let visual = if has_changes {
            alert_state_for_app(app)
        } else {
            TrayState::Idle
        };
        apply_tray_state(&tray, visual, has_changes);
    }
    show_popover(app, None);
}

pub fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let enabled = app
        .try_state::<AppState>()
        .map(|state| patrol_enabled(&state))
        .unwrap_or(false);
    let patrol_item = CheckMenuItem::with_id(
        app,
        "toggle-patrol",
        "后台巡检",
        true,
        enabled,
        None::<&str>,
    )?;
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "show", "打开主面板", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &patrol_item,
            &MenuItem::with_id(app, "snapshot", "检查变更", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "退出 Skill MCP Studio", true, None::<&str>)?,
        ],
    )?;
    let patrol_menu = patrol_item.clone();
    let patrol_tray = patrol_item.clone();
    let patrol_monitor = patrol_item.clone();
    TrayIconBuilder::with_id("main")
        .icon(tray_icon(TrayState::Idle))
        .icon_as_template(true)
        .tooltip("Skill MCP Studio")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "show" => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            "toggle-patrol" => {
                let state = app.state::<AppState>();
                let enabled = !patrol_enabled(&state);
                let applied = set_patrol_enabled(&state, enabled);
                let _ = patrol_menu.set_checked(applied);
            }
            "snapshot" => read_only_check(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(move |tray, event| {
            let app = tray.app_handle();
            match event {
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    if let Some(state) = app.try_state::<AppState>() {
                        let _ = patrol_tray.set_checked(patrol_enabled(&state));
                    }
                }
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    rect,
                    ..
                } => {
                    if let Some(popover) = app.get_webview_window("popover") {
                        if popover.is_visible().unwrap_or(false) {
                            let _ = popover.hide();
                        } else {
                            show_popover(app, Some(&rect));
                        }
                    }
                }
                _ => {}
            }
        })
        .build(app)?;

    if enabled {
        if let Some(state) = app.try_state::<AppState>() {
            let _ = state.start_background_patrol();
        }
    }

    // Keep the tray check state and visual alert in sync with the shared
    // background patrol without launching any external process.
    let handle = app.handle().clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        if EXITING.load(Ordering::SeqCst) {
            break;
        }
        let Some(state) = handle.try_state::<AppState>() else {
            continue;
        };
        let enabled = patrol_enabled(&state);
        let _ = patrol_monitor.set_checked(enabled);
        if let Some(tray) = handle.tray_by_id("main") {
            let comparison = state.services().last_patrol_comparison();
            let has_changes = comparison.as_ref().is_some_and(|value| value.has_changes);
            let visual = if has_changes {
                alert_state_for_app(&handle)
            } else {
                TrayState::Idle
            };
            apply_tray_state(&tray, visual, has_changes);
        }
    });
    Ok(())
}
