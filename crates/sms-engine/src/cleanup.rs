//! Shared orchestration for the unused-skill cleanup workflow.

use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sms_contracts::cleanup::{
    ApplyCleanupRequest, ApplyCleanupResult, CleanupPreview, CleanupStateReceipt, PreviewRequest,
    SetSnoozeRequest,
};
use sms_contracts::AppError;
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, CancellationToken};
use sms_skills::cleanup::{
    build_cleanup_preview_with_revisions, compute_clients_revision, compute_usage_revision,
    CleanupExecutor, CleanupPreviewOptions, ClientStateSource, ConfigSource, UsageSource,
};
use sms_skills::cleanup_state;
use sms_skills::sources::{load_git_sources, unified_dir_from_sources};

/// Coordinates the real usage/client sources with persisted reminder state.
///
/// `snoozed` is never accepted from callers: both preview and apply read
/// `skill_cleanup_state.yaml` through `sms-skills` before computing revisions.
pub struct CleanupService {
    clients: Arc<dyn ClientStateSource + Send + Sync>,
    config: Arc<dyn ConfigSource + Send + Sync>,
    executor: Arc<dyn CleanupExecutor + Send + Sync>,
    paths: AppPaths,
    store: AtomicFileStore,
    usage: Arc<dyn UsageSource + Send + Sync>,
    now_override: Option<DateTime<Utc>>,
}

impl CleanupService {
    pub fn new(
        paths: AppPaths,
        usage: Arc<dyn UsageSource + Send + Sync>,
        clients: Arc<dyn ClientStateSource + Send + Sync>,
        config: Arc<dyn ConfigSource + Send + Sync>,
        executor: Arc<dyn CleanupExecutor + Send + Sync>,
    ) -> Self {
        Self {
            clients,
            config,
            executor,
            paths,
            store: AtomicFileStore::always(),
            usage,
            now_override: None,
        }
    }

    pub fn with_now(mut self, now: DateTime<Utc>) -> Self {
        self.now_override = Some(now);
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Read real usage and client state, then fill `snoozed` from persisted
    /// reminder state. Changing only the view filter does not change
    /// `preview_revision`.
    pub fn preview(
        &self,
        request: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Result<CleanupPreview, AppError> {
        let (usage, usage_revision) = self.usage.scan_full(cancel)?;
        let (clients, client_revision) = self.clients.load_clients()?;
        let state = cleanup_state::load_state(&self.paths)?;
        let usage_digest = if usage_revision.usage.is_empty() {
            compute_usage_revision(&usage)
        } else {
            usage_revision.usage
        };
        let clients_digest = if client_revision.clients.is_empty() {
            compute_clients_revision(&clients)
        } else {
            client_revision.clients
        };
        Ok(build_cleanup_preview_with_revisions(
            &usage,
            &clients,
            &CleanupPreviewOptions {
                now: request.now,
                filter: request.filter,
                snoozed: state.dismissed,
            },
            &usage_digest,
            &clients_digest,
        ))
    }

    /// Delegate to the domain executor, which re-reads usage, clients and
    /// persisted cleanup state and verifies `expected_preview_revision`
    /// before any write.
    pub fn apply(
        &self,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError> {
        let unified_dir = self.unified_dir()?;
        self.executor.apply_cleanup(
            self.usage.as_ref(),
            self.clients.as_ref(),
            &unified_dir,
            request,
            cancel,
        )
    }

    pub fn set_snooze(&self, request: &SetSnoozeRequest) -> Result<CleanupStateReceipt, AppError> {
        if let Some(now) = self.now_override {
            cleanup_state::set_dismissed_at(&self.store, &self.paths, request, now)
        } else {
            cleanup_state::set_dismissed(&self.store, &self.paths, request)
        }
    }

    pub fn unified_dir(&self) -> Result<PathBuf, AppError> {
        let view = self.config.load_config()?;
        if let Some(path) = view
            .unified_skills_dir
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            return Ok(PathBuf::from(path));
        }
        let sources = load_git_sources(&self.paths)?;
        Ok(unified_dir_from_sources(&self.paths, &sources))
    }

    /// Convenience wrapper for callers that only need a read-only preview.
    pub fn preview_path(&self, request: &PreviewRequest) -> Result<CleanupPreview, AppError> {
        self.preview(request, &CancellationToken::new())
    }

    pub fn apply_path(
        &self,
        request: &ApplyCleanupRequest,
    ) -> Result<ApplyCleanupResult, AppError> {
        self.apply(request, &CancellationToken::new())
    }

    pub fn state_path(&self) -> PathBuf {
        self.paths.cleanup_state_path()
    }
}
