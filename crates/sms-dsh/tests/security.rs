use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use sms_contracts::{
    AppError, BackupSource, ErrorCode, InstallDshRequest, ReceiptStatus, UninstallDshRequest,
    VerificationState,
};
use sms_dsh::{
    format_dsh_plugins_report, pnpm_command_args, preview_delete_dsh_profile, scan_profiles,
    uninstall_dsh_plugin, DshBackupStore, DshPaths, PluginAction,
};
use sms_foundation::permissions::mode_matches;
use sms_foundation::process::{ProcessHandle, ProcessOutput, ProcessRunner, ProcessSpec};
use sms_foundation::{CancellationToken, TestEnvironment};

const SYNTHETIC_SECRET: &str = "TEST_ONLY_SECURITY_SECRET_24680";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mutation {
    None,
    CorruptManifestAndFail,
    CorruptManifestAndSucceed,
}

struct RecordingRunner {
    specs: Mutex<Vec<ProcessSpec>>,
    mutation: Mutation,
    operation_status: i32,
}

impl RecordingRunner {
    fn new(mutation: Mutation, operation_status: i32) -> Self {
        Self {
            specs: Mutex::new(Vec::new()),
            mutation,
            operation_status,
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
        let is_version = spec.args == ["--version"];
        let is_operation = spec.args.iter().any(|arg| arg == "add" || arg == "remove");
        if let Some(cwd) = spec.cwd.as_ref() {
            if is_operation && spec.args.iter().any(|arg| arg == "example-plugin") {
                match self.mutation {
                    Mutation::None => {}
                    Mutation::CorruptManifestAndFail | Mutation::CorruptManifestAndSucceed => {
                        fs::write(cwd.join("package.json"), b"{not-json")
                            .expect("inject manifest corruption");
                    }
                }
            }
        }
        self.specs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(spec.clone());
        let stdout = if spec.args == ["--version"] {
            b"8.15.0\n".to_vec()
        } else {
            Vec::new()
        };
        let stderr = if is_operation && self.operation_status != 0 {
            format!("synthetic failure containing {SYNTHETIC_SECRET}").into_bytes()
        } else {
            Vec::new()
        };
        Ok(ProcessOutput {
            status: Some(if is_version { 0 } else { self.operation_status }),
            stdout,
            stderr,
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
    patch: Option<&str>,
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
    if let Some(patch) = patch {
        fs::write(profile.join("cordis.patch.yml"), patch).expect("write patch");
    }
}

#[test]
fn sensitive_profile_backup_mode_and_export_block() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "empty",
        json!({}),
        json!([]),
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
    );
    write_profile(&paths, "desktop", json!({}), json!([]), None);

    let store = DshBackupStore::new(&paths);
    let backup = store
        .create_profile_backup("empty", env.clock.as_ref())
        .expect("sensitive profile backup");
    assert!(backup.contains_secrets);
    assert!(backup.record.sensitive);
    assert_eq!(backup.record.mode, 0o600);
    assert!(mode_matches(&backup.archive_path, 0o600).expect("backup mode"));
    let digest_path = paths
        .backups_dir()
        .join(format!("{}.sha256", backup.backup_id));
    assert!(mode_matches(&digest_path, 0o600).expect("digest mode"));

    let descriptors = store.describe();
    assert!(descriptors[0].contains_secrets);
    assert!(!descriptors[0].cloud_allowed);
    assert!(!descriptors[0].included_in_sync);
    assert!(!descriptors[0].cross_device_restore);
    assert_eq!(descriptors[0].restore_kind, "dsh_profile");

    let entries = store.list_backups().expect("list backups");
    assert_eq!(entries.len(), 1);
    assert!(entries[0].contains_secrets);
    assert!(entries[0].sensitive);
    assert!(!entries[0].cloud_allowed);
    assert!(!entries[0].included_in_sync);
    assert!(!entries[0].cross_device_restore);
    env.assert_unchanged().expect("isolated temp files only");
}

#[test]
fn pnpm_commands_enforce_ignore_scripts_and_separator() {
    assert_eq!(
        pnpm_command_args(PluginAction::Install, "example-plugin").expect("install args"),
        vec!["add", "--ignore-scripts", "--", "example-plugin"]
    );
    assert_eq!(
        pnpm_command_args(PluginAction::Uninstall, "@scope/example-plugin")
            .expect("uninstall args"),
        vec!["remove", "--ignore-scripts", "--", "@scope/example-plugin"]
    );
    for bad in [
        "",
        "--global",
        "-g",
        "foo;rm",
        "foo&&bar",
        "../escape",
        "foo bar",
        "example-plugin@1.2.3",
    ] {
        let error = pnpm_command_args(PluginAction::Install, bad).expect_err("unsafe package");
        assert!(matches!(
            error.code,
            ErrorCode::BlockedPolicy | ErrorCode::InvalidArgument
        ));
        if !bad.is_empty() {
            assert!(!error.message.contains(bad));
        }
    }
}

#[tokio::test]
async fn dry_run_plugin_operations_zero_writes_and_process_calls() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"example-plugin": "^1.0.0"}),
        json!(["example-plugin"]),
        None,
    );
    let manifest_path = paths.profiles_dir().join("desktop").join("package.json");
    let before = fs::read(&manifest_path).expect("read manifest");
    let runner = RecordingRunner::new(Mutation::None, 0);

    let uninstall = uninstall_dsh_plugin(
        &paths,
        &UninstallDshRequest {
            dry_run: true,
            name: "example-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("dry-run uninstall");
    assert_eq!(uninstall.status, ReceiptStatus::Planned);
    assert_eq!(uninstall.verification, VerificationState::Planned);
    assert!(uninstall.backup.is_none());
    assert!(runner.specs().is_empty());
    assert_eq!(fs::read(&manifest_path).expect("read manifest"), before);
    assert!(!paths.backups_dir().exists());
    env.assert_unchanged().expect("dry-run zero writes");
}

#[tokio::test]
async fn uninstall_does_not_apply_profile_delete_restrictions() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"example-plugin": "^1.0.0"}),
        json!(["example-plugin"]),
        Some("[]\n"),
    );
    let delete_preview = preview_delete_dsh_profile(&paths, "desktop").expect("delete preview");
    assert!(!delete_preview.allowed);
    assert!(delete_preview.reason.contains("受保护"));

    let runner = RecordingRunner::new(Mutation::None, 0);
    let receipt = uninstall_dsh_plugin(
        &paths,
        &UninstallDshRequest {
            dry_run: false,
            name: "example-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("uninstall from desktop/last profile");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert!(paths.profiles_dir().join("desktop").is_dir());
    assert!(paths
        .profiles_dir()
        .join("desktop")
        .join("cordis.patch.yml")
        .is_file());
    let manifest: serde_json::Value = serde_json::from_slice(
        &fs::read(paths.profiles_dir().join("desktop/package.json")).expect("manifest"),
    )
    .expect("manifest json");
    assert!(!manifest["dependencies"]
        .as_object()
        .expect("dependencies")
        .contains_key("example-plugin"));
    assert!(manifest["dsh"]["profile"]["bundles"]
        .as_array()
        .expect("bundles")
        .is_empty());

    let specs = runner.specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].args, vec!["--version"]);
    assert_eq!(
        specs[1].args,
        vec!["remove", "--ignore-scripts", "--", "example-plugin"]
    );
    let desktop_dir = paths.profiles_dir().join("desktop");
    assert_eq!(specs[1].cwd.as_deref(), Some(desktop_dir.as_path()));
    env.assert_unchanged()
        .expect("only isolated temp profile changed");
}

#[tokio::test]
async fn failed_pnpm_update_rolls_back_manifest_and_preserves_item_statuses() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"existing-plugin": "^1.0.0"}),
        json!(["existing-plugin"]),
        None,
    );
    let manifest_path = paths.profiles_dir().join("desktop").join("package.json");
    let original = fs::read(&manifest_path).expect("read manifest");
    let runner = RecordingRunner::new(Mutation::CorruptManifestAndFail, 1);
    let receipt = sms_dsh::install_dsh_plugin(
        &paths,
        &InstallDshRequest {
            dry_run: false,
            name: "example-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("failed operation returns a receipt");
    assert_eq!(receipt.status, ReceiptStatus::Failed);
    assert_eq!(receipt.verification, VerificationState::Verified);
    assert_eq!(fs::read(&manifest_path).expect("read manifest"), original);
    assert_eq!(receipt.items.len(), 2);
    assert_eq!(receipt.items[0].status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.items[1].status, ReceiptStatus::Failed);
    assert!(receipt.items[1].error.is_some());
    let backup = receipt.backup.as_ref().expect("sensitive manifest backup");
    assert_eq!(backup.mode, 0o600);
    assert!(mode_matches(Path::new(&backup.path), 0o600).expect("backup mode"));
    assert!(!receipt_repr(&receipt).contains(SYNTHETIC_SECRET));
    env.assert_unchanged().expect("isolated temp files only");
}

#[tokio::test]
async fn bundle_only_uninstall_updates_manifest_without_spawning_pnpm() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({}),
        json!(["bundle-only-plugin"]),
        None,
    );
    let runner = RecordingRunner::new(Mutation::None, 1);
    let receipt = uninstall_dsh_plugin(
        &paths,
        &UninstallDshRequest {
            dry_run: false,
            name: "bundle-only-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("bundle-only uninstall");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert!(receipt.changed.iter().any(|item| item == "bundles"));
    assert!(runner.specs().is_empty());
    assert!(receipt.backup.is_some());
    env.assert_unchanged().expect("isolated temp files only");
}

#[tokio::test]
async fn failed_post_write_scan_rolls_back_manifest() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"existing-plugin": "^1.0.0"}),
        json!(["existing-plugin"]),
        None,
    );
    let manifest_path = paths.profiles_dir().join("desktop").join("package.json");
    let original = fs::read(&manifest_path).expect("read manifest");
    let runner = RecordingRunner::new(Mutation::CorruptManifestAndSucceed, 0);
    let receipt = sms_dsh::install_dsh_plugin(
        &paths,
        &InstallDshRequest {
            dry_run: false,
            name: "example-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("failed operation returns a receipt");
    assert_eq!(receipt.status, ReceiptStatus::Failed);
    assert_eq!(fs::read(&manifest_path).expect("read manifest"), original);
    env.assert_unchanged().expect("isolated temp files only");
}

#[tokio::test]
async fn secret_values_never_leak_through_report_scan_or_receipt() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        json!({"example-plugin": "^1.0.0"}),
        json!([]),
        Some(&format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n"
        )),
    );
    let report = scan_profiles(paths.profiles_dir());
    let json = serde_json::to_string(&report).expect("report json");
    let text = format_dsh_plugins_report(&report);
    assert!(!json.contains(SYNTHETIC_SECRET));
    assert!(!text.contains(SYNTHETIC_SECRET));
    let runner = RecordingRunner::new(Mutation::None, 1);
    let receipt = sms_dsh::install_dsh_plugin(
        &paths,
        &InstallDshRequest {
            dry_run: false,
            name: "new-plugin".to_string(),
            profile: "desktop".to_string(),
        },
        &runner,
        env.clock.as_ref(),
        CancellationToken::new(),
    )
    .await
    .expect("failed operation receipt");
    assert!(!receipt_repr(&receipt).contains(SYNTHETIC_SECRET));
    env.assert_unchanged().expect("read-only");
}

#[cfg(unix)]
#[test]
fn symlink_inside_profile_is_not_followed_or_backed_up() {
    use std::os::unix::fs::symlink;

    let (env, paths) = setup();
    write_profile(&paths, "empty", json!({}), json!([]), None);
    let outside = env.root_path().join("outside-sentinel.txt");
    fs::write(&outside, b"outside-sensitive-content").expect("outside file");
    symlink(
        &outside,
        paths.profiles_dir().join("empty").join("escape-link"),
    )
    .expect("create symlink");
    let store = DshBackupStore::new(&paths);
    let error = store
        .create_profile_backup("empty", env.clock.as_ref())
        .expect_err("symlink must be rejected");
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!paths.backups_dir().exists());
    env.assert_unchanged().expect("outside content untouched");
}

fn receipt_repr(receipt: &sms_contracts::OperationReceipt) -> String {
    serde_json::to_string(receipt).expect("receipt json")
}
