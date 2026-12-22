use std::fs;
use std::path::Path;

use serde_json::json;
use sms_contracts::{
    BackupRestorer, BackupSource, BackupSourceKind, ErrorCode, PolicyPath, RestoreBackupRequest,
    Sensitivity, StateValidator,
};
use sms_dsh::{DshBackupStore, DshPaths, DSH_PROFILE_SOURCE_ID};
use sms_foundation::permissions::mode_matches;
use sms_foundation::TestEnvironment;

const SYNTHETIC_SECRET: &str = "TEST_ONLY_PROFILE_SECRET_98765";

fn setup() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    let dsh_home = env.root_path().join("dsh-home");
    fs::create_dir_all(dsh_home.join("profiles")).expect("profiles directory");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

fn write_profile(paths: &DshPaths, name: &str) {
    let profile = paths.profiles_dir().join(name);
    fs::create_dir_all(profile.join("config")).expect("profile directories");
    let manifest = json!({
        "name": format!("profile-{name}"),
        "dependencies": {},
        "dsh": {"profile": {"bundles": []}},
    });
    fs::write(
        profile.join("package.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest"),
    )
    .expect("write manifest");
    fs::write(
        profile.join("cordis.patch.yml"),
        format!("- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"),
    )
    .expect("write patch");
    fs::write(profile.join("config").join("extra.txt"), "extra-data").expect("write extra");
    fs::create_dir_all(profile.join("node_modules").join("ignored-package"))
        .expect("node_modules fixture");
    fs::write(
        profile.join("node_modules/ignored-package/package.json"),
        b"{\"name\":\"ignored-package\"}",
    )
    .expect("write node_modules fixture");
}

#[test]
fn sensitive_profile_restores_only_locally_with_hash_validation() {
    let (env, paths) = setup();
    write_profile(&paths, "work");
    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("create profile backup");
    assert!(backup.contains_secrets);
    assert_eq!(backup.sensitivity, Sensitivity::Secret);
    assert!(backup.record.sensitive);
    assert_eq!(backup.record.mode, 0o600);
    assert!(mode_matches(&backup.archive_path, 0o600).expect("mode check"));

    let descriptors = store.describe();
    assert_eq!(descriptors.len(), 1);
    let descriptor = &descriptors[0];
    assert_eq!(descriptor.id, DSH_PROFILE_SOURCE_ID);
    assert!(descriptor.sensitive);
    assert!(descriptor.contains_secrets);
    assert!(!descriptor.cloud_allowed);
    assert!(!descriptor.included_in_sync);
    assert!(!descriptor.cross_device_restore);
    assert_eq!(descriptor.restore_kind, "dsh_profile");
    assert_eq!(descriptor.key_location, "local_plaintext");

    assert!(store.supports(BackupSourceKind::DshProfile));
    assert!(!store.supports(BackupSourceKind::ConfigBackup));

    let request = RestoreBackupRequest {
        backup_id: backup.backup_id.clone(),
        dry_run: false,
        source_kind: BackupSourceKind::DshProfile,
        target_name: None,
    };
    let plan = store.plan_restore(&request).expect("recovery plan");
    assert_eq!(plan.source_kind, "dsh_profile");
    assert_eq!(plan.targets.len(), 1);
    assert!(plan
        .preconditions
        .iter()
        .any(|item| item.contains("sha256")));
    assert!(plan
        .preconditions
        .iter()
        .any(|item| item.contains("local-only")));
    let files = store.expand_restore(&plan).expect("expanded restore files");
    assert_eq!(files.len(), 3);
    assert!(files.iter().all(|file| file.sensitive));
    assert!(files
        .iter()
        .any(|file| file.target.as_path().ends_with("cordis.patch.yml")));
    assert!(!files.iter().any(|file| file
        .target
        .as_path()
        .to_string_lossy()
        .contains("node_modules")));
    store
        .validate_restore(&plan, &files)
        .expect("restore validation");

    let archive_bytes = fs::read(&backup.archive_path).expect("archive bytes");
    store
        .validate(
            &PolicyPath::from_backend_path(backup.archive_path.clone()),
            &archive_bytes,
        )
        .expect("state validator accepts archive");

    let mut tampered = archive_bytes;
    tampered.push(0);
    let tamper_error = store
        .validate(
            &PolicyPath::from_backend_path(backup.archive_path.clone()),
            &tampered,
        )
        .expect_err("state validator rejects tampered archive");
    assert_eq!(tamper_error.code, ErrorCode::IntegrityMismatch);
    fs::write(&backup.archive_path, &tampered).expect("tamper archive");
    let error = store
        .plan_restore(&request)
        .expect_err("tampered archive must fail hash validation");
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn local_restore_recreates_profile_files_with_secret_permissions() {
    let (env, paths) = setup();
    write_profile(&paths, "work");
    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("backup");

    let planned = store
        .restore_profile_locally(&backup.backup_id, "work-restored", true)
        .expect("dry-run restore");
    assert!(!planned.is_empty());
    assert!(!paths.profiles_dir().join("work-restored").exists());

    store
        .restore_profile_locally(&backup.backup_id, "work-restored", false)
        .expect("local restore");
    let restored = paths.profiles_dir().join("work-restored");
    assert!(restored.join("package.json").is_file());
    assert!(restored.join("config").join("extra.txt").is_file());
    let patch = restored.join("cordis.patch.yml");
    assert!(mode_matches(&patch, 0o600).expect("patch mode"));
    assert_eq!(
        fs::read_to_string(&patch).expect("read patch"),
        format!("- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n")
    );
    assert!(!restored.join("node_modules").exists());
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn desktop_restore_guard_is_independent_from_delete_restrictions() {
    let (env, paths) = setup();
    write_profile(&paths, "work");
    write_profile(&paths, "desktop");
    let store = DshBackupStore::new(&paths);
    let work_backup = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("work backup");
    let desktop_backup = store
        .create_profile_backup("desktop", env.clock.as_ref())
        .expect("desktop backup");

    let desktop_target = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: work_backup.backup_id.clone(),
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("desktop".to_string()),
        })
        .expect_err("desktop restore target must be blocked");
    assert_eq!(desktop_target.code, ErrorCode::BlockedPolicy);
    assert!(desktop_target
        .message
        .contains("built-in profile protection"));
    assert!(!desktop_target.message.contains("last profile"));
    assert!(!desktop_target.message.contains("uninstall"));
    let case_variant = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: work_backup.backup_id.clone(),
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("Desktop".to_string()),
        })
        .expect_err("case variants of desktop must also be blocked");
    assert_eq!(case_variant.code, ErrorCode::BlockedPolicy);

    let implicit_desktop = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: desktop_backup.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: None,
        })
        .expect_err("default desktop restore target must be blocked");
    assert_eq!(implicit_desktop.code, ErrorCode::BlockedPolicy);

    let alternate = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: work_backup.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("work-copy".to_string()),
        })
        .expect("non-desktop restore target is allowed");
    assert!(alternate.targets[0].ends_with("work-copy"));
    env.assert_unchanged().expect("planning is read-only");
}

#[test]
fn backup_ids_and_restore_targets_reject_traversal_and_empty_names() {
    let (env, paths) = setup();
    write_profile(&paths, "work");
    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("backup");

    for bad_id in ["", "../escape", "not-prefixed", "dsh_../escape"] {
        let error = store
            .plan_restore(&RestoreBackupRequest {
                backup_id: bad_id.to_string(),
                dry_run: false,
                source_kind: BackupSourceKind::DshProfile,
                target_name: None,
            })
            .expect_err("unsafe backup id");
        assert!(matches!(
            error.code,
            ErrorCode::InvalidArgument | ErrorCode::BlockedPolicy
        ));
    }
    for bad_target in ["", "../escape", "a/b", ".."] {
        let error = store
            .plan_restore(&RestoreBackupRequest {
                backup_id: backup.backup_id.clone(),
                dry_run: false,
                source_kind: BackupSourceKind::DshProfile,
                target_name: Some(bad_target.to_string()),
            })
            .expect_err("unsafe restore target");
        assert!(matches!(
            error.code,
            ErrorCode::InvalidArgument | ErrorCode::BlockedPolicy
        ));
    }
    let entries = store.list_backups().expect("list backups");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].backup_id, backup.backup_id);
    assert!(Path::new(&entries[0].path).is_file());
    env.assert_unchanged().expect("only isolated temp files");
}
