use chrono::{Duration, Utc};
use sms_engine::{JobId, JobRegistry, JobStatus};

#[test]
fn event_sequence_is_monotonic_and_replay_survives_late_subscription() {
    let registry = JobRegistry::new(3);
    let id = registry.create("audit");
    registry.start(&id).unwrap();
    for index in 1..=5 {
        let event = registry
            .append_event(&id, "stage", format!("event {index}"))
            .unwrap();
        assert_eq!(event.seq, index);
    }
    let full = registry.replay(&id, None).unwrap();
    assert_eq!(full.dropped_before, Some(3));
    assert_eq!(
        full.events
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        vec![3, 4, 5]
    );
    let tail = registry.replay(&id, Some(4)).unwrap();
    assert_eq!(tail.events.len(), 1);
    assert_eq!(tail.events[0].seq, 5);
}

#[test]
fn completed_job_is_retained_until_explicit_cleanup() {
    let registry = JobRegistry::new(8);
    let id = registry.create("scan");
    registry.start(&id).unwrap();
    registry.finish(&id, JobStatus::Succeeded).unwrap();
    assert_eq!(registry.get(&id).unwrap().status, JobStatus::Succeeded);
    assert_eq!(
        registry.cleanup_finished_before(Utc::now() + Duration::seconds(1)),
        1
    );
    assert!(registry.get(&id).is_none());
}

#[test]
fn cancellation_is_idempotent_and_timeout_is_terminal() {
    let registry = JobRegistry::new(8);
    let first = registry.create("legacy");
    let token = registry.cancel_token(&first).unwrap();
    assert!(registry.cancel(&first));
    assert!(registry.cancel(&first));
    assert!(token.is_cancelled());
    assert!(!registry.cancel(&JobId::new("missing")));

    let second = registry.create("endpoint-probe");
    let second_token = registry.cancel_token(&second).unwrap();
    let timed_out = registry.timeout(&second).unwrap();
    assert_eq!(timed_out.status, JobStatus::TimedOut);
    assert!(second_token.is_cancelled());
    assert_eq!(registry.get(&second).unwrap().status, JobStatus::TimedOut);
}
