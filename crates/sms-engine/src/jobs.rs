//! In-process job registry shared by the desktop host and CLI.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const DEFAULT_JOB_EVENT_CAPACITY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(String);

impl JobId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn generate() -> Self {
        Self(format!("job-{}", Uuid::new_v4()))
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
}

impl JobStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobEvent {
    pub at: DateTime<Utc>,
    pub detail: String,
    pub kind: String,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    pub cancel_requested: bool,
    pub created_at: DateTime<Utc>,
    pub id: JobId,
    pub job_kind: String,
    pub last_seq: u64,
    pub progress: Option<serde_json::Value>,
    pub status: JobStatus,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobReplay {
    pub dropped_before: Option<u64>,
    pub events: Vec<JobEvent>,
    pub job: JobRecord,
}

struct JobEntry {
    cancel: CancellationToken,
    events: VecDeque<JobEvent>,
    next_seq: u64,
    record: JobRecord,
}

#[derive(Default)]
struct RegistryState {
    jobs: HashMap<JobId, JobEntry>,
}

/// Thread-safe job registry with monotonic event numbers and a bounded ring
/// buffer. Completed records remain queryable until explicitly cleaned up or
/// the owning application exits.
#[derive(Clone)]
pub struct JobRegistry {
    event_capacity: usize,
    inner: Arc<Mutex<RegistryState>>,
}

impl JobRegistry {
    pub fn new(event_capacity: usize) -> Self {
        Self {
            event_capacity: event_capacity.max(1),
            inner: Arc::new(Mutex::new(RegistryState::default())),
        }
    }

    pub fn default_capacity() -> Self {
        Self::new(DEFAULT_JOB_EVENT_CAPACITY)
    }

    pub fn event_capacity(&self) -> usize {
        self.event_capacity
    }

    pub fn create(&self, job_kind: impl Into<String>) -> JobId {
        let id = JobId::generate();
        let now = Utc::now();
        let entry = JobEntry {
            cancel: CancellationToken::new(),
            events: VecDeque::new(),
            next_seq: 1,
            record: JobRecord {
                cancel_requested: false,
                created_at: now,
                id: id.clone(),
                job_kind: job_kind.into(),
                last_seq: 0,
                progress: None,
                status: JobStatus::Queued,
                updated_at: now,
            },
        };
        self.lock().jobs.insert(id.clone(), entry);
        id
    }

    pub fn get(&self, id: &JobId) -> Option<JobRecord> {
        self.lock().jobs.get(id).map(|entry| entry.record.clone())
    }

    pub fn cancel_token(&self, id: &JobId) -> Option<CancellationToken> {
        self.lock().jobs.get(id).map(|entry| entry.cancel.clone())
    }

    pub fn start(&self, id: &JobId) -> Result<JobRecord, AppError> {
        let mut guard = self.lock();
        let entry = guard.jobs.get_mut(id).ok_or_else(|| unknown_job(id))?;
        if entry.record.status != JobStatus::Queued {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("job {id} cannot start from {:?}", entry.record.status),
            ));
        }
        entry.record.status = JobStatus::Running;
        entry.record.updated_at = Utc::now();
        Ok(entry.record.clone())
    }

    pub fn append_event(
        &self,
        id: &JobId,
        kind: impl Into<String>,
        detail: impl Into<String>,
    ) -> Result<JobEvent, AppError> {
        self.append_event_at(id, kind, detail, Utc::now())
    }

    pub fn append_event_at(
        &self,
        id: &JobId,
        kind: impl Into<String>,
        detail: impl Into<String>,
        at: DateTime<Utc>,
    ) -> Result<JobEvent, AppError> {
        let mut guard = self.lock();
        let entry = guard.jobs.get_mut(id).ok_or_else(|| unknown_job(id))?;
        if entry.record.status.is_terminal() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("job {id} is already terminal"),
            ));
        }
        let seq = entry.next_seq;
        entry.next_seq += 1;
        let event = JobEvent {
            at,
            detail: detail.into(),
            kind: kind.into(),
            seq,
        };
        entry.events.push_back(event.clone());
        while entry.events.len() > self.event_capacity {
            entry.events.pop_front();
        }
        entry.record.last_seq = seq;
        entry.record.updated_at = at;
        Ok(event)
    }

    pub fn set_progress(
        &self,
        id: &JobId,
        progress: serde_json::Value,
    ) -> Result<JobRecord, AppError> {
        let mut guard = self.lock();
        let entry = guard.jobs.get_mut(id).ok_or_else(|| unknown_job(id))?;
        entry.record.progress = Some(progress);
        entry.record.updated_at = Utc::now();
        Ok(entry.record.clone())
    }

    pub fn finish(&self, id: &JobId, status: JobStatus) -> Result<JobRecord, AppError> {
        if !status.is_terminal() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("{status:?} is not a terminal job status"),
            ));
        }
        let mut guard = self.lock();
        let entry = guard.jobs.get_mut(id).ok_or_else(|| unknown_job(id))?;
        entry.record.status = status;
        entry.record.updated_at = Utc::now();
        Ok(entry.record.clone())
    }

    pub fn timeout(&self, id: &JobId) -> Result<JobRecord, AppError> {
        let mut guard = self.lock();
        let entry = guard.jobs.get_mut(id).ok_or_else(|| unknown_job(id))?;
        entry.cancel.cancel();
        entry.record.cancel_requested = true;
        entry.record.status = JobStatus::TimedOut;
        entry.record.updated_at = Utc::now();
        Ok(entry.record.clone())
    }

    /// Cancellation is idempotent. Returns `false` only when the job is unknown.
    pub fn cancel(&self, id: &JobId) -> bool {
        let mut guard = self.lock();
        let Some(entry) = guard.jobs.get_mut(id) else {
            return false;
        };
        entry.cancel.cancel();
        entry.record.cancel_requested = true;
        if !entry.record.status.is_terminal() {
            entry.record.status = JobStatus::Cancelled;
        }
        entry.record.updated_at = Utc::now();
        true
    }

    pub fn replay(&self, id: &JobId, after_seq: Option<u64>) -> Result<JobReplay, AppError> {
        let guard = self.lock();
        let entry = guard.jobs.get(id).ok_or_else(|| unknown_job(id))?;
        replay_entry(entry, after_seq)
    }

    pub fn events_after(
        &self,
        id: &JobId,
        after_seq: Option<u64>,
    ) -> Result<Vec<JobEvent>, AppError> {
        Ok(self.replay(id, after_seq)?.events)
    }

    pub fn list(&self) -> Vec<JobRecord> {
        let mut records: Vec<_> = self
            .lock()
            .jobs
            .values()
            .map(|entry| entry.record.clone())
            .collect();
        records.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        records
    }

    /// Remove terminal records updated before `cutoff`. Normal completed
    /// records are retained until the caller explicitly performs this cleanup.
    pub fn cleanup_finished_before(&self, cutoff: DateTime<Utc>) -> usize {
        let mut guard = self.lock();
        let before = guard.jobs.len();
        guard.jobs.retain(|_, entry| {
            !(entry.record.status.is_terminal() && entry.record.updated_at < cutoff)
        });
        before - guard.jobs.len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RegistryState> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn unknown_job(id: &JobId) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, format!("unknown job: {id}"))
}

fn replay_entry(entry: &JobEntry, after_seq: Option<u64>) -> Result<JobReplay, AppError> {
    let cursor = after_seq.unwrap_or(0);
    let events: Vec<_> = entry
        .events
        .iter()
        .filter(|event| event.seq > cursor)
        .cloned()
        .collect();
    let dropped_before = entry
        .events
        .front()
        .filter(|event| event.seq > cursor + 1)
        .map(|event| event.seq);
    Ok(JobReplay {
        dropped_before,
        events,
        job: entry.record.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn sequence_is_monotonic_and_ring_buffer_reports_gap() {
        let registry = JobRegistry::new(2);
        let id = registry.create("scan");
        registry.start(&id).unwrap();
        for index in 1..=4 {
            registry
                .append_event(&id, "step", format!("event {index}"))
                .unwrap();
        }
        let replay = registry.replay(&id, None).unwrap();
        assert_eq!(replay.dropped_before, Some(3));
        assert_eq!(
            replay.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert_eq!(replay.job.last_seq, 4);
    }

    #[test]
    fn completed_record_is_retained_and_can_be_cleaned_explicitly() {
        let registry = JobRegistry::new(8);
        let id = registry.create("scan");
        registry.start(&id).unwrap();
        registry.finish(&id, JobStatus::Succeeded).unwrap();
        assert_eq!(registry.get(&id).unwrap().status, JobStatus::Succeeded);
        let removed = registry.cleanup_finished_before(Utc::now() + Duration::seconds(1));
        assert_eq!(removed, 1);
        assert!(registry.get(&id).is_none());
    }

    #[test]
    fn cancellation_is_idempotent_and_signals_token() {
        let registry = JobRegistry::new(8);
        let id = registry.create("scan");
        let token = registry.cancel_token(&id).unwrap();
        assert!(registry.cancel(&id));
        assert!(registry.cancel(&id));
        assert!(token.is_cancelled());
        assert_eq!(registry.get(&id).unwrap().status, JobStatus::Cancelled);
        assert!(!registry.cancel(&JobId::new("missing")));
    }

    #[test]
    fn timeout_marks_job_terminal_and_cancels_it() {
        let registry = JobRegistry::new(8);
        let id = registry.create("network");
        let token = registry.cancel_token(&id).unwrap();
        assert_eq!(registry.timeout(&id).unwrap().status, JobStatus::TimedOut);
        assert!(token.is_cancelled());
    }
}
