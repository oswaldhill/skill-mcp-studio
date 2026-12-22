//! Cancellable single-instance background patrol scheduler.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::CancellationToken;
use tokio::task::JoinHandle;

/// One read-only patrol iteration. Implementations own their locks and must
/// never write snapshots or overlap with foreground write jobs.
pub trait PatrolRunner: Send + Sync {
    fn run_once(&self, cancel: &CancellationToken) -> Result<(), AppError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatrolRun {
    pub checked_at: DateTime<Utc>,
    pub error: Option<String>,
    pub ok: bool,
}

struct Runtime {
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}

/// Runs a patrol task on a fixed interval from one background worker.
pub struct BackgroundPatrol {
    interval: Duration,
    last_run: Arc<RwLock<Option<PatrolRun>>>,
    running: Arc<AtomicBool>,
    runner: Arc<dyn PatrolRunner>,
    runtime: Mutex<Option<Runtime>>,
}

impl BackgroundPatrol {
    pub fn new(interval: Duration, runner: Arc<dyn PatrolRunner>) -> Self {
        Self {
            interval: interval.max(Duration::from_millis(1)),
            last_run: Arc::new(RwLock::new(None)),
            running: Arc::new(AtomicBool::new(false)),
            runner,
            runtime: Mutex::new(None),
        }
    }

    /// Start the single background worker. Repeated calls while running are
    /// idempotent and return `false`.
    pub fn start(self: &Arc<Self>) -> Result<bool, AppError> {
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if runtime.is_some() {
            return Ok(false);
        }
        self.running.store(true, Ordering::SeqCst);
        let cancel = CancellationToken::new();
        let runner = Arc::clone(&self.runner);
        let running = Arc::clone(&self.running);
        let last_run = Arc::clone(&self.last_run);
        let interval = self.interval;
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = task_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let runner = Arc::clone(&runner);
                        let token = task_cancel.child_token();
                        let result = tokio::task::spawn_blocking(move || runner.run_once(&token))
                            .await
                            .unwrap_or_else(|error| {
                                Err(AppError::new(
                                    ErrorCode::ExecutionError,
                                    format!("background patrol task failed: {error}"),
                                ))
                            });
                        let previous = last_run.read().ok().and_then(|guard| {
                            guard.as_ref().map(|run| run.checked_at)
                        });
                        let now = Utc::now().max(
                            previous.unwrap_or_else(|| {
                                DateTime::<Utc>::from_timestamp(0, 0)
                                    .expect("unix epoch is valid")
                            }),
                        );
                        if let Ok(mut guard) = last_run.write() {
                            *guard = Some(PatrolRun {
                                checked_at: now,
                                error: result.as_ref().err().map(|error| error.message.clone()),
                                ok: result.is_ok(),
                            });
                        }
                        if task_cancel.is_cancelled() {
                            break;
                        }
                    }
                }
            }
            running.store(false, Ordering::SeqCst);
        });
        *runtime = Some(Runtime { cancel, handle });
        Ok(true)
    }

    /// Cancel and wait for an in-flight patrol iteration to finish.
    pub async fn stop(&self) -> bool {
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(runtime) = runtime else {
            return false;
        };
        runtime.cancel.cancel();
        let _ = runtime.handle.await;
        self.running.store(false, Ordering::SeqCst);
        true
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub fn last_run(&self) -> Option<PatrolRun> {
        self.last_run.read().ok().and_then(|guard| guard.clone())
    }
}

impl Drop for BackgroundPatrol {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.runtime.lock() {
            if let Some(runtime) = guard.take() {
                runtime.cancel.cancel();
                runtime.handle.abort();
            }
        }
        self.running.store(false, Ordering::SeqCst);
    }
}
