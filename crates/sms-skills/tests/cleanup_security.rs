use std::fs;
use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use sms_contracts::cleanup::{
    ApplyCleanupRequest, CleanupFilter, CoverageQuality, PreviewRequest, SetSnoozeRequest,
    SkillClientRow, SkillLinkForm, SnoozeAction, StateRevision, UsageReport,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{AtomicFileStore, CancellationToken};
use sms_skills::cleanup::{
    build_cleanup_preview, compute_clients_revision, compute_usage_revision, preview_skill_cleanup,
    CleanupExecutor, CleanupPreviewOptions, ClientStateSource, DefaultCleanupExecutor, UsageSource,
};
use sms_skills::cleanup_state::{default_state, load_state, serialize_state, set_dismissed_at};
use sms_skills::usage::{
    default_selection_allowed, scan_usage_with_options, UsagePaths, UsageScanOptions,
};
use tempfile::tempdir;

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0)
        .single()
        .unwrap()
}

fn installed_paths(root: &Path) -> AppPaths {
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

fn write_text(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn scan_lines(root: &Path, valid: usize, invalid: usize) -> UsageReport {
    let paths = UsagePaths::new(vec![root.join("sessions")], Vec::new(), root.join("skills"));
    fs::create_dir_all(&paths.skills_dir).unwrap();
    let mut content = String::new();
    let valid_line = r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-20T00:00:00Z"}"#;
    for _ in 0..valid {
        content.push_str(valid_line);
        content.push('\n');
    }
    for _ in 0..invalid {
        content.push_str("{not-json\n");
    }
    write_text(&paths.session_dirs[0].join("usage.jsonl"), &content);
    scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap()
}

fn usage_with_alpha(root: &Path) -> UsageReport {
    let paths = UsagePaths::new(
        vec![root.join("sessions")],
        Vec::new(),
        root.join("unified"),
    );
    write_text(
        &paths.skills_dir.join("alpha").join("SKILL.md"),
        "# alpha\n",
    );
    let usage_line = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2026-11-20T00:00:00Z"}"#;
    write_text(
        &paths.session_dirs[0].join("alpha.jsonl"),
        &format!("{usage_line}\n"),
    );
    scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap()
}

fn client_row(
    name: &str,
    form: SkillLinkForm,
    fix_supported: bool,
    skills_path: &Path,
    skills: &[&str],
) -> SkillClientRow {
    SkillClientRow {
        fix_supported,
        install_state: "installed".to_string(),
        name: name.to_string(),
        skill_link_form: form,
        skills_paths: vec![skills_path.to_string_lossy().into_owned()],
        states: skills
            .iter()
            .map(|skill| ((*skill).to_string(), "enabled".to_string()))
            .collect(),
    }
}

fn tree_snapshot(root: &Path) -> Vec<(String, Vec<u8>)> {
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

struct StaticUsageSource {
    report: UsageReport,
    revision: String,
}

impl UsageSource for StaticUsageSource {
    fn scan_full(
        &self,
        _cancel: &CancellationToken,
    ) -> Result<(UsageReport, StateRevision), AppError> {
        Ok((
            self.report.clone(),
            StateRevision {
                usage: self.revision.clone(),
                clients: String::new(),
            },
        ))
    }
}

struct StaticClientSource {
    clients: Vec<SkillClientRow>,
    revision: String,
}

impl ClientStateSource for StaticClientSource {
    fn load_clients(&self) -> Result<(Vec<SkillClientRow>, StateRevision), AppError> {
        Ok((
            self.clients.clone(),
            StateRevision {
                usage: String::new(),
                clients: self.revision.clone(),
            },
        ))
    }
}

#[test]
fn coverage_formula_boundaries_and_sufficient_conditions() {
    for (valid, invalid, expected_quality, expected_allowed) in [
        (951usize, 49usize, CoverageQuality::Sufficient, true),
        (950, 50, CoverageQuality::Partial, false),
        (949, 51, CoverageQuality::Partial, false),
    ] {
        let temp = tempdir().unwrap();
        let report = scan_lines(temp.path(), valid, invalid);
        let coverage = &report.coverage;
        assert_eq!(coverage.parsed_files, 1);
        assert_eq!(coverage.valid_timestamp_records, valid);
        assert_eq!(coverage.missing_timestamp_records, 0);
        assert_eq!(coverage.invalid_lines, invalid);
        assert_eq!(coverage.scan_errors, 0);
        assert_eq!(coverage.total_records, valid + invalid);
        assert_eq!(
            coverage.invalid_line_ratio,
            invalid as f64 / (valid + invalid) as f64
        );
        assert_eq!(coverage.quality, expected_quality);
        assert_eq!(default_selection_allowed(coverage), expected_allowed);
        let preview = build_cleanup_preview(
            &report,
            &[],
            &CleanupPreviewOptions {
                now: fixed_now(),
                filter: CleanupFilter::Days14,
                snoozed: false,
            },
        );
        assert_eq!(preview.default_selection_allowed, expected_allowed);
        if expected_quality == CoverageQuality::Partial {
            assert!(preview.warnings.contains(&"partial_usage_logs".to_string()));
        }
    }

    let temp = tempdir().unwrap();
    let paths = UsagePaths::new(
        vec![temp.path().join("sessions")],
        Vec::new(),
        temp.path().join("skills"),
    );
    fs::create_dir_all(&paths.skills_dir).unwrap();
    write_text(&paths.session_dirs[0].join("empty.jsonl"), "");
    let empty = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(empty.coverage.parsed_files, 1);
    assert_eq!(empty.coverage.valid_timestamp_records, 0);
    assert_eq!(empty.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&empty.coverage));

    let no_files_temp = tempdir().unwrap();
    let no_files_paths = UsagePaths::new(
        vec![no_files_temp.path().join("sessions")],
        Vec::new(),
        no_files_temp.path().join("skills"),
    );
    fs::create_dir_all(&no_files_paths.skills_dir).unwrap();
    let no_files = scan_usage_with_options(
        &no_files_paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(no_files.coverage.scanned_files, 0);
    assert_eq!(no_files.coverage.parsed_files, 0);
    assert_eq!(no_files.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&no_files.coverage));
}

#[test]
fn missing_timestamps_bad_lines_and_scan_errors_downgrade_coverage() {
    let temp = tempdir().unwrap();
    let paths = UsagePaths::new(
        vec![temp.path().join("sessions")],
        Vec::new(),
        temp.path().join("skills"),
    );
    fs::create_dir_all(&paths.skills_dir).unwrap();
    let missing_timestamp = r#"{"type":"event_msg","payload":{}}"#;
    write_text(
        &paths.session_dirs[0].join("missing.jsonl"),
        &format!("{missing_timestamp}\n"),
    );
    let only_missing = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(only_missing.coverage.parsed_files, 1);
    assert_eq!(only_missing.coverage.valid_timestamp_records, 0);
    assert_eq!(only_missing.coverage.missing_timestamp_records, 1);
    assert_eq!(only_missing.coverage.invalid_lines, 0);
    assert_eq!(only_missing.coverage.total_records, 1);
    assert_eq!(only_missing.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&only_missing.coverage));

    let valid_line = r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-20T00:00:00Z"}"#;
    write_text(
        &paths.session_dirs[0].join("mixed.jsonl"),
        &format!("{valid_line}\n{missing_timestamp}\n{{broken\n"),
    );
    let mixed = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(mixed.coverage.parsed_files, 2);
    assert_eq!(mixed.coverage.valid_timestamp_records, 1);
    assert_eq!(mixed.coverage.missing_timestamp_records, 2);
    assert_eq!(mixed.coverage.invalid_lines, 1);
    assert_eq!(mixed.coverage.total_records, 4);
    assert_eq!(mixed.coverage.invalid_line_ratio, 0.25);
    assert_eq!(mixed.coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(&mixed.coverage));

    let scan_temp = tempdir().unwrap();
    let scan_paths = UsagePaths::new(
        vec![
            scan_temp.path().join("sessions"),
            scan_temp.path().join("not-a-directory"),
        ],
        Vec::new(),
        scan_temp.path().join("skills"),
    );
    fs::create_dir_all(&scan_paths.skills_dir).unwrap();
    write_text(
        &scan_paths.session_dirs[0].join("ok.jsonl"),
        &format!("{valid_line}\n"),
    );
    write_text(&scan_paths.session_dirs[1], "file in place of directory");
    let scan_error = scan_usage_with_options(
        &scan_paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(scan_error.coverage.scan_errors, 1);
    assert_eq!(scan_error.coverage.valid_timestamp_records, 1);
    assert_eq!(scan_error.coverage.invalid_lines, 0);
    assert_eq!(scan_error.coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(&scan_error.coverage));
    let preview = build_cleanup_preview(
        &scan_error,
        &[],
        &CleanupPreviewOptions {
            now: fixed_now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert!(preview.warnings.contains(&"partial_usage_logs".to_string()));
}

#[test]
fn unsupported_root_guidance_and_blocked_client_have_manual_steps_only() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let usage = usage_with_alpha(root);
    let per_skill_dir = root.join("per-skill-client");
    let manual_root_dir = root.join("manual-root-client");
    fs::create_dir_all(&per_skill_dir).unwrap();
    fs::create_dir_all(&manual_root_dir).unwrap();
    let clients = vec![
        client_row(
            "PerSkill",
            SkillLinkForm::PerSkill,
            true,
            &per_skill_dir,
            &["alpha"],
        ),
        client_row(
            "ManualRoot",
            SkillLinkForm::Root,
            false,
            &manual_root_dir,
            &["alpha"],
        ),
    ];
    let options = CleanupPreviewOptions {
        now: fixed_now(),
        filter: CleanupFilter::Days14,
        snoozed: false,
    };
    let preview = build_cleanup_preview(&usage, &clients, &options);
    let manual = preview
        .clients
        .iter()
        .find(|row| row.name == "ManualRoot")
        .unwrap();
    assert_eq!(manual.skill_link_form, SkillLinkForm::Root);
    assert!(!manual.fix_supported);
    assert!(!manual.actionable);
    assert!(manual.migrate_command.is_none());
    assert!(!manual.manual_steps.is_empty());
    let item = preview
        .items
        .iter()
        .find(|row| row.name == "alpha")
        .unwrap();
    assert_eq!(item.actionable_clients, vec!["PerSkill"]);
    assert_eq!(item.blocked_clients, vec!["ManualRoot"]);

    let usage_source = StaticUsageSource {
        revision: compute_usage_revision(&usage),
        report: usage,
    };
    let client_source = StaticClientSource {
        revision: compute_clients_revision(&clients),
        clients,
    };
    let paths = installed_paths(root);
    let result = DefaultCleanupExecutor::new(paths)
        .with_now(fixed_now())
        .apply_cleanup(
            &usage_source,
            &client_source,
            &root.join("unified"),
            &ApplyCleanupRequest {
                dry_run: true,
                expected_preview_revision: Some(preview.preview_revision),
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    let blocked = result.results[0]
        .clients
        .iter()
        .find(|row| row.client == "ManualRoot")
        .unwrap();
    assert_eq!(blocked.status, "blocked");
    assert_eq!(blocked.reason, "root_form");
    assert!(blocked.migrate_command.is_none());
    assert!(!blocked.manual_steps.is_empty());
}

#[test]
fn preview_request_rejects_snoozed_and_restart_restores_cleanup_state() {
    let request = PreviewRequest {
        filter: CleanupFilter::Days14,
        now: fixed_now(),
    };
    let value = serde_json::to_value(&request).unwrap();
    let object = value.as_object().unwrap();
    assert_eq!(object.len(), 2);
    assert!(!object.contains_key("snoozed"));
    let mut forged = value.clone();
    forged
        .as_object_mut()
        .unwrap()
        .insert("snoozed".to_string(), serde_json::Value::Bool(true));
    assert!(serde_json::from_value::<PreviewRequest>(forged).is_err());

    let temp = tempdir().unwrap();
    let root = temp.path();
    let usage = usage_with_alpha(root);
    let paths = installed_paths(root);
    write_text(
        &paths.cleanup_state_path(),
        &serialize_state(&default_state()),
    );
    set_dismissed_at(
        &AtomicFileStore::always(),
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        fixed_now(),
    )
    .unwrap();
    let restarted_paths = installed_paths(root);
    let dismissed_preview = preview_skill_cleanup(&restarted_paths, &usage, &[], &request).unwrap();
    assert!(dismissed_preview.snoozed);

    set_dismissed_at(
        &AtomicFileStore::always(),
        &restarted_paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Restore,
            dry_run: false,
        },
        fixed_now(),
    )
    .unwrap();
    let restored_paths = installed_paths(root);
    let restored_preview = preview_skill_cleanup(&restored_paths, &usage, &[], &request).unwrap();
    assert!(!restored_preview.snoozed);
}

#[test]
fn corrupt_cleanup_state_returns_config_error_without_mutation() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let usage = usage_with_alpha(root);
    let paths = installed_paths(root);
    fs::create_dir_all(paths.data_root()).unwrap();
    let request = PreviewRequest {
        filter: CleanupFilter::Days14,
        now: fixed_now(),
    };

    for corrupt in [
        "version: [\n",
        "version: 2\ndismissed: false\ndismissed_at: null\nupdated_at: \"2026-01-01T00:00:00Z\"\n",
        "version: 1\ndismissed: nope\ndismissed_at: null\nupdated_at: \"2026-01-01T00:00:00Z\"\n",
    ] {
        fs::write(paths.cleanup_state_path(), corrupt).unwrap();
        let tree_before = tree_snapshot(root);
        assert_eq!(load_state(&paths).unwrap_err().code, ErrorCode::ConfigError);
        assert_eq!(
            preview_skill_cleanup(&paths, &usage, &[], &request)
                .unwrap_err()
                .code,
            ErrorCode::ConfigError
        );
        let restarted_paths = installed_paths(root);
        assert_eq!(
            preview_skill_cleanup(&restarted_paths, &usage, &[], &request)
                .unwrap_err()
                .code,
            ErrorCode::ConfigError
        );
        assert_eq!(
            fs::read_to_string(paths.cleanup_state_path()).unwrap(),
            corrupt
        );
        assert_eq!(tree_snapshot(root), tree_before);
    }
}

#[test]
fn snooze_change_makes_preview_stale_without_writes_and_missing_revision_is_null() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let usage = usage_with_alpha(root);
    let client_dir = root.join("client");
    fs::create_dir_all(&client_dir).unwrap();
    let clients = vec![client_row(
        "Client",
        SkillLinkForm::PerSkill,
        true,
        &client_dir,
        &["alpha"],
    )];
    let paths = installed_paths(root);
    write_text(
        &paths.cleanup_state_path(),
        &serialize_state(&default_state()),
    );
    let options = CleanupPreviewOptions {
        now: fixed_now(),
        filter: CleanupFilter::Days14,
        snoozed: false,
    };
    let initial_preview = build_cleanup_preview(&usage, &clients, &options);
    let initial_revision = initial_preview.preview_revision.clone();
    assert_eq!(
        initial_preview.preview_revision,
        build_cleanup_preview(
            &usage,
            &clients,
            &CleanupPreviewOptions {
                filter: CleanupFilter::Days7,
                ..options.clone()
            }
        )
        .preview_revision
    );
    let snoozed_preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            snoozed: true,
            ..options
        },
    );
    assert_ne!(initial_revision, snoozed_preview.preview_revision);

    set_dismissed_at(
        &AtomicFileStore::always(),
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        fixed_now(),
    )
    .unwrap();
    let tree_before = tree_snapshot(root);
    let usage_source = StaticUsageSource {
        revision: compute_usage_revision(&usage),
        report: usage,
    };
    let client_source = StaticClientSource {
        revision: compute_clients_revision(&clients),
        clients,
    };
    let executor = DefaultCleanupExecutor::new(paths).with_now(fixed_now());
    let stale = executor.apply_cleanup(
        &usage_source,
        &client_source,
        &root.join("unified"),
        &ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some(initial_revision),
            filter: CleanupFilter::Days14,
            skill_names: vec!["alpha".to_string()],
        },
        &CancellationToken::new(),
    );
    assert_eq!(stale.unwrap_err().code, ErrorCode::StalePreview);
    assert_eq!(tree_snapshot(root), tree_before);

    let without_revision = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &root.join("unified"),
            &ApplyCleanupRequest {
                dry_run: true,
                expected_preview_revision: None,
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(without_revision.state_changed_since_preview, None);
    assert_eq!(
        without_revision.preview_revision,
        snoozed_preview.preview_revision
    );

    let matching = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &root.join("unified"),
            &ApplyCleanupRequest {
                dry_run: true,
                expected_preview_revision: Some(without_revision.preview_revision.clone()),
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    assert_eq!(matching.state_changed_since_preview, Some(false));
}
