use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sms_contracts::{
    AdvisorInventory, AdvisorMarketCandidate, AiAdviseResult, AiChatMessage, AiChatTurn,
    AiConfirmationState, AiConfirmationSummary, AiEgressConsent, AiEgressKind, AiEgressReceipt,
    AiFeedbackRequest, AiFeedbackResult, AiMessageAccepted, AiOrganizeResult, AiPendingTool,
    AiRemoteOutcome, AiRemoteResult, AiRemoteStatus, AiRunKind, AiRunRequest, AiStreamChunk,
    AiTestRequest, AiToolRequest, AiToolRun, AiToolRunResult, AppError, ConfirmAiEgressRequest,
    ConfirmAiToolRequest, ErrorCode, GetAiModelSpecRequest, GetAiModelsRequest,
    SendAiMessageRequest,
};
use sms_foundation::{CancellationToken, Clock, SystemClock};
use url::Url;

use crate::advisor::{
    self, AdvisorContextSource, AdvisorMarketSource, AiToolHost, MAX_TOOL_ROUNDS,
};
use crate::client::{AiClient, ChatOptions, ProbeOptions, StreamOptions};
use crate::config::{endpoint_label, host_is_loopback, parse_base_url, AiConfig, AiConfigStore};
use crate::confirm::{
    canonical_json, hash_canonical_arguments, pending_history_from_tool, sha256_hex, CallerContext,
    ConfirmationIssue, ConfirmationStore,
};
use crate::model_specs::ModelSpecCatalog;
use crate::prefs::{constraint_block, AiPrefsStore};
use crate::sse::AiStreamBuffer;
use crate::tools::{sanitize_url_target, validate_fetch_url, ToolRegistry, ToolSpec};

pub const DEFAULT_EGRESS_TTL: i64 = 600;
const MAX_PENDING_MODEL: usize = 128;
const MAX_PENDING_TOOL_EGRESS: usize = 256;

#[derive(Debug, Clone)]
pub enum ModelCommand {
    SendMessage(SendAiMessageRequest),
    Advise(AiRunRequest),
    Organize(AiRunRequest),
    Feedback(AiFeedbackRequest),
    ListModels(GetAiModelsRequest),
    TestConnection(AiTestRequest),
    ProbeModel(sms_contracts::AiModelProbeRequest),
    ModelSpec(GetAiModelSpecRequest),
}

impl ModelCommand {
    pub fn command_name(&self) -> &'static str {
        match self {
            Self::SendMessage(_) => "send_ai_message",
            Self::Advise(_) => "ai_advise",
            Self::Organize(_) => "ai_organize",
            Self::Feedback(_) => "ai_feedback",
            Self::ListModels(_) => "list_ai_models",
            Self::TestConnection(_) => "test_ai_connection",
            Self::ProbeModel(_) => "probe_ai_model",
            Self::ModelSpec(_) => "get_ai_model_spec",
        }
    }

    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::SendMessage(req) => Some(&req.session_id),
            Self::Advise(req) | Self::Organize(req) => req.session_id.as_deref(),
            Self::Feedback(req) => req.session_id.as_deref(),
            Self::ListModels(req) => req.session_id.as_deref(),
            Self::TestConnection(req) => req.session_id.as_deref(),
            Self::ProbeModel(req) => req.session_id.as_deref(),
            Self::ModelSpec(req) => req.session_id.as_deref(),
        }
    }

    pub fn consent_id(&self) -> Option<&str> {
        match self {
            Self::SendMessage(req) => req.consent_id.as_deref(),
            Self::Advise(req) | Self::Organize(req) => req.consent_id.as_deref(),
            Self::Feedback(req) => req.consent_id.as_deref(),
            Self::ListModels(req) => req.consent_id.as_deref(),
            Self::TestConnection(req) => req.consent_id.as_deref(),
            Self::ProbeModel(req) => req.consent_id.as_deref(),
            Self::ModelSpec(req) => req.consent_id.as_deref(),
        }
    }

    pub fn dry_run(&self) -> bool {
        match self {
            Self::SendMessage(req) => req.dry_run,
            Self::Advise(req) | Self::Organize(req) => req.dry_run,
            Self::Feedback(req) => req.dry_run,
            Self::ListModels(req) => req.dry_run,
            Self::TestConnection(req) => req.dry_run,
            Self::ProbeModel(req) => req.dry_run,
            Self::ModelSpec(req) => req.dry_run,
        }
    }

    pub fn normalize(&self) -> Result<(), AppError> {
        if let Self::Advise(req) = self {
            if req.kind != AiRunKind::Advise {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "ai_advise requires kind=advise",
                ));
            }
        }
        if let Self::Organize(req) = self {
            if req.kind != AiRunKind::Organize {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "ai_organize requires kind=organize",
                ));
            }
        }
        Ok(())
    }

    pub fn is_local_model_spec(&self) -> bool {
        matches!(self, Self::ModelSpec(req) if !req.refresh)
    }

    pub fn payload_without_authorization(&self) -> Value {
        let value = match self {
            Self::SendMessage(req) => serde_json::to_value(req),
            Self::Advise(req) | Self::Organize(req) => serde_json::to_value(req),
            Self::Feedback(req) => serde_json::to_value(req),
            Self::ListModels(req) => serde_json::to_value(req),
            Self::TestConnection(req) => serde_json::to_value(req),
            Self::ProbeModel(req) => serde_json::to_value(req),
            Self::ModelSpec(req) => serde_json::to_value(req),
        }
        .unwrap_or(Value::Null);
        match value {
            Value::Object(mut object) => {
                object.remove("consent_id");
                object.remove("dry_run");
                Value::Object(object)
            }
            other => other,
        }
    }

    pub fn data_categories(&self) -> Vec<String> {
        match self {
            Self::SendMessage(req) => {
                let mut categories = vec![
                    "conversation_history".to_string(),
                    "user_prompt".to_string(),
                ];
                if req
                    .messages
                    .iter()
                    .any(|message| !message.images.is_empty())
                {
                    categories.push("images".to_string());
                }
                categories
            }
            Self::Advise(_) | Self::Organize(_) => vec![
                "inventory_summary.redacted".to_string(),
                "mcp_urls.redacted".to_string(),
                "user_prompt".to_string(),
                "preferences".to_string(),
            ],
            Self::Feedback(req) => {
                let mut categories = vec![
                    "user_prompt".to_string(),
                    "inventory_summary.redacted".to_string(),
                    "preferences".to_string(),
                ];
                if !req.images.is_empty() {
                    categories.push("images".to_string());
                }
                if req.allow_tools {
                    categories.push("tool_results.redacted".to_string());
                }
                categories
            }
            Self::ListModels(_) => vec!["endpoint_metadata".to_string()],
            Self::TestConnection(_) => vec!["connection_check".to_string()],
            Self::ProbeModel(_) => vec!["probe_payload".to_string()],
            Self::ModelSpec(_) => vec!["model_metadata".to_string()],
        }
    }

    pub fn request_hash(&self, config: &AiConfig, session_id: &str) -> Result<String, AppError> {
        let endpoint = endpoint_label(&config.base_url)?;
        let payload = canonical_json(&self.payload_without_authorization());
        let material = format!(
            "{}\n{}\n{}\n{}\n{}",
            self.command_name(),
            payload,
            endpoint,
            config.model.trim(),
            session_id
        );
        Ok(sha256_hex(material.as_bytes()))
    }
}

pub fn compute_model_request_hash(
    command: &ModelCommand,
    config: &AiConfig,
    session_id: &str,
) -> Result<String, AppError> {
    command.request_hash(config, session_id)
}

fn validate_model_command(command: &ModelCommand, config: &AiConfig) -> Result<(), AppError> {
    command.normalize()?;
    match command {
        ModelCommand::SendMessage(req) => {
            if req.session_id.trim().is_empty() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "send_ai_message requires a session id",
                ));
            }
            if req.messages.is_empty() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "send_ai_message requires at least one message",
                ));
            }
            if req.messages.iter().any(|message| {
                message.content.trim().is_empty()
                    && !message
                        .images
                        .iter()
                        .any(|image| image.starts_with("data:image/"))
            }) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "every AI message must contain text or an inline image",
                ));
            }
            for message in &req.messages {
                let role = message.role.trim().to_ascii_lowercase();
                if !matches!(role.as_str(), "system" | "user" | "assistant" | "tool") {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "unsupported AI message role",
                    ));
                }
            }
        }
        ModelCommand::Feedback(req) => {
            if req.message.trim().is_empty() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "ai_feedback message cannot be empty",
                ));
            }
        }
        ModelCommand::ModelSpec(req) => {
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(config.model.trim());
            if model.is_empty() {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    "AI model is not configured",
                ));
            }
        }
        ModelCommand::ProbeModel(req) => {
            let model = req
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(config.model.trim());
            if model.is_empty() {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    "AI model is not configured",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

#[derive(Clone)]
struct PendingToolEgress {
    consent: AiEgressConsent,
    tool: String,
    args_hash: String,
    session_id: String,
}

#[derive(Debug, Clone)]
pub struct PendingModelRecord {
    pub(crate) consent: AiEgressConsent,
    pub(crate) command: ModelCommand,
    pub(crate) request_hash: String,
    pub(crate) config_fingerprint: String,
    pub(crate) created_at: DateTime<Utc>,
}

impl PendingModelRecord {
    pub fn consent(&self) -> &AiEgressConsent {
        &self.consent
    }

    pub fn command(&self) -> &ModelCommand {
        &self.command
    }

    pub fn request_hash(&self) -> &str {
        &self.request_hash
    }
}

#[derive(Debug, Clone)]
pub enum EgressConfirmState {
    DryRun(AiEgressConsent),
    Expired(AiEgressConsent),
    Consumed(Box<PendingModelRecord>),
}

#[derive(Debug, Clone)]
pub enum EgressEchoState {
    Pending(AiEgressConsent),
    Expired(AiEgressConsent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EgressAudit {
    pub consent_id_sha256: String,
    pub expires_at: DateTime<Utc>,
    pub kind: AiEgressKind,
    pub request_hash: String,
    pub session_id_sha256: String,
    pub state: AiConfirmationState,
    pub target: String,
}

#[derive(Default)]
struct PendingState {
    models: BTreeMap<String, PendingModelRecord>,
    tools: BTreeMap<String, PendingToolEgress>,
}

#[derive(Clone)]
pub struct EgressPendingStore {
    inner: Arc<Mutex<PendingState>>,
    clock: Arc<dyn Clock>,
    nonce: [u8; 32],
}

impl EgressPendingStore {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let mut nonce = [0u8; 32];
        OsRng.fill_bytes(&mut nonce);
        Self {
            inner: Arc::new(Mutex::new(PendingState::default())),
            clock,
            nonce,
        }
    }

    pub fn with_system_clock() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    fn next_id(&self, prefix: &str) -> String {
        let mut random = [0u8; 16];
        OsRng.fill_bytes(&mut random);
        let mut bytes = Vec::with_capacity(24);
        bytes.extend_from_slice(&self.nonce[..8]);
        bytes.extend_from_slice(&random);
        format!("{prefix}_{}", hex::encode(bytes))
    }

    fn prune_expired_locked(state: &mut PendingState, now: DateTime<Utc>) {
        state
            .models
            .retain(|_, record| record.consent.expires_at > now);
        state
            .tools
            .retain(|_, record| record.consent.expires_at > now);
    }

    pub fn register_model(
        &self,
        command: ModelCommand,
        config: &AiConfig,
        session_id: &str,
        ttl: Duration,
    ) -> Result<AiEgressConsent, AppError> {
        if session_id.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "model egress requires a session id",
            ));
        }
        if ttl <= Duration::zero() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "model egress ttl must be positive",
            ));
        }
        command.normalize()?;
        let now = self.clock.now();
        let endpoint = endpoint_label(&config.base_url)?;
        let request_hash = command.request_hash(config, session_id)?;
        let config_fingerprint = config.config_fingerprint();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune_expired_locked(&mut guard, now);
        if let Some(existing) = guard.models.values().find(|record| {
            record.consent.session_id == session_id
                && record.request_hash == request_hash
                && record.config_fingerprint == config_fingerprint
        }) {
            return Ok(existing.consent.clone());
        }
        while guard.models.len() >= MAX_PENDING_MODEL {
            let Some(oldest) = guard
                .models
                .iter()
                .min_by_key(|(_, record)| record.created_at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            guard.models.remove(&oldest);
        }
        let consent = AiEgressConsent {
            confirmed_at: None,
            consent_id: self.next_id("egs"),
            data_categories: command.data_categories(),
            expires_at: now + ttl,
            kind: AiEgressKind::Model,
            model_endpoint: endpoint.clone(),
            model_name: config.model.trim().to_string(),
            network_targets: vec![endpoint],
            request_hash: request_hash.clone(),
            session_id: session_id.to_string(),
            tools: Vec::new(),
        };
        guard.models.insert(
            consent.consent_id.clone(),
            PendingModelRecord {
                consent: consent.clone(),
                command,
                request_hash,
                config_fingerprint,
                created_at: now,
            },
        );
        Ok(consent)
    }

    pub fn echo_model(
        &self,
        consent_id: &str,
        session_id: &str,
        request_hash: &str,
    ) -> Result<EgressEchoState, AppError> {
        self.echo_model_inner(consent_id, session_id, request_hash, None)
    }

    pub fn echo_model_for_config(
        &self,
        consent_id: &str,
        session_id: &str,
        request_hash: &str,
        config_fingerprint: &str,
    ) -> Result<EgressEchoState, AppError> {
        self.echo_model_inner(
            consent_id,
            session_id,
            request_hash,
            Some(config_fingerprint),
        )
    }

    fn echo_model_inner(
        &self,
        consent_id: &str,
        session_id: &str,
        request_hash: &str,
        config_fingerprint: Option<&str>,
    ) -> Result<EgressEchoState, AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.models.get(consent_id) else {
            return Err(blocked("consent is invalid or unavailable"));
        };
        if record.consent.kind != AiEgressKind::Model {
            return Err(blocked("consent is invalid or unavailable"));
        }
        if record.consent.expires_at <= now {
            let record = guard
                .models
                .remove(consent_id)
                .ok_or_else(|| blocked("consent is invalid or unavailable"))?;
            return Ok(EgressEchoState::Expired(record.consent));
        }
        if let Some(fingerprint) = config_fingerprint {
            if record.config_fingerprint != fingerprint {
                guard.models.remove(consent_id);
                return Err(blocked("AI configuration changed since consent was issued"));
            }
        }
        if record.consent.session_id != session_id || record.request_hash != request_hash {
            return Err(blocked("consent is invalid or unavailable"));
        }
        Ok(EgressEchoState::Pending(record.consent.clone()))
    }

    pub fn confirm_model(
        &self,
        consent_id: &str,
        config: &AiConfig,
        dry_run: bool,
    ) -> Result<EgressConfirmState, AppError> {
        self.confirm_model_for_session(consent_id, config, dry_run, None)
    }

    pub fn confirm_model_for_session(
        &self,
        consent_id: &str,
        config: &AiConfig,
        dry_run: bool,
        expected_session_id: Option<&str>,
    ) -> Result<EgressConfirmState, AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.models.get(consent_id) else {
            return Err(blocked("consent is invalid or unavailable"));
        };
        if record.consent.kind != AiEgressKind::Model {
            return Err(blocked("consent is invalid or unavailable"));
        }
        if let Some(expected) = expected_session_id {
            if record.consent.session_id != expected {
                return Err(blocked("consent is invalid or unavailable"));
            }
        }
        if record.consent.expires_at <= now {
            let record = guard
                .models
                .remove(consent_id)
                .ok_or_else(|| blocked("consent is invalid or unavailable"))?;
            return Ok(EgressConfirmState::Expired(record.consent));
        }
        if record.config_fingerprint != config.config_fingerprint() {
            guard.models.remove(consent_id);
            return Err(blocked("AI configuration changed since consent was issued"));
        }
        let recomputed = record
            .command
            .request_hash(config, &record.consent.session_id)?;
        if recomputed != record.request_hash {
            guard.models.remove(consent_id);
            return Err(blocked(
                "consent request no longer matches the current request",
            ));
        }
        if dry_run {
            return Ok(EgressConfirmState::DryRun(record.consent.clone()));
        }
        let mut record = guard
            .models
            .remove(consent_id)
            .ok_or_else(|| blocked("consent is invalid or unavailable"))?;
        record.consent.confirmed_at = Some(now);
        Ok(EgressConfirmState::Consumed(Box::new(record)))
    }

    pub fn register_tool_consent(
        &self,
        tool: &str,
        args_hash: &str,
        network_targets: Vec<String>,
        session_id: &str,
        ttl: Duration,
    ) -> Result<AiEgressConsent, AppError> {
        if tool.trim().is_empty() || session_id.trim().is_empty() || args_hash.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "tool egress consent requires tool, arguments hash and session id",
            ));
        }
        let targets = sanitize_network_targets(network_targets)?;
        if targets.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "network tool consent requires at least one target",
            ));
        }
        if ttl <= Duration::zero() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "tool egress ttl must be positive",
            ));
        }
        let now = self.clock.now();
        let request_hash = sha256_hex(
            format!(
                "tool\n{}\n{}\n{}\n{}",
                tool,
                args_hash,
                targets.join("\n"),
                session_id
            )
            .as_bytes(),
        );
        let consent = AiEgressConsent {
            confirmed_at: None,
            consent_id: self.next_id("egs"),
            data_categories: vec!["tool_invocation".to_string()],
            expires_at: now + ttl,
            kind: AiEgressKind::Tool,
            model_endpoint: String::new(),
            model_name: String::new(),
            network_targets: targets,
            request_hash: request_hash.clone(),
            session_id: session_id.to_string(),
            tools: vec![tool.to_string()],
        };
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune_expired_locked(&mut guard, now);
        while guard.tools.len() >= MAX_PENDING_TOOL_EGRESS {
            let Some(oldest) = guard
                .tools
                .iter()
                .min_by_key(|(_, record)| record.consent.expires_at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            guard.tools.remove(&oldest);
        }
        guard.tools.insert(
            consent.consent_id.clone(),
            PendingToolEgress {
                consent: consent.clone(),
                tool: tool.to_string(),
                args_hash: args_hash.to_string(),
                session_id: session_id.to_string(),
            },
        );
        Ok(consent)
    }

    pub fn validate_tool_consent(
        &self,
        consent_id: &str,
        tool: &str,
        args_hash: &str,
        session_id: &str,
    ) -> Result<AiEgressConsent, AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.tools.get(consent_id) else {
            return Err(blocked("egress consent is invalid or unavailable"));
        };
        if record.consent.kind != AiEgressKind::Tool {
            return Err(blocked("egress consent is invalid or unavailable"));
        }
        if record.consent.expires_at <= now {
            guard.tools.remove(consent_id);
            return Err(blocked("egress consent has expired"));
        }
        if record.tool != tool || record.args_hash != args_hash || record.session_id != session_id {
            return Err(blocked(
                "egress consent does not match this tool invocation",
            ));
        }
        Ok(record.consent.clone())
    }

    pub fn consume_tool_consent(
        &self,
        consent_id: &str,
        tool: &str,
        args_hash: &str,
        session_id: &str,
        dry_run: bool,
    ) -> Result<AiEgressConsent, AppError> {
        if dry_run {
            return self.validate_tool_consent(consent_id, tool, args_hash, session_id);
        }
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.tools.get(consent_id) else {
            return Err(blocked("egress consent is invalid or unavailable"));
        };
        if record.consent.kind != AiEgressKind::Tool {
            return Err(blocked("egress consent is invalid or unavailable"));
        }
        if record.consent.expires_at <= now {
            guard.tools.remove(consent_id);
            return Err(blocked("egress consent has expired"));
        }
        if record.tool != tool || record.args_hash != args_hash || record.session_id != session_id {
            return Err(blocked(
                "egress consent does not match this tool invocation",
            ));
        }
        let mut record = guard
            .tools
            .remove(consent_id)
            .ok_or_else(|| blocked("egress consent is invalid or unavailable"))?;
        record.consent.confirmed_at = Some(now);
        Ok(record.consent)
    }

    pub fn cancel_model(&self, consent_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .models
            .remove(consent_id)
            .is_some()
    }

    pub fn cancel_tool(&self, consent_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .tools
            .remove(consent_id)
            .is_some()
    }

    pub fn cancel_all(&self) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.models.clear();
        guard.tools.clear();
    }

    pub fn pending_counts(&self) -> (usize, usize) {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.models.len(), guard.tools.len())
    }

    pub fn audit_digest(&self) -> Vec<EgressAudit> {
        let now = self.clock.now();
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut audits = Vec::with_capacity(guard.models.len() + guard.tools.len());
        for record in guard.models.values() {
            audits.push(EgressAudit {
                consent_id_sha256: sha256_hex(record.consent.consent_id.as_bytes()),
                expires_at: record.consent.expires_at,
                kind: AiEgressKind::Model,
                request_hash: record.request_hash.clone(),
                session_id_sha256: sha256_hex(record.consent.session_id.as_bytes()),
                state: if record.consent.expires_at <= now {
                    AiConfirmationState::Expired
                } else {
                    AiConfirmationState::Pending
                },
                target: record.command.command_name().to_string(),
            });
        }
        for record in guard.tools.values() {
            audits.push(EgressAudit {
                consent_id_sha256: sha256_hex(record.consent.consent_id.as_bytes()),
                expires_at: record.consent.expires_at,
                kind: AiEgressKind::Tool,
                request_hash: record.consent.request_hash.clone(),
                session_id_sha256: sha256_hex(record.consent.session_id.as_bytes()),
                state: if record.consent.expires_at <= now {
                    AiConfirmationState::Expired
                } else {
                    AiConfirmationState::Pending
                },
                target: record.tool.clone(),
            });
        }
        audits
    }
}

fn blocked(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, message)
}

fn network_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::NetworkError, message)
}

fn sanitize_network_targets(targets: Vec<String>) -> Result<Vec<String>, AppError> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for target in targets {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            continue;
        }
        let sanitized = if trimmed.contains("://") {
            let url = Url::parse(trimmed).map_err(|_| {
                AppError::new(ErrorCode::InvalidArgument, "network target URL is invalid")
            })?;
            if !matches!(url.scheme(), "http" | "https") {
                return Err(blocked("network target must use http or https"));
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(blocked("network target must not contain credentials"));
            }
            sanitize_url_target(&url)
        } else {
            if trimmed.chars().count() > 200
                || trimmed.chars().any(|character| character.is_control())
            {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "network target label is invalid",
                ));
            }
            if trimmed.contains('@') {
                return Err(blocked("network target must not contain credentials"));
            }
            sanitize_target_text(trimmed)
        };
        if !sanitized.is_empty() && seen.insert(sanitized.clone()) {
            result.push(sanitized);
        }
    }
    Ok(result)
}

fn sanitize_target_text(raw: &str) -> String {
    let without_fragment = raw.trim().split('#').next().unwrap_or_default();
    let without_query = without_fragment.split('?').next().unwrap_or_default();
    without_query
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(without_query)
        .trim()
        .to_string()
}

fn sanitize_target_for_receipt(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://") {
        if let Ok(url) = Url::parse(trimmed) {
            if matches!(url.scheme(), "http" | "https") {
                return sanitize_url_target(&url);
            }
            return String::new();
        }
    }
    sanitize_target_text(trimmed)
}

fn sanitize_endpoint_for_receipt(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(url) = Url::parse(trimmed) {
        if let Some(host) = url.host() {
            let host = match host {
                url::Host::Ipv6(address) => format!("[{address}]"),
                other => other.to_string(),
            };
            let mut output = format!("{}://{host}", url.scheme());
            if let Some(port) = url.port() {
                output.push(':');
                output.push_str(&port.to_string());
            }
            return output;
        }
    }
    sanitize_target_text(trimmed)
}

#[derive(Debug, Clone)]
pub struct EgressReceiptBuilder {
    receipt: AiEgressReceipt,
}

impl EgressReceiptBuilder {
    pub fn new(
        model_endpoint: impl Into<String>,
        model_name: impl Into<String>,
        data_categories: Vec<String>,
        network_targets: Vec<String>,
    ) -> Self {
        let model_endpoint: String = model_endpoint.into();
        let model_endpoint = sanitize_endpoint_for_receipt(&model_endpoint);
        let mut cleaned_targets = Vec::new();
        let mut seen = BTreeSet::new();
        for target in network_targets {
            let cleaned = sanitize_target_for_receipt(&target);
            if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                cleaned_targets.push(cleaned);
            }
        }
        Self {
            receipt: AiEgressReceipt {
                confirmation_states: Vec::new(),
                data_categories,
                local_reads: Vec::new(),
                model_endpoint,
                model_name: model_name.into(),
                network_targets: cleaned_targets,
                tools_executed: Vec::new(),
                tools_proposed: Vec::new(),
            },
        }
    }

    pub fn from_consent(consent: &AiEgressConsent) -> Self {
        Self::new(
            consent.model_endpoint.clone(),
            consent.model_name.clone(),
            consent.data_categories.clone(),
            consent.network_targets.clone(),
        )
    }

    pub fn add_local_read(&mut self, path: &str, bytes: u64) -> &mut Self {
        let formatted = format!("{path} (bytes={bytes})");
        if !self
            .receipt
            .local_reads
            .iter()
            .any(|item| item == &formatted)
        {
            self.receipt.local_reads.push(formatted);
        }
        self
    }

    pub fn add_tool_proposed(&mut self, tool: &str) -> &mut Self {
        if !self.receipt.tools_proposed.iter().any(|item| item == tool) {
            self.receipt.tools_proposed.push(tool.to_string());
        }
        self
    }

    pub fn add_tool_executed(&mut self, tool: &str) -> &mut Self {
        if !self.receipt.tools_executed.iter().any(|item| item == tool) {
            self.receipt.tools_executed.push(tool.to_string());
        }
        self
    }

    pub fn add_confirmation(
        &mut self,
        tool: &str,
        state: AiConfirmationState,
        expires_at: Option<DateTime<Utc>>,
    ) -> &mut Self {
        if !self
            .receipt
            .confirmation_states
            .iter()
            .any(|summary| summary.tool == tool && summary.state == state)
        {
            self.receipt
                .confirmation_states
                .push(AiConfirmationSummary {
                    expires_at,
                    state,
                    tool: tool.to_string(),
                });
        }
        self
    }

    pub fn build(self) -> AiEgressReceipt {
        self.receipt
    }
}

#[derive(Debug, Clone)]
pub struct ConfirmedTool {
    pub dry_run: bool,
    pub tool: String,
    pub arguments: BTreeMap<String, Value>,
    pub caller: CallerContext,
    pub egress_consent: Option<AiEgressConsent>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolProposalOptions {
    pub conversation_id: Option<String>,
    pub network_targets: Option<Vec<String>>,
    pub preview: Option<Value>,
    pub preview_version: Option<String>,
    pub summary: Option<String>,
}

pub struct NetworkGate {
    configs: Arc<AiConfigStore>,
    prefs: Arc<AiPrefsStore>,
    specs: Arc<ModelSpecCatalog>,
    client: AiClient,
    local_client: AiClient,
    clock: Arc<dyn Clock>,
    confirmations: Arc<ConfirmationStore>,
    pending: Arc<EgressPendingStore>,
    context_source: Option<Arc<dyn AdvisorContextSource>>,
    market_source: Option<Arc<dyn AdvisorMarketSource>>,
    tool_host: Option<Arc<dyn AiToolHost>>,
    streams: Arc<Mutex<BTreeMap<String, AiStreamBuffer>>>,
    active_job: Arc<Mutex<Option<String>>>,
    commit_lock: Arc<Mutex<()>>,
    probe_options: ProbeOptions,
}

impl NetworkGate {
    pub fn new(
        configs: Arc<AiConfigStore>,
        prefs: Arc<AiPrefsStore>,
        specs: Arc<ModelSpecCatalog>,
        client: AiClient,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let local_client = client.clone();
        Self {
            configs,
            prefs,
            specs,
            client,
            local_client,
            confirmations: Arc::new(ConfirmationStore::new(clock.clone())),
            pending: Arc::new(EgressPendingStore::new(clock.clone())),
            clock,
            context_source: None,
            market_source: None,
            tool_host: None,
            streams: Arc::new(Mutex::new(BTreeMap::new())),
            active_job: Arc::new(Mutex::new(None)),
            commit_lock: Arc::new(Mutex::new(())),
            probe_options: ProbeOptions::default(),
        }
    }

    pub fn with_context_source(mut self, source: Arc<dyn AdvisorContextSource>) -> Self {
        self.context_source = Some(source);
        self
    }

    pub fn with_market_source(mut self, source: Arc<dyn AdvisorMarketSource>) -> Self {
        self.market_source = Some(source);
        self
    }

    pub fn with_tool_host(mut self, host: Arc<dyn AiToolHost>) -> Self {
        self.tool_host = Some(host);
        self
    }

    pub fn with_local_client(mut self, client: AiClient) -> Self {
        self.local_client = client;
        self
    }

    pub fn with_probe_options(mut self, options: ProbeOptions) -> Self {
        self.probe_options = options;
        self
    }

    pub fn configs(&self) -> &Arc<AiConfigStore> {
        &self.configs
    }

    pub fn prefs(&self) -> &Arc<AiPrefsStore> {
        &self.prefs
    }

    pub fn specs(&self) -> &Arc<ModelSpecCatalog> {
        &self.specs
    }

    pub fn confirmations(&self) -> &Arc<ConfirmationStore> {
        &self.confirmations
    }

    pub fn pending(&self) -> &Arc<EgressPendingStore> {
        &self.pending
    }

    pub fn client(&self) -> &AiClient {
        &self.client
    }

    pub fn local_client(&self) -> &AiClient {
        &self.local_client
    }

    pub fn context_source(&self) -> Option<&Arc<dyn AdvisorContextSource>> {
        self.context_source.as_ref()
    }

    pub fn market_source(&self) -> Option<&Arc<dyn AdvisorMarketSource>> {
        self.market_source.as_ref()
    }

    pub fn tool_host(&self) -> Option<&Arc<dyn AiToolHost>> {
        self.tool_host.as_ref()
    }

    fn client_for_config(&self, config: &AiConfig) -> &AiClient {
        let is_loopback = parse_base_url(&config.base_url)
            .ok()
            .and_then(|url| url.host_str().map(host_is_loopback))
            .unwrap_or(false);
        if is_loopback {
            &self.local_client
        } else {
            &self.client
        }
    }

    pub async fn prepare_model_command_with_context(
        &self,
        command: ModelCommand,
        consent_id: Option<&str>,
    ) -> Result<AiRemoteOutcome, AppError> {
        command.normalize()?;
        let config = self.configs.load()?;
        if command.dry_run() {
            return self.prepare_model_command(command, consent_id);
        }
        if matches!(command, ModelCommand::Advise(_) | ModelCommand::Organize(_))
            && !config.is_ready()
        {
            let provided = match &command {
                ModelCommand::Advise(request) | ModelCommand::Organize(request) => {
                    request.inventory.clone()
                }
                _ => None,
            };
            if provided.is_some() {
                return self.rule_based_outcome(&command, provided);
            }
            if let Some(source) = &self.context_source {
                let inventory = source.collect_inventory().await?;
                return self.rule_based_outcome(&command, Some(inventory));
            }
            return self.rule_based_outcome(&command, None);
        }
        self.prepare_model_command(command, consent_id)
    }

    pub fn prepare_model_command(
        &self,
        command: ModelCommand,
        consent_id: Option<&str>,
    ) -> Result<AiRemoteOutcome, AppError> {
        command.normalize()?;
        let config = self.configs.load()?;
        if command.is_local_model_spec() {
            let ModelCommand::ModelSpec(request) = &command else {
                unreachable!();
            };
            let model = request
                .model
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(config.model.trim());
            if model.is_empty() {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    "AI model is not configured",
                ));
            }
            let spec = self.specs.discover_local(
                &config.base_url,
                model,
                config.context_window,
                config.max_output_tokens,
            );
            return Ok(AiRemoteOutcome {
                consent: None,
                egress_receipt: None,
                job_id: None,
                result: Some(AiRemoteResult::ModelSpec(spec)),
                status: AiRemoteStatus::Completed,
            });
        }
        if matches!(command, ModelCommand::Advise(_) | ModelCommand::Organize(_))
            && !config.is_ready()
        {
            return self.rule_based_outcome(&command, None);
        }
        if command.dry_run() {
            validate_model_command(&command, &config)?;
            return Ok(AiRemoteOutcome {
                consent: None,
                egress_receipt: None,
                job_id: None,
                result: None,
                status: AiRemoteStatus::ConsentRequired,
            });
        }
        if !config.permissions.allow_network_tools {
            return Err(blocked("allow_network_tools is disabled"));
        }
        if !config.is_ready() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "AI configuration is not ready",
            ));
        }
        validate_model_command(&command, &config)?;
        let effective_consent = match (consent_id, command.consent_id()) {
            (Some(explicit), Some(embedded)) if explicit != embedded => {
                return Err(blocked("conflicting consent identifiers"));
            }
            (Some(explicit), _) => Some(explicit.to_string()),
            (None, Some(embedded)) => Some(embedded.to_string()),
            (None, None) => None,
        };
        let session_id = command
            .session_id()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("default")
            .to_string();
        let request_hash = command.request_hash(&config, &session_id)?;
        if let Some(consent_id) = effective_consent {
            return match self.pending.echo_model_for_config(
                &consent_id,
                &session_id,
                &request_hash,
                &config.config_fingerprint(),
            )? {
                EgressEchoState::Pending(consent) => Ok(AiRemoteOutcome {
                    consent: Some(consent),
                    egress_receipt: None,
                    job_id: None,
                    result: None,
                    status: AiRemoteStatus::ConsentRequired,
                }),
                EgressEchoState::Expired(consent) => Ok(AiRemoteOutcome {
                    consent: Some(consent),
                    egress_receipt: None,
                    job_id: None,
                    result: None,
                    status: AiRemoteStatus::Expired,
                }),
            };
        }
        let consent = self.pending.register_model(
            command,
            &config,
            &session_id,
            Duration::seconds(DEFAULT_EGRESS_TTL),
        )?;
        Ok(AiRemoteOutcome {
            consent: Some(consent),
            egress_receipt: None,
            job_id: None,
            result: None,
            status: AiRemoteStatus::ConsentRequired,
        })
    }

    pub async fn confirm_ai_egress(
        &self,
        request: ConfirmAiEgressRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        self.confirm_ai_egress_for(request, None).await
    }

    pub async fn confirm_ai_egress_for(
        &self,
        request: ConfirmAiEgressRequest,
        caller: Option<&CallerContext>,
    ) -> Result<AiRemoteOutcome, AppError> {
        let config = self.configs.load()?;
        match self.pending.confirm_model_for_session(
            &request.consent_id,
            &config,
            request.dry_run,
            caller.map(|context| context.session_id.as_str()),
        )? {
            EgressConfirmState::DryRun(consent) => Ok(AiRemoteOutcome {
                consent: Some(consent),
                egress_receipt: None,
                job_id: None,
                result: None,
                status: AiRemoteStatus::ConsentRequired,
            }),
            EgressConfirmState::Expired(consent) => Ok(AiRemoteOutcome {
                consent: Some(consent),
                egress_receipt: None,
                job_id: None,
                result: None,
                status: AiRemoteStatus::Expired,
            }),
            EgressConfirmState::Consumed(record) => {
                if !config.permissions.allow_network_tools {
                    return Err(blocked("allow_network_tools is disabled"));
                }
                if !config.is_ready() {
                    return Err(AppError::new(
                        ErrorCode::ConfigError,
                        "AI configuration is not ready",
                    ));
                }
                self.execute_confirmed_model(*record, &config, caller).await
            }
        }
    }

    pub fn propose_tool(
        &self,
        tool: &str,
        arguments: BTreeMap<String, Value>,
        caller: &CallerContext,
        preview: Option<Value>,
        summary: Option<String>,
        network_targets: Option<Vec<String>>,
    ) -> Result<AiPendingTool, AppError> {
        self.propose_tool_with_options(
            tool,
            arguments,
            caller,
            ToolProposalOptions {
                network_targets,
                preview,
                summary,
                ..ToolProposalOptions::default()
            },
        )
    }

    pub fn propose_tool_with_options(
        &self,
        tool: &str,
        arguments: BTreeMap<String, Value>,
        caller: &CallerContext,
        options: ToolProposalOptions,
    ) -> Result<AiPendingTool, AppError> {
        if caller.session_id.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "tool confirmation requires a session id",
            ));
        }
        let config = self.configs.load()?;
        let spec = ToolRegistry::authorize_invocation(
            tool,
            &arguments,
            &config.permissions,
            self.configs.paths(),
        )?;
        if !ToolRegistry::requires_confirmation(spec) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "this read-only local tool does not require confirmation",
            ));
        }
        self.propose_tool_with_spec(spec, arguments, caller, options)
    }

    fn propose_tool_with_spec(
        &self,
        spec: &'static ToolSpec,
        arguments: BTreeMap<String, Value>,
        caller: &CallerContext,
        options: ToolProposalOptions,
    ) -> Result<AiPendingTool, AppError> {
        let args_hash = hash_canonical_arguments(&arguments);
        let egress_consent = if spec.requires_network {
            let targets = resolve_tool_network_targets(spec, &arguments, options.network_targets)?;
            Some(self.pending.register_tool_consent(
                spec.name,
                &args_hash,
                targets,
                &caller.session_id,
                Duration::seconds(DEFAULT_EGRESS_TTL),
            )?)
        } else {
            None
        };
        let mut issue = ConfirmationIssue::new(spec.name, arguments.clone(), caller.clone());
        issue.egress_consent_id = egress_consent
            .as_ref()
            .map(|consent| consent.consent_id.clone());
        issue.conversation_id = options.conversation_id;
        issue.preview_version = options.preview_version;
        issue.requires_high_risk_ack = spec.requires_high_risk_ack;
        issue.summary = options.summary.or_else(|| Some(spec.summary.to_string()));
        issue.preview = options.preview.clone();
        let confirmation = match self.confirmations.issue(issue) {
            Ok(receipt) => receipt,
            Err(error) => {
                if let Some(consent) = &egress_consent {
                    self.pending.cancel_tool(&consent.consent_id);
                }
                return Err(error);
            }
        };
        Ok(AiPendingTool {
            args: arguments,
            confirmation,
            egress_consent,
            preview: options.preview,
            tool: spec.name.to_string(),
        })
    }

    pub fn confirm_tool(
        &self,
        request: &ConfirmAiToolRequest,
        caller: &CallerContext,
    ) -> Result<ConfirmedTool, AppError> {
        let _guard = self
            .commit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.confirm_tool_locked(request, caller, None)
    }

    pub fn confirm_tool_with_preview_version(
        &self,
        request: &ConfirmAiToolRequest,
        caller: &CallerContext,
        expected_preview_version: &str,
    ) -> Result<ConfirmedTool, AppError> {
        let _guard = self
            .commit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.confirm_tool_locked(request, caller, Some(expected_preview_version))
    }

    fn confirm_tool_locked(
        &self,
        request: &ConfirmAiToolRequest,
        caller: &CallerContext,
        expected_preview_version: Option<&str>,
    ) -> Result<ConfirmedTool, AppError> {
        let config = self.configs.load()?;
        let preview = self
            .confirmations
            .preview(&request.confirmation_id, caller)?;
        if let Some(expected) = expected_preview_version {
            self.confirmations.validate_preview_version(
                &request.confirmation_id,
                caller,
                expected,
            )?;
        }
        let Some(spec) = ToolRegistry::get(&preview.tool) else {
            return Err(blocked("unknown AI tool is denied"));
        };
        ToolRegistry::check_policy(
            spec,
            &preview.arguments,
            &config.permissions,
            self.configs.paths(),
        )?;
        let args_hash = hash_canonical_arguments(&preview.arguments);
        match (&preview.egress_consent_id, request.consent_id.as_deref()) {
            (Some(expected), Some(provided)) if expected == provided => {
                self.pending.validate_tool_consent(
                    expected,
                    spec.name,
                    &args_hash,
                    &caller.session_id,
                )?;
            }
            (Some(_), _) => return Err(blocked("matching egress consent is required")),
            (None, Some(_)) => return Err(blocked("unexpected egress consent for this tool")),
            (None, None) => {}
        }
        if request.dry_run {
            return Ok(ConfirmedTool {
                dry_run: true,
                tool: preview.tool,
                arguments: preview.arguments,
                caller: caller.clone(),
                egress_consent: None,
                expires_at: preview.expires_at,
            });
        }
        let consumed = self.confirmations.consume(
            &request.confirmation_id,
            caller,
            request.consent_id.as_deref(),
        )?;
        let egress_consent = if let Some(consent_id) = preview.egress_consent_id.as_deref() {
            Some(self.pending.consume_tool_consent(
                consent_id,
                spec.name,
                &hash_canonical_arguments(&consumed.arguments),
                &caller.session_id,
                false,
            )?)
        } else {
            None
        };
        Ok(ConfirmedTool {
            dry_run: false,
            tool: consumed.tool,
            arguments: consumed.arguments,
            caller: consumed.caller,
            egress_consent,
            expires_at: consumed.expires_at,
        })
    }

    pub fn read_stream(&self, offset: usize) -> Result<AiStreamChunk, AppError> {
        let job_id = self
            .active_job
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or_else(|| blocked("no active AI stream"))?;
        self.read_stream_for_job(&job_id, offset)
    }

    pub fn read_stream_for_job(
        &self,
        job_id: &str,
        offset: usize,
    ) -> Result<AiStreamChunk, AppError> {
        let guard = self
            .streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let buffer = guard
            .get(job_id)
            .ok_or_else(|| blocked("AI stream is unavailable"))?;
        Ok(buffer.read(offset))
    }

    fn rule_based_outcome(
        &self,
        command: &ModelCommand,
        inventory_override: Option<AdvisorInventory>,
    ) -> Result<AiRemoteOutcome, AppError> {
        match command {
            ModelCommand::Advise(request) => {
                let inventory = inventory_override
                    .or_else(|| request.inventory.clone())
                    .unwrap_or_else(|| advisor::empty_inventory(self.clock.as_ref()));
                let candidates = candidates_from_extras(&request.turn_extras);
                let result = advisor::build_rule_advise_result(
                    inventory,
                    candidates,
                    "AI 未配置，使用规则版建议",
                );
                Ok(AiRemoteOutcome {
                    consent: None,
                    egress_receipt: None,
                    job_id: None,
                    result: Some(AiRemoteResult::Advise(result)),
                    status: AiRemoteStatus::Completed,
                })
            }
            ModelCommand::Organize(request) => {
                let inventory = inventory_override
                    .or_else(|| request.inventory.clone())
                    .unwrap_or_else(|| advisor::empty_inventory(self.clock.as_ref()));
                let result =
                    advisor::build_rule_organize_result(inventory, "AI 未配置，使用规则版分析");
                Ok(AiRemoteOutcome {
                    consent: None,
                    egress_receipt: None,
                    job_id: None,
                    result: Some(AiRemoteResult::Organize(result)),
                    status: AiRemoteStatus::Completed,
                })
            }
            _ => Err(AppError::new(
                ErrorCode::ConfigError,
                "AI configuration is not ready",
            )),
        }
    }

    async fn execute_confirmed_model(
        &self,
        record: PendingModelRecord,
        config: &AiConfig,
        caller: Option<&CallerContext>,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent = record.consent;
        let command = record.command;
        let cancel = CancellationToken::new();
        let mut builder = EgressReceiptBuilder::from_consent(&consent);
        builder.add_confirmation(
            command.command_name(),
            AiConfirmationState::Consumed,
            Some(consent.expires_at),
        );
        let client = self.client_for_config(config);
        let mut job_id = None;
        let (status, result) = match command {
            ModelCommand::ListModels(_) => {
                let list = client.list_models(config, cancel).await?;
                (AiRemoteStatus::Completed, AiRemoteResult::ModelList(list))
            }
            ModelCommand::TestConnection(_) => {
                let test = client.test_connection(config, cancel).await?;
                let status = if test.ok {
                    AiRemoteStatus::Completed
                } else {
                    AiRemoteStatus::Failed
                };
                (status, AiRemoteResult::ConnectionTest(test))
            }
            ModelCommand::ProbeModel(request) => {
                let model = request
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(config.model.trim());
                let mut probe = client
                    .probe_model_with_options(config, model, self.probe_options.clone(), cancel)
                    .await?;
                if probe.ok {
                    if let Some(spec) = &probe.spec {
                        let recorded = self.specs.record_probe_result(
                            &config.base_url,
                            model,
                            spec.context_window,
                            self.clock.now(),
                            false,
                        )?;
                        probe.spec = Some(recorded.to_contract());
                    }
                }
                let status = if probe.ok {
                    AiRemoteStatus::Completed
                } else {
                    AiRemoteStatus::Failed
                };
                (status, AiRemoteResult::ModelProbe(probe))
            }
            ModelCommand::ModelSpec(request) => {
                let model = request
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or(config.model.trim());
                let probe = client
                    .probe_model_with_options(config, model, self.probe_options.clone(), cancel)
                    .await?;
                if !probe.ok {
                    return Err(network_error(
                        probe
                            .error
                            .unwrap_or_else(|| "model probe failed".to_string()),
                    ));
                }
                let Some(spec) = probe.spec else {
                    return Err(network_error("model probe returned no specification"));
                };
                let recorded = self.specs.record_probe_result(
                    &config.base_url,
                    model,
                    spec.context_window,
                    self.clock.now(),
                    false,
                )?;
                (
                    AiRemoteStatus::Completed,
                    AiRemoteResult::ModelSpec(recorded.to_contract()),
                )
            }
            ModelCommand::SendMessage(request) => {
                let messages = request.messages;
                let options = StreamOptions {
                    max_tokens: Some(2_048),
                    temperature: Some(0.6),
                    timeout: std::time::Duration::from_secs(300),
                    tools: None,
                };
                let streamed = client
                    .stream_chat(config, &messages, options, cancel, |_event| {})
                    .await?;
                let job_id_value = uuid::Uuid::new_v4().to_string();
                let mut buffer = AiStreamBuffer::default();
                buffer.push_events(&streamed.events);
                self.streams
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(job_id_value.clone(), buffer);
                *self
                    .active_job
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(job_id_value.clone());
                job_id = Some(job_id_value.clone());
                (
                    AiRemoteStatus::Running,
                    AiRemoteResult::MessageAccepted(AiMessageAccepted {
                        job_id: job_id_value,
                        session_id: request.session_id,
                    }),
                )
            }
            ModelCommand::Advise(request) => {
                let result = self.execute_advise(&request, config, cancel).await?;
                (AiRemoteStatus::Completed, AiRemoteResult::Advise(result))
            }
            ModelCommand::Organize(request) => {
                let result = self.execute_organize(&request, config, cancel).await?;
                (AiRemoteStatus::Completed, AiRemoteResult::Organize(result))
            }
            ModelCommand::Feedback(request) => {
                let result = self
                    .execute_feedback(&request, config, caller, cancel, &mut builder)
                    .await?;
                (AiRemoteStatus::Completed, AiRemoteResult::Feedback(result))
            }
        };
        let receipt = builder.build();
        let result = match result {
            AiRemoteResult::ConnectionTest(mut value) => {
                value.egress_receipt = Some(receipt.clone());
                AiRemoteResult::ConnectionTest(value)
            }
            AiRemoteResult::ModelProbe(mut value) => {
                value.egress_receipt = Some(receipt.clone());
                AiRemoteResult::ModelProbe(value)
            }
            other => other,
        };
        Ok(AiRemoteOutcome {
            consent: Some(consent),
            egress_receipt: Some(receipt),
            job_id,
            result: Some(result),
            status,
        })
    }

    async fn execute_advise(
        &self,
        request: &AiRunRequest,
        config: &AiConfig,
        cancel: CancellationToken,
    ) -> Result<AiAdviseResult, AppError> {
        let inventory = match &request.inventory {
            Some(inventory) => inventory.clone(),
            None => {
                advisor::collect_inventory(self.context_source.as_deref(), self.clock.as_ref())
                    .await?
            }
        };
        let candidates = candidates_from_extras(&request.turn_extras);
        let prefs = self.prefs.load()?;
        let spec = self.local_spec(config);
        let messages = advisor::build_advise_messages(
            &inventory,
            &candidates,
            &prefs,
            request.prompt.as_deref(),
            &spec,
        );
        let client = self.client_for_config(config);
        let completion = client
            .send_chat(
                config,
                &messages,
                ChatOptions {
                    max_tokens: Some(8_192),
                    temperature: Some(0.3),
                    timeout: std::time::Duration::from_secs(120),
                    tools: None,
                },
                cancel,
            )
            .await?;
        Ok(advisor::parse_advise_result(
            &completion.text,
            inventory,
            candidates,
        ))
    }

    async fn execute_organize(
        &self,
        request: &AiRunRequest,
        config: &AiConfig,
        cancel: CancellationToken,
    ) -> Result<AiOrganizeResult, AppError> {
        let inventory = match &request.inventory {
            Some(inventory) => inventory.clone(),
            None => {
                advisor::collect_inventory(self.context_source.as_deref(), self.clock.as_ref())
                    .await?
            }
        };
        let prefs = self.prefs.load()?;
        let spec = self.local_spec(config);
        let messages =
            advisor::build_organize_messages(&inventory, &prefs, request.prompt.as_deref(), &spec);
        let client = self.client_for_config(config);
        let completion = client
            .send_chat(
                config,
                &messages,
                ChatOptions {
                    max_tokens: Some(8_192),
                    temperature: Some(0.3),
                    timeout: std::time::Duration::from_secs(120),
                    tools: None,
                },
                cancel,
            )
            .await?;
        Ok(advisor::parse_organize_result(&completion.text, inventory))
    }

    async fn execute_feedback(
        &self,
        request: &AiFeedbackRequest,
        config: &AiConfig,
        caller: Option<&CallerContext>,
        cancel: CancellationToken,
        builder: &mut EgressReceiptBuilder,
    ) -> Result<AiFeedbackResult, AppError> {
        let mut prefs = self.prefs.load()?;
        let inventory = match &request.inventory {
            Some(inventory) => Some(inventory.clone()),
            None if self.context_source.is_some() => Some(
                advisor::collect_inventory(self.context_source.as_deref(), self.clock.as_ref())
                    .await?,
            ),
            None => None,
        };
        let spec = self.local_spec(config);
        let mut messages = advisor::build_chat_messages(
            &prefs,
            inventory.as_ref(),
            &request.message,
            &request.images,
            &spec,
        );
        let available_tools = if request.allow_tools {
            ToolRegistry::openai_tools_filtered(&config.permissions)
        } else {
            Vec::new()
        };
        let tools = if available_tools.is_empty() {
            None
        } else {
            Some(available_tools)
        };
        let session_id = request
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("default")
            .to_string();
        let binding_caller = caller
            .cloned()
            .unwrap_or_else(|| CallerContext::session_only(session_id.clone()));
        let mut tool_runs = Vec::new();
        let mut pending: Option<AiPendingTool> = None;
        let mut final_completion = None;
        let client = self.client_for_config(config);
        for _round in 0..MAX_TOOL_ROUNDS {
            let completion = client
                .send_chat(
                    config,
                    &messages,
                    ChatOptions {
                        max_tokens: Some(2_048),
                        temperature: Some(0.6),
                        timeout: std::time::Duration::from_secs(120),
                        tools: tools.clone(),
                    },
                    cancel.clone(),
                )
                .await?;
            final_completion = Some(completion.clone());
            if completion.tool_calls.is_empty() || !request.allow_tools {
                break;
            }
            let mut saw_pending = false;
            let mut saw_executed = false;
            for tool_call in &completion.tool_calls {
                let name = tool_call.name.trim();
                builder.add_tool_proposed(name);
                let arguments = match advisor::tool_call_arguments(&tool_call.arguments) {
                    Ok(arguments) => arguments,
                    Err(error) => {
                        tool_runs.push(failed_tool_run(
                            name,
                            BTreeMap::new(),
                            Some(error.message),
                            self.clock.now(),
                        ));
                        continue;
                    }
                };
                let Some(tool_spec) = ToolRegistry::get(name) else {
                    tool_runs.push(failed_tool_run(
                        name,
                        arguments,
                        Some("unknown AI tool is denied".to_string()),
                        self.clock.now(),
                    ));
                    continue;
                };
                if let Err(error) = ToolRegistry::check_policy(
                    tool_spec,
                    &arguments,
                    &config.permissions,
                    self.configs.paths(),
                ) {
                    tool_runs.push(failed_tool_run(
                        name,
                        arguments,
                        Some(error.message),
                        self.clock.now(),
                    ));
                    continue;
                }
                if ToolRegistry::requires_confirmation(tool_spec) {
                    let targets = if tool_spec.requires_network {
                        resolve_tool_network_targets(tool_spec, &arguments, None).ok()
                    } else {
                        None
                    };
                    match self.propose_tool_with_spec(
                        tool_spec,
                        arguments.clone(),
                        &binding_caller,
                        ToolProposalOptions {
                            network_targets: targets,
                            summary: Some(tool_spec.summary.to_string()),
                            ..ToolProposalOptions::default()
                        },
                    ) {
                        Ok(pending_tool) => {
                            builder.add_confirmation(
                                name,
                                AiConfirmationState::Pending,
                                Some(pending_tool.confirmation.expires_at),
                            );
                            let run = AiToolRun {
                                args: arguments,
                                at: self.clock.now(),
                                confirmed: false,
                                result: Some(AiToolRunResult {
                                    egress_receipt: None,
                                    ok: true,
                                    pending: Some(pending_tool.clone()),
                                    preview: Some(true),
                                    receipt: None,
                                    results: Vec::new(),
                                    summary: pending_tool.confirmation.summary.clone(),
                                }),
                                tool: name.to_string(),
                            };
                            tool_runs.push(run);
                            if pending.is_none() {
                                pending = Some(pending_tool);
                            }
                            saw_pending = true;
                        }
                        Err(error) => {
                            tool_runs.push(failed_tool_run(
                                name,
                                arguments,
                                Some(error.message),
                                self.clock.now(),
                            ));
                        }
                    }
                    continue;
                }
                let Some(host) = &self.tool_host else {
                    tool_runs.push(failed_tool_run(
                        name,
                        arguments,
                        Some("AI tool host is unavailable".to_string()),
                        self.clock.now(),
                    ));
                    continue;
                };
                let result = host
                    .execute(AiToolRequest {
                        arguments: arguments.clone(),
                        confirmation_id: None,
                        consent_id: None,
                        session_id: session_id.clone(),
                        tool: name.to_string(),
                    })
                    .await;
                match result {
                    Ok(tool_result) => {
                        let ok = tool_result.ok;
                        if ok {
                            builder.add_tool_executed(name);
                            builder.add_confirmation(name, AiConfirmationState::NotRequired, None);
                            if name == "read_file" {
                                let path = arguments
                                    .get("path")
                                    .and_then(Value::as_str)
                                    .unwrap_or("file");
                                let bytes = tool_result
                                    .output
                                    .get("bytes")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                builder.add_local_read(path, bytes);
                            }
                        }
                        let summary = tool_result
                            .error
                            .as_ref()
                            .map(|error| error.message.clone());
                        let output_text = summarize_tool_output(&tool_result.output);
                        messages.push(AiChatMessage {
                            content: format!(
                                "Tool {name} (call {}) returned: {output_text}",
                                tool_call.id
                            ),
                            images: Vec::new(),
                            role: "user".to_string(),
                        });
                        tool_runs.push(AiToolRun {
                            args: arguments,
                            at: self.clock.now(),
                            confirmed: true,
                            result: Some(AiToolRunResult {
                                egress_receipt: None,
                                ok,
                                pending: None,
                                preview: Some(false),
                                receipt: tool_result.receipt,
                                results: vec![tool_result.output],
                                summary,
                            }),
                            tool: name.to_string(),
                        });
                        saw_executed = true;
                    }
                    Err(error) => {
                        tool_runs.push(failed_tool_run(
                            name,
                            arguments,
                            Some(error.message),
                            self.clock.now(),
                        ));
                    }
                }
            }
            if saw_pending {
                break;
            }
            if !saw_executed {
                break;
            }
        }
        let completion = final_completion.ok_or_else(|| {
            AppError::new(
                ErrorCode::ExecutionError,
                "AI feedback did not produce a final response",
            )
        })?;
        let (reply, parsed) = advisor::parse_feedback_text(&completion.text);
        advisor::apply_feedback(&mut prefs, &parsed);
        let now = self.clock.now();
        let mut user_images = Vec::new();
        for image in &request.images {
            if image.starts_with("data:image/") {
                match self.prefs.save_image(image, false) {
                    Ok(info) => user_images.push(info.id),
                    Err(_) => user_images.push(image.clone()),
                }
            } else {
                user_images.push(image.clone());
            }
        }
        prefs.history.push(AiChatTurn {
            advice: None,
            at: Some(now),
            error: None,
            has_images: if user_images.is_empty() {
                None
            } else {
                Some(user_images.len())
            },
            images: user_images,
            organize: None,
            pending: None,
            reasoning: None,
            role: "user".to_string(),
            text: request.message.clone(),
            tokens: None,
            tools: None,
        });
        let pending_history = pending.as_ref().map(pending_history_from_tool);
        prefs.history.push(AiChatTurn {
            advice: None,
            at: Some(now),
            error: None,
            has_images: None,
            images: Vec::new(),
            organize: None,
            pending: pending_history,
            reasoning: if completion.reasoning.is_empty() {
                None
            } else {
                Some(completion.reasoning.clone())
            },
            role: "assistant".to_string(),
            text: reply.clone(),
            tokens: if completion.tokens.is_empty() {
                None
            } else {
                Some(completion.tokens.clone())
            },
            tools: tool_runs_for_history(&tool_runs),
        });
        let mut persist_error = None;
        if let Err(error) = self.prefs.save(prefs.clone(), false) {
            persist_error = Some(error.to_string());
        }
        let constraint = constraint_block(&prefs);
        Ok(AiFeedbackResult {
            constraint,
            ok: true,
            parsed,
            pending,
            persist_error,
            prefs,
            reasoning: completion.reasoning,
            reply,
            tokens: completion.tokens,
            tool_runs,
        })
    }

    fn local_spec(&self, config: &AiConfig) -> crate::model_specs::ModelSpec {
        self.specs.discover_local_detailed(
            &config.base_url,
            &config.model,
            config.context_window,
            config.max_output_tokens,
        )
    }
}

fn candidates_from_extras(extras: &BTreeMap<String, Value>) -> Vec<AdvisorMarketCandidate> {
    extras
        .get("market_candidates")
        .cloned()
        .and_then(|value| serde_json::from_value::<Vec<AdvisorMarketCandidate>>(value).ok())
        .unwrap_or_default()
}

fn resolve_tool_network_targets(
    spec: &ToolSpec,
    arguments: &BTreeMap<String, Value>,
    explicit: Option<Vec<String>>,
) -> Result<Vec<String>, AppError> {
    let mut targets = Vec::new();
    if let Some(explicit) = explicit {
        targets.extend(explicit);
    }
    if let Some(url) = arguments.get("url").and_then(Value::as_str) {
        let parsed = validate_fetch_url(url)?;
        targets.push(sanitize_url_target(&parsed));
    }
    if let Some(source) = arguments.get("source").and_then(Value::as_str) {
        if source.contains("://") {
            let parsed = validate_fetch_url(source)?;
            targets.push(sanitize_url_target(&parsed));
        } else if !source.trim().is_empty() {
            targets.push(source.trim().to_string());
        }
    }
    if spec.requires_network && targets.is_empty() {
        targets.push(format!("tool:{}", spec.name));
    }
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for target in targets {
        let target = target.trim().to_string();
        if !target.is_empty() && seen.insert(target.clone()) {
            deduped.push(target);
        }
    }
    Ok(deduped)
}

fn failed_tool_run(
    tool: &str,
    args: BTreeMap<String, Value>,
    reason: Option<String>,
    at: DateTime<Utc>,
) -> AiToolRun {
    AiToolRun {
        args,
        at,
        confirmed: false,
        result: Some(AiToolRunResult {
            egress_receipt: None,
            ok: false,
            pending: None,
            preview: Some(false),
            receipt: None,
            results: Vec::new(),
            summary: reason,
        }),
        tool: tool.to_string(),
    }
}

fn summarize_tool_output(output: &Value) -> String {
    let text = output.to_string();
    if text.chars().count() <= 4_000 {
        text
    } else {
        let mut clipped: String = text.chars().take(3_999).collect();
        clipped.push('…');
        clipped
    }
}

fn tool_runs_for_history(runs: &[AiToolRun]) -> Option<Value> {
    if runs.is_empty() {
        return None;
    }
    let mut sanitized = runs.to_vec();
    for run in &mut sanitized {
        if let Some(result) = run.result.as_mut() {
            result.pending = None;
        }
    }
    serde_json::to_value(sanitized).ok()
}
