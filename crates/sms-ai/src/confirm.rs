use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sms_contracts::{
    AiChatTurn, AiConfirmationState, AiPendingHistory, AiPendingTool, AiPrefs, AppError, ErrorCode,
    ToolConfirmationReceipt,
};
use sms_foundation::{Clock, SystemClock};

pub const DEFAULT_CONFIRMATION_TTL: i64 = 600;
const MAX_PENDING_CONFIRMATIONS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CallerContext {
    pub client_id: String,
    pub window_label: String,
    pub session_id: String,
}

impl CallerContext {
    pub fn new(
        client_id: impl Into<String>,
        window_label: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            client_id: client_id.into(),
            window_label: window_label.into(),
            session_id: session_id.into(),
        }
    }

    pub fn session_only(session_id: impl Into<String>) -> Self {
        Self {
            client_id: String::new(),
            window_label: String::new(),
            session_id: session_id.into(),
        }
    }
}

pub(crate) fn caller_matches(stored: &CallerContext, candidate: &CallerContext) -> bool {
    stored.session_id == candidate.session_id
        && (stored.client_id.is_empty() || stored.client_id == candidate.client_id)
        && (stored.window_label.is_empty() || stored.window_label == candidate.window_label)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn canonical_json(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(true) => "true".to_string(),
        Value::Bool(false) => "false".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string()),
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    let key_json =
                        serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_string());
                    format!("{key_json}:{}", canonical_json(&object[key]))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

pub fn hash_canonical_arguments(args: &BTreeMap<String, Value>) -> String {
    let value = Value::Object(args.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
    sha256_hex(canonical_json(&value).as_bytes())
}

fn generate_id(prefix: &str, nonce: &[u8; 32]) -> String {
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    let mut bytes = Vec::with_capacity(24);
    bytes.extend_from_slice(&nonce[..8]);
    bytes.extend_from_slice(&random);
    format!("{prefix}_{}", hex::encode(bytes))
}

fn generate_nonce() -> [u8; 32] {
    let mut nonce = [0u8; 32];
    OsRng.fill_bytes(&mut nonce);
    nonce
}

#[derive(Debug, Clone)]
pub struct ConfirmationIssue {
    pub tool: String,
    pub arguments: BTreeMap<String, Value>,
    pub caller: CallerContext,
    pub conversation_id: Option<String>,
    pub preview_version: Option<String>,
    pub egress_consent_id: Option<String>,
    pub requires_high_risk_ack: bool,
    pub summary: Option<String>,
    pub preview: Option<Value>,
    pub ttl: Option<Duration>,
}

impl ConfirmationIssue {
    pub fn new(
        tool: impl Into<String>,
        arguments: BTreeMap<String, Value>,
        caller: CallerContext,
    ) -> Self {
        Self {
            tool: tool.into(),
            arguments,
            caller,
            conversation_id: None,
            preview_version: None,
            egress_consent_id: None,
            requires_high_risk_ack: false,
            summary: None,
            preview: None,
            ttl: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfirmationPreview {
    pub tool: String,
    pub arguments: BTreeMap<String, Value>,
    pub preview: Option<Value>,
    pub summary: Option<String>,
    pub requires_high_risk_ack: bool,
    pub expires_at: DateTime<Utc>,
    pub caller: CallerContext,
    pub egress_consent_id: Option<String>,
    pub preview_version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConsumedConfirmation {
    pub confirmation_id: String,
    pub tool: String,
    pub arguments: BTreeMap<String, Value>,
    pub preview: Option<Value>,
    pub summary: Option<String>,
    pub requires_high_risk_ack: bool,
    pub expires_at: DateTime<Utc>,
    pub caller: CallerContext,
    pub conversation_id: Option<String>,
    pub egress_consent_id: Option<String>,
    pub preview_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationAudit {
    pub confirmation_id_sha256: String,
    pub tool: String,
    pub args_hash: String,
    pub expires_at: DateTime<Utc>,
    pub state: AiConfirmationState,
}

#[derive(Debug, Clone)]
struct ConfirmationRecord {
    confirmation_id: String,
    tool: String,
    arguments: BTreeMap<String, Value>,
    preview: Option<Value>,
    args_hash: String,
    preview_version: String,
    caller: CallerContext,
    conversation_id: Option<String>,
    egress_consent_id: Option<String>,
    requires_high_risk_ack: bool,
    summary: Option<String>,
    expires_at: DateTime<Utc>,
}

impl ConfirmationRecord {
    fn preview(&self) -> ConfirmationPreview {
        ConfirmationPreview {
            tool: self.tool.clone(),
            arguments: self.arguments.clone(),
            preview: self.preview.clone(),
            summary: self.summary.clone(),
            requires_high_risk_ack: self.requires_high_risk_ack,
            expires_at: self.expires_at,
            caller: self.caller.clone(),
            egress_consent_id: self.egress_consent_id.clone(),
            preview_version: self.preview_version.clone(),
        }
    }

    fn consumed(&self) -> ConsumedConfirmation {
        ConsumedConfirmation {
            confirmation_id: self.confirmation_id.clone(),
            tool: self.tool.clone(),
            arguments: self.arguments.clone(),
            preview: self.preview.clone(),
            summary: self.summary.clone(),
            requires_high_risk_ack: self.requires_high_risk_ack,
            expires_at: self.expires_at,
            caller: self.caller.clone(),
            conversation_id: self.conversation_id.clone(),
            egress_consent_id: self.egress_consent_id.clone(),
            preview_version: self.preview_version.clone(),
        }
    }
}

#[derive(Clone)]
pub struct ConfirmationStore {
    inner: Arc<Mutex<BTreeMap<String, ConfirmationRecord>>>,
    clock: Arc<dyn Clock>,
    nonce: [u8; 32],
}

impl ConfirmationStore {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BTreeMap::new())),
            clock,
            nonce: generate_nonce(),
        }
    }

    pub fn with_system_clock() -> Self {
        Self::new(Arc::new(SystemClock))
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub fn issue(&self, issue: ConfirmationIssue) -> Result<ToolConfirmationReceipt, AppError> {
        if issue.tool.trim().is_empty() || issue.caller.session_id.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "confirmation requires a tool name and session id",
            ));
        }
        let now = self.clock.now();
        let ttl = issue
            .ttl
            .unwrap_or_else(|| Duration::seconds(DEFAULT_CONFIRMATION_TTL));
        if ttl <= Duration::zero() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "confirmation ttl must be positive",
            ));
        }
        let expires_at = now + ttl;
        let confirmation_id = generate_id("cfr", &self.nonce);
        let args_hash = hash_canonical_arguments(&issue.arguments);
        let preview_version = issue.preview_version.unwrap_or_else(|| args_hash.clone());
        let record = ConfirmationRecord {
            confirmation_id: confirmation_id.clone(),
            tool: issue.tool,
            arguments: issue.arguments,
            preview: issue.preview,
            args_hash,
            preview_version,
            caller: issue.caller,
            conversation_id: issue.conversation_id,
            egress_consent_id: issue.egress_consent_id,
            requires_high_risk_ack: issue.requires_high_risk_ack,
            summary: issue.summary,
            expires_at,
        };
        let receipt = ToolConfirmationReceipt {
            confirmation_id,
            expires_at,
            requires_high_risk_ack: record.requires_high_risk_ack,
            summary: record.summary.clone(),
        };
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|_, record| record.expires_at > now);
        while guard.len() >= MAX_PENDING_CONFIRMATIONS {
            let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, record)| record.expires_at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            guard.remove(&oldest);
        }
        guard.insert(receipt.confirmation_id.clone(), record);
        Ok(receipt)
    }

    pub fn preview(
        &self,
        confirmation_id: &str,
        caller: &CallerContext,
    ) -> Result<ConfirmationPreview, AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.get(confirmation_id) else {
            return Err(unavailable_confirmation());
        };
        if !caller_matches(&record.caller, caller) {
            return Err(unavailable_confirmation());
        }
        if record.expires_at <= now {
            guard.remove(confirmation_id);
            return Err(expired_confirmation());
        }
        Ok(record.preview())
    }

    pub fn consume(
        &self,
        confirmation_id: &str,
        caller: &CallerContext,
        consent_id: Option<&str>,
    ) -> Result<ConsumedConfirmation, AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.get(confirmation_id) else {
            return Err(unavailable_confirmation());
        };
        if !caller_matches(&record.caller, caller) {
            return Err(unavailable_confirmation());
        }
        if record.expires_at <= now {
            guard.remove(confirmation_id);
            return Err(expired_confirmation());
        }
        let consent_matches = match &record.egress_consent_id {
            Some(expected) => consent_id == Some(expected.as_str()),
            None => consent_id.is_none(),
        };
        if !consent_matches {
            return Err(unavailable_confirmation());
        }
        let Some(record) = guard.remove(confirmation_id) else {
            return Err(unavailable_confirmation());
        };
        Ok(record.consumed())
    }

    pub fn validate_arguments(
        &self,
        confirmation_id: &str,
        caller: &CallerContext,
        tool: &str,
        arguments: &BTreeMap<String, Value>,
    ) -> Result<(), AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.get(confirmation_id) else {
            return Err(unavailable_confirmation());
        };
        if !caller_matches(&record.caller, caller) {
            return Err(unavailable_confirmation());
        }
        if record.expires_at <= now {
            guard.remove(confirmation_id);
            return Err(expired_confirmation());
        }
        if record.tool != tool || record.args_hash != hash_canonical_arguments(arguments) {
            return Err(unavailable_confirmation());
        }
        Ok(())
    }

    pub fn validate_preview_version(
        &self,
        confirmation_id: &str,
        caller: &CallerContext,
        preview_version: &str,
    ) -> Result<(), AppError> {
        let now = self.clock.now();
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.get(confirmation_id) else {
            return Err(unavailable_confirmation());
        };
        if !caller_matches(&record.caller, caller) {
            return Err(unavailable_confirmation());
        }
        if record.expires_at <= now {
            guard.remove(confirmation_id);
            return Err(expired_confirmation());
        }
        if record.preview_version != preview_version {
            return Err(unavailable_confirmation());
        }
        Ok(())
    }

    pub fn cancel(&self, confirmation_id: &str, caller: &CallerContext) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = guard.get(confirmation_id) else {
            return false;
        };
        if !caller_matches(&record.caller, caller) {
            return false;
        }
        guard.remove(confirmation_id).is_some()
    }

    pub fn pending_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn audit_digest(&self) -> Vec<ConfirmationAudit> {
        let now = self.clock.now();
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .values()
            .map(|record| ConfirmationAudit {
                confirmation_id_sha256: sha256_hex(record.confirmation_id.as_bytes()),
                tool: record.tool.clone(),
                args_hash: record.args_hash.clone(),
                expires_at: record.expires_at,
                state: if record.expires_at <= now {
                    AiConfirmationState::Expired
                } else {
                    AiConfirmationState::Pending
                },
            })
            .collect()
    }
}

pub(crate) fn unavailable_confirmation() -> AppError {
    AppError::new(
        ErrorCode::BlockedPolicy,
        "confirmation is invalid or unavailable",
    )
}

pub(crate) fn expired_confirmation() -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, "confirmation has expired")
}

pub fn pending_history_from_tool(pending: &AiPendingTool) -> AiPendingHistory {
    AiPendingHistory {
        args: pending.args.clone(),
        confirmable: false,
        preview: pending.preview.clone(),
        summary: pending.confirmation.summary.clone(),
        tool: pending.tool.clone(),
    }
}

pub fn sanitize_turn_pending(turn: &mut AiChatTurn) {
    if let Some(pending) = turn.pending.as_mut() {
        pending.confirmable = false;
    }
}

pub fn sanitize_prefs_pending(prefs: &mut AiPrefs) {
    for turn in &mut prefs.history {
        sanitize_turn_pending(turn);
    }
}
