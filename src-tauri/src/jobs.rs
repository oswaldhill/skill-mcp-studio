//! Tauri-side wrapper around the shared `sms-engine` job registry.
//!
//! The desktop shell owns at most one active legacy `run_cli` job so that
//! `cancel_cli` remains a compatibility alias for `cancel_job(active_job)`.
//! Progress snapshots and AI stream chunks stay in separate protocols.

use std::sync::{Arc, Mutex};

use sms_contracts::{AiStreamChunk, AiStreamEvent, AppError, ErrorCode};
use sms_engine::jobs::{JobId, JobRecord, JobRegistry, JobStatus};
use sms_engine::progress::ProgressSnapshot;
use sms_engine::stream::AiStreamBuffer;
use sms_foundation::CancellationToken;

#[derive(Clone)]
pub struct TauriJobManager {
    registry: JobRegistry,
    active_legacy: Arc<Mutex<Option<JobId>>>,
    latest_legacy: Arc<Mutex<Option<JobId>>>,
    stream: AiStreamBuffer,
}

impl Default for TauriJobManager {
    fn default() -> Self {
        Self::new(JobRegistry::default_capacity())
    }
}

impl TauriJobManager {
    pub fn new(registry: JobRegistry) -> Self {
        Self {
            registry,
            active_legacy: Arc::new(Mutex::new(None)),
            latest_legacy: Arc::new(Mutex::new(None)),
            stream: AiStreamBuffer::new(),
        }
    }

    pub fn registry(&self) -> JobRegistry {
        self.registry.clone()
    }

    pub fn stream(&self) -> AiStreamBuffer {
        self.stream.clone()
    }

    /// Start a typed or background job without claiming the legacy slot.
    pub fn start_job(
        &self,
        kind: impl Into<String>,
    ) -> Result<(JobId, CancellationToken), AppError> {
        let id = self.registry.create(kind);
        self.registry.start(&id)?;
        let token = self.registry.cancel_token(&id).ok_or_else(|| {
            AppError::new(
                ErrorCode::ExecutionError,
                "job cancellation token disappeared after creation",
            )
        })?;
        Ok((id, token))
    }

    /// Start the single active legacy `run_cli` job.
    pub fn begin_legacy(
        &self,
        kind: impl Into<String>,
    ) -> Result<(JobId, CancellationToken), AppError> {
        let mut active = self
            .active_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = active.as_ref() {
            let record = self.registry.get(existing);
            if record.is_some_and(|record| !record.status.is_terminal()) {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "a legacy CLI job is already running",
                ));
            }
        }
        self.stream.reset();
        let id = self.registry.create(kind);
        self.registry.start(&id)?;
        let token = self.registry.cancel_token(&id).ok_or_else(|| {
            AppError::new(
                ErrorCode::ExecutionError,
                "job cancellation token disappeared after creation",
            )
        })?;
        *active = Some(id.clone());
        *self
            .latest_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(id.clone());
        Ok((id, token))
    }

    pub fn finish_legacy(&self, id: &JobId, status: JobStatus) -> Result<JobRecord, AppError> {
        let record = self.registry.finish(id, status)?;
        let mut active = self
            .active_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_ref() == Some(id) {
            *active = None;
        }
        Ok(record)
    }

    pub fn finish_job(&self, id: &JobId, status: JobStatus) -> Result<JobRecord, AppError> {
        self.registry.finish(id, status)
    }

    pub fn cancel_job(&self, id: &JobId) -> bool {
        let cancelled = self.registry.cancel(id);
        if cancelled {
            let mut active = self
                .active_legacy
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if active.as_ref() == Some(id) {
                *active = None;
            }
        }
        cancelled
    }

    /// Cancel the active legacy CLI job and return whether one was active.
    pub fn cancel_active_legacy(&self) -> bool {
        let id = self
            .active_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match id {
            Some(id) => self.cancel_job(&id),
            None => false,
        }
    }

    pub fn timeout_job(&self, id: &JobId) -> Result<JobRecord, AppError> {
        let record = self.registry.timeout(id)?;
        let mut active = self
            .active_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_ref() == Some(id) {
            *active = None;
        }
        Ok(record)
    }

    pub fn active_legacy_id(&self) -> Option<JobId> {
        self.active_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn latest_legacy_id(&self) -> Option<JobId> {
        self.latest_legacy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn update_progress(&self, id: &JobId, snapshot: &ProgressSnapshot) -> Result<(), AppError> {
        let value = serde_json::to_value(snapshot).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot encode progress snapshot: {error}"),
            )
        })?;
        self.registry.set_progress(id, value)?;
        Ok(())
    }

    /// Return the latest legacy progress snapshot serialized for the WebView.
    /// An empty string means no progress has been recorded yet.
    pub fn read_scan_progress(&self) -> Result<String, AppError> {
        let id = self.active_legacy_id().or_else(|| self.latest_legacy_id());
        let Some(id) = id else {
            return Ok(String::new());
        };
        let Some(record) = self.registry.get(&id) else {
            return Ok(String::new());
        };
        let Some(progress) = record.progress else {
            return Ok(String::new());
        };
        serde_json::to_string(&progress).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot encode progress snapshot: {error}"),
            )
        })
    }

    pub fn append_stream(&self, kind: &str, text: &str) -> Result<AiStreamEvent, AppError> {
        self.stream.append(kind, text)
    }

    pub fn finish_stream(&self) -> Result<AiStreamEvent, AppError> {
        self.stream.append("done", "")
    }

    pub fn read_ai_stream(&self, offset: usize) -> AiStreamChunk {
        self.stream.read(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_job_is_single_instance_and_cancel_is_idempotent() {
        let manager = TauriJobManager::default();
        let (id, token) = manager.begin_legacy("cli").unwrap();
        assert!(!token.is_cancelled());
        assert!(manager.begin_legacy("cli").is_err());
        assert!(manager.cancel_active_legacy());
        assert!(token.is_cancelled());
        assert_eq!(
            manager.registry().get(&id).unwrap().status,
            JobStatus::Cancelled
        );
        assert!(!manager.cancel_active_legacy());
        assert!(manager.cancel_job(&id));
    }

    #[test]
    fn progress_and_ai_stream_stay_separate() {
        let manager = TauriJobManager::default();
        let (id, _) = manager.begin_legacy("scan").unwrap();
        let snapshot = ProgressSnapshot::from_update(
            &sms_engine::progress::ProgressUpdate::new("扫描", "进行中", 1, Some(2)),
            1,
            chrono::Utc::now(),
        );
        manager.update_progress(&id, &snapshot).unwrap();
        let raw = manager.read_scan_progress().unwrap();
        let parsed: ProgressSnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.done, 1);
        assert_eq!(parsed.total, Some(2));

        manager.append_stream("content", "hello").unwrap();
        manager.finish_stream().unwrap();
        let chunk = manager.read_ai_stream(0);
        assert!(!chunk.reset_required);
        assert!(chunk.text.contains("\"k\":\"content\""));
        assert!(chunk.done);
        assert!(manager.read_ai_stream(999).reset_required);
    }
}
