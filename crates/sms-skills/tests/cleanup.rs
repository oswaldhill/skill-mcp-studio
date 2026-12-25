use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{Duration, TimeZone, Utc};
use sms_contracts::cleanup::{
    ApplyCleanupRequest, CleanupFilter, CoverageQuality, PreviewRequest, SetSnoozeRequest,
    SkillClientRow, SkillLinkForm, SkillUsage, SnoozeAction, StateRevision, UsageCoverage,
    UsageReport, UsageSummary,
};
use sms_contracts::receipt::ReceiptStatus;
use sms_contracts::{ErrorCode, SkillCleanupResult};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::AtomicFileStore;
use sms_foundation::CancellationToken;
use sms_skills::cleanup::{
    build_cleanup_preview, compute_clients_revision, compute_preview_revision,
    compute_usage_revision, eligible_items, normalize_filter, preview_skill_cleanup,
    CleanupExecutor, CleanupPreviewOptions, ClientStateSource, DefaultCleanupExecutor, UsageSource,
};
use sms_skills::cleanup_state::{default_state, serialize_state, set_dismissed_at};
use sms_skills::links::read_skill_states;
use sms_skills::usage::{
    default_selection_allowed, scan_usage_with_options, UsagePaths, UsageScanOptions,
};
use tempfile::tempdir;

#[cfg(unix)]
use std::os::unix::fs::symlink;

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

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0).unwrap()
}

fn coverage(
    quality: CoverageQuality,
    scanned: usize,
    parsed: usize,
    valid: usize,
    missing: usize,
    invalid: usize,
    errors: usize,
) -> UsageCoverage {
    let total = valid + missing + invalid;
    UsageCoverage {
        dirs: vec!["<tmp>/sessions".to_string()],
        earliest: (valid > 0).then_some(now() - Duration::days(30)),
        latest: (valid > 0).then_some(now() - Duration::days(1)),
        invalid_line_ratio: if total == 0 {
            0.0
        } else {
            invalid as f64 / total as f64
        },
        invalid_lines: invalid,
        missing_timestamp_records: missing,
        parsed_files: parsed,
        quality,
        scan_errors: errors,
        scanned_files: scanned,
        total_records: total,
        valid_timestamp_records: valid,
    }
}

fn usage_with_skills(skills: Vec<(&str, Option<u32>, bool)>) -> UsageReport {
    let mut map = BTreeMap::new();
    let mut installed = Vec::new();
    for (name, days_ago, unknown_time) in skills {
        installed.push(name.to_string());
        let last_used = days_ago.map(|days| now() - Duration::days(days as i64));
        let used = unknown_time || days_ago.is_some();
        map.insert(
            name.to_string(),
            SkillUsage {
                browse: 0,
                edit: 0,
                first_used: last_used,
                idle_days: days_ago,
                in_candidates: false,
                last_edit: None,
                last_used,
                last_used_utc: if unknown_time { None } else { last_used },
                load: usize::from(used),
                name: name.to_string(),
                reason: String::new(),
                sessions: usize::from(used),
                tools: BTreeMap::new(),
                used,
            },
        );
    }
    installed.sort();
    UsageReport {
        coverage: coverage(CoverageQuality::Sufficient, 1, 1, 10, 0, 0, 0),
        generated_at: now(),
        ranking: Vec::new(),
        since: None,
        skills: map,
        source: "codex".to_string(),
        summary: UsageSummary {
            browse_only: 0,
            installed: installed.len(),
            installed_names: installed.clone(),
            loaded: installed.len(),
            never_used: Vec::new(),
            unused_load: Vec::new(),
            used: installed.len(),
        },
        tool_calls: 10,
    }
}

fn client(name: &str, form: SkillLinkForm, fix_supported: bool, skills: &[&str]) -> SkillClientRow {
    let states = skills
        .iter()
        .map(|skill| (skill.to_string(), "enabled".to_string()))
        .collect();
    SkillClientRow {
        fix_supported,
        install_state: "installed".to_string(),
        name: name.to_string(),
        skill_link_form: form,
        skills_paths: vec![format!("<tmp>/{name}/skills")],
        states,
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

struct FixedClientStateSource {
    clients: Vec<SkillClientRow>,
    revision: String,
}

impl ClientStateSource for FixedClientStateSource {
    fn load_clients(
        &self,
    ) -> Result<(Vec<SkillClientRow>, StateRevision), sms_contracts::AppError> {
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
fn filter_boundaries_cover_6_through_91_days_future_and_never() {
    let mut specs = vec![
        ("never", None, false),
        ("unknown", None, true),
        ("future", None, false),
    ];
    for days in [6u32, 7, 8, 13, 14, 15, 29, 30, 31, 89, 90, 91] {
        specs.push((
            match days {
                6 => "d6",
                7 => "d7",
                8 => "d8",
                13 => "d13",
                14 => "d14",
                15 => "d15",
                29 => "d29",
                30 => "d30",
                31 => "d31",
                89 => "d89",
                90 => "d90",
                _ => "d91",
            },
            Some(days),
            false,
        ));
    }
    let mut usage = usage_with_skills(specs);
    usage.skills.get_mut("future").unwrap().used = true;
    usage.skills.get_mut("future").unwrap().last_used = Some(now() + Duration::days(3));
    usage.skills.get_mut("future").unwrap().last_used_utc = Some(now() + Duration::days(3));
    let names: Vec<String> = usage.summary.installed_names.clone();
    let clients = vec![client(
        "Client",
        SkillLinkForm::PerSkill,
        true,
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
    )];
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert_eq!(preview.used_unknown_time, vec!["unknown"]);
    assert!(!preview.items.iter().any(|item| item.name == "unknown"));
    assert!(!preview.items.iter().any(|item| item.name == "d6"));
    assert!(!preview.items.iter().any(|item| item.name == "future"));
    let d7 = preview.items.iter().find(|item| item.name == "d7").unwrap();
    assert_eq!(d7.eligible_filters, vec![CleanupFilter::Days7]);
    let d14 = preview
        .items
        .iter()
        .find(|item| item.name == "d14")
        .unwrap();
    assert_eq!(
        d14.eligible_filters,
        vec![CleanupFilter::Days7, CleanupFilter::Days14]
    );
    let d30 = preview
        .items
        .iter()
        .find(|item| item.name == "d30")
        .unwrap();
    assert_eq!(
        d30.eligible_filters,
        vec![
            CleanupFilter::Days7,
            CleanupFilter::Days14,
            CleanupFilter::Days30
        ]
    );
    let d90 = preview
        .items
        .iter()
        .find(|item| item.name == "d90")
        .unwrap();
    assert_eq!(
        d90.eligible_filters,
        vec![
            CleanupFilter::Days7,
            CleanupFilter::Days14,
            CleanupFilter::Days30,
            CleanupFilter::Days90
        ]
    );
    let never = preview
        .items
        .iter()
        .find(|item| item.name == "never")
        .unwrap();
    assert_eq!(never.eligible_filters, CleanupFilter::VALUES.to_vec());
    assert_eq!(preview.items[0].name, "never");
    assert_eq!(preview.summary_by_filter["7"].never, 1);
    assert_eq!(preview.summary_by_filter["7"].stale, 11);
    assert_eq!(preview.summary_by_filter["90"].stale, 2);
    assert_eq!(eligible_items(&preview, CleanupFilter::Never).len(), 1);
}

#[test]
fn coverage_quality_warnings_and_default_selection_gate() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let mut usage = usage_with_skills(vec![("alpha", Some(30), false), ("legacy", None, true)]);
    let clients = vec![client(
        "Client",
        SkillLinkForm::PerSkill,
        true,
        &["alpha", "legacy"],
    )];
    for (quality, valid, invalid, allowed) in [
        (CoverageQuality::Sufficient, 951, 49, true),
        (CoverageQuality::Partial, 950, 50, false),
        (CoverageQuality::Partial, 949, 51, false),
        (CoverageQuality::Insufficient, 0, 0, false),
    ] {
        usage.coverage = coverage(quality, 1, 1, valid, 0, invalid, 0);
        let preview = build_cleanup_preview(
            &usage,
            &clients,
            &CleanupPreviewOptions {
                now: now(),
                filter: CleanupFilter::Days14,
                snoozed: false,
            },
        );
        assert_eq!(preview.default_selection_allowed, allowed);
    }
    usage.coverage = coverage(CoverageQuality::Sufficient, 0, 0, 0, 0, 0, 0);
    let no_logs = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert!(no_logs.warnings.contains(&"no_session_logs".to_string()));
    usage.coverage = coverage(CoverageQuality::Partial, 1, 1, 0, 0, 0, 0);
    let empty = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert!(empty
        .warnings
        .contains(&"no_valid_usage_timestamps".to_string()));
    assert!(empty.warnings.contains(&"partial_usage_logs".to_string()));
    usage.coverage = coverage(CoverageQuality::Sufficient, 1, 1, 10, 1, 0, 0);
    let missing = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert!(missing
        .warnings
        .contains(&"missing_usage_timestamps".to_string()));
    let _ = paths;
}

#[test]
fn threshold_and_coverage_matrix() {
    let valid_line = r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-20T00:00:00Z"}"#;
    for (valid, invalid, expected_quality, expected_allowed) in [
        (951usize, 49usize, CoverageQuality::Sufficient, true),
        (950, 50, CoverageQuality::Partial, false),
        (949, 51, CoverageQuality::Partial, false),
    ] {
        let temp = tempdir().unwrap();
        let sessions = temp.path().join("sessions");
        let skills = temp.path().join("skills");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&skills).unwrap();
        let mut content = String::new();
        for _ in 0..valid {
            content.push_str(valid_line);
            content.push('\n');
        }
        for _ in 0..invalid {
            content.push_str("{broken\n");
        }
        fs::write(sessions.join("boundary.jsonl"), content).unwrap();
        let paths = UsagePaths::new(vec![sessions], Vec::new(), skills);
        let report = scan_usage_with_options(
            &paths,
            &UsageScanOptions {
                now: Some(now()),
                ..UsageScanOptions::default()
            },
            &CancellationToken::new(),
            None,
        )
        .unwrap();
        assert_eq!(report.coverage.parsed_files, 1);
        assert_eq!(report.coverage.valid_timestamp_records, valid);
        assert_eq!(report.coverage.missing_timestamp_records, 0);
        assert_eq!(report.coverage.invalid_lines, invalid);
        assert_eq!(report.coverage.scan_errors, 0);
        assert_eq!(report.coverage.total_records, valid + invalid);
        assert_eq!(
            report.coverage.invalid_line_ratio,
            invalid as f64 / (valid + invalid) as f64
        );
        assert_eq!(report.coverage.quality, expected_quality);
        assert_eq!(
            default_selection_allowed(&report.coverage),
            expected_allowed
        );
        let preview = build_cleanup_preview(
            &report,
            &[],
            &CleanupPreviewOptions {
                now: now(),
                filter: CleanupFilter::Days14,
                snoozed: false,
            },
        );
        assert_eq!(preview.default_selection_allowed, expected_allowed);
    }

    let temp = tempdir().unwrap();
    let sessions = temp.path().join("sessions");
    let skills = temp.path().join("skills");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&skills).unwrap();
    write_file(
        &sessions.join("missing.jsonl"),
        "{\"type\":\"event_msg\",\"payload\":{}}\n",
    );
    let paths = UsagePaths::new(vec![sessions], Vec::new(), skills);
    let report = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(report.coverage.missing_timestamp_records, 1);
    assert_eq!(report.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&report.coverage));
}

#[test]
fn client_guidance_distinguishes_root_auto_manual_and_mixed() {
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let clients = vec![
        client("AutoRoot", SkillLinkForm::Root, true, &["alpha"]),
        client("ManualRoot", SkillLinkForm::Root, false, &["alpha"]),
        client("Mixed", SkillLinkForm::Mixed, true, &["alpha"]),
        client("PerSkill", SkillLinkForm::PerSkill, true, &["alpha"]),
    ];
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    let by_name: BTreeMap<_, _> = preview
        .clients
        .iter()
        .map(|item| (item.name.as_str(), item))
        .collect();
    assert_eq!(
        by_name["AutoRoot"].migrate_command.as_deref(),
        Some("skill-mcp-studio-cli --migrate-skill-links --client \"AutoRoot\"")
    );
    assert!(by_name["AutoRoot"].manual_steps.is_empty());
    assert!(by_name["ManualRoot"].migrate_command.is_none());
    assert!(!by_name["ManualRoot"].manual_steps.is_empty());
    assert!(by_name["Mixed"].migrate_command.is_none());
    assert!(!by_name["Mixed"].manual_steps.is_empty());
    assert!(by_name["PerSkill"].actionable);
    let item = preview
        .items
        .iter()
        .find(|item| item.name == "alpha")
        .unwrap();
    assert_eq!(item.actionable_clients, vec!["PerSkill"]);
    assert_eq!(
        item.blocked_clients,
        vec!["AutoRoot", "ManualRoot", "Mixed"]
    );
}

#[test]
fn cleanup_denominator_counts_only_skill_capable_clients() {
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let enabled_states = BTreeMap::from([("alpha".to_string(), "enabled".to_string())]);
    let clients = vec![
        client("Installed", SkillLinkForm::PerSkill, true, &["alpha"]),
        client("Root", SkillLinkForm::Root, true, &["alpha"]),
        SkillClientRow {
            fix_supported: true,
            install_state: "installed".to_string(),
            name: "NoSkillsPath".to_string(),
            skill_link_form: SkillLinkForm::PerSkill,
            skills_paths: Vec::new(),
            states: enabled_states.clone(),
        },
        SkillClientRow {
            fix_supported: true,
            install_state: "none".to_string(),
            name: "Uninstalled".to_string(),
            skill_link_form: SkillLinkForm::PerSkill,
            skills_paths: vec!["<tmp>/uninstalled/skills".to_string()],
            states: enabled_states,
        },
    ];
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    let item = preview
        .items
        .iter()
        .find(|item| item.name == "alpha")
        .unwrap();
    assert_eq!(item.total_clients, 2);
    assert_eq!(item.enabled_count, 2);
    assert_eq!(preview.clients.len(), 2);
    assert!(!preview
        .clients
        .iter()
        .any(|client| client.name == "NoSkillsPath" || client.name == "Uninstalled"));
}

#[test]
fn revision_is_deterministic_filter_independent_and_changes_on_state() {
    let usage = usage_with_skills(vec![("alpha", Some(14), false), ("beta", Some(7), false)]);
    let clients = vec![client(
        "Client",
        SkillLinkForm::PerSkill,
        true,
        &["alpha", "beta"],
    )];
    let options14 = CleanupPreviewOptions {
        now: now(),
        filter: CleanupFilter::Days14,
        snoozed: false,
    };
    let options7 = CleanupPreviewOptions {
        now: now(),
        filter: CleanupFilter::Days7,
        snoozed: false,
    };
    let preview14 = build_cleanup_preview(&usage, &clients, &options14);
    let preview7 = build_cleanup_preview(&usage, &clients, &options7);
    assert_eq!(preview14.preview_revision, preview7.preview_revision);
    assert_ne!(preview14.filter, preview7.filter);
    let snoozed = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            snoozed: true,
            ..options14.clone()
        },
    );
    assert_ne!(preview14.preview_revision, snoozed.preview_revision);
    let future = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now() + Duration::days(1),
            ..options14.clone()
        },
    );
    assert_ne!(preview14.preview_revision, future.preview_revision);
    assert_eq!(
        preview14.preview_revision,
        compute_preview_revision(
            &compute_usage_revision(&usage),
            &compute_clients_revision(&clients),
            false,
            &preview14.items,
        )
    );
}

#[test]
fn snooze_state_persists_into_fresh_preview() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    fs::write(
        paths.cleanup_state_path(),
        serialize_state(&default_state()),
    )
    .unwrap();
    let request = SetSnoozeRequest {
        action: SnoozeAction::Dismiss,
        dry_run: false,
    };
    set_dismissed_at(&AtomicFileStore::always(), &paths, &request, now()).unwrap();
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let clients = vec![client("Client", SkillLinkForm::PerSkill, true, &["alpha"])];
    let preview = preview_skill_cleanup(
        &paths,
        &usage,
        &clients,
        &PreviewRequest {
            filter: CleanupFilter::Days14,
            now: now(),
        },
    )
    .unwrap();
    assert!(preview.snoozed);
}

struct FakeUsageSource {
    usage: Mutex<UsageReport>,
    revision: Mutex<String>,
}

impl UsageSource for FakeUsageSource {
    fn scan_full(
        &self,
        _cancel: &CancellationToken,
    ) -> Result<(UsageReport, StateRevision), sms_contracts::AppError> {
        let usage = self.usage.lock().unwrap().clone();
        let revision = self.revision.lock().unwrap().clone();
        Ok((
            usage,
            StateRevision {
                usage: revision,
                clients: String::new(),
            },
        ))
    }
}

#[cfg(unix)]
struct FakeClientStateSource {
    unified_dir: PathBuf,
    client_dir: PathBuf,
}

#[cfg(unix)]
impl ClientStateSource for FakeClientStateSource {
    fn load_clients(
        &self,
    ) -> Result<(Vec<SkillClientRow>, StateRevision), sms_contracts::AppError> {
        let states = read_skill_states(&self.client_dir, &self.unified_dir, &BTreeSet::new());
        let row = SkillClientRow {
            fix_supported: true,
            install_state: "installed".to_string(),
            name: "Client".to_string(),
            skill_link_form: SkillLinkForm::PerSkill,
            skills_paths: vec![self.client_dir.to_string_lossy().into_owned()],
            states,
        };
        let rows = vec![row];
        let revision = compute_clients_revision(&rows);
        Ok((
            rows,
            StateRevision {
                usage: String::new(),
                clients: revision,
            },
        ))
    }
}

#[cfg(unix)]
fn setup_cleanup_world(root: &Path, skill: &str) -> (AppPaths, PathBuf, PathBuf, Vec<String>) {
    let paths = installed_paths(root);
    let unified = root.join("unified");
    let client_dir = root.join("client");
    fs::create_dir_all(unified.join(skill)).unwrap();
    fs::write(unified.join(skill).join("SKILL.md"), "# body\n").unwrap();
    fs::create_dir_all(&client_dir).unwrap();
    symlink(unified.join(skill), client_dir.join(skill)).unwrap();
    fs::create_dir_all(paths.data_root()).unwrap();
    (paths, unified, client_dir, vec![skill.to_string()])
}

#[cfg(unix)]
#[test]
fn apply_validates_revision_and_requested_names_before_writing() {
    let temp = tempdir().unwrap();
    let (paths, unified, client_dir, _) = setup_cleanup_world(temp.path(), "alpha");
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let usage_source = FakeUsageSource {
        revision: Mutex::new(compute_usage_revision(&usage)),
        usage: Mutex::new(usage.clone()),
    };
    let client_source = FakeClientStateSource {
        unified_dir: unified.clone(),
        client_dir: client_dir.clone(),
    };
    let (clients, client_rev) = client_source.load_clients().unwrap();
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    let executor = DefaultCleanupExecutor::new(paths.clone()).with_now(now());
    let cancel = CancellationToken::new();
    let stale = executor.apply_cleanup(
        &usage_source,
        &client_source,
        &unified,
        &ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some("stale".to_string()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["alpha".to_string()],
        },
        &cancel,
    );
    assert_eq!(stale.unwrap_err().code, ErrorCode::StalePreview);
    assert!(client_dir.join("alpha").is_symlink());

    let bad = executor.apply_cleanup(
        &usage_source,
        &client_source,
        &unified,
        &ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some(preview.preview_revision.clone()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["not-a-skill".to_string()],
        },
        &cancel,
    );
    assert_eq!(bad.unwrap_err().code, ErrorCode::InvalidArgument);
    assert!(client_dir.join("alpha").is_symlink());
    let _ = client_rev;
}

#[test]
fn stale_preview_and_revision() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    fs::write(
        paths.cleanup_state_path(),
        serialize_state(&default_state()),
    )
    .unwrap();
    let unified = temp.path().join("unified");
    write_file(&unified.join("alpha/SKILL.md"), "# alpha\n");
    let client_dir = temp.path().join("client");
    fs::create_dir_all(&client_dir).unwrap();
    let clients = vec![SkillClientRow {
        fix_supported: true,
        install_state: "installed".to_string(),
        name: "Client".to_string(),
        skill_link_form: SkillLinkForm::PerSkill,
        skills_paths: vec![client_dir.to_string_lossy().into_owned()],
        states: BTreeMap::from([("alpha".to_string(), "enabled".to_string())]),
    }];
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let options = CleanupPreviewOptions {
        now: now(),
        filter: CleanupFilter::Days14,
        snoozed: false,
    };
    let preview = build_cleanup_preview(&usage, &clients, &options);
    let other_filter = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            filter: CleanupFilter::Days7,
            ..options.clone()
        },
    );
    assert_eq!(preview.preview_revision, other_filter.preview_revision);
    let snoozed = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            snoozed: true,
            ..options
        },
    );
    assert_ne!(preview.preview_revision, snoozed.preview_revision);
    assert_eq!(
        preview.preview_revision,
        compute_preview_revision(
            &compute_usage_revision(&usage),
            &compute_clients_revision(&clients),
            false,
            &preview.items,
        )
    );

    set_dismissed_at(
        &AtomicFileStore::always(),
        &paths,
        &SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        },
        now(),
    )
    .unwrap();
    let tree_before = snapshot_tree(temp.path());
    let usage_source = FakeUsageSource {
        revision: Mutex::new(compute_usage_revision(&usage)),
        usage: Mutex::new(usage),
    };
    let client_source = FixedClientStateSource {
        revision: compute_clients_revision(&clients),
        clients,
    };
    let executor = DefaultCleanupExecutor::new(paths).with_now(now());
    let stale = executor.apply_cleanup(
        &usage_source,
        &client_source,
        &unified,
        &ApplyCleanupRequest {
            dry_run: false,
            expected_preview_revision: Some(preview.preview_revision),
            filter: CleanupFilter::Days14,
            skill_names: vec!["alpha".to_string()],
        },
        &CancellationToken::new(),
    );
    assert_eq!(stale.unwrap_err().code, ErrorCode::StalePreview);
    assert_eq!(snapshot_tree(temp.path()), tree_before);

    let without_revision = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &unified,
            &ApplyCleanupRequest {
                dry_run: true,
                expected_preview_revision: None,
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    assert!(without_revision.ok);
    assert_eq!(without_revision.state_changed_since_preview, None);
    assert_eq!(without_revision.preview_revision, snoozed.preview_revision);

    let matching = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &unified,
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

#[cfg(unix)]
#[test]
fn apply_dry_run_then_actual_updates_symlink_and_post_preview() {
    let temp = tempdir().unwrap();
    let (paths, unified, client_dir, _) = setup_cleanup_world(temp.path(), "alpha");
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let usage_source = FakeUsageSource {
        revision: Mutex::new(compute_usage_revision(&usage)),
        usage: Mutex::new(usage.clone()),
    };
    let client_source = FakeClientStateSource {
        unified_dir: unified.clone(),
        client_dir: client_dir.clone(),
    };
    let (clients, _) = client_source.load_clients().unwrap();
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    let executor = DefaultCleanupExecutor::new(paths.clone()).with_now(now());
    let cancel = CancellationToken::new();
    let dry = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &unified,
            &ApplyCleanupRequest {
                dry_run: true,
                expected_preview_revision: Some(preview.preview_revision.clone()),
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &cancel,
        )
        .unwrap();
    assert!(dry.ok);
    assert_eq!(dry.receipt.status, ReceiptStatus::Planned);
    assert!(dry.receipt.backup.is_none());
    assert!(client_dir.join("alpha").is_symlink());

    let actual = executor
        .apply_cleanup(
            &usage_source,
            &client_source,
            &unified,
            &ApplyCleanupRequest {
                dry_run: false,
                expected_preview_revision: Some(preview.preview_revision),
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &cancel,
        )
        .unwrap();
    assert!(actual.ok);
    assert_eq!(actual.results[0].status, "updated");
    assert_eq!(actual.results[0].verification, "verified");
    assert!(actual.results[0].undo_action.is_some());
    assert!(actual.receipt.backup.is_none());
    assert_eq!(actual.receipt.status, ReceiptStatus::Succeeded);
    assert!(!client_dir.join("alpha").is_symlink());
    assert!(unified.join("alpha").join("SKILL.md").is_file());
    let post = actual.post_preview.unwrap();
    assert!(post.items.iter().all(|item| item.actionable_links == 0));
}

#[cfg(unix)]
#[test]
fn filter_switch_keeps_revision_and_partial_failure_continues() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let unified = temp.path().join("unified");
    let client_a = temp.path().join("client-a");
    let client_b = temp.path().join("client-b");
    for name in ["old", "recent"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(unified.join(name).join("SKILL.md"), "# body\n").unwrap();
    }
    for dir in [&client_a, &client_b] {
        fs::create_dir_all(dir).unwrap();
        symlink(unified.join("old"), dir.join("old")).unwrap();
        symlink(unified.join("recent"), dir.join("recent")).unwrap();
    }
    fs::create_dir_all(paths.data_root()).unwrap();
    let usage = usage_with_skills(vec![("old", Some(20), false), ("recent", Some(7), false)]);
    let usage_source = FakeUsageSource {
        revision: Mutex::new(compute_usage_revision(&usage)),
        usage: Mutex::new(usage.clone()),
    };
    struct TwoClients {
        unified: PathBuf,
        a: PathBuf,
        b: PathBuf,
    }
    impl ClientStateSource for TwoClients {
        fn load_clients(
            &self,
        ) -> Result<(Vec<SkillClientRow>, StateRevision), sms_contracts::AppError> {
            let a = SkillClientRow {
                fix_supported: true,
                install_state: "installed".to_string(),
                name: "A".to_string(),
                skill_link_form: SkillLinkForm::PerSkill,
                skills_paths: vec![self.a.to_string_lossy().into_owned()],
                states: read_skill_states(&self.a, &self.unified, &BTreeSet::new()),
            };
            let b = SkillClientRow {
                fix_supported: true,
                install_state: "installed".to_string(),
                name: "B".to_string(),
                skill_link_form: SkillLinkForm::PerSkill,
                skills_paths: vec![self.b.to_string_lossy().into_owned()],
                states: read_skill_states(&self.b, &self.unified, &BTreeSet::new()),
            };
            let rows = vec![a, b];
            let revision = compute_clients_revision(&rows);
            Ok((
                rows,
                StateRevision {
                    usage: String::new(),
                    clients: revision,
                },
            ))
        }
    }
    let clients_source = TwoClients {
        unified: unified.clone(),
        a: client_a.clone(),
        b: client_b.clone(),
    };
    let (clients, _) = clients_source.load_clients().unwrap();
    let preview14 = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    assert_eq!(preview14.summary_by_filter["7"].total, 2);
    let executor = DefaultCleanupExecutor::new(paths).with_now(now());
    let result = executor
        .apply_cleanup(
            &usage_source,
            &clients_source,
            &unified,
            &ApplyCleanupRequest {
                dry_run: false,
                expected_preview_revision: Some(preview14.preview_revision),
                filter: CleanupFilter::Days7,
                skill_names: vec!["recent".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    assert!(result.ok);
    assert_eq!(result.filter, CleanupFilter::Days7);
    assert!(!client_a.join("recent").is_symlink());
    assert!(!client_b.join("recent").is_symlink());
    assert!(unified.join("recent").join("SKILL.md").is_file());
}

#[cfg(unix)]
#[test]
fn partial_failure_continues_other_clients() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let unified = temp.path().join("unified");
    fs::create_dir_all(unified.join("alpha")).unwrap();
    fs::write(unified.join("alpha/SKILL.md"), "# body\n").unwrap();
    let client_a = temp.path().join("client-a");
    let client_b = temp.path().join("client-b");
    for dir in [&client_a, &client_b] {
        fs::create_dir_all(dir).unwrap();
        symlink(unified.join("alpha"), dir.join("alpha")).unwrap();
    }
    fs::set_permissions(&client_a, fs::Permissions::from_mode(0o555)).unwrap();
    fs::create_dir_all(paths.data_root()).unwrap();
    let usage = usage_with_skills(vec![("alpha", Some(30), false)]);
    let usage_source = FakeUsageSource {
        revision: Mutex::new(compute_usage_revision(&usage)),
        usage: Mutex::new(usage.clone()),
    };
    struct TwoClients {
        unified: PathBuf,
        a: PathBuf,
        b: PathBuf,
    }
    impl ClientStateSource for TwoClients {
        fn load_clients(
            &self,
        ) -> Result<(Vec<SkillClientRow>, StateRevision), sms_contracts::AppError> {
            let rows = vec![
                SkillClientRow {
                    fix_supported: true,
                    install_state: "installed".to_string(),
                    name: "A".to_string(),
                    skill_link_form: SkillLinkForm::PerSkill,
                    skills_paths: vec![self.a.to_string_lossy().into_owned()],
                    states: read_skill_states(&self.a, &self.unified, &BTreeSet::new()),
                },
                SkillClientRow {
                    fix_supported: true,
                    install_state: "installed".to_string(),
                    name: "B".to_string(),
                    skill_link_form: SkillLinkForm::PerSkill,
                    skills_paths: vec![self.b.to_string_lossy().into_owned()],
                    states: read_skill_states(&self.b, &self.unified, &BTreeSet::new()),
                },
            ];
            let revision = compute_clients_revision(&rows);
            Ok((
                rows,
                StateRevision {
                    usage: String::new(),
                    clients: revision,
                },
            ))
        }
    }
    let source = TwoClients {
        unified: unified.clone(),
        a: client_a.clone(),
        b: client_b.clone(),
    };
    let (clients, _) = source.load_clients().unwrap();
    let preview = build_cleanup_preview(
        &usage,
        &clients,
        &CleanupPreviewOptions {
            now: now(),
            filter: CleanupFilter::Days14,
            snoozed: false,
        },
    );
    let result = DefaultCleanupExecutor::new(paths)
        .with_now(now())
        .apply_cleanup(
            &usage_source,
            &source,
            &unified,
            &ApplyCleanupRequest {
                dry_run: false,
                expected_preview_revision: Some(preview.preview_revision),
                filter: CleanupFilter::Days14,
                skill_names: vec!["alpha".to_string()],
            },
            &CancellationToken::new(),
        )
        .unwrap();
    let skill: &SkillCleanupResult = &result.results[0];
    assert_eq!(skill.status, "partial");
    assert!(skill
        .clients
        .iter()
        .any(|client| client.client == "B" && client.status == "updated"));
    assert!(!client_b.join("alpha").is_symlink());
    fs::set_permissions(&client_a, fs::Permissions::from_mode(0o755)).unwrap();
    let _ = normalize_filter(Some("never"));
}
