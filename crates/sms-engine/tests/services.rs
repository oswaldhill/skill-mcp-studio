use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use sms_contracts::*;
use sms_data::backup_catalog::ALL_SOURCE_IDS;
use sms_dsh::{DshBackupStore, DshPaths};
use sms_engine::diagnostics::ExternalToolInputs;
use sms_engine::{AppDependencies, AppServices};
use sms_foundation::paths::FakePathDialog;
use sms_foundation::process::ScriptedProcessSpec;
use sms_foundation::{
    sha256_file, CancellationToken, Clock, FaultPlan, ReqwestHttpClient, TestEnvironment,
};
use sms_skills::backup::upgrade_backup_skill;
use url::Url;
use walkdir::WalkDir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn tree_fingerprint(root: &Path) -> Vec<(String, String)> {
    if !root.exists() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap();
        if entry.path() == root {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = fs::symlink_metadata(entry.path()).unwrap();
        let value = if metadata.file_type().is_symlink() {
            format!("link:{}", fs::read_link(entry.path()).unwrap().display())
        } else if metadata.is_dir() {
            "dir".to_string()
        } else {
            format!(
                "file:{}:{}",
                sha256_file(entry.path()).unwrap(),
                metadata.len()
            )
        };
        rows.push((relative, value));
    }
    rows.sort();
    rows
}

fn write_config(env: &TestEnvironment, unified: &Path, extra: &str) {
    let path = env.paths.config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let unified = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &path,
        format!("schema_version: 1\nunified_skills_dir: {unified}\n{extra}"),
    )
    .unwrap();
}

const CURSOR_TOOLS_YAML: &str = "tools:
  - name: Cursor
    type: AI IDE
    skills_paths:
      - \"~/.cursor/skills\"
    config_path: \"~/.cursor/mcp.json\"
    format: json
    fix_supported: true
";

fn write_skill(unified: &Path, name: &str, description: &str) {
    let directory = unified.join(name);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n"),
    )
    .unwrap();
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn create_dir_link(target: &Path, link: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

fn grant_path(
    services: &AppServices,
    path: &Path,
    mode: PathGrantMode,
    scope: PathScope,
) -> PathGrantToken {
    let dialog = FakePathDialog::new();
    dialog.push_path(path.to_path_buf());
    services
        .select_path(
            &dialog,
            &SelectPathRequest {
                mode,
                scope,
                title: Some("synthetic selection".to_string()),
            },
        )
        .unwrap()
        .selected
        .expect("selected path")
        .token
}

fn cursor_config_path(env: &TestEnvironment) -> PathBuf {
    let entries = sms_config::builtin_registry(sms_config::RegistryPlatform::current()).unwrap();
    let cursor = entries
        .into_iter()
        .find(|entry| entry.name == "Cursor")
        .expect("builtin Cursor entry");
    let raw = cursor.config_path.expect("Cursor config path");
    sms_config::registry::expand_registry_path(&raw, env.home_dir())
}

fn write_cursor_config(env: &TestEnvironment, value: &Value) -> PathBuf {
    let path = cursor_config_path(env);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    path
}

fn write_valid_usage(env: &TestEnvironment) {
    let dir = env
        .home_dir()
        .join(".codex")
        .join("sessions")
        .join("2025")
        .join("12")
        .join("20");
    fs::create_dir_all(&dir).unwrap();
    let record = json!({
        "timestamp": "2025-12-20T00:00:00Z",
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "read_file",
            "arguments": "{\"path\":\"skills/other-skill/SKILL.md\"}"
        }
    });
    fs::write(
        dir.join("session-a.jsonl"),
        format!("{}\n", serde_json::to_string(&record).unwrap()),
    )
    .unwrap();
}

fn registry_page(servers: Vec<Value>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_string(
        json!({
            "servers": servers,
            "metadata": {}
        })
        .to_string(),
    )
}

fn remote_server(name: &str, version: &str) -> Value {
    json!({
        "server": {
            "name": name,
            "title": name.rsplit('/').next().unwrap_or(name),
            "description": "synthetic registry entry",
            "version": version,
            "remotes": [{"type": "streamable-http", "url": "https://example.invalid/mcp"}]
        }
    })
}

#[test]
fn recovery_failure_blocks_writes_but_allows_reads_and_dry_run() {
    let env = TestEnvironment::new().unwrap();
    let log_dir = env.paths.transaction_log_dir();
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(log_dir.join("broken.json"), b"{not-json").unwrap();

    let services = AppServices::from_test_environment(&env).unwrap();
    assert!(services.writes_blocked());
    let error = services.recovery_error().expect("recovery error");
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert!(services.ensure_writable().is_err());

    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    assert_eq!(snapshot.schema_version, 1);
    let comparison = services
        .get_snapshot_comparison(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    assert_eq!(comparison.status, SnapshotComparisonStatus::Fresh);
    assert!(comparison.is_first);

    let before = tree_fingerprint(env.root_path());
    let dry = services
        .set_setting(&SetSettingRequest {
            dry_run: true,
            key: "language".to_string(),
            value: json!("en"),
        })
        .unwrap();
    assert_eq!(dry.status, ReceiptStatus::Planned);
    assert_eq!(before, tree_fingerprint(env.root_path()));

    let blocked = services
        .set_setting(&SetSettingRequest {
            dry_run: false,
            key: "language".to_string(),
            value: json!("en"),
        })
        .unwrap_err();
    assert_eq!(blocked.code, ErrorCode::BlockedPolicy);
    assert!(blocked.message.contains("recovery"));
    assert_eq!(before, tree_fingerprint(env.root_path()));

    let blocked_snapshot = services
        .generate_snapshot_and_compare(&GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        })
        .unwrap_err();
    assert_eq!(blocked_snapshot.code, ErrorCode::BlockedPolicy);
    assert!(!env.paths.last_snapshot_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));
    env.assert_unchanged().unwrap();
}

#[test]
fn snapshot_comparison_is_read_only_and_corruption_is_never_overwritten() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "demo", "synthetic skill");
    let services = AppServices::from_test_environment(&env).unwrap();

    let before = tree_fingerprint(env.root_path());
    let snapshot_request = GetSnapshotRequest {
        only: Vec::new(),
        profile: None,
    };
    let snapshot = services.get_snapshot(&snapshot_request).unwrap();
    assert_eq!(snapshot.schema_version, 1);
    let refreshed = services.refresh_snapshot(&snapshot_request).unwrap();
    assert_eq!(refreshed.schema_version, 1);
    let comparison = services.get_snapshot_comparison(&snapshot_request).unwrap();
    assert_eq!(comparison.status, SnapshotComparisonStatus::Fresh);
    assert!(comparison.is_first);
    assert!(!comparison.has_changes);
    let _queue = services
        .get_priority_queue(&GetPriorityQueueRequest { profile: None })
        .unwrap();
    let _audit = services
        .run_audit(&RunAuditRequest { profile: None })
        .unwrap();
    let _diagnostics = services.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
    assert!(!env.paths.last_snapshot_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));

    let dry = services
        .generate_snapshot_and_compare(&GenerateSnapshotRequest {
            dry_run: true,
            profile: None,
        })
        .unwrap();
    assert_eq!(dry.status, SnapshotComparisonStatus::Fresh);
    assert!(!env.paths.last_snapshot_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));

    let written = services
        .generate_snapshot_and_compare(&GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        })
        .unwrap();
    assert_eq!(written.status, SnapshotComparisonStatus::Fresh);
    let snapshot_path = env.paths.last_snapshot_path();
    assert!(snapshot_path.is_file());

    let after_write = tree_fingerprint(env.root_path());
    let unchanged = services.get_snapshot_comparison(&snapshot_request).unwrap();
    assert_eq!(unchanged.status, SnapshotComparisonStatus::Unchanged);
    assert!(!unchanged.is_first);
    assert!(!unchanged.has_changes);
    assert_eq!(after_write, tree_fingerprint(env.root_path()));

    fs::write(&snapshot_path, b"{broken snapshot").unwrap();
    let corrupt_bytes = fs::read(&snapshot_path).unwrap();
    let after_corrupt = tree_fingerprint(env.root_path());
    let corrupt = services.get_snapshot_comparison(&snapshot_request).unwrap();
    assert_eq!(corrupt.status, SnapshotComparisonStatus::Corrupt);
    assert!(!corrupt.is_first);
    assert!(corrupt.corrupt_reason.is_some());
    assert_eq!(after_corrupt, tree_fingerprint(env.root_path()));

    for dry_run in [true, false] {
        let error = services
            .generate_snapshot_and_compare(&GenerateSnapshotRequest {
                dry_run,
                profile: None,
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
        assert_eq!(fs::read(&snapshot_path).unwrap(), corrupt_bytes);
        assert_eq!(after_corrupt, tree_fingerprint(env.root_path()));
    }
    env.assert_unchanged().unwrap();
}

#[test]
fn snapshot_exposes_real_install_evidence_and_skill_metadata() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "tools:
  - name: Cursor
    type: AI IDE
    skills_paths:
      - \"~/.cursor/skills\"
    config_path: \"~/.cursor/mcp.json\"
    format: json
    fix_supported: true
    install:
      app_bundles:
        - \"~/FakeCursor.app\"
",
    );
    write_skill(&unified, "demo", "Synthetic demo description");
    let cursor_app = env.home_dir().join("FakeCursor.app");
    fs::create_dir_all(&cursor_app).unwrap();
    let cursor_config = env.home_dir().join(".cursor").join("mcp.json");
    if let Some(parent) = cursor_config.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&cursor_config, b"{\"mcpServers\":{}}").unwrap();
    create_dir_link(&unified, &env.home_dir().join(".cursor").join("skills"));

    let services = AppServices::from_test_environment(&env).unwrap();
    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    let cursor = snapshot
        .agents
        .iter()
        .find(|agent| agent.name == "Cursor")
        .expect("Cursor agent");
    assert!(cursor.installed);
    assert_eq!(cursor.install_state, "installed");
    assert_eq!(
        cursor.app_paths,
        vec![cursor_app.to_string_lossy().into_owned()]
    );
    assert!(cursor
        .config_paths
        .iter()
        .any(|path| path.ends_with(".cursor/mcp.json")));
    assert!(cursor.skills_dir_found);
    assert_eq!(cursor.skills_total, 1);
    assert_eq!(cursor.skills_enabled_count, 1);
    assert!(cursor.skills_compliant);
    assert_eq!(cursor.skill_link_form, SkillLinkForm::Root);
    assert_eq!(cursor.expanded_paths.len(), 1);
    assert!(cursor.expanded_paths[0].ends_with(".cursor/skills"));
    assert_eq!(
        snapshot.skills.skill_meta["demo"].description,
        "Synthetic demo description"
    );
}

#[test]
fn english_mode_localizes_backend_diagnostics_and_priority_queue() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "settings:\n  language: en\ntools:\n  - name: Demo\n    type: AI Agent\n    config_path: \"~/.demo/mcp.json\"\n",
    );
    write_skill(&unified, "demo", "Synthetic demo description");
    let demo_config = env.home_dir().join(".demo").join("mcp.json");
    fs::create_dir_all(demo_config.parent().unwrap()).unwrap();
    fs::write(&demo_config, b"{}").unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();

    let diagnostics = services.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
    assert!(!diagnostics.checks.is_empty());
    for check in &diagnostics.checks {
        assert!(!contains_cjk(&check.title), "title: {}", check.title);
        assert!(!contains_cjk(&check.detail), "detail: {}", check.detail);
        assert!(!contains_cjk(&check.layer), "layer: {}", check.layer);
    }
    assert_eq!(diagnostics.groups[0].id, "R Host");
    assert!(diagnostics
        .checks
        .iter()
        .any(|check| check.id == "env.platform" && check.title == "Operating system"));

    let queue = services
        .get_priority_queue(&GetPriorityQueueRequest { profile: None })
        .unwrap();
    assert!(queue
        .items
        .iter()
        .any(|item| item.id == "agent-config-only:Demo"));
    for item in &queue.items {
        assert!(!contains_cjk(&item.title), "title: {}", item.title);
        assert!(!contains_cjk(&item.action), "action: {}", item.action);
    }
}

#[test]
fn add_client_install_evidence_survives_management_snapshot() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    write_skill(&unified, "demo", "Synthetic demo description");
    let app_bundle = env.home_dir().join("FakeClient.app");
    fs::create_dir_all(&app_bundle).unwrap();
    let config_path = env.home_dir().join(".fake-client").join("mcp.json");
    fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    fs::write(&config_path, b"{}").unwrap();
    let skills_path = env.home_dir().join(".fake-client").join("skills");
    fs::create_dir_all(&skills_path).unwrap();

    let input = sms_config::DiscoveredClientInput {
        name: "Fake Client".to_string(),
        skills_path: Some(skills_path.to_string_lossy().into_owned()),
        client_type: Some("AI Agent".to_string()),
        config_path: Some(config_path.to_string_lossy().into_owned()),
        mcp_format: Some("json".to_string()),
        mcp_key_path: vec!["mcpServers".to_string()],
        mcp_attach: Vec::new(),
        install: Some(sms_config::InstallEvidence {
            app_bundles: vec![app_bundle.to_string_lossy().into_owned()],
            commands: Vec::new(),
            config_paths: vec![config_path.to_string_lossy().into_owned()],
        }),
        aliases: Vec::new(),
        scan_dir: None,
    };
    assert_eq!(
        sms_config::add_discovered_client(&env.paths, &input, false, true)
            .unwrap()
            .status,
        "ok"
    );

    let services = AppServices::from_test_environment(&env).unwrap();
    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    let agent = snapshot
        .agents
        .iter()
        .find(|agent| agent.name == "Fake Client")
        .expect("added client agent");
    assert!(agent.installed);
    assert_eq!(agent.install_state, "installed");
    assert!(agent
        .app_paths
        .iter()
        .any(|path| path.ends_with("FakeClient.app")));
    assert!(agent
        .config_paths
        .iter()
        .any(|path| path.ends_with(".fake-client/mcp.json")));
    assert!(snapshot
        .mcp
        .clients
        .iter()
        .any(|client| client.name == "Fake Client"));
    assert!(snapshot
        .skills
        .clients_states
        .iter()
        .any(|client| client.name == "Fake Client"));
    assert!(
        !snapshot
            .discovered_candidates
            .iter()
            .any(|client| client.name.eq_ignore_ascii_case("Fake Client")),
        "registered clients must not be reported as new auto-discovered candidates"
    );
}

#[test]
fn snapshot_reports_pending_auto_discovered_client_before_registration() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "auto_discover:\n  enabled: true\n  scan_paths:\n    - \"~/.config/*/skills\"\n",
    );
    write_skill(&unified, "demo", "Synthetic demo description");
    let discovered_skills = env
        .home_dir()
        .join(".config")
        .join("new-agent")
        .join("skills");
    fs::create_dir_all(&discovered_skills).unwrap();

    let services = AppServices::from_test_environment(&env).unwrap();
    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    let candidate = snapshot
        .discovered_candidates
        .iter()
        .find(|candidate| candidate.name == "new-agent")
        .expect("pending auto-discovered client");
    assert!(candidate
        .skills_paths
        .iter()
        .any(|path| path.ends_with(".config/new-agent/skills")));
    env.assert_unchanged().unwrap();
}

#[test]
fn auto_discovered_skill_directory_survives_management_snapshot() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "auto_discover:\n  enabled: true\n  scan_paths:\n    - \"~/.config/*/skills\"\n",
    );
    write_skill(&unified, "demo", "Synthetic demo description");
    let discovered_skills = env
        .home_dir()
        .join(".config")
        .join("new-agent")
        .join("skills");
    fs::create_dir_all(&discovered_skills).unwrap();

    let services = AppServices::from_test_environment(&env).unwrap();
    let discovery = services
        .discover_clients(&DiscoverClientsRequest { dry_run: false })
        .unwrap();
    assert!(discovery
        .found
        .iter()
        .any(|candidate| candidate.name == "new-agent"));

    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    let agent = snapshot
        .agents
        .iter()
        .find(|agent| agent.name == "new-agent")
        .expect("auto-discovered agent");
    assert!(agent.installed);
    assert_eq!(agent.install_state, "installed");
    assert!(agent
        .skills_paths
        .iter()
        .any(|path| path.ends_with(".config/new-agent/skills")));
    assert!(snapshot
        .skills
        .clients_states
        .iter()
        .any(|client| client.name == "new-agent"));
    assert!(
        snapshot.discovered_candidates.is_empty(),
        "a client already saved in discovered_tools.yaml must not be reported as new"
    );
}

#[test]
fn dsh_profile_delete_restore_and_empty_profile_boundaries_are_consistent() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    let dsh_paths = DshPaths::from_app_paths(&env.paths);
    for name in ["sibling", "plain"] {
        let profile = dsh_paths.profiles_dir().join(name);
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            profile.join("package.json"),
            format!("{{\"name\":\"{name}\"}}"),
        )
        .unwrap();
    }
    let services = AppServices::from_test_environment(&env).unwrap();

    let receipt = services
        .delete_dsh_profile(&DeleteProfileRequest {
            confirm_name: "plain".to_string(),
            dry_run: false,
            name: "plain".to_string(),
        })
        .unwrap();
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.sensitivity, Sensitivity::Internal);
    let backup = receipt.backup.as_ref().expect("backup record");
    assert!(!backup.sensitive);

    let backup_id = services
        .get_data_recovery_overview()
        .unwrap()
        .dsh_backups
        .into_iter()
        .find(|entry| entry.label.contains("plain"))
        .expect("listed plain backup")
        .backup_id;
    let restored = services
        .restore_backup(&RestoreBackupRequest {
            backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("plain-restored".to_string()),
        })
        .unwrap();
    assert_eq!(restored.receipt.status, ReceiptStatus::Succeeded);
    assert!(dsh_paths
        .profiles_dir()
        .join("plain-restored/package.json")
        .is_file());

    let zero = dsh_paths.profiles_dir().join("zero");
    fs::create_dir_all(&zero).unwrap();
    let preview = services
        .preview_delete_dsh_profile(&ProfileRequest {
            name: "zero".to_string(),
        })
        .unwrap();
    assert!(!preview.allowed);
    let error = services
        .delete_dsh_profile(&DeleteProfileRequest {
            confirm_name: "zero".to_string(),
            dry_run: false,
            name: "zero".to_string(),
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(zero.is_dir());
    assert!(!services
        .get_data_recovery_overview()
        .unwrap()
        .dsh_backups
        .iter()
        .any(|entry| entry.label.contains("zero")));
}

#[test]
fn cleanup_preview_apply_and_snooze_use_persisted_state_and_revision() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "unused-skill", "synthetic unused skill");
    let link = env
        .home_dir()
        .join(".cursor")
        .join("skills")
        .join("unused-skill");
    create_dir_link(&unified.join("unused-skill"), &link);
    write_valid_usage(&env);
    let services = AppServices::from_test_environment(&env).unwrap();
    let now = env.clock.now();

    let preview = services
        .preview_skill_cleanup(&PreviewRequest {
            filter: CleanupFilter::Days14,
            now,
        })
        .unwrap();
    assert!(preview.default_selection_allowed);
    assert!(!preview.snoozed);
    let item = preview
        .items
        .iter()
        .find(|item| item.name == "unused-skill")
        .expect("unused skill candidate");
    assert_eq!(item.reason, "never_used");
    assert_eq!(item.actionable_links, 1);

    let seven = services
        .preview_skill_cleanup(&PreviewRequest {
            filter: CleanupFilter::Days7,
            now,
        })
        .unwrap();
    assert_eq!(seven.preview_revision, preview.preview_revision);

    let state_path = env.paths.cleanup_state_path();
    let before_snooze = tree_fingerprint(env.root_path());
    let dry_snooze = services
        .set_skill_cleanup_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_snooze.status, "dry-run");
    assert!(!state_path.exists());
    assert_eq!(before_snooze, tree_fingerprint(env.root_path()));

    let snoozed = services
        .set_skill_cleanup_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        })
        .unwrap();
    assert!(snoozed.changed);
    assert!(snoozed.state.dismissed);
    assert!(state_path.is_file());

    let preview_snoozed = services
        .preview_skill_cleanup(&PreviewRequest {
            filter: CleanupFilter::Days14,
            now,
        })
        .unwrap();
    assert!(preview_snoozed.snoozed);
    assert_ne!(preview_snoozed.preview_revision, preview.preview_revision);

    let before_stale = tree_fingerprint(env.root_path());
    let stale = services
        .apply_skill_cleanup(&ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some("stale".to_string()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["unused-skill".to_string()],
        })
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::StalePreview);
    assert_eq!(before_stale, tree_fingerprint(env.root_path()));

    let dry_apply = services
        .apply_skill_cleanup(&ApplyCleanupRequest {
            dry_run: true,
            expected_preview_revision: Some(preview_snoozed.preview_revision.clone()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["unused-skill".to_string()],
        })
        .unwrap();
    assert!(dry_apply.dry_run);
    assert!(dry_apply.ok);
    assert_eq!(dry_apply.results[0].status, "dry-run");
    assert!(fs::symlink_metadata(&link).is_ok());
    assert_eq!(before_stale, tree_fingerprint(env.root_path()));

    let applied = services
        .apply_skill_cleanup(&ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some(preview_snoozed.preview_revision),
            filter: CleanupFilter::Days14,
            skill_names: vec!["unused-skill".to_string()],
        })
        .unwrap();
    assert!(applied.ok);
    assert_eq!(applied.results[0].status, "updated");
    assert!(fs::symlink_metadata(&link).is_err());
    assert!(unified.join("unused-skill").join("SKILL.md").is_file());
    assert!(applied.receipt.backup.is_none());
    assert!(applied
        .post_preview
        .as_ref()
        .is_some_and(|preview| preview.snoozed));
    env.assert_unchanged().unwrap();
}

#[test]
fn data_recovery_overview_and_config_backup_restore_use_stable_backup_ids() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    let original = json!({
        "mcpServers": {
            "demo": {"url": "https://example.invalid/mcp"}
        }
    });
    let config_path = write_cursor_config(&env, &original);
    let services = AppServices::from_test_environment(&env).unwrap();

    let empty = services.get_data_recovery_overview().unwrap();
    let ids: Vec<&str> = empty
        .sources
        .iter()
        .map(|source| source.id.as_str())
        .collect();
    assert_eq!(ids, ALL_SOURCE_IDS);
    let export_source = empty
        .sources
        .iter()
        .find(|source| source.id == "config_export")
        .expect("config_export source");
    assert_eq!(export_source.scope, "config_export");
    assert!(!export_source.contains_secrets);
    assert!(empty.config_backups.is_empty());
    assert!(empty.skill_workspace_backups.is_empty());
    assert!(empty.skill_workspace_trash.is_empty());

    let before_dry = tree_fingerprint(env.root_path());
    let dry = services
        .create_backup(&CreateBackupRequest {
            dry_run: true,
            scope: BackupScope::ConfigBackups,
        })
        .unwrap();
    assert_eq!(dry.status, ReceiptStatus::Planned);
    assert_eq!(before_dry, tree_fingerprint(env.root_path()));

    let created = services
        .create_backup(&CreateBackupRequest {
            dry_run: false,
            scope: BackupScope::ConfigBackups,
        })
        .unwrap();
    assert_eq!(created.status, ReceiptStatus::Succeeded);
    assert!(created.backup.is_some());
    let overview = services.get_data_recovery_overview().unwrap();
    assert!(!overview.config_backups.is_empty());
    let listed = services
        .list_config_backups(&ListConfigBackupsRequest {
            client: "Cursor".to_string(),
        })
        .unwrap();
    let listed_ids: BTreeSet<String> = listed
        .backups
        .iter()
        .map(|entry| entry.backup_id.clone())
        .collect();
    let overview_ids: BTreeSet<String> = overview
        .config_backups
        .iter()
        .map(|entry| entry.backup_id.clone())
        .collect();
    assert_eq!(listed_ids, overview_ids);
    let backup_id = listed
        .backups
        .first()
        .expect("config backup entry")
        .backup_id
        .clone();

    let modified = json!({
        "mcpServers": {
            "changed": {"url": "https://example.invalid/mcp"}
        }
    });
    fs::write(&config_path, serde_json::to_vec_pretty(&modified).unwrap()).unwrap();
    let modified_bytes = fs::read(&config_path).unwrap();
    let bak_count = |root: &Path| -> usize {
        fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
            .count()
    };
    let before_baks = bak_count(config_path.parent().unwrap());

    let planned = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: backup_id.clone(),
            dry_run: true,
            source_kind: BackupSourceKind::ConfigBackup,
            target_name: None,
        })
        .unwrap();
    assert_eq!(planned.receipt.status, ReceiptStatus::Planned);
    assert!(planned.restored.is_empty());
    assert_eq!(fs::read(&config_path).unwrap(), modified_bytes);
    assert_eq!(bak_count(config_path.parent().unwrap()), before_baks);

    let restored = services
        .restore_backup(&RestoreBackupRequest {
            backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::ConfigBackup,
            target_name: None,
        })
        .unwrap();
    assert_eq!(restored.receipt.status, ReceiptStatus::Succeeded);
    assert!(!restored.restored.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&config_path).unwrap()).unwrap(),
        original
    );
    assert_eq!(bak_count(config_path.parent().unwrap()), before_baks + 1);
    let operations = services
        .list_operations(&ListOperationsRequest {
            cursor: None,
            limit: 100,
        })
        .unwrap();
    assert!(operations
        .items
        .iter()
        .any(|receipt| receipt.id == restored.receipt.id));
    env.assert_unchanged().unwrap();
}

#[test]
fn backup_restore_routes_dsh_skill_and_rolls_back_on_fault() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    write_skill(&unified, "demo", "synthetic skill");
    fs::write(unified.join("demo").join("data.txt"), b"v1").unwrap();

    let dsh_paths = DshPaths::from_app_paths(&env.paths);
    let work_profile = dsh_paths.profiles_dir().join("work");
    fs::create_dir_all(work_profile.join("config")).unwrap();
    fs::write(
        work_profile.join("package.json"),
        br#"{"name":"synthetic-profile","dependencies":{}}"#,
    )
    .unwrap();
    fs::write(
        work_profile.join("cordis.patch.yml"),
        b"- id: synthetic\n  config:\n    value: test\n",
    )
    .unwrap();
    let dsh_backup = DshBackupStore::new(&dsh_paths)
        .create_profile_backup("work", env.clock.as_ref())
        .unwrap();

    let upgraded = upgrade_backup_skill(&env.paths, &unified, "demo", 2);
    assert_eq!(upgraded.status, "ok");
    let upgrade_snapshot = Path::new(&upgraded.path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let upgrade_id = format!("demo/{upgrade_snapshot}");

    let services = AppServices::from_test_environment(&env).unwrap();
    let overview = services.get_data_recovery_overview().unwrap();
    assert!(overview
        .dsh_backups
        .iter()
        .any(|entry| entry.backup_id == dsh_backup.backup_id));
    assert!(overview
        .skill_backups
        .iter()
        .any(|entry| entry.backup_id == upgrade_id));

    let restored_profile = dsh_paths.profiles_dir().join("work-restored");
    let dry = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: dsh_backup.backup_id.clone(),
            dry_run: true,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("work-restored".to_string()),
        })
        .unwrap();
    assert_eq!(dry.receipt.status, ReceiptStatus::Planned);
    assert!(!restored_profile.exists());

    let real = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: dsh_backup.backup_id.clone(),
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("work-restored".to_string()),
        })
        .unwrap();
    assert_eq!(real.receipt.status, ReceiptStatus::Succeeded);
    assert!(restored_profile.join("package.json").is_file());
    assert!(restored_profile.join("cordis.patch.yml").is_file());

    let desktop = dsh_paths.profiles_dir().join("desktop");
    fs::create_dir_all(&desktop).unwrap();
    fs::write(desktop.join("package.json"), br#"{"name":"desktop"}"#).unwrap();
    let desktop_before = tree_fingerprint(&desktop);
    let blocked = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: dsh_backup.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some("desktop".to_string()),
        })
        .unwrap_err();
    assert_eq!(blocked.code, ErrorCode::BlockedPolicy);
    assert_eq!(desktop_before, tree_fingerprint(&desktop));

    fs::write(unified.join("demo").join("data.txt"), b"v2").unwrap();
    let skill_dry = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: upgrade_id.clone(),
            dry_run: true,
            source_kind: BackupSourceKind::SkillBackup,
            target_name: Some("demo".to_string()),
        })
        .unwrap();
    assert_eq!(skill_dry.receipt.status, ReceiptStatus::Planned);
    assert_eq!(
        fs::read(unified.join("demo").join("data.txt")).unwrap(),
        b"v2"
    );

    let skill_restored = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: upgrade_id.clone(),
            dry_run: false,
            source_kind: BackupSourceKind::SkillBackup,
            target_name: Some("demo".to_string()),
        })
        .unwrap();
    assert_eq!(skill_restored.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(
        fs::read(unified.join("demo").join("data.txt")).unwrap(),
        b"v1"
    );

    let backup_receipt = services
        .backup_skill(&BackupSkillRequest {
            dry_run: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(backup_receipt.status, ReceiptStatus::Succeeded);
    let overview = services.get_data_recovery_overview().unwrap();
    let workspace_entry = overview
        .skill_workspace_backups
        .first()
        .expect("workspace backup entry")
        .clone();
    fs::write(unified.join("demo").join("data.txt"), b"v3").unwrap();
    let workspace_restore = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: workspace_entry.backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::SkillWorkspace,
            target_name: Some("demo".to_string()),
        })
        .unwrap();
    assert_eq!(workspace_restore.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(
        fs::read(unified.join("demo").join("data.txt")).unwrap(),
        b"v1"
    );

    fs::write(unified.join("demo").join("data.txt"), b"before-fault").unwrap();
    let fault_services = AppServices::with_dependencies(
        env.paths.clone(),
        AppDependencies::from_test_environment(&env).with_restore_faults(FaultPlan {
            fail_after_replace: Some(0),
            ..FaultPlan::default()
        }),
    )
    .unwrap();
    let fault = fault_services
        .restore_backup(&RestoreBackupRequest {
            backup_id: upgrade_id,
            dry_run: false,
            source_kind: BackupSourceKind::SkillBackup,
            target_name: Some("demo".to_string()),
        })
        .unwrap_err();
    assert_eq!(fault.code, ErrorCode::ExecutionError, "fault: {fault:?}");
    assert_eq!(
        fs::read(unified.join("demo").join("data.txt")).unwrap(),
        b"before-fault"
    );
    env.assert_unchanged().unwrap();
}

#[test]
fn path_grants_and_client_settings_enforce_types_dry_run_and_single_use() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();

    let granted_root = env.root_path().join("granted-root");
    let skills_dir = granted_root.join("skills");
    let config_file = granted_root.join("cursor-mcp.json");
    fs::create_dir_all(&skills_dir).unwrap();
    fs::write(&config_file, b"{}").unwrap();

    let path_token = grant_path(
        &services,
        &skills_dir,
        PathGrantMode::Directory,
        PathScope::UserSelectedRoot,
    );
    let file_token = grant_path(
        &services,
        &config_file,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let forged = PathGrantToken::from_registry_value("not-a-issued-grant".to_string());

    let wrong_command_type = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            field: "commands".to_string(),
            values: vec![ToolPathValue::Path(path_token.clone())],
        })
        .unwrap_err();
    assert_eq!(wrong_command_type.code, ErrorCode::InvalidArgument);

    let wrong_path_type = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            field: "app_bundles".to_string(),
            values: vec![ToolPathValue::Command("cursor".to_string())],
        })
        .unwrap_err();
    assert_eq!(wrong_path_type.code, ErrorCode::InvalidArgument);

    let forged_error = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            field: "app_bundles".to_string(),
            values: vec![ToolPathValue::Path(forged.clone())],
        })
        .unwrap_err();
    assert_eq!(forged_error.code, ErrorCode::BlockedPolicy);

    let before = tree_fingerprint(env.root_path());
    let dry_tool_path = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            field: "app_bundles".to_string(),
            values: vec![ToolPathValue::Path(path_token.clone())],
        })
        .unwrap();
    assert_eq!(dry_tool_path.status, ReceiptStatus::Planned);
    assert_eq!(before, tree_fingerprint(env.root_path()));

    let real_tool_path = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: false,
            field: "app_bundles".to_string(),
            values: vec![ToolPathValue::Path(path_token.clone())],
        })
        .unwrap();
    assert_eq!(real_tool_path.status, ReceiptStatus::Succeeded);
    let canonical_skills = fs::canonicalize(&skills_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        services.get_settings().unwrap().tool_paths["Cursor"]["app_bundles"],
        canonical_skills
    );
    let consumed = services
        .set_tool_path(&SetToolPathRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            field: "app_bundles".to_string(),
            values: vec![ToolPathValue::Path(path_token)],
        })
        .unwrap_err();
    assert_eq!(consumed.code, ErrorCode::BlockedPolicy);

    let client_path_token = grant_path(
        &services,
        &skills_dir,
        PathGrantMode::Directory,
        PathScope::UserSelectedRoot,
    );
    let wrong_client_field = services
        .set_client_path(&SetClientPathRequest {
            name: "Cursor".to_string(),
            field: "commands".to_string(),
            values: vec![file_token.clone()],
            dry_run: true,
        })
        .unwrap_err();
    assert_eq!(wrong_client_field.code, ErrorCode::InvalidArgument);

    let wrong_mode = services
        .set_client_path(&SetClientPathRequest {
            name: "Cursor".to_string(),
            field: "skills_path".to_string(),
            values: vec![file_token],
            dry_run: true,
        })
        .unwrap_err();
    assert_eq!(wrong_mode.code, ErrorCode::BlockedPolicy);

    let before_client_dry = tree_fingerprint(env.root_path());
    let dry_client_path = services
        .set_client_path(&SetClientPathRequest {
            name: "Cursor".to_string(),
            field: "skills_path".to_string(),
            values: vec![client_path_token.clone()],
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_client_path.status, ReceiptStatus::Planned);
    assert_eq!(before_client_dry, tree_fingerprint(env.root_path()));

    let real_client_path = services
        .set_client_path(&SetClientPathRequest {
            name: "Cursor".to_string(),
            field: "skills_path".to_string(),
            values: vec![client_path_token],
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_client_path.status, ReceiptStatus::Succeeded);
    assert_eq!(
        services.get_settings().unwrap().tool_paths["Cursor"]["skills_path"],
        canonical_skills
    );
    assert!(
        services
            .reset_tool_path(&ResetToolPathRequest {
                client: "Cursor".to_string(),
                dry_run: false,
                field: "app_bundles".to_string(),
            })
            .unwrap()
            .status
            == ReceiptStatus::Succeeded
    );
    assert!(
        services
            .reset_client_path(&ResetClientPathRequest {
                name: "Cursor".to_string(),
                dry_run: false,
                field: "skills_path".to_string(),
            })
            .unwrap()
            .status
            == ReceiptStatus::Succeeded
    );

    let new_unified = env.root_path().join("new-unified");
    fs::create_dir_all(&new_unified).unwrap();
    let unified_token = grant_path(
        &services,
        &new_unified,
        PathGrantMode::Directory,
        PathScope::UserSelectedRoot,
    );
    let before_unified_dry = tree_fingerprint(env.root_path());
    let dry_unified = services
        .set_unified_dir(&SetUnifiedDirRequest {
            path: unified_token.clone(),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_unified.status, ReceiptStatus::Planned);
    assert_eq!(before_unified_dry, tree_fingerprint(env.root_path()));
    let real_unified = services
        .set_unified_dir(&SetUnifiedDirRequest {
            path: unified_token,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_unified.status, ReceiptStatus::Succeeded);
    let canonical_unified = fs::canonicalize(&new_unified)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        services.get_settings().unwrap().unified_skills_dir,
        canonical_unified
    );

    let before_disabled_dry = tree_fingerprint(env.root_path());
    let dry_disabled = services
        .set_client_disabled(&SetClientDisabledRequest {
            name: "Cursor".to_string(),
            disabled: true,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_disabled.status, ReceiptStatus::Planned);
    assert_eq!(before_disabled_dry, tree_fingerprint(env.root_path()));
    let real_disabled = services
        .set_client_disabled(&SetClientDisabledRequest {
            name: "Cursor".to_string(),
            disabled: true,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_disabled.status, ReceiptStatus::Succeeded);
    let config = sms_config::load_config(&env.paths.config_path(), env.paths.user_home()).unwrap();
    assert!(config["disabled_tools"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("cursor"))));

    let read_root = env.root_path().join("read-root");
    fs::create_dir_all(&read_root).unwrap();
    let read_token = grant_path(
        &services,
        &read_root,
        PathGrantMode::Directory,
        PathScope::UserSelectedRoot,
    );
    let before_ai_dry = tree_fingerprint(env.root_path());
    let dry_ai = services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: vec![read_token.clone()],
            allow_local_reads: true,
            allow_modifications: false,
            allow_network_tools: false,
            dry_run: true,
            removed_read_roots: Vec::new(),
        })
        .unwrap();
    assert!(dry_ai.permissions.allow_local_reads);
    assert_eq!(before_ai_dry, tree_fingerprint(env.root_path()));

    let real_ai = services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: vec![read_token.clone()],
            allow_local_reads: true,
            allow_modifications: true,
            allow_network_tools: false,
            dry_run: false,
            removed_read_roots: Vec::new(),
        })
        .unwrap();
    assert!(real_ai.permissions.allow_modifications);
    assert_eq!(real_ai.permissions.allowed_read_roots.len(), 1);
    let reused_ai_token = services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: vec![read_token],
            allow_local_reads: true,
            allow_modifications: true,
            allow_network_tools: false,
            dry_run: true,
            removed_read_roots: Vec::new(),
        })
        .unwrap_err();
    assert_eq!(reused_ai_token.code, ErrorCode::BlockedPolicy);

    let before_unknown_removed = tree_fingerprint(env.root_path());
    let unknown_removed = services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: Vec::new(),
            allow_local_reads: true,
            allow_modifications: true,
            allow_network_tools: false,
            dry_run: false,
            removed_read_roots: vec!["/not-a-configured-root".to_string()],
        })
        .unwrap_err();
    assert_eq!(unknown_removed.code, ErrorCode::BlockedPolicy);
    assert_eq!(before_unknown_removed, tree_fingerprint(env.root_path()));
    env.assert_unchanged().unwrap();
}

#[test]
fn config_export_import_and_icloud_alias_are_transactional() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        &format!(
            "{CURSOR_TOOLS_YAML}settings:\n  patrol_enabled: true\nprofiles:\n  synthetic:\n    auth_token: synthetic-auth-value\n"
        ),
    );
    write_skill(&unified, "demo", "synthetic skill");
    let services = AppServices::from_test_environment(&env).unwrap();

    let export_dir = env.root_path().join("exports");
    fs::create_dir_all(&export_dir).unwrap();
    let export_path = export_dir.join("config-export.json");
    let export_token = grant_path(
        &services,
        &export_path,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let before_export = tree_fingerprint(env.root_path());
    let dry_export = services
        .export_config_bundle(&ExportConfigRequest {
            target: ExportConfigTarget::Path(export_token.clone()),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_export.status, "dry-run");
    assert!(!export_path.exists());
    assert_eq!(before_export, tree_fingerprint(env.root_path()));

    let exported = services
        .export_config_bundle(&ExportConfigRequest {
            target: ExportConfigTarget::Path(export_token.clone()),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(exported.status, "ok");
    assert!(export_path.is_file());
    let exported_text = fs::read_to_string(&export_path).unwrap();
    assert!(!exported_text.contains("synthetic-auth-value"));
    assert_eq!(
        exported.payload.profiles["synthetic"]["auth_token"],
        json!(sms_data::config_porter::REDACTED)
    );
    assert_eq!(exported.payload.kind, sms_data::config_porter::EXPORT_KIND);
    let consumed_export = services
        .export_config_bundle(&ExportConfigRequest {
            target: ExportConfigTarget::Path(export_token),
            dry_run: true,
        })
        .unwrap_err();
    assert_eq!(consumed_export.code, ErrorCode::BlockedPolicy);

    services
        .set_setting(&SetSettingRequest {
            dry_run: false,
            key: "patrol_enabled".to_string(),
            value: json!(false),
        })
        .unwrap();
    let before_import_config =
        sms_config::load_config(&env.paths.config_path(), env.paths.user_home()).unwrap();
    assert_eq!(
        before_import_config["settings"]["patrol_enabled"],
        json!(false)
    );

    let import_token = grant_path(
        &services,
        &export_path,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let before_import_dry = tree_fingerprint(env.root_path());
    let dry_import = services
        .import_config_bundle(&ImportConfigRequest {
            source: ImportConfigSource::Path(import_token.clone()),
            dry_run: true,
        })
        .unwrap();
    assert!(dry_import.dry_run);
    assert!(dry_import
        .changes
        .iter()
        .any(|change| change == "settings.patrol_enabled"));
    assert_eq!(before_import_dry, tree_fingerprint(env.root_path()));

    let imported = services
        .import_config_bundle(&ImportConfigRequest {
            source: ImportConfigSource::Path(import_token.clone()),
            dry_run: false,
        })
        .unwrap();
    assert!(!imported.dry_run);
    assert!(!imported.backups.is_empty());
    let after_import =
        sms_config::load_config(&env.paths.config_path(), env.paths.user_home()).unwrap();
    assert_eq!(after_import["settings"]["patrol_enabled"], json!(true));
    let consumed_import = services
        .import_config_bundle(&ImportConfigRequest {
            source: ImportConfigSource::Path(import_token),
            dry_run: true,
        })
        .unwrap_err();
    assert_eq!(consumed_import.code, ErrorCode::BlockedPolicy);

    let restricted = AppServices::with_dependencies(
        env.paths.clone(),
        AppDependencies::from_test_environment(&env).with_config_porter_platform(false),
    )
    .unwrap();
    let before_icloud = tree_fingerprint(env.root_path());
    let export_icloud = restricted
        .export_config_bundle(&ExportConfigRequest {
            target: ExportConfigTarget::ICloud,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(export_icloud.code, ErrorCode::BlockedPolicy);
    let import_icloud = restricted
        .import_config_bundle(&ImportConfigRequest {
            source: ImportConfigSource::ICloud,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(import_icloud.code, ErrorCode::BlockedPolicy);
    assert_eq!(before_icloud, tree_fingerprint(env.root_path()));
    env.assert_unchanged().unwrap();
}

#[test]
fn rules_and_locale_use_typed_sources_and_persist_through_config() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();

    let rules_list = services.list_rules().unwrap();
    assert!(rules_list
        .clients
        .iter()
        .any(|client| client.name == "Claude Code"));

    let target_rules = env.home_dir().join(".claude").join("CLAUDE.md");
    let before_rules = tree_fingerprint(env.root_path());
    let dry_content = services
        .write_rules(&WriteRulesRequest {
            client: "Claude Code".to_string(),
            source: RulesSource::Content("# synthetic rules\n".to_string()),
            index: Some(0),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_content.status, ReceiptStatus::Planned);
    assert!(!target_rules.exists());
    assert_eq!(before_rules, tree_fingerprint(env.root_path()));

    let real_content = services
        .write_rules(&WriteRulesRequest {
            client: "Claude Code".to_string(),
            source: RulesSource::Content("# synthetic rules\n".to_string()),
            index: Some(0),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_content.status, ReceiptStatus::Succeeded);
    assert_eq!(
        fs::read_to_string(&target_rules).unwrap(),
        "# synthetic rules\n"
    );
    let read = services
        .read_rules(&ReadRulesRequest {
            client: "Claude Code".to_string(),
            index: Some(0),
        })
        .unwrap();
    assert!(read.exists);
    assert_eq!(read.content, "# synthetic rules\n");

    let source_rules = env.root_path().join("rules-source.md");
    fs::write(&source_rules, "# rules from file\n").unwrap();
    let rules_token = grant_path(
        &services,
        &source_rules,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let before_file_dry = tree_fingerprint(env.root_path());
    let dry_file = services
        .write_rules(&WriteRulesRequest {
            client: "Claude Code".to_string(),
            source: RulesSource::File(rules_token.clone()),
            index: Some(0),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_file.status, ReceiptStatus::Planned);
    assert_eq!(before_file_dry, tree_fingerprint(env.root_path()));
    let real_file = services
        .write_rules(&WriteRulesRequest {
            client: "Claude Code".to_string(),
            source: RulesSource::File(rules_token),
            index: Some(0),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_file.status, ReceiptStatus::Succeeded);
    assert_eq!(
        fs::read_to_string(&target_rules).unwrap(),
        "# rules from file\n"
    );

    let shared_path = env.paths.shared_rules_path();
    let before_shared = tree_fingerprint(env.root_path());
    let dry_shared = services
        .set_shared_rules(&SetSharedRulesRequest {
            content: "# shared synthetic rules\n".to_string(),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_shared.status, ReceiptStatus::Planned);
    assert!(!shared_path.exists());
    assert_eq!(before_shared, tree_fingerprint(env.root_path()));
    services
        .set_shared_rules(&SetSharedRulesRequest {
            content: "# shared synthetic rules\n".to_string(),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(
        services.get_shared_rules().unwrap().content,
        "# shared synthetic rules\n"
    );
    let shared_audit = services.audit_shared_rules().unwrap();
    assert!(!shared_audit.clients.is_empty());
    services
        .toggle_shared_rules(&ToggleSharedRulesRequest {
            client: "Claude Code".to_string(),
            enabled: true,
            dry_run: true,
        })
        .unwrap();
    let dry_apply = services
        .apply_shared_rules(&ApplySharedRulesRequest {
            client: Some("Claude Code".to_string()),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_apply.status, ReceiptStatus::Planned);

    let languages = services.list_languages().unwrap();
    assert!(languages.builtin.iter().any(|item| item.code == "en"));
    let bundle = services
        .get_locale_bundle(&GetLocaleBundleRequest {
            code: "en".to_string(),
        })
        .unwrap();
    assert!(!bundle.entries.is_empty());

    let template = services
        .get_locale_template(&GetLocaleTemplateRequest {
            code: "demo-locale".to_string(),
        })
        .unwrap();
    let mut template_value: Value = serde_json::from_str(&template.content).unwrap();
    template_value["_meta"]["name"] = json!("Synthetic locale");
    let locale_source = env.root_path().join("demo-locale.json");
    fs::write(
        &locale_source,
        serde_json::to_vec_pretty(&template_value).unwrap(),
    )
    .unwrap();
    let locale_token = grant_path(
        &services,
        &locale_source,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let target_locale = env.paths.locales_dir().join("demo-locale.json");
    let before_locale_dry = tree_fingerprint(env.root_path());
    let dry_locale = services
        .import_locale(&ImportLocaleRequest {
            code: "demo-locale".to_string(),
            path: locale_token.clone(),
            overwrite: false,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_locale.status, ReceiptStatus::Planned);
    assert!(!target_locale.exists());
    assert_eq!(before_locale_dry, tree_fingerprint(env.root_path()));
    let real_locale = services
        .import_locale(&ImportLocaleRequest {
            code: "demo-locale".to_string(),
            path: locale_token,
            overwrite: false,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(real_locale.status, ReceiptStatus::Succeeded);
    assert!(target_locale.is_file());
    assert!(services
        .list_languages()
        .unwrap()
        .custom
        .iter()
        .any(|item| item.code == "demo-locale"));

    let before_language_dry = tree_fingerprint(env.root_path());
    let dry_language = services
        .set_language(&SetLanguageRequest {
            code: "demo-locale".to_string(),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_language.status, ReceiptStatus::Planned);
    assert_eq!(before_language_dry, tree_fingerprint(env.root_path()));
    services
        .set_language(&SetLanguageRequest {
            code: "demo-locale".to_string(),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(services.get_settings().unwrap().language, "demo-locale");
    assert_eq!(
        services
            .set_language(&SetLanguageRequest {
                code: "not-a-locale".to_string(),
                dry_run: true,
            })
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    env.assert_unchanged().unwrap();
}

#[test]
fn set_language_without_config_keeps_local_overrides_and_skill_count() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.unified_dir();
    write_skill(&unified, "alpha", "Alpha skill");
    write_skill(&unified, "beta", "Beta skill");
    let local_overrides = env.paths.local_overrides_path();
    fs::create_dir_all(local_overrides.parent().unwrap()).unwrap();
    fs::write(
        &local_overrides,
        format!(
            "unified_skills_dir: {}\n",
            serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap()
        ),
    )
    .unwrap();
    assert!(!env.paths.config_path().exists());

    let services = AppServices::from_test_environment(&env).unwrap();
    let request = ListSkillsRequest {
        client: None,
        profile: None,
    };
    assert_eq!(services.list_skills(&request).unwrap().total, 2);

    services
        .set_language(&SetLanguageRequest {
            code: "en".to_string(),
            dry_run: false,
        })
        .unwrap();

    assert_eq!(services.list_skills(&request).unwrap().total, 2);
    assert_eq!(services.get_settings().unwrap().language, "en");
    let config = fs::read_to_string(env.paths.config_path()).unwrap();
    assert!(config.contains("profile_sources"));
    assert!(config.contains("local_overrides.yaml"));
}

#[test]
fn skills_maintenance_clicklog_ignored_and_market_sources_use_real_state() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "demo", "synthetic demo skill");
    write_skill(&unified, "other", "synthetic other skill");
    fs::write(unified.join("demo").join("data.txt"), b"v1").unwrap();
    let demo_link = env.home_dir().join(".cursor").join("skills").join("demo");
    let services = AppServices::from_test_environment(&env).unwrap();

    let before_backup = tree_fingerprint(env.root_path());
    let dry_backup = services
        .backup_skill(&BackupSkillRequest {
            dry_run: true,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_backup.status, ReceiptStatus::Planned);
    assert_eq!(before_backup, tree_fingerprint(env.root_path()));
    let backed = services
        .backup_skill(&BackupSkillRequest {
            dry_run: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(backed.status, ReceiptStatus::Succeeded);
    assert!(backed.backup.is_some());
    let overview = services.get_data_recovery_overview().unwrap();
    let workspace_entry = overview
        .skill_workspace_backups
        .first()
        .expect("workspace backup entry")
        .clone();

    fs::write(unified.join("demo").join("data.txt"), b"changed").unwrap();
    let before_rollback_dry = tree_fingerprint(env.root_path());
    let dry_rollback = services
        .rollback_skill(&RollbackSkillRequest {
            backup_id: Some(workspace_entry.backup_id.clone()),
            dry_run: true,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_rollback.status, ReceiptStatus::Planned);
    assert_eq!(before_rollback_dry, tree_fingerprint(env.root_path()));
    let rollback = services
        .rollback_skill(&RollbackSkillRequest {
            backup_id: Some(workspace_entry.backup_id),
            dry_run: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(rollback.status, ReceiptStatus::Succeeded);
    assert_eq!(
        fs::read(unified.join("demo").join("data.txt")).unwrap(),
        b"v1"
    );

    let backups = services
        .list_skill_backups(&ListSkillBackupsRequest {
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(backups.skill, "demo");
    let stats = services.get_skill_backup_stats().unwrap();
    assert_eq!(stats.count, 0);
    let dry_prune = services
        .prune_skill_backups(&PruneSkillBackupsRequest {
            dry_run: true,
            keep: Some(1),
            skill: Some("demo".to_string()),
        })
        .unwrap();
    assert!(dry_prune.dry_run);
    let _lock_prune = services
        .prune_skill_lock(&PruneSkillLockRequest { dry_run: true })
        .unwrap();
    let _advice = services.get_merge_advice().unwrap();
    let _insight = services
        .get_skill_insight(&SkillInsightRequest { since: None })
        .unwrap();
    let _provenance = services.get_skill_provenance().unwrap();

    let before_toggle_dry = tree_fingerprint(env.root_path());
    let dry_toggle = services
        .toggle_skill(&ToggleSkillRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            enabled: true,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_toggle.status, ReceiptStatus::Planned);
    assert!(fs::symlink_metadata(&demo_link).is_err());
    assert_eq!(before_toggle_dry, tree_fingerprint(env.root_path()));
    let enable = services
        .toggle_skill(&ToggleSkillRequest {
            client: "Cursor".to_string(),
            dry_run: false,
            enabled: true,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(enable.status, ReceiptStatus::Succeeded);
    assert!(fs::symlink_metadata(&demo_link).is_ok());
    let before_disable_dry = tree_fingerprint(env.root_path());
    let dry_disable = services
        .toggle_skill(&ToggleSkillRequest {
            client: "Cursor".to_string(),
            dry_run: true,
            enabled: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_disable.status, ReceiptStatus::Planned);
    assert!(fs::symlink_metadata(&demo_link).is_ok());
    assert_eq!(before_disable_dry, tree_fingerprint(env.root_path()));
    let disable = services
        .toggle_skill(&ToggleSkillRequest {
            client: "Cursor".to_string(),
            dry_run: false,
            enabled: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(disable.status, ReceiptStatus::Succeeded);
    assert!(fs::symlink_metadata(&demo_link).is_err());
    let dry_migrate = services
        .migrate_skill_links(&MigrateSkillLinksRequest {
            client: Some("Cursor".to_string()),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_migrate.action, "migrate_skill_links");

    let export_dir = env.root_path().join("skill-exports");
    fs::create_dir_all(&export_dir).unwrap();
    let export_path = export_dir.join("demo.zip");
    let export_token = grant_path(
        &services,
        &export_path,
        PathGrantMode::File,
        PathScope::UserSelectedRoot,
    );
    let before_export_dry = tree_fingerprint(env.root_path());
    let dry_export = services
        .export_skill(&ExportSkillRequest {
            destination: Some(export_token.clone()),
            dry_run: true,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_export.status, ReceiptStatus::Planned);
    assert!(!export_path.exists());
    assert_eq!(before_export_dry, tree_fingerprint(env.root_path()));
    let real_export = services
        .export_skill(&ExportSkillRequest {
            destination: Some(export_token),
            dry_run: false,
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(real_export.status, ReceiptStatus::Succeeded);
    assert!(fs::metadata(&export_path).unwrap().len() > 0);

    let dry_rename = services
        .rename_skill(&RenameSkillRequest {
            dry_run: true,
            new_description: Some("renamed synthetic skill".to_string()),
            new_name: Some("demo-renamed".to_string()),
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(dry_rename.status, ReceiptStatus::Planned);
    let renamed = services
        .rename_skill(&RenameSkillRequest {
            dry_run: false,
            new_description: Some("renamed synthetic skill".to_string()),
            new_name: Some("demo-renamed".to_string()),
            skill: "demo".to_string(),
        })
        .unwrap();
    assert_eq!(renamed.status, ReceiptStatus::Succeeded);
    let skill_md = fs::read_to_string(unified.join("demo").join("SKILL.md")).unwrap();
    assert!(skill_md.contains("name: demo-renamed"));
    assert!(skill_md.contains("description: renamed synthetic skill"));

    let before_delete = unified.join("other").exists();
    assert!(before_delete);
    let dry_delete = services
        .delete_skill(&DeleteSkillRequest {
            dry_run: true,
            skill: "other".to_string(),
        })
        .unwrap();
    assert_eq!(dry_delete.status, ReceiptStatus::Planned);
    assert!(unified.join("other").exists());
    let deleted = services
        .delete_skill(&DeleteSkillRequest {
            dry_run: false,
            skill: "other".to_string(),
        })
        .unwrap();
    assert_eq!(deleted.status, ReceiptStatus::Succeeded);
    assert!(!unified.join("other").exists());
    assert!(deleted.backup.is_some());
    assert!(deleted.recovery.is_some());

    let ignored_path = env.paths.ignored_changes_path();
    let fingerprint = "mcp|demo|added".to_string();
    let before_ignore = tree_fingerprint(env.root_path());
    let dry_ignore = services
        .ignore_change(&IgnoreChangeRequest {
            dry_run: true,
            fingerprint: fingerprint.clone(),
            ignore: true,
        })
        .unwrap();
    assert_eq!(dry_ignore.status, ReceiptStatus::Planned);
    assert!(!ignored_path.exists());
    assert_eq!(before_ignore, tree_fingerprint(env.root_path()));
    let ignored = services
        .ignore_change(&IgnoreChangeRequest {
            dry_run: false,
            fingerprint: fingerprint.clone(),
            ignore: true,
        })
        .unwrap();
    assert_eq!(ignored.status, ReceiptStatus::Succeeded);
    assert!(services
        .list_ignored()
        .unwrap()
        .items
        .iter()
        .any(|item| item.fingerprint == fingerprint));
    let unignored = services
        .unignore_change(&IgnoreChangeRequest {
            dry_run: false,
            fingerprint: fingerprint.clone(),
            ignore: false,
        })
        .unwrap();
    assert_eq!(unignored.status, ReceiptStatus::Succeeded);
    assert!(services.list_ignored().unwrap().items.is_empty());
    services
        .ignore_change(&IgnoreChangeRequest {
            dry_run: false,
            fingerprint,
            ignore: true,
        })
        .unwrap();
    assert_eq!(
        services
            .prune_ignored(&PruneIgnoredRequest { dry_run: true })
            .unwrap()
            .status,
        ReceiptStatus::Planned
    );

    let click_event = ClickEvent {
        action: "click".to_string(),
        element: "open-skill".to_string(),
        length: 3,
        path_kind: "none".to_string(),
        screen: "skills".to_string(),
    };
    let click_path = env.paths.click_log_path();
    let before_click_dry = tree_fingerprint(env.root_path());
    let dry_click = services
        .record_click_events(&RecordClickEventsRequest {
            dry_run: true,
            events: vec![click_event.clone()],
        })
        .unwrap();
    assert_eq!(dry_click.recorded, 0);
    assert!(!click_path.exists());
    assert_eq!(before_click_dry, tree_fingerprint(env.root_path()));
    let recorded = services
        .record_click_events(&RecordClickEventsRequest {
            dry_run: false,
            events: vec![click_event],
        })
        .unwrap();
    assert_eq!(recorded.recorded, 1);
    let summary = services.get_click_log_summary().unwrap();
    assert_eq!(summary.total, 1);
    assert_eq!(summary.by_screen.get("skills"), Some(&1));

    let market_path = env.paths.market_sources_path();
    let source_request = SetMarketSourceRequest {
        dry_run: true,
        id: "synthetic-market".to_string(),
        kind: "skills-sh".to_string(),
        label: "Synthetic market".to_string(),
        url: Some("https://skills.example.invalid".to_string()),
    };
    let dry_market = services.set_market_source(&source_request).unwrap();
    assert_eq!(dry_market.status, ReceiptStatus::Planned);
    assert!(!market_path.exists());
    let real_market = services
        .set_market_source(&SetMarketSourceRequest {
            dry_run: false,
            ..source_request
        })
        .unwrap();
    assert_eq!(real_market.status, ReceiptStatus::Succeeded);
    assert!(services
        .get_skill_market_sources()
        .unwrap()
        .sources
        .iter()
        .any(|source| source.id == "synthetic-market"));
    let dry_remove = services
        .remove_market_source(&RemoveMarketSourceRequest {
            dry_run: true,
            id: "synthetic-market".to_string(),
        })
        .unwrap();
    assert_eq!(dry_remove.status, ReceiptStatus::Planned);
    assert!(services
        .get_skill_market_sources()
        .unwrap()
        .sources
        .iter()
        .any(|source| source.id == "synthetic-market"));
    services
        .remove_market_source(&RemoveMarketSourceRequest {
            dry_run: false,
            id: "synthetic-market".to_string(),
        })
        .unwrap();
    assert!(!services
        .get_skill_market_sources()
        .unwrap()
        .sources
        .iter()
        .any(|source| source.id == "synthetic-market"));
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn mcp_market_wiremock_search_install_receipt_and_dry_run() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "profile_sources:\n  - data/local_overrides.yaml\n",
    );
    fs::create_dir_all(&unified).unwrap();
    if let Some(parent) = env.paths.local_overrides_path().parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(env.paths.local_overrides_path(), "{}\n").unwrap();

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(registry_page(vec![remote_server(
            "example.test/demo-server",
            "1.2.3",
        )]))
        .mount(&server)
        .await;
    let base = Url::parse(&format!("{}/v0/servers", server.uri())).unwrap();
    let deps = AppDependencies::from_test_environment(&env)
        .with_http(Arc::new(ReqwestHttpClient::trusted()))
        .with_mcp_market_base(base);
    let services = AppServices::with_dependencies(env.paths.clone(), deps).unwrap();

    let page = services
        .get_mcp_market(&McpMarketRequest {
            mode: "search".to_string(),
            query: Some("demo".to_string()),
        })
        .await
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.servers[0].name, "demo-server");
    assert_eq!(page.servers[0].source, "example.test/demo-server");

    let before_dry = tree_fingerprint(env.root_path());
    let dry_install = services
        .mcp_market_install(&McpMarketInstallRequest {
            dry_run: true,
            registry_name: "example.test/demo-server".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(dry_install.status, ReceiptStatus::Planned);
    assert!(services.list_endpoints().unwrap().endpoints.is_empty());
    assert_eq!(before_dry, tree_fingerprint(env.root_path()));

    let installed = services
        .mcp_market_install(&McpMarketInstallRequest {
            dry_run: false,
            registry_name: "example.test/demo-server".to_string(),
        })
        .await
        .unwrap();
    assert_eq!(installed.status, ReceiptStatus::Succeeded);
    let endpoints = services.list_endpoints().unwrap().endpoints;
    let endpoint = endpoints
        .iter()
        .find(|endpoint| endpoint.name == "demo-server")
        .expect("installed endpoint");
    assert_eq!(endpoint.transport, "streamable-http");
    assert!(endpoint
        .url
        .as_deref()
        .is_some_and(|url| url.starts_with("https://")));
    let operations = services
        .list_operations(&ListOperationsRequest {
            cursor: None,
            limit: 100,
        })
        .unwrap();
    assert!(operations
        .items
        .iter()
        .any(|receipt| receipt.id == installed.id));

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|request| request.url.path() == "/v0/servers"));
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn external_tools_and_background_patrol_are_read_only() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "demo", "synthetic skill");

    let bin_dir = env.root_path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let inputs = ExternalToolInputs {
        git: Some(bin_dir.join("git")),
        internal_cli: Some(bin_dir.join("skill-mcp-studio-cli")),
        node: None,
        npx: Some(bin_dir.join("npx")),
        pnpm: Some(bin_dir.join("pnpm")),
    };
    let current_version = sms_engine::version::current().version;
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![json!({"version": current_version}).to_string().into_bytes()],
        exit_delay: Duration::from_millis(25),
        ..ScriptedProcessSpec::default()
    });
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"git version 2.25.0".to_vec()],
        exit_delay: Duration::from_millis(25),
        ..ScriptedProcessSpec::default()
    });
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"not-a-version".to_vec()],
        exit_delay: Duration::from_millis(25),
        ..ScriptedProcessSpec::default()
    });
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"8.5.0".to_vec()],
        exit_delay: Duration::from_millis(25),
        ..ScriptedProcessSpec::default()
    });
    let deps = AppDependencies::from_test_environment(&env).with_external_tools(inputs);
    let services = AppServices::with_dependencies(env.paths.clone(), deps).unwrap();

    let before = tree_fingerprint(env.root_path());
    let status = services.get_external_tool_status().await.unwrap();
    let by_id = |id: &str| status.tools.iter().find(|tool| tool.id == id).unwrap();
    assert_eq!(by_id("internal_cli").state, ExternalToolState::Available);
    assert_eq!(by_id("git").state, ExternalToolState::TooOld);
    assert_eq!(by_id("node").state, ExternalToolState::Missing);
    assert_eq!(by_id("npx").state, ExternalToolState::Unverified);
    assert_eq!(by_id("pnpm").state, ExternalToolState::Available);
    assert_eq!(
        by_id("npx").expected_package.as_deref(),
        Some("skills@1.12.1")
    );
    assert!(env.http.requests().is_empty());
    assert_eq!(before, tree_fingerprint(env.root_path()));
    assert_eq!(env.process.records().len(), 4);

    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled = services
        .get_external_tool_status_with_cancel(cancel.clone())
        .await;
    assert_eq!(cancelled.tools.len(), 5);
    assert!(cancelled
        .tools
        .iter()
        .all(|tool| tool.state == ExternalToolState::Unverified));
    assert_eq!(env.process.records().len(), 4);

    services.run_patrol_once(&CancellationToken::new()).unwrap();
    let comparison = services
        .last_patrol_comparison()
        .expect("patrol comparison");
    assert_eq!(comparison.status, SnapshotComparisonStatus::Fresh);
    assert!(!env.paths.last_snapshot_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));
    let cancelled_patrol = services.run_patrol_once(&cancel).unwrap_err();
    assert_eq!(cancelled_patrol.code, ErrorCode::ExecutionError);

    let patrol_services = AppServices::from_test_environment(&env).unwrap();
    assert!(patrol_services.start_background_patrol().unwrap());
    assert!(!patrol_services.start_background_patrol().unwrap());
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if patrol_services.last_patrol_comparison().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(patrol_services.stop_background_patrol().await);
    assert!(!patrol_services.stop_background_patrol().await);
    assert!(patrol_services.last_patrol_comparison().is_some());
    assert!(!env.paths.last_snapshot_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn external_tool_status_follows_configured_language() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "settings:\n  language: en\n");
    let deps = AppDependencies::from_test_environment(&env)
        .with_external_tools(ExternalToolInputs::default());
    let services = AppServices::with_dependencies(env.paths.clone(), deps).unwrap();
    let status = services.get_external_tool_status().await.unwrap();
    let internal = status
        .tools
        .iter()
        .find(|tool| tool.id == "internal_cli")
        .unwrap();
    assert_eq!(internal.label, "Bundled CLI");
    assert!(status
        .tools
        .iter()
        .all(|tool| tool.message.as_deref() == Some("Executable not found")));
}

#[test]
fn external_config_and_icloud_restore_use_transactional_routes() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    fs::create_dir_all(&unified).unwrap();
    for path in [
        env.paths.local_overrides_path(),
        env.paths.discovered_tools_path(),
        env.paths.git_sources_path(),
    ] {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
    }
    fs::write(env.paths.local_overrides_path(), "{}\n").unwrap();
    fs::write(env.paths.discovered_tools_path(), "[]\n").unwrap();
    fs::write(env.paths.git_sources_path(), "sources: []\n").unwrap();
    let original = json!({
        "mcpServers": {
            "demo": {"url": "https://mcp.example.invalid/original"}
        }
    });
    let config_path = write_cursor_config(&env, &original);
    let original_bytes = fs::read(&config_path).unwrap();

    let external_dir = env.root_path().join("external-backups");
    fs::create_dir_all(&external_dir).unwrap();
    let external_backup = external_dir.join("cursor-config.bak");
    fs::write(&external_backup, &original_bytes).unwrap();
    let modified = json!({
        "mcpServers": {
            "changed": {"url": "https://mcp.example.invalid/changed"}
        }
    });
    fs::write(&config_path, serde_json::to_vec_pretty(&modified).unwrap()).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let backup_count = |root: &Path| -> usize {
        fs::read_dir(root)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
            .count()
    };
    let before_external_baks = backup_count(config_path.parent().unwrap());
    let token = grant_path(
        &services,
        &external_backup,
        PathGrantMode::File,
        PathScope::BackupDir,
    );
    let before_external_dry = tree_fingerprint(env.root_path());
    let dry_external = services
        .restore_config_backup(&RestoreConfigBackupRequest {
            client: "Cursor".to_string(),
            path: token.clone(),
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_external.receipt.status, ReceiptStatus::Planned);
    assert_eq!(before_external_dry, tree_fingerprint(env.root_path()));
    let restored_external = services
        .restore_config_backup(&RestoreConfigBackupRequest {
            client: "Cursor".to_string(),
            path: token.clone(),
            dry_run: false,
        })
        .unwrap();
    assert_eq!(restored_external.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(&config_path).unwrap()).unwrap(),
        original
    );
    assert_eq!(
        backup_count(config_path.parent().unwrap()),
        before_external_baks + 1
    );
    assert_eq!(
        services
            .restore_config_backup(&RestoreConfigBackupRequest {
                client: "Cursor".to_string(),
                path: token,
                dry_run: true,
            })
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let before_cloud_dry = tree_fingerprint(env.root_path());
    let dry_cloud = services
        .create_backup(&CreateBackupRequest {
            scope: BackupScope::ICloud,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_cloud.status, ReceiptStatus::Planned);
    assert_eq!(before_cloud_dry, tree_fingerprint(env.root_path()));
    let created_cloud = services
        .create_backup(&CreateBackupRequest {
            scope: BackupScope::ICloud,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(created_cloud.status, ReceiptStatus::Succeeded);
    let status = services.get_icloud_status();
    assert!(status.available);
    assert_eq!(status.count, 1);
    let backup_id = status.backups[0].backup_id.clone();

    services
        .set_setting(&SetSettingRequest {
            dry_run: false,
            key: "language".to_string(),
            value: json!("en"),
        })
        .unwrap();
    let before_cloud_restore = tree_fingerprint(env.root_path());
    let dry_cloud_restore = services
        .restore_backup(&RestoreBackupRequest {
            backup_id: backup_id.clone(),
            dry_run: true,
            source_kind: BackupSourceKind::ICloud,
            target_name: None,
        })
        .unwrap();
    assert_eq!(dry_cloud_restore.receipt.status, ReceiptStatus::Planned);
    assert_eq!(
        sms_config::load_config(&env.paths.config_path(), env.paths.user_home()).unwrap()
            ["settings"]["language"],
        json!("en")
    );
    assert_eq!(before_cloud_restore, tree_fingerprint(env.root_path()));
    let cloud_restore = services
        .restore_backup(&RestoreBackupRequest {
            backup_id,
            dry_run: false,
            source_kind: BackupSourceKind::ICloud,
            target_name: None,
        })
        .unwrap();
    assert_eq!(cloud_restore.receipt.status, ReceiptStatus::Succeeded);
    let restored_config =
        sms_config::load_config(&env.paths.config_path(), env.paths.user_home()).unwrap();
    assert_ne!(restored_config["settings"]["language"], json!("en"));
    assert!(services
        .list_operations(&ListOperationsRequest {
            cursor: None,
            limit: 100,
        })
        .unwrap()
        .items
        .iter()
        .any(|receipt| receipt.id == cloud_restore.receipt.id));
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn settings_credentials_webdav_dsh_and_git_surfaces_return_typed_state() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "profiles:\n  synthetic:\n    endpoint: synthetic\n",
    );
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();

    let dsh = services
        .get_dsh_plugins(&DshListRequest { profile: None })
        .unwrap();
    assert_eq!(dsh.summary.profiles, 0);
    assert!(dsh.profiles_dir.contains("dsh"));
    let git = services.list_git_sources().await.unwrap();
    assert_eq!(git.total, 0);
    assert!(git.sources.is_empty());
    assert!(env.http.requests().is_empty());
    assert!(env.process.records().is_empty());

    let before_profile_dry = tree_fingerprint(env.root_path());
    let dry_profile = services
        .set_active_profile(&SetActiveProfileRequest {
            dry_run: true,
            profile: "synthetic".to_string(),
        })
        .unwrap();
    assert_eq!(dry_profile.status, ReceiptStatus::Planned);
    assert_eq!(before_profile_dry, tree_fingerprint(env.root_path()));
    services
        .set_active_profile(&SetActiveProfileRequest {
            dry_run: false,
            profile: "synthetic".to_string(),
        })
        .unwrap();
    assert_eq!(services.get_settings().unwrap().active_profile, "synthetic");
    assert_eq!(
        services
            .set_active_profile(&SetActiveProfileRequest {
                dry_run: false,
                profile: "missing-profile".to_string(),
            })
            .unwrap_err()
            .code,
        ErrorCode::ConfigError
    );

    let dry_auto = services
        .set_auto_discover(&SetAutoDiscoverRequest {
            dry_run: true,
            enabled: true,
        })
        .unwrap();
    assert_eq!(dry_auto.status, ReceiptStatus::Planned);
    services
        .set_auto_discover(&SetAutoDiscoverRequest {
            dry_run: false,
            enabled: true,
        })
        .unwrap();
    assert!(services.get_settings().unwrap().auto_discover);

    let dry_refresh = services
        .set_skill_usage_auto_refresh(&SetSkillUsageAutoRefreshRequest {
            dry_run: true,
            enabled: true,
        })
        .unwrap();
    assert_eq!(dry_refresh.status, ReceiptStatus::Planned);
    services
        .set_skill_usage_auto_refresh(&SetSkillUsageAutoRefreshRequest {
            dry_run: false,
            enabled: true,
        })
        .unwrap();
    assert!(services.get_settings().unwrap().skill_usage_auto_refresh);

    let credential_path = env.paths.github_token_path();
    let credential_value = "test-only-credential";
    let before_credential_dry = tree_fingerprint(env.root_path());
    let dry_credential = services
        .set_github_token(&SetGithubTokenRequest {
            dry_run: true,
            token: credential_value.to_string(),
        })
        .unwrap();
    assert_eq!(dry_credential.status, ReceiptStatus::Planned);
    assert_eq!(dry_credential.sensitivity, Sensitivity::Secret);
    assert!(!credential_path.exists());
    assert_eq!(before_credential_dry, tree_fingerprint(env.root_path()));
    let stored_credential = services
        .set_github_token(&SetGithubTokenRequest {
            dry_run: false,
            token: credential_value.to_string(),
        })
        .unwrap();
    assert_eq!(stored_credential.status, ReceiptStatus::Succeeded);
    assert_eq!(stored_credential.sensitivity, Sensitivity::Secret);
    assert!(!serde_json::to_string(&stored_credential)
        .unwrap()
        .contains(credential_value));
    assert_eq!(
        fs::read_to_string(&credential_path).unwrap(),
        credential_value
    );
    let metadata = services.get_github_token_status();
    assert!(metadata.configured);
    assert!(metadata.exists);
    assert!(!serde_json::to_string(&metadata)
        .unwrap()
        .contains(credential_value));
    #[cfg(unix)]
    assert_eq!(metadata.permissions_ok, Some(true));

    let webdav_config = env.paths.webdav_config_path();
    let webdav_credential = env.paths.webdav_credential_path();
    let initial_status = services.get_webdav_status().unwrap();
    assert!(!initial_status.configured);
    assert!(initial_status.https_required);
    let before_webdav_url_dry = tree_fingerprint(env.root_path());
    let dry_url = services
        .set_webdav_url(&SetWebdavUrlRequest {
            dry_run: true,
            url: "https://dav.example.invalid/root/".to_string(),
        })
        .unwrap();
    assert!(!dry_url.configured);
    assert!(!webdav_config.exists());
    assert_eq!(before_webdav_url_dry, tree_fingerprint(env.root_path()));
    let real_url = services
        .set_webdav_url(&SetWebdavUrlRequest {
            dry_run: false,
            url: "https://dav.example.invalid/root/".to_string(),
        })
        .unwrap();
    assert_eq!(real_url.url_host.as_deref(), Some("dav.example.invalid"));
    assert!(webdav_config.is_file());
    assert_eq!(
        services
            .set_webdav_url(&SetWebdavUrlRequest {
                dry_run: true,
                url: "http://dav.example.invalid/root/".to_string(),
            })
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let before_webdav_credential_dry = tree_fingerprint(env.root_path());
    let dry_webdav_credential = services
        .set_webdav_credential(&SetWebdavCredentialRequest {
            credential: "synthetic-user:synthetic-pass".to_string(),
            dry_run: true,
        })
        .unwrap();
    assert!(!dry_webdav_credential.credential.configured);
    assert!(!webdav_credential.exists());
    assert_eq!(
        before_webdav_credential_dry,
        tree_fingerprint(env.root_path())
    );
    let real_webdav_credential = services
        .set_webdav_credential(&SetWebdavCredentialRequest {
            credential: "synthetic-user:synthetic-pass".to_string(),
            dry_run: false,
        })
        .unwrap();
    assert!(real_webdav_credential.credential.configured);
    assert!(real_webdav_credential.configured);
    assert!(webdav_credential.is_file());
    assert!(!serde_json::to_string(&real_webdav_credential)
        .unwrap()
        .contains("test-only-webdav"));
    env.assert_unchanged().unwrap();
}
