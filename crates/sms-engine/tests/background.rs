use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sms_contracts::AppError;
use sms_engine::{BackgroundPatrol, PatrolRunner};
use sms_foundation::CancellationToken;

struct CountingRunner {
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    runs: AtomicUsize,
    work: Duration,
}

impl PatrolRunner for CountingRunner {
    fn run_once(&self, cancel: &CancellationToken) -> Result<(), AppError> {
        let active = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(active, Ordering::SeqCst);
        self.runs.fetch_add(1, Ordering::SeqCst);
        let slice = Duration::from_millis(5);
        let mut slept = Duration::ZERO;
        while slept < self.work && !cancel.is_cancelled() {
            std::thread::sleep(slice);
            slept += slice;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn patrol_is_single_instance_cancellable_and_never_overlaps() {
    let runner = Arc::new(CountingRunner {
        in_flight: AtomicUsize::new(0),
        max_in_flight: AtomicUsize::new(0),
        runs: AtomicUsize::new(0),
        work: Duration::from_millis(40),
    });
    let patrol = Arc::new(BackgroundPatrol::new(
        Duration::from_millis(5),
        runner.clone(),
    ));
    assert!(patrol.start().unwrap());
    assert!(!patrol.start().unwrap());
    assert!(patrol.is_running());

    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(patrol.stop().await);
    assert!(!patrol.is_running());
    assert!(!patrol.stop().await);

    let runs = runner.runs.load(Ordering::SeqCst);
    assert!(runs >= 1, "patrol should have run");
    assert_eq!(runner.max_in_flight.load(Ordering::SeqCst), 1);
    assert!(patrol.last_run().is_some());

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(runner.runs.load(Ordering::SeqCst), runs);
}
