use std::fs;

use skill_mcp_studio_lib::app_state::AppState;
use skill_mcp_studio_lib::compat::RunCliBoundary;
use sms_engine::services::AppServices;
use sms_foundation::test_env::TestEnvironment;

#[test]
fn app_state_initializes_recovery_and_shares_job_registry() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let registry = services.jobs().clone();
    let state = AppState::new(services);
    assert!(!state.writes_blocked());
    assert!(state.recovery_error().is_none());
    assert!(state.recovery_outcomes().is_empty());
    assert_eq!(state.cli_boundary(), RunCliBoundary::Strict);
    state.set_cli_boundary(RunCliBoundary::Transitional);
    assert_eq!(state.cli_boundary(), RunCliBoundary::Transitional);
    state.set_cli_boundary(RunCliBoundary::Strict);
    assert_eq!(state.cli_boundary(), RunCliBoundary::Strict);

    let (id, _) = state.jobs().begin_legacy("cli").expect("legacy job starts");
    assert!(registry.get(&id).is_some());
}

#[test]
fn corrupt_transaction_log_blocks_writes_without_crashing_startup() {
    let env = TestEnvironment::new().unwrap();
    let log_dir = env.paths.transaction_log_dir();
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(log_dir.join("corrupt.json"), b"{not-valid-json").unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let state = AppState::new(services);
    assert!(state.writes_blocked());
    assert!(state.recovery_error().is_some());
    assert!(state.ensure_writable().is_err());
    // Read-only helpers remain available.
    assert!(state.read_scan_progress().is_ok());
}

#[test]
fn home_and_reveal_roots_respect_skill_home_override() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let state = AppState::new(services);
    assert_eq!(state.services().paths().home_root(), env.paths.home_root());
    let roots = state.allowed_reveal_roots();
    assert!(roots.contains(&env.paths.home_root().to_path_buf()));
    assert!(roots.contains(&env.paths.data_root().to_path_buf()));
}

#[test]
fn ai_caller_context_is_window_scoped() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let state = AppState::new(services);
    assert!(state.ai_caller("main").session_id.is_empty());
    state.remember_ai_session("main", Some("session-main"));
    state.remember_ai_session("popover", Some("session-popover"));
    let main = state.ai_caller("main");
    assert_eq!(main.client_id, "tauri");
    assert_eq!(main.window_label, "main");
    assert_eq!(main.session_id, "session-main");
    assert_eq!(state.ai_caller("popover").session_id, "session-popover");
    // Blank updates never erase the last real session id.
    state.remember_ai_session("main", Some("   "));
    assert_eq!(state.ai_caller("main").session_id, "session-main");
}
