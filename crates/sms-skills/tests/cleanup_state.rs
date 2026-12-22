use std::fs;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use sms_contracts::cleanup::{SetSnoozeRequest, SnoozeAction};
use sms_contracts::ErrorCode;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{sha256_file, AlwaysReject, AtomicFileStore};
use sms_skills::cleanup_state::{
    default_state, load_state, parse_state_text, serialize_state, set_dismissed_at,
};
use tempfile::tempdir;

fn installed_paths(root: &std::path::Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        root.join("home"),
    )
}

#[test]
fn missing_state_is_default_without_creating_file() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let state = load_state(&paths).unwrap();
    assert_eq!(state, default_state());
    assert!(!state.dismissed);
    assert_eq!(state.version, 1);
    assert_eq!(state.updated_at.timestamp(), 0);
    assert!(!paths.cleanup_state_path().exists());
}

#[test]
fn corrupt_or_unknown_state_returns_config_error() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    for text in [
        "version: [\n",
        "version: 2\ndismissed: false\ndismissed_at: null\nupdated_at: \"2026-01-01T00:00:00Z\"\n",
        "- wrong\n",
        "version: 1\ndismissed: nope\ndismissed_at: null\nupdated_at: \"2026-01-01T00:00:00Z\"\n",
    ] {
        fs::write(paths.cleanup_state_path(), text).unwrap();
        let error = load_state(&paths).unwrap_err();
        assert_eq!(error.code, ErrorCode::ConfigError);
        assert_eq!(
            fs::read_to_string(paths.cleanup_state_path()).unwrap(),
            text
        );
    }
}

#[test]
fn dismiss_and_restore_are_idempotent_backed_up_and_dry_run_safe() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let config_before = paths.config_path();
    let store = AtomicFileStore::always();
    let now = Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0).unwrap();
    let initial = default_state();
    fs::write(paths.cleanup_state_path(), serialize_state(&initial)).unwrap();

    let dry = set_dismissed_at(
        &store,
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: true,
        },
        now,
    )
    .unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!dry.changed);
    assert!(dry.backup.is_none());
    assert_eq!(load_state(&paths).unwrap(), initial);

    let dismissed = set_dismissed_at(
        &store,
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        now,
    )
    .unwrap();
    assert_eq!(dismissed.status, "ok");
    assert!(dismissed.changed);
    assert!(dismissed.state.dismissed);
    assert_eq!(dismissed.state.dismissed_at, Some(now));
    let backup = dismissed.backup.unwrap();
    assert!(std::path::Path::new(&backup.path).is_file());
    assert_eq!(
        sha256_file(std::path::Path::new(&backup.path)).unwrap(),
        backup.sha256
    );

    let repeat = set_dismissed_at(
        &store,
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        now,
    )
    .unwrap();
    assert_eq!(repeat.status, "unchanged");
    assert!(!repeat.changed);
    assert!(repeat.backup.is_none());

    let restored = set_dismissed_at(
        &store,
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Restore,
            dry_run: false,
        },
        now,
    )
    .unwrap();
    assert_eq!(restored.status, "ok");
    assert!(!restored.state.dismissed);
    assert!(restored.state.dismissed_at.is_none());
    assert!(!config_before.exists());

    let parsed =
        parse_state_text(&fs::read_to_string(paths.cleanup_state_path()).unwrap()).unwrap();
    assert!(!parsed.dismissed);
}

#[test]
fn write_failure_leaves_original_state_intact() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let original = serialize_state(&default_state());
    fs::write(paths.cleanup_state_path(), &original).unwrap();
    let store = AtomicFileStore::new(Arc::new(AlwaysReject));
    let result = set_dismissed_at(
        &store,
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        Utc::now(),
    );
    assert!(result.is_err());
    assert_eq!(
        fs::read_to_string(paths.cleanup_state_path()).unwrap(),
        original
    );
}
