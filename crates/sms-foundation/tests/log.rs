use std::sync::Arc;
use std::thread;

use chrono::{TimeZone, Utc};
use sms_foundation::log::{read_jsonl_compatible, SafeJsonlLog, SafeLogEvent, SafeLogRecord};
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::FakeClock;

#[test]
fn jsonl_log_sanitizes_paths_argv_panics_tokens_queries_and_config_values() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 9, 0, 0).unwrap(),
    ));
    let log = SafeJsonlLog::with_clock(&path, clock);

    let mut event = SafeLogEvent::new("process.run")
        .stage("completed")
        .outcome("ok")
        .duration_ms(42)
        .location(r"C:\Users\alice\private-project\config.yaml");
    event
        .fields
        .insert("argv".into(), "--token synthetic-argv-secret".into());
    event.fields.insert(
        "panic".into(),
        "thread panicked with synthetic-panic-secret".into(),
    );
    event
        .fields
        .insert("token".into(), "synthetic-token-value".into());
    event.fields.insert(
        "query".into(),
        "https://example.com/callback?access_token=synthetic-query".into(),
    );
    event
        .fields
        .insert("config".into(), "api_key=synthetic-config-secret".into());
    event.fields.insert(
        "url".into(),
        "https://user@example.com/path?token=synthetic-url-secret".into(),
    );
    event.fields.insert(
        "config_path".into(),
        r"C:\Users\alice\private-project\config.yaml".into(),
    );
    event
        .fields
        .insert("exit_category".into(), "success".into());

    let record = log.append(event).unwrap();
    assert_eq!(record.location.as_deref(), Some("config.yaml"));
    assert_eq!(record.location_hash.as_ref().unwrap().len(), 64);
    assert_eq!(
        record.fields.get("argv").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        record.fields.get("panic").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        record.fields.get("token").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        record.fields.get("query").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        record.fields.get("config").map(String::as_str),
        Some("[REDACTED]")
    );
    assert_eq!(
        record.fields.get("url").map(String::as_str),
        Some("https://example.com")
    );
    assert_eq!(
        record.fields.get("config_path").map(String::as_str),
        Some("config.yaml")
    );
    assert_eq!(
        record.fields.get("exit_category").map(String::as_str),
        Some("success")
    );

    let raw = std::fs::read_to_string(&path).unwrap();
    for forbidden in [
        "synthetic-argv-secret",
        "synthetic-panic-secret",
        "synthetic-token-value",
        "synthetic-query",
        "synthetic-config-secret",
        "synthetic-url-secret",
        "alice",
        "private-project",
        "user@example.com",
    ] {
        assert!(!raw.contains(forbidden), "raw log leaked {forbidden}");
    }
    let lines: Vec<&str> = raw.lines().collect();
    assert_eq!(lines.len(), 1);
    let value: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(value["event"], "process.run");
    assert_eq!(value["location"], "config.yaml");
    let parsed: SafeLogRecord = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(parsed.event, "process.run");
}

#[test]
fn concurrent_writes_rotate_without_interleaving_or_exceeding_retention() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    let clock = Arc::new(FakeClock::new(Utc::now()));
    let log = Arc::new(SafeJsonlLog::with_limits(&path, 360, 3, clock));
    let mut handles = Vec::new();
    for worker in 0..8 {
        let log = log.clone();
        handles.push(thread::spawn(move || {
            for sequence in 0..20 {
                log.append(
                    SafeLogEvent::new("worker.event")
                        .outcome("ok")
                        .field("worker", worker.to_string())
                        .field("sequence", sequence.to_string()),
                )
                .unwrap();
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert!(path.is_file());
    assert!(temp.path().join("operations.log.1").is_file());
    assert!(temp.path().join("operations.log.2").is_file());
    assert!(!temp.path().join("operations.log.3").exists());
    for name in ["operations.log", "operations.log.1", "operations.log.2"] {
        let file = temp.path().join(name);
        assert!(std::fs::metadata(&file).unwrap().len() <= 360);
        let bytes = std::fs::read(&file).unwrap();
        assert!(bytes.is_empty() || bytes.ends_with(b"\n"));
        for line in bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            serde_json::from_slice::<serde_json::Value>(line).unwrap();
        }
    }
}

#[test]
fn corrupt_tail_is_truncated_and_legacy_records_remain_readable() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    std::fs::write(
        &path,
        b"{\"event\":\"legacy.record\",\"legacy_field\":1}\n{\"truncated\":",
    )
    .unwrap();
    let log = SafeJsonlLog::new(&path);
    let truncated = log.repair_corrupt_tail().unwrap().unwrap();
    assert_eq!(truncated, b"{\"truncated\":".len());
    assert!(log.repair_corrupt_tail().unwrap().is_none());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"{\"event\":\"legacy.record\",\"legacy_field\":1}\n"
    );

    log.append(SafeLogEvent::new("new.record").outcome("ok"))
        .unwrap();
    let records = read_jsonl_compatible(&path).unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["event"], "legacy.record");
    assert_eq!(records[0]["legacy_field"], 1);
    assert_eq!(records[1]["event"], "new.record");

    let paths: Vec<String> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(paths.contains(&"operations.log".to_string()));
}

#[test]
fn event_and_field_identifiers_are_bounded() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    let log = SafeJsonlLog::new(&path);
    assert!(log.append(SafeLogEvent::new("event with spaces")).is_err());
    assert!(log
        .append(SafeLogEvent::new("valid.event").field("bad key", "value"))
        .is_err());

    std::fs::write(
        &path,
        b"{\"event\":\"legacy\"}\n{\"event\":\"valid-no-newline\"}",
    )
    .unwrap();
    log.repair_corrupt_tail().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.ends_with(b"\n"));
    assert_eq!(read_jsonl_compatible(&path).unwrap().len(), 2);
}
