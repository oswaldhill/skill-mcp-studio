//! AI configuration, preferences, model specifications, OpenAI-compatible
//! client/SSE support, tool safety policies, backend confirmations and egress
//! receipts for Skill MCP Studio v1.0.
//!
//! This crate depends only on `sms-contracts` and `sms-foundation`. It never
//! depends on another domain crate or `sms-audit`; higher layers provide
//! `AiToolHost`, `AdvisorContextSource` and `AdvisorMarketSource`.

pub mod advisor;
pub mod client;
pub mod config;
pub mod confirm;
pub mod egress;
pub mod model_specs;
pub mod prefs;
pub mod sse;
pub mod tools;

pub use advisor::{AdvisorContextSource, AdvisorMarketSource, AiToolHost, MAX_TOOL_ROUNDS};
pub use client::{
    client_for_endpoint, AiChatStreamResult, AiClient, AiClientProfile, ChatCompletion,
    ChatOptions, ProbeOptions, StreamOptions, TokenUsage, ToolCall,
};
pub use config::{
    endpoint_label, normalize_base_url, parse_base_url, AiConfig, AiConfigStore,
    DirectoryGrantResolver,
};
pub use confirm::{
    canonical_json, hash_canonical_arguments, pending_history_from_tool, sanitize_prefs_pending,
    CallerContext, ConfirmationAudit, ConfirmationIssue, ConfirmationPreview, ConfirmationStore,
    ConsumedConfirmation, DEFAULT_CONFIRMATION_TTL,
};
pub use egress::{
    compute_model_request_hash, ConfirmedTool, EgressAudit, EgressConfirmState, EgressEchoState,
    EgressPendingStore, EgressReceiptBuilder, ModelCommand, NetworkGate, PendingModelRecord,
    ToolProposalOptions, DEFAULT_EGRESS_TTL,
};
pub use model_specs::{
    builtin_spec, guess_from_name, ModelSpec, ModelSpecCatalog, BUILTIN_MODELS,
    UNKNOWN_CONTEXT_WINDOW, UNKNOWN_MAX_OUTPUT,
};
pub use prefs::{
    constraint_block, empty_prefs, AiPrefsStore, MAX_HISTORY, MAX_IMAGE_BYTES, READ_IMAGE_MAX_BYTES,
};
pub use sse::{
    legacy_ndjson_line, parse_legacy_stream_line, AiStreamBuffer, SseParser, StreamKind,
    ThinkSplitter, ToolCallAccumulator,
};
pub use tools::{
    fetch_url, fetch_url_with_http, html_to_text, read_local_file, sanitize_url_target,
    validate_fetch_url, validate_read_path, FetchOptions, FetchedPage, FileReadResult, ToolArg,
    ToolArgKind, ToolRegistry, ToolSpec,
};

use chrono::{DateTime, Utc};
use sms_contracts::{
    OperationReceipt, OperationTargetReceipt, ReceiptStatus, Sensitivity, VerificationState,
};
use uuid::Uuid;

pub(crate) fn operation_receipt(
    action: &str,
    target: &str,
    status: ReceiptStatus,
    changed: bool,
    sensitivity: Sensitivity,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let verification = match status {
        ReceiptStatus::Planned => VerificationState::Planned,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Failed | ReceiptStatus::Blocked | ReceiptStatus::Partial => {
            VerificationState::Failed
        }
    };
    let item = OperationTargetReceipt {
        backup: None,
        changed,
        error: None,
        recovery: None,
        status,
        target: target.to_string(),
        verification,
    };
    OperationReceipt {
        action: action.to_string(),
        backup: None,
        changed: if changed {
            vec![target.to_string()]
        } else {
            Vec::new()
        },
        id: Uuid::new_v4().to_string(),
        items: vec![item],
        occurred_at: now,
        recovery: None,
        sensitivity,
        status,
        targets: vec![target.to_string()],
        verification,
    }
}
