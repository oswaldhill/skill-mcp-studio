use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use sms_contracts::cleanup::CoverageQuality;
use sms_contracts::ErrorCode;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::CancellationToken;
use sms_skills::usage::{
    default_selection_allowed, parse_timestamp, scan_usage, scan_usage_with_options, UsagePaths,
    UsageProgress, UsageScanOptions,
};
use tempfile::tempdir;

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0)
        .single()
        .unwrap()
}

fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()
        .unwrap()
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn setup_paths(root: &Path, installed: &[&str]) -> UsagePaths {
    let skills_dir = root.join("skills");
    fs::create_dir_all(&skills_dir).unwrap();
    for name in installed {
        fs::create_dir_all(skills_dir.join(name)).unwrap();
    }
    UsagePaths {
        session_dirs: vec![root.join("sessions")],
        archived_dirs: vec![root.join("archived_sessions")],
        skills_dir,
    }
}

#[test]
fn timestamp_parsing_normalizes_offsets_to_utc_and_rejects_invalid_values() {
    let fractional = parse_timestamp(Some("2026-05-09T05:19:27.508Z")).unwrap();
    assert_eq!(
        fractional.timestamp(),
        utc(2026, 5, 9, 5, 19, 27).timestamp()
    );
    assert_eq!(fractional.timestamp_subsec_millis(), 508);
    assert_eq!(
        parse_timestamp(Some("2026-12-18T23:30:00-05:00")),
        Some(utc(2026, 12, 19, 4, 30, 0))
    );
    assert_eq!(
        parse_timestamp(Some(" 2026-12-18T23:30:00+08:00 ")),
        Some(utc(2026, 12, 18, 15, 30, 0))
    );
    assert_eq!(parse_timestamp(None), None);
    assert_eq!(parse_timestamp(Some("")), None);
    assert_eq!(parse_timestamp(Some("not-a-timestamp")), None);
    assert_eq!(parse_timestamp(Some("2026-12-18T23:30:00")), None);
}

#[test]
fn parity_fixture_matches_golden_coverage_and_usage_profile() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let sessions = root.join("fixtures/parity/usage/sessions");
    let temp = tempdir().unwrap();
    let paths = UsagePaths {
        session_dirs: vec![sessions.clone()],
        archived_dirs: Vec::new(),
        skills_dir: {
            let dir = temp.path().join("skills");
            for name in ["alpha", "beta", "gamma", "legacy", "unused"] {
                fs::create_dir_all(dir.join(name)).unwrap();
            }
            dir
        },
    };
    let report = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    let coverage = &report.coverage;
    assert_eq!(coverage.scanned_files, 5);
    assert_eq!(coverage.parsed_files, 5);
    assert_eq!(coverage.valid_timestamp_records, 5);
    assert_eq!(coverage.missing_timestamp_records, 1);
    assert_eq!(coverage.invalid_lines, 2);
    assert_eq!(coverage.scan_errors, 0);
    assert_eq!(coverage.total_records, 8);
    assert!((coverage.invalid_line_ratio - 0.25).abs() < f64::EPSILON);
    assert_eq!(coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(coverage));
    assert_eq!(coverage.earliest, Some(utc(2026, 12, 1, 0, 0, 0)));
    assert_eq!(coverage.latest, Some(utc(2026, 12, 20, 0, 0, 0)));
    assert_eq!(coverage.dirs, vec![sessions.to_string_lossy().into_owned()]);

    assert_eq!(report.source, "codex");
    assert_eq!(report.tool_calls, 6);
    assert_eq!(report.generated_at, fixed_now());
    assert_eq!(report.since, None);

    let alpha = report.skills.get("alpha").unwrap();
    assert_eq!(alpha.load, 2);
    assert_eq!(alpha.idle_days, Some(2));
    assert!(!alpha.in_candidates);
    assert_eq!(alpha.last_used_utc, Some(utc(2026, 12, 20, 0, 0, 0)));

    let beta = report.skills.get("beta").unwrap();
    assert_eq!(beta.edit, 1);
    assert_eq!(beta.idle_days, Some(21));
    assert_eq!(beta.reason, "stale");

    let gamma = report.skills.get("gamma").unwrap();
    assert_eq!(gamma.load, 2);
    assert_eq!(gamma.first_used, Some(utc(2026, 12, 19, 4, 30, 0)));
    assert_eq!(gamma.last_used, Some(utc(2026, 12, 19, 5, 0, 0)));
    assert_eq!(gamma.idle_days, Some(2));
    assert!(!gamma.in_candidates);

    let legacy = report.skills.get("legacy").unwrap();
    assert_eq!(legacy.load, 1);
    assert!(legacy.used);
    assert_eq!(legacy.last_used, None);
    assert_eq!(legacy.last_used_utc, None);
    assert_eq!(legacy.reason, "used_unknown_time");

    assert!(!report.skills.contains_key("unused"));
    assert_eq!(report.summary.installed, 5);
    assert_eq!(
        report.summary.installed_names,
        vec!["alpha", "beta", "gamma", "legacy", "unused"]
    );
    assert_eq!(report.summary.used, 4);
    assert_eq!(report.summary.loaded, 3);
    assert_eq!(report.summary.browse_only, 1);
    assert_eq!(report.summary.never_used, vec!["unused"]);
    assert_eq!(report.summary.unused_load, vec!["beta"]);
    let ranking: Vec<&str> = report.ranking.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(ranking, vec!["alpha", "gamma", "legacy", "beta"]);

    let golden: serde_json::Value =
        serde_json::from_str(include_str!("../../../parity/golden/usage.json")).unwrap();
    let expected = &golden["v1_required"]["fixture_expected"];
    assert_eq!(expected["parsed_files"], 5);
    assert_eq!(
        expected["valid_timestamp_records"],
        coverage.valid_timestamp_records as u64
    );
    assert_eq!(
        expected["missing_timestamp_records"],
        coverage.missing_timestamp_records as u64
    );
    assert_eq!(expected["invalid_lines"], coverage.invalid_lines as u64);
    assert_eq!(expected["total_records"], coverage.total_records as u64);
    assert_eq!(
        expected["invalid_line_ratio"].as_f64().unwrap(),
        coverage.invalid_line_ratio
    );
}

#[test]
fn missing_dirs_produce_insufficient_coverage_without_errors() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha"]);
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.scanned_files, 0);
    assert_eq!(report.coverage.parsed_files, 0);
    assert_eq!(report.coverage.valid_timestamp_records, 0);
    assert_eq!(report.coverage.missing_timestamp_records, 0);
    assert_eq!(report.coverage.invalid_lines, 0);
    assert_eq!(report.coverage.scan_errors, 0);
    assert_eq!(report.coverage.total_records, 0);
    assert_eq!(report.coverage.invalid_line_ratio, 0.0);
    assert_eq!(report.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&report.coverage));
    assert!(report.coverage.earliest.is_none());
    assert!(report.coverage.latest.is_none());
    assert!(report.skills.is_empty());
    assert_eq!(report.summary.never_used, vec!["alpha"]);
}

#[test]
fn empty_file_counts_as_parsed_but_remains_insufficient() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &[]);
    write_file(&root.join("sessions/empty.jsonl"), "");
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.scanned_files, 1);
    assert_eq!(report.coverage.parsed_files, 1);
    assert_eq!(report.coverage.valid_timestamp_records, 0);
    assert_eq!(report.coverage.total_records, 0);
    assert_eq!(report.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&report.coverage));
}

#[test]
fn malformed_lines_do_not_discard_valid_records_in_the_same_file() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha"]);
    let valid = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2026-12-20T00:00:00Z"}"#;
    write_file(
        &root.join("sessions/mixed.jsonl"),
        &format!("{{not-json\n[]\n{valid}\n"),
    );
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.scanned_files, 1);
    assert_eq!(report.coverage.parsed_files, 1);
    assert_eq!(report.coverage.valid_timestamp_records, 1);
    assert_eq!(report.coverage.missing_timestamp_records, 0);
    assert_eq!(report.coverage.invalid_lines, 2);
    assert_eq!(report.coverage.total_records, 3);
    assert!((report.coverage.invalid_line_ratio - (2.0 / 3.0)).abs() < 1e-12);
    assert_eq!(report.coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(&report.coverage));
    assert_eq!(report.skills["alpha"].load, 1);
    assert_eq!(report.tool_calls, 1);
}

#[test]
fn missing_timestamps_make_coverage_partial_but_still_mark_skill_used() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["legacy"]);
    let without_ts = r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/legacy/SKILL.md\"}"}}"#;
    write_file(
        &root.join("sessions/no_ts.jsonl"),
        &format!("{without_ts}\n"),
    );
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.parsed_files, 1);
    assert_eq!(report.coverage.valid_timestamp_records, 0);
    assert_eq!(report.coverage.missing_timestamp_records, 1);
    assert_eq!(report.coverage.total_records, 1);
    assert_eq!(report.coverage.quality, CoverageQuality::Insufficient);
    assert!(!default_selection_allowed(&report.coverage));
    assert!(report.skills["legacy"].used);
    assert_eq!(report.skills["legacy"].last_used, None);

    let with_ts = r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-01T00:00:00Z"}"#;
    write_file(&root.join("sessions/other.jsonl"), &format!("{with_ts}\n"));
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.missing_timestamp_records, 1);
    assert_eq!(report.coverage.valid_timestamp_records, 1);
    assert_eq!(report.coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(&report.coverage));
}

#[test]
fn non_skill_records_count_for_coverage_but_never_for_usage() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["never-used"]);
    let lines = [
        r#"{"type":"session_meta","payload":{"id":"s1"},"timestamp":"2026-12-01T00:00:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"skills/never-used/SKILL.md"}]},"timestamp":"2026-12-01T00:01:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"skills/never-used/SKILL.md"},"timestamp":"2026-12-01T00:02:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"reasoning","summary":"skills/never-used/SKILL.md"},"timestamp":"2026-12-01T00:03:00Z"}"#,
    ];
    write_file(
        &root.join("sessions/meta.jsonl"),
        &format!("{}\n", lines.join("\n")),
    );
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.valid_timestamp_records, 4);
    assert_eq!(report.coverage.missing_timestamp_records, 0);
    assert_eq!(report.coverage.invalid_lines, 0);
    assert_eq!(report.coverage.total_records, 4);
    assert_eq!(report.coverage.quality, CoverageQuality::Sufficient);
    assert!(default_selection_allowed(&report.coverage));
    assert_eq!(report.tool_calls, 0);
    assert!(report.skills.is_empty());
    assert_eq!(report.summary.never_used, vec!["never-used"]);
}

#[test]
fn quality_boundaries_are_exact_at_4_9_5_0_and_5_1_percent() {
    let cases = [
        (951usize, 49usize, CoverageQuality::Sufficient, true),
        (950, 50, CoverageQuality::Partial, false),
        (949, 51, CoverageQuality::Partial, false),
    ];
    for (valid, invalid, expected_quality, expected_default) in cases {
        let temp = tempdir().unwrap();
        let root = temp.path();
        let paths = setup_paths(root, &[]);
        let mut content = String::new();
        let valid_line = r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-01T00:00:00Z"}"#;
        for _ in 0..valid {
            content.push_str(valid_line);
            content.push('\n');
        }
        for _ in 0..invalid {
            content.push_str("not-json\n");
        }
        write_file(&root.join("sessions/boundary.jsonl"), &content);
        let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
        assert_eq!(report.coverage.valid_timestamp_records, valid);
        assert_eq!(report.coverage.invalid_lines, invalid);
        assert_eq!(report.coverage.total_records, valid + invalid);
        assert_eq!(report.coverage.quality, expected_quality);
        assert_eq!(
            default_selection_allowed(&report.coverage),
            expected_default
        );
        assert_eq!(
            report.coverage.invalid_line_ratio,
            invalid as f64 / (valid + invalid) as f64
        );
    }
}

#[test]
fn unreadable_injected_directory_counts_as_scan_error() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &[]);
    write_file(
        &root.join("sessions/ok.jsonl"),
        r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-01T00:00:00Z"}"#,
    );
    write_file(&root.join("not_a_directory"), "not a directory");
    let paths = UsagePaths {
        session_dirs: vec![root.join("sessions"), root.join("not_a_directory")],
        archived_dirs: Vec::new(),
        skills_dir: paths.skills_dir,
    };
    let report = scan_usage(&paths, &CancellationToken::new(), None).unwrap();
    assert_eq!(report.coverage.scan_errors, 1);
    assert_eq!(report.coverage.parsed_files, 1);
    assert_eq!(report.coverage.valid_timestamp_records, 1);
    assert_eq!(report.coverage.quality, CoverageQuality::Partial);
    assert!(!default_selection_allowed(&report.coverage));
}

#[test]
fn cross_timezone_and_future_timestamps_are_normalized_and_clamped() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha", "gamma"]);
    let lines = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/gamma/SKILL.md\"}"},"timestamp":"2026-12-18T23:30:00-05:00"}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/gamma/SKILL.md\"}"},"timestamp":"2026-12-19T05:00:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2027-01-01T00:00:00Z"}"#,
    ];
    write_file(
        &root.join("sessions/tz.jsonl"),
        &format!("{}\n", lines.join("\n")),
    );
    let report = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(report.coverage.quality, CoverageQuality::Sufficient);
    assert_eq!(report.coverage.earliest, Some(utc(2026, 12, 19, 4, 30, 0)));
    assert_eq!(report.coverage.latest, Some(utc(2027, 1, 1, 0, 0, 0)));
    let gamma = &report.skills["gamma"];
    assert_eq!(gamma.first_used, Some(utc(2026, 12, 19, 4, 30, 0)));
    assert_eq!(gamma.last_used, Some(utc(2026, 12, 19, 5, 0, 0)));
    assert_eq!(gamma.load, 2);
    let alpha = &report.skills["alpha"];
    assert_eq!(alpha.last_used, Some(utc(2027, 1, 1, 0, 0, 0)));
    assert_eq!(alpha.idle_days, Some(0));
    assert!(!alpha.in_candidates);
}

#[test]
fn since_filters_usage_profile_without_changing_coverage() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha", "beta", "legacy"]);
    let lines = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2026-01-05T00:00:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/beta/SKILL.md\"}"},"timestamp":"2026-09-10T00:00:00Z"}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/legacy/SKILL.md\"}"}}"#,
    ];
    write_file(
        &root.join("sessions/since.jsonl"),
        &format!("{}\n", lines.join("\n")),
    );
    let report = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            since: Some("2026-09-01".to_string()),
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(report.since.as_deref(), Some("2026-09-01"));
    assert_eq!(report.coverage.valid_timestamp_records, 2);
    assert_eq!(report.coverage.missing_timestamp_records, 1);
    assert_eq!(report.tool_calls, 1);
    assert!(report.skills.contains_key("beta"));
    assert!(!report.skills.contains_key("alpha"));
    assert!(!report.skills.contains_key("legacy"));

    let error = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            since: Some("not-a-date".to_string()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IncompatibleUsageSince);
}

#[test]
fn archived_sessions_are_scanned_and_progress_reports_total_and_completion() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha", "beta"]);
    write_file(
        &root.join("sessions/current.jsonl"),
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2026-12-20T00:00:00Z"}"#,
    );
    write_file(
        &root.join("archived_sessions/old.jsonl"),
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/beta/SKILL.md\"}"},"timestamp":"2026-12-19T00:00:00Z"}"#,
    );
    let mut events: Vec<UsageProgress> = Vec::new();
    let report = {
        let mut callback = |event: &UsageProgress| events.push(event.clone());
        scan_usage(&paths, &CancellationToken::new(), Some(&mut callback)).unwrap()
    };
    assert_eq!(report.coverage.scanned_files, 2);
    assert_eq!(report.coverage.dirs.len(), 2);
    assert!(report.skills.contains_key("alpha"));
    assert!(report.skills.contains_key("beta"));
    let first = events.first().unwrap();
    assert_eq!(first.phase, "收集会话文件");
    assert_eq!(first.total, None);
    assert!(events.iter().any(|event| {
        event.phase == "扫描会话文件" && event.total == Some(2) && event.done == 0
    }));
    let last = events.last().unwrap();
    assert_eq!(last.phase, "完成");
    assert_eq!(last.done, 2);
    assert_eq!(last.total, Some(2));
    assert_eq!(last.pct, Some(100));
}

#[test]
fn limit_files_truncates_scan_but_preserves_discovered_directories() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &["alpha", "beta"]);
    write_file(
        &root.join("sessions/a.jsonl"),
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/alpha/SKILL.md\"}"},"timestamp":"2026-12-20T00:00:00Z"}"#,
    );
    write_file(
        &root.join("archived_sessions/b.jsonl"),
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat skills/beta/SKILL.md\"}"},"timestamp":"2026-12-19T00:00:00Z"}"#,
    );
    let report = scan_usage_with_options(
        &paths,
        &UsageScanOptions {
            limit_files: Some(1),
            now: Some(fixed_now()),
            ..UsageScanOptions::default()
        },
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    assert_eq!(report.coverage.scanned_files, 1);
    assert_eq!(report.coverage.parsed_files, 1);
    assert_eq!(report.coverage.dirs.len(), 2);
    assert_eq!(report.coverage.valid_timestamp_records, 1);
    assert_eq!(report.coverage.quality, CoverageQuality::Sufficient);
}

#[test]
fn cancellation_stops_before_or_during_scan() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = setup_paths(root, &[]);
    write_file(
        &root.join("sessions/a.jsonl"),
        r#"{"type":"event_msg","payload":{},"timestamp":"2026-12-01T00:00:00Z"}"#,
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = scan_usage(&paths, &cancel, None).unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);

    let cancel = CancellationToken::new();
    let mut callback = |_event: &UsageProgress| cancel.cancel();
    let error = scan_usage(&paths, &cancel, Some(&mut callback)).unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
}

#[test]
fn usage_paths_from_app_paths_stays_under_injected_root() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let home = root.join("home");
    let paths = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            local_app_data: Some(root.join("local")),
            ..AppPathInputs::default()
        },
        home.clone(),
    );
    let usage = UsagePaths::from_app_paths(&paths);
    assert_eq!(usage.session_dirs, vec![home.join(".codex/sessions")]);
    assert_eq!(
        usage.archived_dirs,
        vec![home.join(".codex/archived_sessions")]
    );
    assert_eq!(
        usage.skills_dir,
        home.join(".skills-manager").join("skills")
    );
}
