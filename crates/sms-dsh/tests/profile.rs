use std::fs;

use serde_json::json;
use sms_contracts::{
    DeleteProfileRequest, ErrorCode, ReceiptStatus, Sensitivity, VerificationState,
};
use sms_dsh::{delete_dsh_profile, preview_delete_dsh_profile, DshBackupStore, DshPaths};
use sms_foundation::permissions::mode_matches;
use sms_foundation::TestEnvironment;

fn setup() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    let dsh_home = env.root_path().join("dsh-home");
    fs::create_dir_all(dsh_home.join("profiles")).expect("profiles directory");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

fn write_profile(
    paths: &DshPaths,
    name: &str,
    deps: serde_json::Value,
    bundles: serde_json::Value,
) {
    let profile = paths.profiles_dir().join(name);
    fs::create_dir_all(&profile).expect("profile directory");
    let manifest = json!({
        "name": format!("profile-{name}"),
        "dependencies": deps,
        "dsh": {"profile": {"bundles": bundles}},
    });
    fs::write(
        profile.join("package.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest"),
    )
    .expect("write package.json");
    fs::write(profile.join("cordis.patch.yml"), "[]\n").expect("write patch");
}

#[test]
fn delete_restrictions_regression() {
    let (env, paths) = setup();
    write_profile(&paths, "solo", json!({}), json!([]));
    let last = preview_delete_dsh_profile(&paths, "solo").expect("last profile preview");
    assert!(!last.allowed);
    assert!(last.reason.contains("最后一个"));
    assert!(last.reason.contains("last profile"));

    write_profile(&paths, "desktop", json!({}), json!([]));
    write_profile(
        &paths,
        "work",
        json!({"example-plugin": "^1.0.0"}),
        json!(["example-plugin"]),
    );
    write_profile(&paths, "empty", json!({}), json!([]));
    write_profile(&paths, "sibling", json!({}), json!([]));

    let desktop = preview_delete_dsh_profile(&paths, "desktop").expect("desktop preview");
    assert!(!desktop.allowed);
    assert!(desktop.reason.contains("desktop"));
    assert!(desktop.reason.contains("受保护"));
    assert!(desktop.backup_required);

    let work = preview_delete_dsh_profile(&paths, "work").expect("work preview");
    assert!(!work.allowed);
    assert_eq!(work.plugin_count, 1);
    assert!(work.reason.contains("卸载"));
    assert!(work.reason.contains("uninstall"));

    let empty = preview_delete_dsh_profile(&paths, "empty").expect("empty preview");
    assert!(empty.allowed);
    assert_eq!(empty.plugin_count, 0);
    assert!(empty.backup_required);

    let wrong_confirm = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "wrong".to_string(),
            dry_run: false,
            name: "empty".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect_err("confirmation mismatch");
    assert_eq!(wrong_confirm.code, ErrorCode::InvalidArgument);
    assert!(!paths.backups_dir().exists());

    let dry_run = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "empty".to_string(),
            dry_run: true,
            name: "empty".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect("dry-run delete");
    assert_eq!(dry_run.status, ReceiptStatus::Planned);
    assert_eq!(dry_run.verification, VerificationState::Planned);
    assert!(dry_run.backup.is_none());
    assert!(paths.profiles_dir().join("empty").is_dir());
    assert!(!paths.backups_dir().exists());
    env.assert_unchanged().expect("dry-run did not write");
}

#[test]
fn delete_empty_profile_creates_verified_internal_backup_and_removes_profile() {
    let (env, paths) = setup();
    write_profile(&paths, "empty", json!({}), json!([]));
    write_profile(&paths, "desktop", json!({}), json!([]));
    let receipt = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "empty".to_string(),
            dry_run: false,
            name: "empty".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect("delete empty profile");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.verification, VerificationState::Verified);
    assert_eq!(receipt.sensitivity, Sensitivity::Internal);
    assert!(receipt.changed.iter().any(|entry| entry.contains("empty")));
    assert!(!paths.profiles_dir().join("empty").exists());
    assert!(paths.profiles_dir().join("desktop").is_dir());

    let backup = receipt.backup.as_ref().expect("backup record");
    assert!(!backup.sensitive);
    assert_eq!(backup.mode, 0o600);
    assert!(mode_matches(std::path::Path::new(&backup.path), 0o600).expect("mode check"));
    assert!(std::path::Path::new(&backup.path).is_file());
    assert!(receipt
        .items
        .iter()
        .all(|item| item.status == ReceiptStatus::Succeeded));

    let entries = DshBackupStore::new(&paths)
        .list_backups()
        .expect("list backups");
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].contains_secrets);
    assert!(!entries[0].sensitive);
    assert!(!entries[0].cloud_allowed);
    assert!(!entries[0].included_in_sync);
    assert!(!entries[0].cross_device_restore);
    env.assert_unchanged()
        .expect("only isolated temp profile changed");
}

#[test]
fn profile_name_traversal_and_missing_profile_are_rejected() {
    let (env, paths) = setup();
    for bad in ["", ".", "..", "../etc", "a/b", "a\\b"] {
        let error = preview_delete_dsh_profile(&paths, bad).expect_err("invalid profile name");
        assert!(matches!(
            error.code,
            ErrorCode::InvalidArgument | ErrorCode::BlockedPolicy
        ));
    }
    let missing = preview_delete_dsh_profile(&paths, "missing").expect("missing preview");
    assert!(!missing.allowed);
    assert!(missing.reason.contains("不存在"));
    env.assert_unchanged().expect("preview is read-only");
}

#[test]
fn last_profile_check_ignores_node_modules_and_hidden_directories() {
    let (env, paths) = setup();
    write_profile(&paths, "only", json!({}), json!([]));
    fs::create_dir_all(paths.profiles_dir().join("node_modules")).expect("node_modules");
    fs::create_dir_all(paths.profiles_dir().join(".hidden")).expect("hidden");
    let preview = preview_delete_dsh_profile(&paths, "only").expect("preview");
    assert!(!preview.allowed);
    assert!(preview.reason.contains("最后一个"));
    env.assert_unchanged().expect("preview is read-only");
}

#[test]
fn zero_file_profile_is_rejected_before_creating_a_manifest_only_backup() {
    let (env, paths) = setup();
    write_profile(&paths, "sibling", json!({}), json!([]));
    fs::create_dir_all(paths.profiles_dir().join("zero")).expect("zero-file profile");

    let preview = preview_delete_dsh_profile(&paths, "zero").expect("preview");
    assert!(!preview.allowed);
    assert!(preview.backup_required);
    assert!(preview.reason.contains("没有可备份文件") || preview.reason.contains("no files"));

    let delete_error = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "zero".to_string(),
            dry_run: false,
            name: "zero".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect_err("zero-file profile deletion must be rejected");
    assert_eq!(delete_error.code, ErrorCode::BlockedPolicy);
    assert!(paths.profiles_dir().join("zero").is_dir());
    assert!(!paths.backups_dir().exists());

    let backup_error = DshBackupStore::new(&paths)
        .create_profile_backup("zero", env.clock.as_ref())
        .expect_err("zero-file profile backup must be rejected");
    assert_eq!(backup_error.code, ErrorCode::BlockedPolicy);
    assert!(!paths.backups_dir().exists());
    env.assert_unchanged()
        .expect("rejected deletion writes nothing");
}

#[test]
fn delete_receipt_sensitivity_matches_backup_metadata() {
    let (env, paths) = setup();
    write_profile(&paths, "sibling", json!({}), json!([]));
    let plain = paths.profiles_dir().join("plain");
    fs::create_dir_all(&plain).expect("plain profile");
    fs::write(plain.join("package.json"), br#"{"name":"plain"}"#).expect("plain manifest");

    let receipt = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "plain".to_string(),
            dry_run: false,
            name: "plain".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect("delete plain profile");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.sensitivity, Sensitivity::Internal);
    let backup = receipt.backup.as_ref().expect("backup record");
    assert!(!backup.sensitive);
    let entries = DshBackupStore::new(&paths)
        .list_backups()
        .expect("list backups");
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].contains_secrets);
    assert!(!entries[0].sensitive);
    env.assert_unchanged().expect("isolated temp files only");
}
