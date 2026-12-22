use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::{TimeZone, Utc};
use sms_contracts::{
    ErrorCode, PolicyPath, ReceiptStatus, RecoveryPlan, RestoreExecutor, RestoreFile, Sensitivity,
    VerificationState,
};
use sms_data::cloud_backup::{keychain_key, CloudBackupService};
use sms_data::DataRestoreExecutor;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::permissions::mode_matches;
use sms_foundation::{FakeSecretStore, FaultPlan, SecretStore, SecretValue};
use tempfile::tempdir;

fn restore_file(path: &Path, bytes: &[u8], sensitive: bool) -> RestoreFile {
    RestoreFile {
        target: PolicyPath::from_backend_path(path.to_path_buf()),
        bytes: bytes.to_vec(),
        sensitive,
    }
}

fn plan(backup_id: &str, source_kind: &str, targets: &[&Path]) -> RecoveryPlan {
    RecoveryPlan {
        backup_id: backup_id.to_string(),
        preconditions: vec!["synthetic precondition".to_string()],
        rollback_available: true,
        source_kind: source_kind.to_string(),
        targets: targets
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    }
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set mode");
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn mode_bits(path: &Path) -> u32 {
    let metadata = fs::symlink_metadata(path).expect("metadata");
    sms_foundation::permissions::file_mode_bits(&metadata, 0o644)
}

#[derive(Debug, PartialEq, Eq)]
struct TreeEntry {
    is_dir: bool,
    bytes: Vec<u8>,
    mode: u32,
    modified: Option<SystemTime>,
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, TreeEntry> {
    fn visit(root: &Path, current: &Path, out: &mut BTreeMap<String, TreeEntry>) {
        for entry in fs::read_dir(current).expect("read dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).expect("symlink metadata");
            let relative = path
                .strip_prefix(root)
                .expect("relative path")
                .to_string_lossy()
                .replace('\\', "/");
            let is_dir = metadata.is_dir();
            let bytes = if is_dir {
                Vec::new()
            } else {
                fs::read(&path).expect("file bytes")
            };
            out.insert(
                relative,
                TreeEntry {
                    is_dir,
                    bytes,
                    mode: sms_foundation::permissions::file_mode_bits(&metadata, 0o644),
                    modified: metadata.modified().ok(),
                },
            );
            if is_dir {
                visit(root, &path, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn find_bak(parent: &Path, file_name: &str) -> Vec<PathBuf> {
    let prefix = format!("{file_name}.bak-");
    let mut matches: Vec<PathBuf> = fs::read_dir(parent)
        .expect("read backups")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect();
    matches.sort();
    matches
}

#[test]
fn execute_plan_writes_files_creates_real_bak_and_verifies() {
    let temp = tempdir().expect("tempdir");
    let profile = temp.path().join("profile");
    fs::create_dir_all(&profile).unwrap();
    let config = profile.join("config.json");
    let patch = profile.join("cordis.patch.yml");
    let nested = profile.join("nested").join("new.yaml");
    fs::write(&config, b"{\"old\":1}\n").unwrap();
    fs::write(&patch, b"old: patch\n").unwrap();
    set_mode(&config, 0o644);
    set_mode(&patch, 0o644);

    let executor = DataRestoreExecutor::new(temp.path().join("transactions"));
    let recovery_plan = plan("synthetic-backup-1", "synthetic_domain", &[&profile]);
    let files = vec![
        restore_file(&config, b"{\"new\":2}\n", false),
        restore_file(&patch, b"new: patch\n", true),
        restore_file(&nested, b"value: nested\n", false),
    ];
    let result = executor
        .execute_plan(&recovery_plan, &files, false)
        .expect("restore");
    assert_eq!(result.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(result.receipt.verification, VerificationState::Verified);
    assert_eq!(result.receipt.sensitivity, Sensitivity::Secret);
    assert_eq!(result.restored.len(), 3);
    assert!(result.backup.is_some());

    assert_eq!(fs::read(&config).unwrap(), b"{\"new\":2}\n");
    assert!(mode_matches(&config, 0o644).unwrap());
    assert_eq!(fs::read(&patch).unwrap(), b"new: patch\n");
    assert!(mode_matches(&patch, 0o600).unwrap());
    assert_eq!(fs::read(&nested).unwrap(), b"value: nested\n");
    assert!(mode_matches(&nested, 0o644).unwrap());

    let config_baks = find_bak(&profile, "config.json");
    let patch_baks = find_bak(&profile, "cordis.patch.yml");
    assert_eq!(config_baks.len(), 1);
    assert_eq!(patch_baks.len(), 1);
    assert_eq!(fs::read(&config_baks[0]).unwrap(), b"{\"old\":1}\n");
    assert_eq!(fs::read(&patch_baks[0]).unwrap(), b"old: patch\n");
    assert!(mode_matches(&config_baks[0], 0o600).unwrap());
    assert!(mode_matches(&patch_baks[0], 0o600).unwrap());

    for (item, file) in result.receipt.items.iter().zip(files.iter()) {
        assert_eq!(item.status, ReceiptStatus::Succeeded);
        assert_eq!(item.verification, VerificationState::Verified);
        if file.target.as_path() == config || file.target.as_path() == patch {
            let backup = item.backup.as_ref().expect("existing target backup");
            let backup_path = PathBuf::from(&backup.path);
            assert!(backup_path.is_file());
            assert_eq!(
                backup.sha256,
                sms_foundation::sha256_file(&backup_path).unwrap()
            );
            assert_eq!(
                backup.sensitive,
                file.target.as_path() == patch,
                "backup sensitivity must follow the restored file"
            );
            assert_eq!(backup.mode, 0o600);
        } else {
            assert!(item.backup.is_none());
        }
    }

    let log_dir = temp.path().join("transactions");
    let stray_logs = fs::read_dir(&log_dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry.path().extension().and_then(|ext| ext.to_str()) == Some("json")
                })
                .count()
        })
        .unwrap_or(0);
    assert_eq!(stray_logs, 0);
}

#[test]
fn dry_run_validates_and_writes_nothing() {
    let temp = tempdir().expect("tempdir");
    let profile = temp.path().join("profile");
    fs::create_dir_all(&profile).unwrap();
    let config = profile.join("config.yaml");
    let nested = profile.join("missing").join("nested").join("new.yaml");
    fs::write(&config, b"old: true\n").unwrap();
    set_mode(&config, 0o640);
    let before = snapshot_tree(&profile);

    let executor = DataRestoreExecutor::new(temp.path().join("transactions"));
    let recovery_plan = plan("synthetic-backup-2", "synthetic_domain", &[&profile]);
    let files = vec![
        restore_file(&config, b"new: true\n", false),
        restore_file(&nested, b"nested: true\n", true),
    ];
    let result = executor
        .execute_plan(&recovery_plan, &files, true)
        .expect("dry run");
    assert_eq!(result.receipt.status, ReceiptStatus::Planned);
    assert_eq!(result.receipt.verification, VerificationState::Planned);
    assert!(result.restored.is_empty());
    assert!(result.backup.is_none());
    assert_eq!(snapshot_tree(&profile), before);
    assert!(!profile.join("missing").exists());

    // Boundary validation also happens in dry-run.
    let outside = temp.path().join("outside.yaml");
    let escaped = vec![restore_file(&outside, b"x: 1\n", false)];
    let error = executor
        .execute_plan(&recovery_plan, &escaped, true)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!outside.exists());
}

#[test]
fn validates_duplicate_targets_and_plan_boundaries() {
    let temp = tempdir().expect("tempdir");
    let allowed = temp.path().join("allowed");
    fs::create_dir_all(&allowed).unwrap();
    let file = allowed.join("a.yaml");
    let executor = DataRestoreExecutor::new(temp.path().join("transactions"));
    let recovery_plan = plan("synthetic-backup-3", "synthetic_domain", &[&allowed]);

    let duplicates = vec![
        restore_file(&file, b"a: 1\n", false),
        restore_file(&file, b"a: 2\n", false),
    ];
    assert_eq!(
        executor
            .execute_plan(&recovery_plan, &duplicates, true)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );

    let mut traversal = recovery_plan.clone();
    traversal.targets = vec![format!("{}/../escape", allowed.display())];
    assert_eq!(
        executor
            .execute_plan(&traversal, &[restore_file(&file, b"a: 1\n", false)], true)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let root_target = plan(
        "synthetic-backup-root",
        "synthetic_domain",
        &[Path::new("/")],
    );
    assert_eq!(
        executor
            .execute_plan(&root_target, &[restore_file(&file, b"a: 1\n", false)], true)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
}

#[cfg(unix)]
#[test]
fn rejects_symlink_targets() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("tempdir");
    let allowed = temp.path().join("allowed");
    fs::create_dir_all(&allowed).unwrap();
    let outside = temp.path().join("outside.txt");
    fs::write(&outside, b"outside").unwrap();
    let link = allowed.join("linked.yaml");
    symlink(&outside, &link).unwrap();

    let executor = DataRestoreExecutor::new(temp.path().join("transactions"));
    let recovery_plan = plan("synthetic-backup-4", "synthetic_domain", &[&allowed]);
    let files = vec![restore_file(&link, b"inside: true\n", false)];
    let error = executor
        .execute_plan(&recovery_plan, &files, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(fs::read(&outside).unwrap(), b"outside");
    assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn generic_executor_does_not_interpret_source_kind_or_desktop_name() {
    let temp = tempdir().expect("tempdir");
    let profile = temp.path().join("desktop");
    fs::create_dir_all(&profile).unwrap();
    let target = profile.join("config.yaml");
    let executor = DataRestoreExecutor::new(temp.path().join("transactions"));
    let recovery_plan = plan("synthetic-backup-5", "dsh_profile", &[&profile]);
    let files = vec![restore_file(&target, b"value: synthetic\n", true)];
    let result = executor
        .execute_plan(&recovery_plan, &files, false)
        .expect("generic executor accepts routed plan");
    assert_eq!(result.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(fs::read(&target).unwrap(), b"value: synthetic\n");
    assert!(mode_matches(&target, 0o600).unwrap());
}

#[test]
fn multi_file_restore_rolls_back_on_failure() {
    let temp = tempdir().expect("tempdir");
    let root = temp.path().join("targets");
    fs::create_dir_all(&root).unwrap();
    let first = root.join("first.yaml");
    let second = root.join("second.yaml");
    fs::write(&first, b"first: before\n").unwrap();
    fs::write(&second, b"second: before\n").unwrap();
    set_mode(&first, 0o644);
    set_mode(&second, 0o750);
    let first_mode = mode_bits(&first);
    let second_mode = mode_bits(&second);

    let executor = DataRestoreExecutor::with_faults(
        temp.path().join("transactions"),
        FaultPlan {
            fail_before_replace: Some(1),
            ..FaultPlan::default()
        },
    );
    let recovery_plan = plan("synthetic-backup-6", "synthetic_domain", &[&root]);
    let files = vec![
        restore_file(&first, b"first: after\n", false),
        restore_file(&second, b"second: after\n", true),
    ];
    let error = executor
        .execute_plan(&recovery_plan, &files, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);

    assert_eq!(fs::read(&first).unwrap(), b"first: before\n");
    assert_eq!(fs::read(&second).unwrap(), b"second: before\n");
    assert_eq!(mode_bits(&first), first_mode);
    assert_eq!(mode_bits(&second), second_mode);
}

#[test]
fn failure_removes_newly_created_directories() {
    let temp = tempdir().expect("tempdir");
    let root = temp.path().join("targets");
    fs::create_dir_all(&root).unwrap();
    let first = root.join("first.yaml");
    fs::write(&first, b"first: before\n").unwrap();
    let new_root = root.join("new-dir");
    let second = new_root.join("nested").join("second.yaml");
    assert!(!new_root.exists());

    let executor = DataRestoreExecutor::with_faults(
        temp.path().join("transactions"),
        FaultPlan {
            fail_before_replace: Some(1),
            ..FaultPlan::default()
        },
    );
    let recovery_plan = plan("synthetic-backup-7", "synthetic_domain", &[&root]);
    let files = vec![
        restore_file(&first, b"first: after\n", false),
        restore_file(&second, b"second: after\n", true),
    ];
    let error = executor
        .execute_plan(&recovery_plan, &files, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert_eq!(fs::read(&first).unwrap(), b"first: before\n");
    assert!(!new_root.exists());
}

fn cloud_test_paths(root: &Path) -> AppPaths {
    let repo = root.join("repo");
    let home = root.join("home");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let paths = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        home,
    );
    fs::write(paths.config_path(), b"name: synthetic\n").unwrap();
    fs::write(paths.local_overrides_path(), b"{}\n").unwrap();
    fs::write(paths.discovered_tools_path(), b"[]\n").unwrap();
    fs::write(paths.git_sources_path(), b"[]\n").unwrap();
    paths
}

#[test]
fn keychain_access_denied_never_rotates_key() {
    let temp = tempdir().expect("tempdir");
    let paths = cloud_test_paths(temp.path());
    let store = Arc::new(FakeSecretStore::new());
    let expected_key = "synthetic-key-that-must-not-change";
    store.seed(
        keychain_key(),
        SecretValue::from_utf8(expected_key.to_string()),
    );
    store.fail_with(Some(sms_contracts::SecretState::AccessDenied));
    let backup_dir = temp.path().join("icloud-backups");
    let service = CloudBackupService::with_backup_dir(paths, &backup_dir, store.clone(), true)
        .with_clock(Arc::new(sms_foundation::FakeClock::new(
            Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
                .single()
                .unwrap(),
        )));
    let error = service.create_backup(false).unwrap_err();
    assert_eq!(error.code, ErrorCode::CredentialDenied);
    assert!(!backup_dir.exists() || fs::read_dir(&backup_dir).unwrap().count() == 0);
    store.fail_with(None);
    let stored = store
        .get(&keychain_key())
        .unwrap()
        .expect("existing key remains present");
    assert_eq!(
        stored.expose_secret(),
        expected_key.as_bytes(),
        "keychain failure must not rotate or replace the key"
    );
}
