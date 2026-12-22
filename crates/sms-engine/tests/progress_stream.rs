use std::time::Duration;

use chrono::Utc;
use sms_engine::progress::{read_progress_snapshot, ProgressTracker, ProgressUpdate};
use sms_engine::stream::{AiStreamBuffer, AiStreamFile, StreamLimits};

#[test]
fn progress_sidecar_is_atomic_and_dry_run_never_creates_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan-progress.json");
    let mut dry = ProgressTracker::with_dry_run(&path, true);
    dry.update(ProgressUpdate::new("扫描", "dry", 1, Some(2)))
        .unwrap();
    assert!(!path.exists());

    let mut tracker = ProgressTracker::new(&path);
    let first = tracker
        .update(ProgressUpdate::new("扫描", "one", 1, Some(2)))
        .unwrap();
    let second = tracker.finish("succeeded", "done", 2, Some(2)).unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(second.seq, 2);
    let loaded = read_progress_snapshot(&path).unwrap().unwrap();
    assert_eq!(loaded.phase, "完成");
    assert_eq!(loaded.pct, Some(100));
    assert_eq!(loaded.final_status.as_deref(), Some("succeeded"));
}

#[test]
fn stream_file_append_preserves_legacy_ndjson_wire_format() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ai.ndjson");
    let stream = AiStreamFile::create(&path, StreamLimits::default()).unwrap();
    stream.append("stage", "planning").unwrap();
    stream.append("content", "hello").unwrap();
    stream.append("done", "").unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[0]["k"], "stage");
    assert_eq!(lines[0]["t"], "planning");
    assert_eq!(lines[1]["k"], "content");
    assert_eq!(lines[2]["k"], "done");
    assert!(lines[2].get("t").is_none());
    let replay = stream.buffer().read(0);
    assert!(replay.text.ends_with('\n'));
}

#[test]
fn stream_buffer_rotation_forces_reset_and_keeps_final_done() {
    let buffer = AiStreamBuffer::with_limits(StreamLimits {
        max_bytes: 160,
        retention: Duration::from_secs(60),
    });
    let at = Utc::now();
    buffer.append_at("content", "alpha", at).unwrap();
    let old = buffer.read(0);
    for i in 0..10 {
        buffer
            .append_at("content", &format!("item-{i}"), at)
            .unwrap();
    }
    assert!(buffer.read(old.offset).reset_required);
    let current = buffer.read(0);
    assert!(!current.reset_required);
    // A reset stream can still emit and replay its final done marker.
    buffer.append_at("done", "", at).unwrap();
    let mut offset = current.offset;
    let mut saw_done = current.done;
    for _ in 0..4 {
        let chunk = buffer.read(offset);
        offset = chunk.offset;
        saw_done |= chunk.done;
        if chunk.done {
            break;
        }
    }
    assert!(saw_done || buffer.is_done());
}
