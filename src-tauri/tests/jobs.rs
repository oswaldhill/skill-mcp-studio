use skill_mcp_studio_lib::jobs::TauriJobManager;
use sms_engine::jobs::{JobId, JobStatus};
use sms_engine::progress::{ProgressSnapshot, ProgressUpdate};

#[test]
fn legacy_job_lifecycle_and_cancel_boundary() {
    let manager = TauriJobManager::default();
    let (id, token) = manager.begin_legacy("cli").unwrap();
    assert!(!token.is_cancelled());
    assert_eq!(manager.active_legacy_id().as_ref(), Some(&id));
    assert!(manager.begin_legacy("cli").is_err());
    assert!(manager.cancel_active_legacy());
    assert!(token.is_cancelled());
    assert_eq!(
        manager.registry().get(&id).unwrap().status,
        JobStatus::Cancelled
    );
    assert!(!manager.cancel_active_legacy());
}

#[test]
fn cancelled_legacy_job_can_be_restarted_and_progress_is_retained() {
    let manager = TauriJobManager::default();
    let (first, token) = manager.begin_legacy("scan").unwrap();
    let snapshot = ProgressSnapshot::from_update(
        &ProgressUpdate::new("扫描", "一半", 1, Some(2)),
        1,
        chrono::Utc::now(),
    );
    manager.update_progress(&first, &snapshot).unwrap();
    manager.cancel_job(&first);
    assert!(token.is_cancelled());
    let (second, _) = manager.begin_legacy("scan").unwrap();
    assert_ne!(first, second);
    manager
        .finish_legacy(&second, JobStatus::Succeeded)
        .unwrap();
    let raw = manager.read_scan_progress().unwrap();
    assert_eq!(raw, "");
    assert!(!manager.cancel_job(&JobId::new("missing")));
}

#[test]
fn ai_stream_replay_supports_offset_and_reset() {
    let manager = TauriJobManager::default();
    let (_, _) = manager.begin_legacy("ai").unwrap();
    manager.append_stream("content", "hello").unwrap();
    manager.finish_stream().unwrap();
    let first = manager.read_ai_stream(0);
    assert!(!first.reset_required);
    assert!(first.text.contains("\"k\":\"content\""));
    assert!(first.text.contains("\"k\":\"done\""));
    assert!(first.done);
    assert!(manager.read_ai_stream(999).reset_required);
}
