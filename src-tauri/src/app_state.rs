//! Shared Tauri application state.
//!
//! Construction delegates pending transaction recovery to `AppServices`; a
//! failed recovery leaves the state readable but blocks every mutating use
//! case. The legacy CLI job slot, progress snapshots and AI streams live in
//! `TauriJobManager`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use sms_contracts::{AiStreamChunk, AppError};
use sms_engine::jobs::JobId;
use sms_engine::services::AppServices;
use sms_engine::CallerContext;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths};
use sms_foundation::RecoveryOutcome;

use crate::compat::{self, RunCliBoundary};
use crate::jobs::TauriJobManager;

#[derive(Clone)]
pub struct AppState {
    services: Arc<AppServices>,
    jobs: TauriJobManager,
    cli_boundary: Arc<RwLock<RunCliBoundary>>,
    patrol_requested: Arc<AtomicBool>,
    ai_sessions: Arc<Mutex<BTreeMap<String, String>>>,
}

impl AppState {
    pub fn new(services: AppServices) -> Self {
        let jobs = TauriJobManager::new(services.jobs().clone());
        Self {
            services: Arc::new(services),
            jobs,
            cli_boundary: Arc::new(RwLock::new(RunCliBoundary::Strict)),
            patrol_requested: Arc::new(AtomicBool::new(false)),
            ai_sessions: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    pub fn from_paths(paths: AppPaths) -> Result<Self, AppError> {
        Ok(Self::new(AppServices::new(paths)?))
    }

    pub fn from_env() -> Result<Self, AppError> {
        Self::from_paths(AppPaths::from_env(AppMode::Installed))
    }

    /// Build state using Tauri's resolved `resource_dir()`, while preserving
    /// the same environment-driven data/home selection as `AppPaths::from_env`.
    pub fn from_env_with_resource_dir(resource_dir: PathBuf) -> Result<Self, AppError> {
        let base = AppPaths::from_env(AppMode::Installed);
        let inputs = AppPathInputs {
            platform: base.platform(),
            repo_root: None,
            resource_dir: Some(resource_dir),
            local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            skill_home_root: Some(base.home_root().to_path_buf()),
        };
        let paths = AppPaths::detect(base.mode(), inputs, base.user_home().to_path_buf());
        Self::from_paths(paths)
    }

    pub fn services(&self) -> &AppServices {
        &self.services
    }

    pub fn services_arc(&self) -> Arc<AppServices> {
        Arc::clone(&self.services)
    }

    pub fn jobs(&self) -> &TauriJobManager {
        &self.jobs
    }

    pub fn writes_blocked(&self) -> bool {
        self.services.writes_blocked()
    }

    pub fn recovery_error(&self) -> Option<&AppError> {
        self.services.recovery_error()
    }

    pub fn recovery_outcomes(&self) -> &[RecoveryOutcome] {
        self.services.recovery_outcomes()
    }

    pub fn ensure_writable(&self) -> Result<(), AppError> {
        self.services.ensure_writable()
    }

    pub fn cli_boundary(&self) -> RunCliBoundary {
        *self
            .cli_boundary
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Tests and the final Task 22 UI migration can switch the legacy boundary
    /// without rebuilding the application state.
    pub fn set_cli_boundary(&self, boundary: RunCliBoundary) {
        *self
            .cli_boundary
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = boundary;
    }

    pub fn run_legacy_cli(&self, args: &[String]) -> Result<String, String> {
        compat::run_legacy_cli_in_process(args, self.cli_boundary())
    }

    pub fn read_scan_progress(&self) -> Result<String, AppError> {
        self.jobs.read_scan_progress()
    }

    pub fn read_ai_stream(&self, offset: usize) -> AiStreamChunk {
        self.jobs.read_ai_stream(offset)
    }

    pub fn cancel_active_legacy(&self) -> bool {
        self.jobs.cancel_active_legacy()
    }

    pub fn cancel_job(&self, job_id: &str) -> bool {
        let cancelled_by_host = self.jobs.cancel_job(&JobId::new(job_id));
        let cancelled_by_engine = self
            .services
            .cancel_job(&sms_contracts::CancelJobRequest {
                job_id: job_id.to_string(),
            })
            .unwrap_or(false);
        cancelled_by_host || cancelled_by_engine
    }

    pub fn allowed_reveal_roots(&self) -> Vec<PathBuf> {
        let paths = self.services.paths();
        vec![
            paths.home_root().to_path_buf(),
            paths.data_root().to_path_buf(),
            paths.resource_dir().to_path_buf(),
        ]
    }

    pub fn start_background_patrol(&self) -> Result<bool, AppError> {
        let started = self.services.start_background_patrol()?;
        if started {
            self.patrol_requested.store(true, Ordering::SeqCst);
        }
        Ok(started)
    }

    pub async fn stop_background_patrol(&self) -> bool {
        self.patrol_requested.store(false, Ordering::SeqCst);
        self.services.stop_background_patrol().await
    }

    pub fn patrol_requested(&self) -> bool {
        self.patrol_requested.load(Ordering::SeqCst)
    }

    /// Remember the current AI conversation id for a WebView window. The
    /// frontend sends it on AI model/tool requests, while confirmation and
    /// owner-scoped polling commands only carry their backend-issued ids.
    pub fn remember_ai_session(&self, window_label: &str, session_id: Option<&str>) {
        let Some(session_id) = session_id.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        self.ai_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(window_label.to_string(), session_id.to_string());
    }

    /// Build the Tauri-injected caller context for owner-scoped AI tool
    /// commands. An unknown window yields an empty session id, which the
    /// service rejects with `BlockedPolicy` instead of leaking another
    /// window's pending work.
    pub fn ai_caller(&self, window_label: &str) -> CallerContext {
        let session_id = self
            .ai_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(window_label)
            .cloned()
            .unwrap_or_default();
        CallerContext::new("tauri", window_label.to_string(), session_id)
    }
}
