use std::fs;
use std::sync::{Arc, Barrier};
use std::thread;

use chrono::{Duration, TimeZone, Utc};
use sms_contracts::{ClickEvent, ReceiptStatus, RecordClickEventsRequest, VerificationState};
use sms_data::ClickLogService;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::FakeClock;
use tempfile::tempdir;

fn event(action: &str, element: &str, length: u32, path_kind: &str, screen: &str) -> ClickEvent {
    ClickEvent {
        action: action.to_string(),
        element: element.to_string(),
        length,
        path_kind: path_kind.to_string(),
        screen: screen.to_string(),
    }
}

#[test]
fn records_only_bounded_privacy_fields_and_redacts_path_like_values() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let service = ClickLogService::new(&path);
    let events = vec![
        event("input", "#search", 17, "home", "skills"),
        event(
            "/private/synthetic/value",
            "https://demo:synthetic-pass@dav.example.invalid/x?token=abc",
            4,
            "~/private",
            "skills\nsecret=abc",
        ),
    ];
    let request = RecordClickEventsRequest {
        dry_run: false,
        events,
    };
    let receipt = service.record_request(&request).expect("record");
    assert_eq!(receipt.recorded, 2);
    let operation = receipt.receipt.expect("operation receipt");
    assert_eq!(operation.status, ReceiptStatus::Succeeded);
    assert_eq!(operation.verification, VerificationState::Verified);

    let text = fs::read_to_string(&path).expect("click log");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    for line in &lines {
        let value: serde_json::Value = serde_json::from_str(line).expect("json line");
        let keys: std::collections::BTreeSet<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            std::collections::BTreeSet::from([
                "action",
                "element",
                "length",
                "path_kind",
                "screen",
                "occurred_at",
            ])
        );
        assert!(!value.to_string().contains("synthetic"));
        assert!(!value.to_string().contains("private"));
        assert!(!value.to_string().contains("token="));
        assert!(!value.to_string().contains("value\""));
    }

    let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(second["action"], "<path>");
    assert_eq!(second["element"], "<path>");
    assert_eq!(second["path_kind"], "path");
    assert!(!second["screen"].as_str().unwrap().contains('\n'));
    assert!(!second["screen"].as_str().unwrap().contains("abc"));

    let first: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(first["action"], "input");
    assert_eq!(first["element"], "#search");
    assert_eq!(first["length"], 17);
    assert_eq!(first["path_kind"], "home");
    assert_eq!(first["screen"], "skills");
}

#[test]
fn dry_run_empty_and_invalid_batches_write_nothing() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let service = ClickLogService::new(&path);

    let empty = RecordClickEventsRequest {
        dry_run: false,
        events: Vec::new(),
    };
    let empty_receipt = service.record_request(&empty).unwrap();
    assert_eq!(empty_receipt.recorded, 0);
    assert!(empty_receipt.receipt.is_none());
    assert!(!path.exists());

    let dry = RecordClickEventsRequest {
        dry_run: true,
        events: vec![event("click", "#save", 0, "none", "settings")],
    };
    let dry_receipt = service.record_request(&dry).unwrap();
    assert_eq!(dry_receipt.recorded, 0);
    assert_eq!(
        dry_receipt.receipt.as_ref().unwrap().status,
        ReceiptStatus::Planned
    );
    assert_eq!(
        dry_receipt.receipt.as_ref().unwrap().verification,
        VerificationState::Planned
    );
    assert!(!path.exists());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn legacy_logs_are_readable_summarizable_and_repaired_before_append() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let rotated = temp.path().join("click_events.log.1");
    fs::write(
        &rotated,
        concat!(
            "{\"kind\":\"click\",\"action\":\"open_skills\",\"page\":\"skills\",",
            "\"target\":\"button#open\",\"value_len\":0,\"has_path_like\":false,",
            "\"t\":\"2026-12-20 10:00:00\"}\n"
        ),
    )
    .unwrap();
    fs::write(
        &path,
        concat!(
            "{\"kind\":\"input\",\"action\":\"filter\",\"page\":\"search\",",
            "\"value_len\":12,\"has_path_like\":true,\"t\":\"2026-12-20 10:01:00\"}\n",
            "{\"kind\":\"click\""
        ),
    )
    .unwrap();

    let service = ClickLogService::new(&path);
    let events = service.read_events().expect("legacy read");
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].screen, "skills");
    assert_eq!(events[0].action, "open_skills");
    assert_eq!(events[0].element, "button#open");
    assert_eq!(events[0].path_kind, "text");
    assert_eq!(events[1].screen, "search");
    assert_eq!(events[1].length, 12);
    assert_eq!(events[1].path_kind, "path");

    let summary = service.summary().expect("summary");
    assert_eq!(summary.total, 2);
    assert_eq!(summary.by_screen.get("skills"), Some(&1));
    assert_eq!(summary.by_screen.get("search"), Some(&1));
    assert_eq!(
        summary.latest_at,
        Some(
            Utc.with_ymd_and_hms(2026, 12, 20, 10, 1, 0)
                .single()
                .unwrap()
        )
    );

    service
        .record_events(&[event("save", "#save", 0, "none", "data_recovery")], false)
        .expect("append after corrupt legacy tail");
    let after = service.summary().expect("summary after append");
    assert_eq!(after.total, 3);
    assert_eq!(after.by_screen.get("data_recovery"), Some(&1));
    let active = fs::read_to_string(&path).unwrap();
    for line in active.lines() {
        let parsed: serde_json::Value = serde_json::from_str(line).expect("valid line");
        assert!(parsed.is_object());
    }
}

#[test]
fn rotation_keeps_recent_logs_and_summary_readable() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0)
            .single()
            .unwrap(),
    ));
    let service = ClickLogService::with_limits(&path, 260, 3).with_clock(clock.clone());
    for index in 0..5 {
        clock.advance(Duration::seconds(1));
        service
            .record_events(
                &[event(
                    &format!("turn_{index}"),
                    "button#save-with-long-label",
                    2,
                    "none",
                    &format!("screen_{index}"),
                )],
                false,
            )
            .expect("append");
    }
    assert!(path.exists());
    assert!(path.with_file_name("click_events.log.1").exists());
    assert!(path.with_file_name("click_events.log.2").exists());
    assert!(!path.with_file_name("click_events.log.3").exists());

    let summary = service.summary().expect("summary");
    assert_eq!(summary.total, 3);
    assert_eq!(summary.by_screen.len(), 3);
    assert_eq!(
        summary.latest_at,
        Some(
            Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 5)
                .single()
                .unwrap()
        )
    );
}

#[test]
fn concurrent_appends_do_not_interleave() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let service = Arc::new(ClickLogService::new(&path));
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for worker in 0..4 {
        let service = service.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            for item in 0..5 {
                service
                    .record_events(
                        &[event(
                            &format!("act_{worker}_{item}"),
                            "#button",
                            0,
                            "none",
                            "overview",
                        )],
                        false,
                    )
                    .expect("concurrent write");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("join");
    }
    let summary = service.summary().expect("summary");
    assert_eq!(summary.total, 20);
    assert_eq!(summary.by_screen.get("overview"), Some(&20));
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 20);
    for line in text.lines() {
        let _: serde_json::Value = serde_json::from_str(line).expect("valid JSON line");
    }
}

#[test]
fn app_paths_source_and_installed_modes_resolve_click_log_location() {
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let home = temp.path().join("home");
    let local_app_data = temp.path().join("local");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&local_app_data).unwrap();
    let source = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        home.clone(),
    );
    assert_eq!(
        ClickLogService::from_paths(&source).path(),
        repo.join("data").join("click_events.log")
    );

    let installed = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: Some(local_app_data.clone()),
            skill_home_root: None,
        },
        home.clone(),
    );
    let expected = home
        .join(".local")
        .join("share")
        .join("skill-mcp-studio")
        .join("click_events.log");
    assert_eq!(ClickLogService::from_paths(&installed).path(), expected);
    fs::create_dir_all(expected.parent().unwrap()).unwrap();
    ClickLogService::from_paths(&installed)
        .record_events(&[event("click", "#save", 0, "none", "settings")], false)
        .expect("installed write");
    assert!(expected.is_file());
    assert!(!repo.join("data").join("click_events.log").exists());

    let windows = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::Windows,
            repo_root: Some(repo),
            resource_dir: None,
            local_app_data: Some(local_app_data.clone()),
            skill_home_root: None,
        },
        temp.path().join("windows-home"),
    );
    assert_eq!(
        windows.click_log_path(),
        local_app_data
            .join("skill-mcp-studio")
            .join("click_events.log")
    );
}

#[test]
fn summary_on_missing_log_is_empty_without_creating_files() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("click_events.log");
    let service = ClickLogService::new(&path);
    let summary = service.summary().unwrap();
    assert_eq!(summary.total, 0);
    assert!(summary.by_screen.is_empty());
    assert!(summary.latest_at.is_none());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn rejects_symlink_click_log_target() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("tempdir");
    let victim = temp.path().join("victim.txt");
    fs::write(&victim, b"unchanged").unwrap();
    let path = temp.path().join("click_events.log");
    symlink(&victim, &path).unwrap();
    let service = ClickLogService::new(&path);
    assert_eq!(
        service
            .record_events(&[event("click", "#save", 0, "none", "settings")], false)
            .unwrap_err()
            .code,
        sms_contracts::ErrorCode::BlockedPolicy
    );
    assert_eq!(
        service.summary().unwrap_err().code,
        sms_contracts::ErrorCode::BlockedPolicy
    );
    assert_eq!(fs::read(&victim).unwrap(), b"unchanged");
    assert!(fs::symlink_metadata(&path)
        .unwrap()
        .file_type()
        .is_symlink());
}
