use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use sms_contracts::*;
use sms_engine::services::AppServices;
use sms_engine::CallerContext;
use sms_foundation::test_env::TestEnvironment;

fn write_config(env: &TestEnvironment, unified: &Path) {
    let config = env.paths.config_path();
    if let Some(parent) = config.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let unified = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &config,
        format!("schema_version: 1\nunified_skills_dir: {unified}\ntools: []\n"),
    )
    .unwrap();
}

fn write_skill(unified: &Path, name: &str, body: &str) {
    let directory = unified.join(name);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: synthetic\n---\n\n{body}\n"),
    )
    .unwrap();
}

fn write_upgrade_backups(env: &TestEnvironment, name: &str) {
    let root = env.paths.skill_upgrade_backups_dir().join(name);
    for (stamp, body) in [
        ("20260101T000001Z", "version one"),
        ("20260101T000002Z", "version two"),
    ] {
        let directory = root.join(stamp);
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: synthetic\n---\n\n{body}\n"),
        )
        .unwrap();
    }
}

fn snapshot_request() -> GetSnapshotRequest {
    GetSnapshotRequest {
        only: Vec::new(),
        profile: None,
    }
}

#[test]
fn settings_reports_keep_one() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.unified_dir();
    write_config(&env, &unified);
    write_skill(&unified, "demo", "version one");
    write_upgrade_backups(&env, "demo");

    let services = AppServices::from_test_environment(&env).unwrap();
    let overview = services.get_data_recovery_overview().unwrap();
    let skill_source = overview
        .sources
        .iter()
        .find(|source| source.id == "skill_backup")
        .expect("skill_backup source descriptor");
    assert!(
        skill_source.retention.contains("keep 1"),
        "unexpected retention descriptor: {}",
        skill_source.retention
    );

    let maintenance = services
        .prune_skill_backups(&PruneSkillBackupsRequest {
            dry_run: true,
            keep: None,
            skill: Some("demo".to_string()),
        })
        .unwrap();
    assert_eq!(maintenance.kept, 1);
    assert_eq!(maintenance.pruned.len(), 1);
    assert_eq!(maintenance.stats.count, 2);

    let dashboard =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../gui/dashboard.html"))
            .unwrap();
    assert!(
        !dashboard.contains("最多保留 10 份"),
        "stale GUI retention copy still says 10"
    );
    assert!(dashboard.contains("最多保留 1 份"));
}

#[test]
fn overview_and_popover_do_not_write_snapshot() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.unified_dir();
    write_config(&env, &unified);
    write_skill(&unified, "demo", "version one");
    let services = AppServices::from_test_environment(&env).unwrap();

    assert!(!env.paths.last_snapshot_path().exists());
    let snapshot = services.get_snapshot(&snapshot_request()).unwrap();
    assert_eq!(snapshot.schema_version, 1);
    let first = services
        .get_snapshot_comparison(&snapshot_request())
        .unwrap();
    assert_eq!(first.status, SnapshotComparisonStatus::Fresh);
    assert!(first.is_first);
    let _ = services
        .get_priority_queue(&GetPriorityQueueRequest { profile: None })
        .unwrap();
    assert!(
        !env.paths.last_snapshot_path().exists(),
        "read-only overview and popover flows must not create a snapshot"
    );

    let dry_run = services
        .generate_snapshot_and_compare(&GenerateSnapshotRequest {
            dry_run: true,
            profile: None,
        })
        .unwrap();
    assert!(dry_run.is_first);
    assert!(!env.paths.last_snapshot_path().exists());

    let generated = services
        .generate_snapshot_and_compare(&GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        })
        .unwrap();
    assert_eq!(generated.status, SnapshotComparisonStatus::Fresh);
    let snapshot_path = env.paths.last_snapshot_path();
    let bytes_before = fs::read(&snapshot_path).unwrap();
    let modified_before = fs::metadata(&snapshot_path).unwrap().modified().unwrap();

    write_skill(&unified, "extra", "version two");
    let changed = services
        .get_snapshot_comparison(&snapshot_request())
        .unwrap();
    assert_eq!(changed.status, SnapshotComparisonStatus::Changed);
    assert!(changed.has_changes);
    let _ = services.get_snapshot(&snapshot_request()).unwrap();
    let _ = services
        .get_priority_queue(&GetPriorityQueueRequest { profile: None })
        .unwrap();
    let _ = services.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
    let _ = services
        .run_audit(&RunAuditRequest { profile: None })
        .unwrap();

    assert_eq!(fs::read(&snapshot_path).unwrap(), bytes_before);
    assert_eq!(
        fs::metadata(&snapshot_path).unwrap().modified().unwrap(),
        modified_before
    );
}

#[test]
fn ai_confirmation_and_run_owner_flow() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let status = services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: Vec::new(),
            allow_local_reads: false,
            allow_modifications: true,
            allow_network_tools: false,
            dry_run: false,
            removed_read_roots: Vec::new(),
        })
        .unwrap();
    assert!(status.permissions.allow_modifications);

    let owner = CallerContext::new("tauri", "main", "session-main");
    let other = CallerContext::new("tauri", "popover", "session-other");
    let pending = services
        .propose_ai_tool("fix_skill_links", BTreeMap::new(), &owner)
        .unwrap();
    let confirmation_id = pending.confirmation.confirmation_id.clone();

    let preview = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: true,
            },
            &owner,
        )
        .unwrap();
    assert!(preview.dry_run);
    assert!(preview.job_id.is_none());

    let cross_owner = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: false,
            },
            &other,
        )
        .unwrap_err();
    assert_eq!(cross_owner.code, ErrorCode::BlockedPolicy);

    let accepted = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap();
    assert!(!accepted.dry_run);
    let job_id = accepted.job_id.expect("confirmed tool starts a job");

    let hidden = services
        .get_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: job_id.clone(),
            },
            &other,
        )
        .unwrap_err();
    assert_eq!(hidden.code, ErrorCode::BlockedPolicy);

    let finished = tauri::async_runtime::block_on(services.wait_ai_tool_run(
        &GetAiToolRunRequest {
            job_id: job_id.clone(),
        },
        &owner,
        Duration::from_secs(10),
    ))
    .unwrap();
    assert_eq!(finished.state, AiToolRunState::Succeeded);
    let run = finished.run.expect("terminal run result");
    let result = run.result.expect("terminal tool result");
    assert!(result.receipt.is_some(), "write tool must return a receipt");

    let replay = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id,
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(replay.code, ErrorCode::BlockedPolicy);
}
