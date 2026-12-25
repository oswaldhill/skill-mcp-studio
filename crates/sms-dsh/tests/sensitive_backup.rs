use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::{json, Value};
use sms_contracts::{
    AppError, BackupRestorer, BackupSource, BackupSourceKind, DeleteProfileRequest, ErrorCode,
    ReceiptStatus, RestoreBackupRequest, Sensitivity, UninstallDshRequest, VerificationState,
};
use sms_dsh::{
    delete_dsh_profile, preview_delete_dsh_profile, scan_profiles, uninstall_dsh_plugin,
    DshBackupStore, DshPaths, PluginState, CORDIS_PATCH_FILE,
};
use sms_foundation::permissions::mode_matches;
use sms_foundation::process::{ProcessHandle, ProcessOutput, ProcessRunner, ProcessSpec};
use sms_foundation::{
    sha256_bytes, AtomicFileStore, AtomicWriteOptions, CancellationToken, FileMode, TestEnvironment,
};

const SYNTHETIC_SECRET: &str = "unit-test-dsh-patch-value";

fn setup() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    let dsh_home = env.root_path().join("dsh-home");
    fs::create_dir_all(dsh_home.join("profiles")).expect("profiles directory");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory");
    }
    fs::write(path, bytes).expect("write fixture file");
}

fn write_profile(
    paths: &DshPaths,
    name: &str,
    dependencies: &[(&str, &str)],
    bundles: &[&str],
    patch: Option<&str>,
    installed: &[(&str, &str)],
) {
    let profile = paths.profiles_dir().join(name);
    fs::create_dir_all(&profile).expect("profile directory");
    let dependencies = dependencies
        .iter()
        .map(|(key, value)| ((*key).to_string(), Value::String((*value).to_string())))
        .collect::<serde_json::Map<_, _>>();
    let manifest = json!({
        "name": format!("profile-{name}"),
        "dependencies": dependencies,
        "dsh": {"profile": {"bundles": bundles}},
    });
    write_file(
        &profile.join("package.json"),
        &serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    );
    if let Some(patch) = patch {
        write_file(&profile.join(CORDIS_PATCH_FILE), patch.as_bytes());
    }
    for (plugin, version) in installed {
        write_file(
            &profile
                .join("node_modules")
                .join(plugin)
                .join("package.json"),
            &serde_json::to_vec_pretty(&json!({"name": plugin, "version": version}))
                .expect("installed package json"),
        );
    }
}

fn snapshot_tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, rows: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let file_type = entry.file_type().unwrap();
            if file_type.is_dir() {
                rows.push((format!("{relative}/"), Vec::new()));
                visit(root, &path, rows);
            } else if file_type.is_file() {
                rows.push((relative, fs::read(&path).unwrap()));
            } else {
                rows.push((format!("{relative}@link"), Vec::new()));
            }
        }
    }
    let mut rows = Vec::new();
    visit(root, root, &mut rows);
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows
}

fn hidden_transaction_entries(profiles_dir: &Path) -> Vec<String> {
    fs::read_dir(profiles_dir)
        .expect("read profiles dir")
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| name.starts_with(".dsh-restore-") || name.starts_with(".dsh-replaced-"))
        .collect()
}

fn write_conflicting_archive(backup_dir: &Path, backup_id: &str) -> PathBuf {
    let created_at = "2026-12-22T04:00:00Z";
    let first = b"first";
    let second = b"second";
    let manifest = json!({
        "schema_version": 1,
        "profile": "source",
        "created_at": created_at,
        "contains_secrets": false,
        "files": [
            {
                "path": "conflict",
                "bytes": first.len(),
                "mode": 0o644,
                "sha256": sha256_bytes(first),
            },
            {
                "path": "conflict/nested",
                "bytes": second.len(),
                "mode": 0o644,
                "sha256": sha256_bytes(second),
            }
        ]
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("manifest json");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        for (name, bytes) in [
            ("manifest.json", manifest_bytes.as_slice()),
            ("source/conflict", first.as_slice()),
            ("source/conflict/nested", second.as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_path(name).expect("archive path");
            header.set_size(bytes.len() as u64);
            header.set_mode(0o600);
            header.set_mtime(0);
            header.set_cksum();
            builder
                .append_data(&mut header, name, Cursor::new(bytes))
                .expect("append archive file");
        }
        builder.finish().expect("finish archive");
    }
    let archive_bytes = encoder.finish().expect("finish gzip");
    let archive_path = backup_dir.join(format!("{backup_id}.tar.gz"));
    let digest_path = backup_dir.join(format!("{backup_id}.sha256"));
    let atomic = AtomicFileStore::always();
    atomic
        .atomic_write_with_options(
            &archive_path,
            &archive_bytes,
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )
        .expect("write archive");
    atomic
        .atomic_write_with_options(
            &digest_path,
            &format!("{}\n", sha256_bytes(&archive_bytes)).into_bytes(),
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )
        .expect("write digest");
    archive_path
}

fn write_manifest_only_archive(backup_dir: &Path, backup_id: &str) -> PathBuf {
    let manifest = json!({
        "schema_version": 1,
        "profile": "zero",
        "created_at": "2026-12-22T04:00:00Z",
        "contains_secrets": false,
        "files": []
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("manifest json");
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        let mut header = tar::Header::new_gnu();
        header.set_path("manifest.json").expect("manifest path");
        header.set_size(manifest_bytes.len() as u64);
        header.set_mode(0o600);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, "manifest.json", Cursor::new(manifest_bytes))
            .expect("append manifest");
        builder.finish().expect("finish archive");
    }
    let bytes = encoder.finish().expect("compress archive");
    let archive_path = backup_dir.join(format!("{backup_id}.tar.gz"));
    fs::write(&archive_path, &bytes).expect("write archive");
    fs::write(
        backup_dir.join(format!("{backup_id}.sha256")),
        format!("{}\n", sha256_bytes(&bytes)),
    )
    .expect("write digest");
    archive_path
}

struct RecordingRunner {
    specs: Mutex<Vec<ProcessSpec>>,
}

impl RecordingRunner {
    fn new() -> Self {
        Self {
            specs: Mutex::new(Vec::new()),
        }
    }

    fn specs(&self) -> Vec<ProcessSpec> {
        self.specs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[async_trait]
impl ProcessRunner for RecordingRunner {
    async fn run(
        &self,
        spec: ProcessSpec,
        _cancel: CancellationToken,
    ) -> Result<ProcessOutput, AppError> {
        self.specs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(spec.clone());
        let is_version = spec.args == ["--version"];
        Ok(ProcessOutput {
            status: Some(0),
            stdout: if is_version {
                b"8.15.0\n".to_vec()
            } else {
                Vec::new()
            },
            stderr: Vec::new(),
            duration: Duration::from_millis(1),
            truncated: false,
        })
    }

    async fn spawn(
        &self,
        _spec: ProcessSpec,
        _cancel: CancellationToken,
    ) -> Result<ProcessHandle, AppError> {
        Err(AppError::new(
            ErrorCode::ExecutionError,
            "recording runner does not support spawn",
        ))
    }
}

#[test]
fn plugin_three_states_and_sensitive_profile_report_redaction() {
    let (_env, paths) = setup();
    write_profile(
        &paths,
        "work",
        &[
            ("enabled-plugin", "^1.0.0"),
            ("installed-plugin", "^1.0.0"),
            ("broken-plugin", "link:../../missing-plugin"),
        ],
        &["enabled-plugin", "broken-plugin"],
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
        &[("enabled-plugin", "1.2.3"), ("installed-plugin", "0.1.0")],
    );
    let report = scan_profiles(paths.profiles_dir());
    let profile = &report.profiles[0];
    let states: BTreeMap<&str, &str> = profile
        .plugins
        .iter()
        .map(|plugin| (plugin.name.as_str(), plugin.state.as_str()))
        .collect();
    assert_eq!(states["enabled-plugin"], PluginState::Enabled.as_str());
    assert_eq!(states["installed-plugin"], PluginState::Installed.as_str());
    assert_eq!(states["broken-plugin"], PluginState::Broken.as_str());
    assert_eq!(profile.enabled_count, 1);
    assert_eq!(profile.installed_only_count, 1);
    assert_eq!(profile.broken_count, 1);
    let serialized = serde_json::to_string(&report).expect("report json");
    assert!(!serialized.contains(SYNTHETIC_SECRET));
}

#[test]
fn profile_delete_guards_cover_last_desktop_and_empty_profiles() {
    let (env, paths) = setup();
    write_profile(&paths, "solo", &[], &[], None, &[]);
    let last = preview_delete_dsh_profile(&paths, "solo").expect("last preview");
    assert!(!last.allowed);
    assert!(last.backup_required);
    assert!(last.reason.contains("last profile"));

    write_profile(&paths, "desktop", &[], &[], None, &[]);
    write_profile(&paths, "empty", &[], &[], None, &[]);
    let desktop = preview_delete_dsh_profile(&paths, "desktop").expect("desktop preview");
    assert!(!desktop.allowed);
    assert!(desktop.backup_required);
    assert!(desktop.reason.contains("protected built-in profile"));
    assert!(!desktop.reason.contains("last profile"));

    let empty = preview_delete_dsh_profile(&paths, "empty").expect("empty preview");
    assert!(empty.allowed);
    assert_eq!(empty.plugin_count, 0);
    assert!(empty.backup_required);
    let dry_run = delete_dsh_profile(
        &paths,
        &DeleteProfileRequest {
            confirm_name: "empty".to_string(),
            dry_run: true,
            name: "empty".to_string(),
        },
        env.clock.as_ref(),
    )
    .expect("dry-run delete of empty profile");
    assert_eq!(dry_run.status, ReceiptStatus::Planned);
    assert_eq!(dry_run.verification, VerificationState::Planned);
    assert!(dry_run.backup.is_none());
    assert!(paths.profiles_dir().join("empty").is_dir());
    assert!(!paths.backups_dir().exists());
    env.assert_unchanged().expect("dry-run is read-only");
}

#[test]
fn legacy_manifest_only_backup_is_not_listed_or_restored() {
    let (env, paths) = setup();
    write_profile(&paths, "work", &[], &[], None, &[]);
    fs::create_dir_all(paths.backups_dir()).expect("backups directory");
    let backup_id = "dsh_zero_20261222T040000.000000Z_00000000";
    write_manifest_only_archive(paths.backups_dir(), backup_id);

    let store = DshBackupStore::new(&paths);
    let entries = store.list_backups().expect("list backups");
    assert!(entries.iter().all(|entry| entry.backup_id != backup_id));
    let error = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: backup_id.to_string(),
            dry_run: true,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("restored".to_string()),
        })
        .expect_err("manifest-only backup must not be restorable");
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(error.message.contains("no files"));
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn sensitive_backup_is_private_and_blocked_from_cloud_sync_and_export() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "work",
        &[],
        &[],
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
        &[],
    );
    write_profile(&paths, "plain", &[], &[], None, &[]);
    let store = DshBackupStore::new(&paths);
    let sensitive = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("sensitive backup");
    assert!(sensitive.contains_secrets);
    assert_eq!(sensitive.sensitivity, Sensitivity::Secret);
    assert!(sensitive.record.sensitive);
    assert_eq!(sensitive.record.mode, 0o600);
    assert!(mode_matches(&sensitive.archive_path, 0o600).expect("archive mode"));
    let digest_path = paths
        .backups_dir()
        .join(format!("{}.sha256", sensitive.backup_id));
    assert!(mode_matches(&digest_path, 0o600).expect("digest mode"));
    let archive_bytes = fs::read(&sensitive.archive_path).expect("archive bytes");
    assert_eq!(sensitive.record.sha256, sha256_bytes(&archive_bytes));
    assert_eq!(
        fs::read_to_string(&digest_path)
            .expect("digest text")
            .trim(),
        sensitive.record.sha256
    );
    assert_eq!(
        sensitive.record.bytes,
        fs::metadata(&sensitive.archive_path)
            .expect("archive metadata")
            .len()
    );
    #[cfg(windows)]
    assert_eq!(
        sensitive.record.windows_acl.as_deref(),
        Some("protected-current-user-dacl")
    );
    #[cfg(not(windows))]
    assert!(sensitive.record.windows_acl.is_none());

    let descriptors = store.describe();
    assert_eq!(descriptors.len(), 1);
    assert!(descriptors[0].sensitive);
    assert!(descriptors[0].contains_secrets);
    assert!(!descriptors[0].cloud_allowed);
    assert!(!descriptors[0].cross_device_restore);
    assert!(!descriptors[0].included_in_sync);
    assert_eq!(descriptors[0].key_location, "local_plaintext");
    assert_eq!(descriptors[0].restore_kind, "dsh_profile");
    assert_eq!(descriptors[0].scope, "dsh_profile");
    assert!(!store.supports(BackupSourceKind::ICloud));
    assert!(!store.supports(BackupSourceKind::ConfigBackup));
    assert!(store.supports(BackupSourceKind::DshProfile));

    let plain = store
        .create_profile_backup("plain", env.clock.as_ref())
        .expect("plain backup");
    assert!(!plain.contains_secrets);
    assert_eq!(plain.sensitivity, Sensitivity::Internal);
    assert_eq!(plain.record.mode, 0o600);
    assert!(mode_matches(&plain.archive_path, 0o600).expect("plain archive still private"));
    let report = scan_profiles(paths.profiles_dir());
    let patch_secrets: BTreeMap<&str, bool> = report
        .profiles
        .iter()
        .map(|profile| (profile.name.as_str(), profile.patch.has_secrets))
        .collect();
    assert_eq!(patch_secrets["work"], sensitive.contains_secrets);
    assert_eq!(patch_secrets["plain"], plain.contains_secrets);

    let entries = store.list_backups().expect("list backups");
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert!(!entry.cloud_allowed);
        assert!(!entry.cross_device_restore);
        assert!(!entry.included_in_sync);
        assert_eq!(entry.key_location, "local_plaintext");
        assert_eq!(entry.restore_kind, "dsh_profile");
    }
    let metadata_text = serde_json::to_string(&entries).expect("entries json");
    assert!(!metadata_text.contains(SYNTHETIC_SECRET));
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn backup_sensitivity_tracks_actual_patch_content() {
    let (env, paths) = setup();
    write_profile(&paths, "empty", &[], &[], Some("[]\n"), &[]);
    write_profile(
        &paths,
        "plain",
        &[],
        &[],
        Some("- id: vision\n  config:\n    provider: custom\n"),
        &[],
    );
    write_profile(
        &paths,
        "secret",
        &[],
        &[],
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
        &[],
    );
    let store = DshBackupStore::new(&paths);
    for (name, expected) in [("empty", false), ("plain", false), ("secret", true)] {
        let backup = store
            .create_profile_backup(name, env.clock.as_ref())
            .unwrap_or_else(|error| panic!("{name} backup: {error:?}"));
        assert_eq!(backup.contains_secrets, expected, "{name}");
        assert_eq!(backup.record.sensitive, expected, "{name}");
        assert_eq!(
            backup.sensitivity,
            if expected {
                Sensitivity::Secret
            } else {
                Sensitivity::Internal
            },
            "{name}"
        );
        let profile = scan_profiles(paths.profiles_dir())
            .profiles
            .into_iter()
            .find(|profile| profile.name == name)
            .expect("profile report");
        assert_eq!(profile.patch.has_secrets, expected, "{name}");
        let listed = store
            .list_backups()
            .unwrap()
            .into_iter()
            .find(|entry| entry.backup_id == backup.backup_id)
            .expect("listed backup");
        assert_eq!(listed.contains_secrets, expected, "{name}");
        assert_eq!(listed.sensitive, expected, "{name}");
    }
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn local_profile_restore_succeeds_with_verified_sensitive_files() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "source",
        &[],
        &[],
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
        &[("ignored-plugin", "1.0.0")],
    );
    let source = paths.profiles_dir().join("source");
    write_file(&source.join("config/extra.txt"), b"extra-data");
    write_profile(&paths, "target", &[], &[], None, &[]);
    let target = paths.profiles_dir().join("target");
    write_file(&target.join("stale.txt"), b"old");

    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("source", env.clock.as_ref())
        .expect("backup");
    let target_before = snapshot_tree(&target);
    let planned = store
        .restore_profile_locally(&backup.backup_id, "target", true)
        .expect("dry-run restore");
    assert!(!planned.is_empty());
    assert!(planned.iter().all(|file| file.sensitive));
    assert_eq!(snapshot_tree(&target), target_before);

    let restored = store
        .restore_profile_locally(&backup.backup_id, "target", false)
        .expect("local restore");
    assert!(restored.iter().all(|file| file.sensitive));
    assert_eq!(
        fs::read(target.join("config/extra.txt")).expect("restored extra"),
        b"extra-data"
    );
    let patch = target.join(CORDIS_PATCH_FILE);
    assert!(mode_matches(&patch, 0o600).expect("restored patch mode"));
    assert_eq!(
        fs::read_to_string(&patch).expect("restored patch"),
        format!("- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n")
    );
    assert!(!target.join("stale.txt").exists());
    assert!(!target.join("node_modules").exists());
    assert!(hidden_transaction_entries(paths.profiles_dir()).is_empty());
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn failed_local_restore_preserves_existing_profile_and_cleans_staging() {
    let (env, paths) = setup();
    write_profile(&paths, "source", &[], &[], None, &[]);
    write_profile(&paths, "target", &[], &[], None, &[]);
    let target = paths.profiles_dir().join("target");
    write_file(&target.join("package.json"), b"{\"original\":true}");
    write_file(&target.join("sentinel.txt"), b"keep-me");
    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("source", env.clock.as_ref())
        .expect("backup");

    let original_target = snapshot_tree(&target);
    fs::write(&backup.archive_path, b"tampered").expect("tamper archive");
    let tampered = store
        .restore_profile_locally(&backup.backup_id, "target", false)
        .expect_err("tampered archive must fail");
    assert_eq!(tampered.code, ErrorCode::IntegrityMismatch);
    assert_eq!(snapshot_tree(&target), original_target);
    assert!(hidden_transaction_entries(paths.profiles_dir()).is_empty());

    let conflicting_id = "dsh_conflicting_20261222T040000000000Z_fixture";
    write_conflicting_archive(paths.backups_dir(), conflicting_id);
    let conflict_error = store
        .restore_profile_locally(conflicting_id, "target", false)
        .expect_err("directory/file conflict must fail during staging");
    assert_eq!(conflict_error.code, ErrorCode::ExecutionError);
    assert_eq!(snapshot_tree(&target), original_target);
    assert!(hidden_transaction_entries(paths.profiles_dir()).is_empty());
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn desktop_restore_guard_is_independent_from_delete_and_last_profile_guards() {
    let (env, paths) = setup();
    write_profile(&paths, "work", &[], &[], Some("[]\n"), &[]);
    write_profile(
        &paths,
        "desktop",
        &[],
        &[],
        Some(&format!("desktop-value: {SYNTHETIC_SECRET}\n")),
        &[],
    );
    let desktop = paths.profiles_dir().join("desktop");
    let desktop_before = snapshot_tree(&desktop);
    let store = DshBackupStore::new(&paths);
    let work_backup = store
        .create_profile_backup("work", env.clock.as_ref())
        .expect("work backup");
    let desktop_backup = store
        .create_profile_backup("desktop", env.clock.as_ref())
        .expect("desktop backup");

    for target in ["desktop", "Desktop"] {
        let error = store
            .plan_restore(&RestoreBackupRequest {
                backup_id: work_backup.backup_id.clone(),
                dry_run: false,
                source_kind: BackupSourceKind::DshProfile,
                target_name: Some(target.to_string()),
            })
            .expect_err("desktop restore target must be blocked");
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
        assert!(error.message.contains("built-in profile protection"));
        assert!(!error.message.contains("last profile"));
        assert!(!error.message.contains("uninstall"));
    }
    let implicit_desktop = store
        .plan_restore(&RestoreBackupRequest {
            backup_id: desktop_backup.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: None,
        })
        .expect_err("implicit desktop restore must be blocked");
    assert_eq!(implicit_desktop.code, ErrorCode::BlockedPolicy);
    assert!(implicit_desktop
        .message
        .contains("built-in profile protection"));

    let local = store
        .restore_profile_locally(&work_backup.backup_id, "desktop", false)
        .expect_err("local restore over desktop must be blocked");
    assert_eq!(local.code, ErrorCode::BlockedPolicy);
    assert_eq!(snapshot_tree(&desktop), desktop_before);
    assert!(store
        .plan_restore(&RestoreBackupRequest {
            backup_id: work_backup.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("work-copy".to_string()),
        })
        .is_ok());
    assert!(
        !preview_delete_dsh_profile(&paths, "desktop")
            .expect("desktop delete preview")
            .allowed
    );
    env.assert_unchanged().expect("isolated temp files only");
}

#[tokio::test]
async fn uninstall_changes_only_selected_profile_and_never_deletes_profiles() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "alpha",
        &[("shared-plugin", "^1.0.0")],
        &["shared-plugin"],
        Some("[]\n"),
        &[("shared-plugin", "1.0.0")],
    );
    write_profile(
        &paths,
        "beta",
        &[("shared-plugin", "^1.0.0")],
        &["shared-plugin"],
        Some("[]\n"),
        &[("shared-plugin", "1.0.0")],
    );
    let alpha_manifest = paths.profiles_dir().join("alpha/package.json");
    let beta_manifest = paths.profiles_dir().join("beta/package.json");
    let alpha_before = fs::read(&alpha_manifest).expect("alpha manifest");
    let beta_before = fs::read(&beta_manifest).expect("beta manifest");
    let runner = RecordingRunner::new();

    let dry = uninstall_dsh_plugin(
        &paths,
        &UninstallDshRequest {
            dry_run: true,
            name: "shared-plugin".to_string(),
            profile: "alpha".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("dry-run uninstall");
    assert_eq!(dry.status, ReceiptStatus::Planned);
    assert!(runner.specs().is_empty());
    assert_eq!(
        fs::read(&alpha_manifest).expect("alpha after dry"),
        alpha_before
    );
    assert!(!paths.backups_dir().exists());

    let receipt = uninstall_dsh_plugin(
        &paths,
        &UninstallDshRequest {
            dry_run: false,
            name: "shared-plugin".to_string(),
            profile: "alpha".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("uninstall from alpha");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.verification, VerificationState::Verified);
    assert!(paths.profiles_dir().join("alpha").is_dir());
    assert!(paths.profiles_dir().join("beta").is_dir());
    let alpha_manifest_json: Value =
        serde_json::from_slice(&fs::read(&alpha_manifest).expect("alpha manifest"))
            .expect("alpha json");
    assert!(!alpha_manifest_json["dependencies"]
        .as_object()
        .expect("dependencies")
        .contains_key("shared-plugin"));
    assert!(alpha_manifest_json["dsh"]["profile"]["bundles"]
        .as_array()
        .expect("bundles")
        .is_empty());
    assert!(paths
        .profiles_dir()
        .join("alpha")
        .join(CORDIS_PATCH_FILE)
        .is_file());
    assert_eq!(
        fs::read(&beta_manifest).expect("beta manifest"),
        beta_before
    );
    assert!(paths
        .profiles_dir()
        .join("beta")
        .join(CORDIS_PATCH_FILE)
        .is_file());

    let specs = runner.specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].args, vec!["--version"]);
    assert_eq!(
        specs[1].args,
        vec!["remove", "--ignore-scripts", "--", "shared-plugin"]
    );
    assert_eq!(
        specs[1].cwd.as_deref(),
        Some(paths.profiles_dir().join("alpha").as_path())
    );
    let backup = receipt.backup.as_ref().expect("sensitive manifest backup");
    assert_eq!(backup.mode, 0o600);
    assert!(backup.sensitive);
    #[cfg(windows)]
    assert_eq!(
        backup.windows_acl.as_deref(),
        Some("protected-current-user-dacl")
    );
    assert!(mode_matches(Path::new(&backup.path), 0o600).expect("backup mode"));
    env.assert_unchanged()
        .expect("only isolated temp profile changed");
}
