//! Shared application orchestration for Skill MCP Studio.
//!
//! This crate is the only layer shared by the Tauri host and the standalone
//! CLI. Domain crates remain independent and are composed here.

pub mod ai_host;
pub mod background;
pub mod cleanup;
pub mod cli;
pub mod diagnostics;
pub mod jobs;
pub mod progress;
pub mod restore;
pub mod services;
pub mod stream;
pub mod version;

pub use ai_host::AiHost;
pub use background::{BackgroundPatrol, PatrolRun, PatrolRunner};
pub use cleanup::CleanupService;
pub use diagnostics::{
    collect_external_tool_status, collect_external_tool_status_for_language,
    collect_external_tool_status_with_language, discover_external_tool_inputs, ExternalToolInputs,
};
pub use jobs::{JobEvent, JobId, JobRecord, JobRegistry, JobReplay, JobStatus};
pub use progress::{ProgressSnapshot, ProgressTracker, ProgressUpdate};
pub use services::{AppDependencies, AppServices};
pub use sms_ai::CallerContext;
pub use stream::{AiStreamBuffer, AiStreamFile, StreamLimits};
