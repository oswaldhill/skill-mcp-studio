//! Tauri shell for Skill MCP Studio v1.0.
//!
//! The WebView remains HTML/CSS/JavaScript. All business use cases are
//! composed in `sms-engine::AppServices`; this crate owns the native window,
//! tray, dialog adapter and Tauri command registration only.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{Manager, RunEvent, WindowEvent};

pub mod app_state;
pub mod commands;
pub mod compat;
mod dev_server;
pub mod jobs;
mod process_log;
pub mod tray;

use app_state::AppState;
use commands::{
    ai::*, app::*, cleanup::*, clients::*, data::*, dsh::*, git::*, locale::*, market::*, mcp::*,
    overview::*, rules::*, settings::*, skills::*,
};

/// Set before `RunEvent::ExitRequested`; otherwise closing the main window
/// hides it and keeps the tray application alive.
pub(crate) static EXITING: AtomicBool = AtomicBool::new(false);

fn setup_dev_window(app: &tauri::App) {
    if std::env::var_os("SMS_GUI_DEV").is_none() {
        return;
    }
    let Some(window) = app.get_webview_window("main") else {
        eprintln!("[SMS_GUI_DEV] 未找到 label=main 的窗口");
        return;
    };
    let gui_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../gui/dist");
    if !gui_dir.join("dashboard.html").exists() {
        eprintln!(
            "[SMS_GUI_DEV] 找不到 {}，请先运行 cargo xtask build-gui",
            gui_dir.join("dashboard.html").display()
        );
        return;
    }
    match dev_server::start(gui_dir) {
        Ok(server) => {
            let url = server.url();
            eprintln!(
                "[SMS_GUI_DEV] 开发态静态服务已启动：{}（根目录 {}）",
                url,
                server.root.display()
            );
            match tauri::Url::parse(&url) {
                Ok(parsed) => {
                    if let Err(error) = window.navigate(parsed) {
                        eprintln!("[SMS_GUI_DEV] 导航失败，回退嵌入资源：{error}");
                    }
                }
                Err(error) => eprintln!("[SMS_GUI_DEV] 地址无法解析：{error}"),
            }
        }
        Err(error) => eprintln!("[SMS_GUI_DEV] 静态服务启动失败：{error}"),
    }
}

fn build_popover(app: &tauri::App) -> tauri::Result<()> {
    let visible_on_start = std::env::var_os("SMS_POPOVER_DEV").is_some();
    tauri::WebviewWindowBuilder::new(
        app,
        "popover",
        tauri::WebviewUrl::App("popover.html".into()),
    )
    .title("")
    .inner_size(300.0, 300.0)
    .decorations(false)
    .resizable(false)
    .transparent(true)
    .visible(visible_on_start)
    .skip_taskbar(true)
    .always_on_top(true)
    .shadow(false)
    .build()?;
    if visible_on_start {
        if let Some(popover) = app.get_webview_window("popover") {
            tray::position_popover(&popover, None);
        }
    }
    Ok(())
}

fn resolved_resource_dir(app: &tauri::App) -> PathBuf {
    app.path()
        .resource_dir()
        .unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../resources"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    process_log::init("run_begin");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            add_ai_turn_extra,
            add_client,
            add_git_source,
            adopt_git_source,
            ai_advise,
            ai_feedback,
            ai_organize,
            ai_vote,
            apply_shared_rules,
            apply_skill_cleanup,
            attach_endpoints,
            audit_shared_rules,
            backup_skill,
            cancel_cli,
            cancel_job,
            check_git_sources,
            check_market_updates,
            cleanup_config,
            clear_ai_history,
            clone_git_source,
            commit_git_sources,
            confirm_ai_egress,
            confirm_ai_tool,
            create_backup,
            delete_dsh_profile,
            delete_skill,
            diagnose_env,
            discover_clients,
            discover_git_source,
            export_config_bundle,
            export_skill,
            fix_mcp,
            fix_skill_links,
            generate_snapshot_and_compare,
            get_ai_images,
            get_ai_inventory,
            get_ai_model_spec,
            get_ai_prefs,
            get_ai_status,
            get_ai_stream,
            get_ai_tool_run,
            get_ai_tools,
            get_app_info,
            get_auth_secret_status,
            get_click_log_summary,
            get_data_recovery_overview,
            get_dsh_market,
            get_dsh_plugins,
            get_external_tool_status,
            get_github_token_status,
            get_icloud_status,
            get_locale_bundle,
            get_locale_template,
            get_market_featured,
            get_mcp_market,
            get_mcp_workspace,
            get_merge_advice,
            get_priority_queue,
            get_setting,
            get_settings,
            get_shared_rules,
            get_skill_backup_stats,
            get_skill_insight,
            get_skill_market_installed,
            get_skill_market_sources,
            get_skill_provenance,
            get_skill_usage,
            get_snapshot,
            get_snapshot_comparison,
            get_webdav_status,
            home_dir,
            ignore_change,
            import_config_bundle,
            import_legacy_backup_key,
            import_locale,
            install_dsh_plugin,
            install_market_skill,
            list_ai_models,
            list_config_backups,
            list_endpoints,
            list_git_sources,
            list_ignored,
            list_languages,
            list_mcp_inventory,
            list_operations,
            list_rules,
            list_skill_backups,
            list_skills,
            list_tool_paths,
            mcp_market_install,
            merge_skills,
            migrate_skill_links,
            open_url,
            preview_delete_dsh_profile,
            preview_fix_skill_links,
            preview_market_install,
            preview_skill_cleanup,
            probe_ai_model,
            probe_endpoints,
            prune_icloud_backups,
            prune_ignored,
            prune_skill_backups,
            prune_skill_lock,
            pull_git_sources,
            push_git_sources,
            read_ai_stream,
            read_rules,
            read_scan_progress,
            record_click_events,
            refresh_snapshot,
            remove_client,
            remove_endpoint,
            remove_git_source,
            remove_legacy_mcp,
            remove_market_source,
            remove_mcp_class,
            remove_mcp_entry,
            rename_skill,
            reset_ai_prefs,
            reset_client_path,
            reset_tool_path,
            restore_backup,
            restore_config_backup,
            restore_skill_backup,
            reveal_path,
            rollback_skill,
            run_audit,
            run_cli,
            run_diagnostics,
            save_ai_prefs,
            search_skill_market,
            select_path,
            send_ai_message,
            set_active_profile,
            set_ai_config,
            set_ai_permissions,
            set_auto_discover,
            set_client_disabled,
            set_client_path,
            set_endpoint_auth_secret,
            set_github_token,
            set_language,
            set_market_source,
            set_primary_git_source,
            set_setting,
            set_shared_rules,
            set_skill_cleanup_snooze,
            set_skill_usage_auto_refresh,
            set_tool_path,
            set_unified_dir,
            set_webdav_credential,
            set_webdav_url,
            show_main_window,
            sync_webdav,
            test_ai_connection,
            test_endpoint,
            toggle_shared_rules,
            toggle_skill,
            unignore_change,
            uninstall_dsh_plugin,
            uninstall_skill,
            update_client,
            update_endpoint,
            update_git_source,
            upgrade_market_skill,
            upsert_endpoint,
            write_rules
        ])
        .setup(|app| {
            setup_dev_window(app);
            build_popover(app)?;
            let resource_dir = resolved_resource_dir(app);
            let state = AppState::from_env_with_resource_dir(resource_dir).map_err(|error| {
                Box::new(std::io::Error::other(error.message)) as Box<dyn std::error::Error>
            })?;
            let language = state
                .services()
                .get_settings()
                .map(|settings| settings.language)
                .unwrap_or_else(|_| "zh".to_string());
            app.manage(state);
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(compat::window_title_for_language(&language));
            }
            tray::build_tray(app)?;
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                if !EXITING.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            WindowEvent::Focused(false)
                if window.label() == "popover" && !tray::popover_within_focus_grace() =>
            {
                let _ = window.hide();
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { code, .. } => {
            EXITING.store(true, Ordering::SeqCst);
            process_log::mark_exit_requested(code);
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.cancel_active_legacy();
                let _ = tauri::async_runtime::block_on(state.stop_background_patrol());
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            if let Some(window) = app_handle.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        _ => {}
    });

    process_log::mark_unexpected("after_run_loop");
}
