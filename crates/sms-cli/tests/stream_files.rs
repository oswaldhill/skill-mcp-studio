use sms_engine::progress::{read_progress_snapshot, ProgressTracker, ProgressUpdate};
use sms_engine::stream::{AiStreamFile, StreamLimits};

#[test]
fn progress_and_ai_stream_sidecars_use_distinct_protocols() {
    let dir = tempfile::tempdir().unwrap();
    let progress_path = dir.path().join("progress.json");
    let stream_path = dir.path().join("ai-stream.ndjson");

    let mut tracker = ProgressTracker::new(&progress_path);
    tracker
        .update(ProgressUpdate::new("扫描", "1/2", 1, Some(2)))
        .unwrap();
    let stream = AiStreamFile::create(&stream_path, StreamLimits::default()).unwrap();
    stream.append("content", "hello").unwrap();
    stream.append("done", "").unwrap();

    let progress = read_progress_snapshot(&progress_path).unwrap().unwrap();
    assert_eq!(progress.pct, Some(50));
    let raw_stream = std::fs::read_to_string(&stream_path).unwrap();
    let lines: Vec<serde_json::Value> = raw_stream
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines[0]["k"], "content");
    assert_eq!(lines[1]["k"], "done");
    assert_ne!(progress_path, stream_path);
}

#[test]
fn dry_run_sidecars_do_not_create_files() {
    let dir = tempfile::tempdir().unwrap();
    let progress_path = dir.path().join("progress.json");
    let stream_path = dir.path().join("ai-stream.ndjson");
    let mut tracker = ProgressTracker::with_dry_run(&progress_path, true);
    tracker
        .update(ProgressUpdate::new("扫描", "dry", 0, Some(1)))
        .unwrap();
    assert!(!progress_path.exists());
    assert!(!stream_path.exists());
}
