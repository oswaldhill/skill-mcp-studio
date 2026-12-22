use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Barrier};
use std::thread;

use chrono::{TimeZone, Utc};
use sms_contracts::{
    AppError, ErrorCode, OperationJournal as OperationJournalPort, OperationReceipt,
    OperationTargetReceipt, ReceiptStatus, Sensitivity, VerificationState,
};
use sms_data::operations::{format_record, ops_log, FileOperationJournal};
use tempfile::tempdir;

fn receipt(id: &str, action: &str, status: ReceiptStatus) -> OperationReceipt {
    let verification = match status {
        ReceiptStatus::Planned => VerificationState::Planned,
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Failed | ReceiptStatus::Blocked | ReceiptStatus::Partial => {
            VerificationState::Failed
        }
    };
    let target = format!("target-{id}");
    OperationReceipt {
        action: action.to_string(),
        backup: None,
        changed: if status == ReceiptStatus::Succeeded {
            vec![target.clone()]
        } else {
            Vec::new()
        },
        id: id.to_string(),
        items: vec![OperationTargetReceipt {
            backup: None,
            changed: status == ReceiptStatus::Succeeded,
            error: None,
            recovery: None,
            status,
            target: target.clone(),
            verification,
        }],
        occurred_at: Utc
            .with_ymd_and_hms(2026, 12, 22, 10, 0, 0)
            .single()
            .expect("timestamp"),
        recovery: None,
        sensitivity: Sensitivity::Internal,
        status,
        targets: vec![target],
        verification,
    }
}

fn parse_lines(path: &std::path::Path) -> Vec<OperationReceipt> {
    let text = std::fs::read_to_string(path).expect("journal text");
    text.lines()
        .map(|line| serde_json::from_str::<OperationReceipt>(line).expect("valid receipt line"))
        .collect()
}

#[test]
fn append_get_list_restart_and_missing_id() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::new(&path);
    let mut first = receipt("op-1", "first_action", ReceiptStatus::Succeeded);
    let mut second = receipt("op-2", "second_action", ReceiptStatus::Unchanged);
    let mut third = receipt("op-3", "third_action", ReceiptStatus::Failed);
    journal.append(&mut first).expect("append first");
    journal.append(&mut second).expect("append second");
    journal.append(&mut third).expect("append third");

    let parsed = parse_lines(&path);
    assert_eq!(parsed.len(), 3);
    assert_eq!(journal.get("op-2").unwrap(), Some(second.clone()));
    assert_eq!(journal.get("missing").unwrap(), None);

    let page = journal.list(None, 2).unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].id, "op-3");
    assert_eq!(page.items[1].id, "op-2");
    assert!(page.has_more);
    let cursor = page.next_cursor.clone().expect("next cursor");

    let tail = journal.list(Some(&cursor), 2).unwrap();
    assert_eq!(tail.items.len(), 1);
    assert_eq!(tail.items[0].id, "op-1");
    assert!(!tail.has_more);
    assert!(tail.next_cursor.is_none());

    // New appends do not shift an existing cursor.
    let first_page = journal.list(None, 2).unwrap();
    let stable_cursor = first_page.next_cursor.clone().unwrap();
    let mut fourth = receipt("op-4", "fourth_action", ReceiptStatus::Succeeded);
    journal.append(&mut fourth).unwrap();
    let continued = journal.list(Some(&stable_cursor), 2).unwrap();
    assert_eq!(
        continued
            .items
            .iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["op-1"]
    );
    assert!(!continued.has_more);

    let restarted = FileOperationJournal::new(&path);
    assert_eq!(restarted.get("op-1").unwrap(), Some(first));
    assert_eq!(restarted.list(None, 10).unwrap().items.len(), 4);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn missing_journal_reads_are_read_only() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::new(&path);
    assert_eq!(journal.get("missing").unwrap(), None);
    assert!(journal.list(None, 10).unwrap().items.is_empty());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn corrupt_tail_is_truncated_with_warning_but_midfile_corruption_is_rejected() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::new(&path);
    let mut first = receipt("op-1", "first_action", ReceiptStatus::Succeeded);
    let mut second = receipt("op-2", "second_action", ReceiptStatus::Succeeded);
    journal.append(&mut first).unwrap();
    journal.append(&mut second).unwrap();

    let valid_len = std::fs::metadata(&path).unwrap().len();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{\"id\":\"torn\"").unwrap();
    drop(file);

    // Reads never mutate the journal, but still return the valid prefix.
    let before_len = std::fs::metadata(&path).unwrap().len();
    assert_eq!(journal.list(None, 10).unwrap().items.len(), 2);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), before_len);

    let warning = journal
        .repair_corrupt_tail()
        .unwrap()
        .expect("tail warning");
    assert!(warning.contains("truncated"));
    assert_eq!(std::fs::metadata(&path).unwrap().len(), valid_len);
    assert_eq!(journal.get("op-1").unwrap(), Some(first.clone()));
    assert_eq!(journal.get("op-2").unwrap(), Some(second.clone()));
    assert!(!journal.drain_warnings().is_empty());

    let mut third = receipt("op-3", "third_action", ReceiptStatus::Unchanged);
    journal.append(&mut third).unwrap();
    assert_eq!(parse_lines(&path).len(), 3);

    // A corrupt line before the tail must never be silently discarded.
    let mid_path = temp.path().join("mid.log");
    let valid_line = serde_json::to_string(&first).unwrap() + "\n";
    let last_line = serde_json::to_string(&[&second][0]).unwrap() + "\n";
    std::fs::write(&mid_path, format!("{valid_line}not-json\n{last_line}")).unwrap();
    let original = std::fs::read(&mid_path).unwrap();
    let mid_journal = FileOperationJournal::new(&mid_path);
    assert_eq!(
        mid_journal.get("op-1").unwrap_err().code,
        ErrorCode::ConfigError
    );
    let mut fourth = receipt("op-4", "fourth_action", ReceiptStatus::Succeeded);
    assert_eq!(
        mid_journal.append(&mut fourth).unwrap_err().code,
        ErrorCode::ConfigError
    );
    assert_eq!(std::fs::read(&mid_path).unwrap(), original);
}

#[test]
fn append_repairs_corrupt_tail_before_writing() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::new(&path);
    let mut first = receipt("op-1", "first_action", ReceiptStatus::Succeeded);
    journal.append(&mut first).unwrap();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{\"id\":\"broken\",\"status\":\"succeeded\"}\n")
        .unwrap();
    drop(file);

    let mut second = receipt("op-2", "second_action", ReceiptStatus::Succeeded);
    journal.append(&mut second).unwrap();
    let parsed = parse_lines(&path);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].id, "op-1");
    assert_eq!(parsed[1].id, "op-2");
    assert!(!journal.drain_warnings().is_empty());
}

#[test]
fn concurrent_appends_are_serialized_and_never_interleaved() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = Arc::new(FileOperationJournal::new(&path));
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for worker in 0..4 {
        let journal = journal.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            for item in 0..10 {
                let id = format!("op-{worker}-{item}");
                let mut entry = receipt(&id, "concurrent_action", ReceiptStatus::Succeeded);
                journal.append(&mut entry).expect("concurrent append");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("thread join");
    }

    let parsed = parse_lines(&path);
    assert_eq!(parsed.len(), 40);
    let mut unique = std::collections::BTreeSet::new();
    for entry in &parsed {
        assert!(unique.insert(entry.id.clone()));
    }
    assert_eq!(journal.list(None, 100).unwrap().items.len(), 40);
}

#[test]
fn rejects_false_success_redacts_credentials_and_is_idempotent() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::new(&path);

    let mut false_success = receipt("false", "bad", ReceiptStatus::Succeeded);
    false_success.items[0].status = ReceiptStatus::Failed;
    let error = journal.append(&mut false_success).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(!path.exists());

    let mut failed = receipt("failed-1", "operation", ReceiptStatus::Failed);
    failed.items[0].error = Some(AppError::new(
        ErrorCode::ExecutionError,
        "connect token=synthetic-token https://demo:synthetic-pass@dav.example.invalid/path?q=1 Bearer synthetic-bearer",
    ));
    failed.sensitivity = Sensitivity::Secret;
    journal.append(&mut failed).unwrap();
    let stored = journal.get("failed-1").unwrap().expect("stored failure");
    assert_eq!(stored.status, ReceiptStatus::Failed);
    let encoded = serde_json::to_string(&stored).unwrap();
    assert!(!encoded.contains("synthetic-token"));
    assert!(!encoded.contains("synthetic-pass"));
    assert!(!encoded.contains("q=1"));
    assert!(!encoded.contains("synthetic-bearer"));
    let file_text = std::fs::read_to_string(&path).unwrap();
    assert!(!file_text.contains("synthetic-pass"));
    assert!(!file_text.contains("synthetic-token"));

    let mut duplicated = receipt("dup-1", "dup_action", ReceiptStatus::Unchanged);
    journal.append(&mut duplicated).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let mut identical = duplicated.clone();
    journal.append(&mut identical).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let mut conflicting = duplicated.clone();
    conflicting.action = "other_action".to_string();
    let conflict = journal.append(&mut conflicting).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::IntegrityMismatch);

    let mut generated = receipt("", "generated_id", ReceiptStatus::Unchanged);
    journal.append(&mut generated).unwrap();
    assert!(!generated.id.is_empty());
    assert_eq!(journal.get(&generated.id).unwrap(), Some(generated));
}

#[test]
fn rotation_keeps_recent_entries_and_pagination() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let journal = FileOperationJournal::with_limits(&path, 3_000, 3);
    let long_target = "x".repeat(500);
    for index in 1..=6 {
        let mut entry = receipt(
            &format!("op-{index}"),
            "rotate_action",
            ReceiptStatus::Succeeded,
        );
        entry.targets = vec![long_target.clone()];
        entry.changed = vec![long_target.clone()];
        entry.items[0].target = long_target.clone();
        journal.append(&mut entry).unwrap();
    }
    assert!(path.exists());
    assert!(path.with_file_name("operations.log.1").exists());
    assert!(path.with_file_name("operations.log.2").exists());
    assert_eq!(journal.get("op-6").unwrap().unwrap().id, "op-6");
    assert_eq!(journal.get("op-4").unwrap().unwrap().id, "op-4");
    assert_eq!(journal.get("op-1").unwrap(), None);
    let page = journal.list(None, 10).unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(
        page.items.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["op-6", "op-5", "op-4"]
    );
    assert!(!page.has_more);
}

#[test]
fn legacy_ops_log_records_remain_readable_and_do_not_break_journal() {
    let temp = tempdir().expect("tempdir");
    let path = temp.path().join("operations.log");
    let mut fields = BTreeMap::new();
    fields.insert("phase".to_string(), "begin".to_string());
    fields.insert("token".to_string(), "synthetic-token".to_string());
    let written = ops_log(&path, "fix_mcp_begin", fields).expect("legacy event");
    assert_eq!(written, path);
    let first_line = std::fs::read_to_string(&path).unwrap();
    assert!(first_line.starts_with("{\"evt\":\"fix_mcp_begin\",\"t\":"));
    assert!(!first_line.contains("synthetic-token"));

    let journal = FileOperationJournal::new(&path);
    assert_eq!(journal.list(None, 10).unwrap().items.len(), 0);
    let mut entry = receipt(
        "op-after-legacy",
        "journal_action",
        ReceiptStatus::Succeeded,
    );
    journal.append(&mut entry).unwrap();
    assert_eq!(journal.list(None, 10).unwrap().items.len(), 1);

    let mut record = BTreeMap::new();
    record.insert("b".to_string(), "2".to_string());
    record.insert("a".to_string(), "1".to_string());
    assert_eq!(format_record(&record), "a=1 b=2");
}

#[cfg(unix)]
#[test]
fn rejects_symlink_journal_target() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().expect("tempdir");
    let victim = temp.path().join("victim.txt");
    fs::write(&victim, b"unchanged").unwrap();
    let path = temp.path().join("operations.log");
    symlink(&victim, &path).unwrap();
    let journal = FileOperationJournal::new(&path);
    let mut entry = receipt("op-link", "action", ReceiptStatus::Succeeded);
    assert_eq!(
        journal.append(&mut entry).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        journal.get("op-link").unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        journal.list(None, 10).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        journal.repair_corrupt_tail().unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fs::read(&victim).unwrap(), b"unchanged");
    assert!(fs::symlink_metadata(&path)
        .unwrap()
        .file_type()
        .is_symlink());
}
