//! AI permissions, egress consent, tool runs and model results.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiConfirmationState {
    #[serde(rename = "not_required")]
    NotRequired,
    #[serde(rename = "pending")]
    Pending,
    #[serde(rename = "confirmed")]
    Confirmed,
    #[serde(rename = "rejected")]
    Rejected,
    #[serde(rename = "expired")]
    Expired,
    #[serde(rename = "consumed")]
    Consumed,
    #[serde(rename = "cancelled")]
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiEgressKind {
    #[serde(rename = "model")]
    Model,
    #[serde(rename = "tool")]
    Tool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum AiRemoteResult {
    #[serde(rename = "advise")]
    Advise(AiAdviseResult),
    #[serde(rename = "organize")]
    Organize(AiOrganizeResult),
    #[serde(rename = "feedback")]
    Feedback(AiFeedbackResult),
    #[serde(rename = "message_accepted")]
    MessageAccepted(AiMessageAccepted),
    #[serde(rename = "model_list")]
    ModelList(AiModelList),
    #[serde(rename = "connection_test")]
    ConnectionTest(AiTestResult),
    #[serde(rename = "model_probe")]
    ModelProbe(AiModelProbeResult),
    #[serde(rename = "model_spec")]
    ModelSpec(AiModelSpec),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiRemoteStatus {
    #[serde(rename = "consent_required")]
    ConsentRequired,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "completed")]
    Completed,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "expired")]
    Expired,
    #[serde(rename = "failed")]
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiRunKind {
    #[serde(rename = "advise")]
    Advise,
    #[serde(rename = "organize")]
    Organize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiToolRisk {
    #[serde(rename = "read_only")]
    ReadOnly,
    #[serde(rename = "write")]
    Write,
    #[serde(rename = "destructive")]
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AiToolRunState {
    #[serde(rename = "queued")]
    Queued,
    #[serde(rename = "awaiting_egress_consent")]
    AwaitingEgressConsent,
    #[serde(rename = "running")]
    Running,
    #[serde(rename = "succeeded")]
    Succeeded,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "cancelled")]
    Cancelled,
    #[serde(rename = "expired")]
    Expired,
    #[serde(rename = "blocked")]
    Blocked,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorClientSummary {
    pub installed: bool,
    pub mcp_client: bool,
    pub name: String,
    pub skill_count: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorDshProfileSummary {
    pub broken_count: usize,
    pub name: String,
    pub plugin_count: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorEndpointSummary {
    pub attached_clients: usize,
    pub key: String,
    pub name: String,
    pub url_host: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorInventory {
    pub clients: Vec<AdvisorClientSummary>,
    pub dsh_profiles: Vec<AdvisorDshProfileSummary>,
    pub endpoints: Vec<AdvisorEndpointSummary>,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub skills: Vec<AdvisorSkillSummary>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorMarketCandidate {
    pub description: Option<String>,
    pub installed: bool,
    pub latest_version: Option<String>,
    pub name: String,
    pub source: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AdvisorSkillSummary {
    pub description: String,
    pub enabled_clients: usize,
    pub name: String,
    pub total_clients: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiAdviceRecommendation {
    pub domain: String,
    pub package: String,
    pub priority: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiAdviseResult {
    pub candidates: Vec<AdvisorMarketCandidate>,
    pub gaps: Vec<String>,
    pub inventory: AdvisorInventory,
    pub ok: bool,
    pub reason: Option<String>,
    pub recommendations: Vec<AiAdviceRecommendation>,
    pub source: String,
    pub summary: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiChatMessage {
    pub content: String,
    pub images: Vec<String>,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiChatTurn {
    pub advice: Option<AiAdviseResult>,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub error: Option<String>,
    pub has_images: Option<usize>,
    pub images: Vec<String>,
    pub organize: Option<AiOrganizeResult>,
    pub pending: Option<AiPendingHistory>,
    pub reasoning: Option<String>,
    pub role: String,
    pub text: String,
    pub tokens: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    pub tools: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiConfigPatch {
    pub api_key: Option<String>,
    pub base_url: Option<String>,
    pub enabled: Option<bool>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiConfirmationSummary {
    pub expires_at: Option<chrono::DateTime<chrono::Utc>>,
    pub state: AiConfirmationState,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiEgressConsent {
    pub confirmed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub consent_id: String,
    pub data_categories: Vec<String>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub kind: AiEgressKind,
    pub model_endpoint: String,
    pub model_name: String,
    pub network_targets: Vec<String>,
    pub request_hash: String,
    pub session_id: String,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiEgressReceipt {
    pub confirmation_states: Vec<AiConfirmationSummary>,
    pub data_categories: Vec<String>,
    pub local_reads: Vec<String>,
    pub model_endpoint: String,
    pub model_name: String,
    pub network_targets: Vec<String>,
    pub tools_executed: Vec<String>,
    pub tools_proposed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiFeedbackRequest {
    pub allow_tools: bool,
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub images: Vec<String>,
    pub inventory: Option<AdvisorInventory>,
    pub message: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiFeedbackResult {
    pub constraint: String,
    pub ok: bool,
    pub parsed: AiParsedFeedback,
    pub pending: Option<AiPendingTool>,
    pub persist_error: Option<String>,
    pub prefs: AiPrefs,
    pub reasoning: String,
    pub reply: String,
    pub tokens: std::collections::BTreeMap<String, serde_json::Value>,
    pub tool_runs: Vec<AiToolRun>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiImageInfo {
    pub bytes: u64,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiImagesView {
    pub images: Vec<AiImageInfo>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiMessageAccepted {
    pub job_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiModelList {
    pub models: Vec<String>,
    pub refreshed_at: chrono::DateTime<chrono::Utc>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiModelProbeRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub model: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiModelProbeResult {
    pub egress_receipt: Option<AiEgressReceipt>,
    pub error: Option<String>,
    pub model: String,
    pub ok: bool,
    pub probe: Option<serde_json::Value>,
    pub spec: Option<AiModelSpec>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiModelSpec {
    pub context_window: u64,
    pub max_output: u64,
    pub model: String,
    pub source: String,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiOrganizeFinding {
    pub action: String,
    pub kind: String,
    pub risk: String,
    pub skills: Vec<String>,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiOrganizeResult {
    pub findings: Vec<AiOrganizeFinding>,
    pub healthy: Vec<String>,
    pub inventory: AdvisorInventory,
    pub ok: bool,
    pub reason: Option<String>,
    pub source: String,
    pub summary: String,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiParsedFeedback {
    pub action: String,
    pub action_arg: String,
    pub exclude: Vec<String>,
    pub include: Vec<String>,
    pub notes: String,
    pub reason: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiPendingHistory {
    pub args: std::collections::BTreeMap<String, serde_json::Value>,
    pub confirmable: bool,
    pub preview: Option<serde_json::Value>,
    pub summary: Option<String>,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiPendingTool {
    pub args: std::collections::BTreeMap<String, serde_json::Value>,
    pub confirmation: ToolConfirmationReceipt,
    pub egress_consent: Option<AiEgressConsent>,
    pub preview: Option<serde_json::Value>,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct AiPermissionPolicy {
    pub allow_local_reads: bool,
    pub allow_modifications: bool,
    pub allow_network_tools: bool,
    pub allowed_read_roots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiPrefs {
    pub exclude: Vec<String>,
    pub history: Vec<AiChatTurn>,
    pub include: Vec<String>,
    pub notes: String,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiRemoteOutcome {
    pub consent: Option<AiEgressConsent>,
    pub egress_receipt: Option<AiEgressReceipt>,
    pub job_id: Option<String>,
    pub result: Option<AiRemoteResult>,
    pub status: AiRemoteStatus,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiRunRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub inventory: Option<AdvisorInventory>,
    pub kind: AiRunKind,
    pub prompt: Option<String>,
    pub session_id: Option<String>,
    pub turn_extras: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiStatus {
    pub active_model_spec: Option<AiModelSpec>,
    pub api_key: crate::snapshot::CredentialMetadata,
    pub base_url_host: Option<String>,
    pub configured: bool,
    pub enabled: bool,
    pub last_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub model: Option<String>,
    pub permissions: AiPermissionPolicy,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiStreamChunk {
    pub done: bool,
    pub offset: usize,
    pub reset_required: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiStreamEvent {
    pub done: bool,
    pub kind: String,
    pub offset: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiTestRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiTestResult {
    pub egress_receipt: Option<AiEgressReceipt>,
    pub error: Option<String>,
    pub latency_ms: Option<u64>,
    pub model: Option<String>,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolInfo {
    pub name: String,
    pub requires_local_reads: bool,
    pub requires_network: bool,
    pub risk: AiToolRisk,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiToolRequest {
    pub arguments: std::collections::BTreeMap<String, serde_json::Value>,
    pub confirmation_id: Option<String>,
    pub consent_id: Option<String>,
    pub session_id: String,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolResult {
    pub error: Option<crate::error::AppError>,
    pub ok: bool,
    pub output: serde_json::Value,
    pub receipt: Option<crate::receipt::OperationReceipt>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolRun {
    pub args: std::collections::BTreeMap<String, serde_json::Value>,
    pub at: chrono::DateTime<chrono::Utc>,
    pub confirmed: bool,
    pub result: Option<AiToolRunResult>,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolRunResult {
    pub egress_receipt: Option<AiEgressReceipt>,
    pub ok: bool,
    pub pending: Option<AiPendingTool>,
    pub preview: Option<bool>,
    pub receipt: Option<crate::receipt::OperationReceipt>,
    pub results: Vec<serde_json::Value>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolRunStatus {
    pub job_id: String,
    pub run: Option<AiToolRun>,
    pub state: AiToolRunState,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AiToolsView {
    pub tools: Vec<AiToolInfo>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiTurnExtraRequest {
    pub dry_run: bool,
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiVoteRequest {
    pub dry_run: bool,
    pub vote: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClearAiHistoryRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmAiEgressRequest {
    pub consent_id: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmAiToolRequest {
    pub confirmation_id: String,
    pub consent_id: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAiModelSpecRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub model: Option<String>,
    pub refresh: bool,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAiModelsRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub refresh: bool,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAiStreamRequest {
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetAiToolRunRequest {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadAiStreamRequest {
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResetAiPrefsRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAiPrefsRequest {
    pub dry_run: bool,
    pub prefs: AiPrefs,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendAiMessageRequest {
    pub consent_id: Option<String>,
    pub dry_run: bool,
    pub messages: Vec<AiChatMessage>,
    pub session_id: String,
    pub turn_extras: std::collections::BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAiConfigRequest {
    pub dry_run: bool,
    pub patch: AiConfigPatch,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAiPermissionsRequest {
    pub added_read_roots: Vec<crate::paths::PathGrantToken>,
    pub allow_local_reads: bool,
    pub allow_modifications: bool,
    pub allow_network_tools: bool,
    pub dry_run: bool,
    pub removed_read_roots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolConfirmationReceipt {
    pub confirmation_id: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub requires_high_risk_ack: bool,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolRunAccepted {
    pub dry_run: bool,
    pub job_id: Option<String>,
}

#[doc(hidden)]
pub const AI_CONTRACT_TYPE_NAMES: &[&str] = &[
    "AdvisorClientSummary",
    "AdvisorDshProfileSummary",
    "AdvisorEndpointSummary",
    "AdvisorInventory",
    "AdvisorMarketCandidate",
    "AdvisorSkillSummary",
    "AiAdviceRecommendation",
    "AiAdviseResult",
    "AiChatMessage",
    "AiChatTurn",
    "AiConfigPatch",
    "AiConfirmationState",
    "AiConfirmationSummary",
    "AiEgressConsent",
    "AiEgressKind",
    "AiEgressReceipt",
    "AiFeedbackRequest",
    "AiFeedbackResult",
    "AiImageInfo",
    "AiImagesView",
    "AiMessageAccepted",
    "AiModelList",
    "AiModelProbeRequest",
    "AiModelProbeResult",
    "AiModelSpec",
    "AiOrganizeFinding",
    "AiOrganizeResult",
    "AiParsedFeedback",
    "AiPendingHistory",
    "AiPendingTool",
    "AiPermissionPolicy",
    "AiPrefs",
    "AiRemoteOutcome",
    "AiRemoteResult",
    "AiRemoteStatus",
    "AiRunKind",
    "AiRunRequest",
    "AiStatus",
    "AiStreamChunk",
    "AiStreamEvent",
    "AiTestRequest",
    "AiTestResult",
    "AiToolInfo",
    "AiToolRequest",
    "AiToolResult",
    "AiToolRisk",
    "AiToolRun",
    "AiToolRunResult",
    "AiToolRunState",
    "AiToolRunStatus",
    "AiToolsView",
    "AiTurnExtraRequest",
    "AiVoteRequest",
    "ClearAiHistoryRequest",
    "ConfirmAiEgressRequest",
    "ConfirmAiToolRequest",
    "GetAiModelSpecRequest",
    "GetAiModelsRequest",
    "GetAiStreamRequest",
    "GetAiToolRunRequest",
    "ReadAiStreamRequest",
    "ResetAiPrefsRequest",
    "SaveAiPrefsRequest",
    "SendAiMessageRequest",
    "SetAiConfigRequest",
    "SetAiPermissionsRequest",
    "ToolConfirmationReceipt",
    "ToolRunAccepted",
];

#[doc(hidden)]
pub fn assert_ai_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<AdvisorClientSummary>();
    assert_type::<AdvisorDshProfileSummary>();
    assert_type::<AdvisorEndpointSummary>();
    assert_type::<AdvisorInventory>();
    assert_type::<AdvisorMarketCandidate>();
    assert_type::<AdvisorSkillSummary>();
    assert_type::<AiAdviceRecommendation>();
    assert_type::<AiAdviseResult>();
    assert_type::<AiChatMessage>();
    assert_type::<AiChatTurn>();
    assert_type::<AiConfigPatch>();
    assert_type::<AiConfirmationState>();
    assert_type::<AiConfirmationSummary>();
    assert_type::<AiEgressConsent>();
    assert_type::<AiEgressKind>();
    assert_type::<AiEgressReceipt>();
    assert_type::<AiFeedbackRequest>();
    assert_type::<AiFeedbackResult>();
    assert_type::<AiImageInfo>();
    assert_type::<AiImagesView>();
    assert_type::<AiMessageAccepted>();
    assert_type::<AiModelList>();
    assert_type::<AiModelProbeRequest>();
    assert_type::<AiModelProbeResult>();
    assert_type::<AiModelSpec>();
    assert_type::<AiOrganizeFinding>();
    assert_type::<AiOrganizeResult>();
    assert_type::<AiParsedFeedback>();
    assert_type::<AiPendingHistory>();
    assert_type::<AiPendingTool>();
    assert_type::<AiPermissionPolicy>();
    assert_type::<AiPrefs>();
    assert_type::<AiRemoteOutcome>();
    assert_type::<AiRemoteResult>();
    assert_type::<AiRemoteStatus>();
    assert_type::<AiRunKind>();
    assert_type::<AiRunRequest>();
    assert_type::<AiStatus>();
    assert_type::<AiStreamChunk>();
    assert_type::<AiStreamEvent>();
    assert_type::<AiTestRequest>();
    assert_type::<AiTestResult>();
    assert_type::<AiToolInfo>();
    assert_type::<AiToolRequest>();
    assert_type::<AiToolResult>();
    assert_type::<AiToolRisk>();
    assert_type::<AiToolRun>();
    assert_type::<AiToolRunResult>();
    assert_type::<AiToolRunState>();
    assert_type::<AiToolRunStatus>();
    assert_type::<AiToolsView>();
    assert_type::<AiTurnExtraRequest>();
    assert_type::<AiVoteRequest>();
    assert_type::<ClearAiHistoryRequest>();
    assert_type::<ConfirmAiEgressRequest>();
    assert_type::<ConfirmAiToolRequest>();
    assert_type::<GetAiModelSpecRequest>();
    assert_type::<GetAiModelsRequest>();
    assert_type::<GetAiStreamRequest>();
    assert_type::<GetAiToolRunRequest>();
    assert_type::<ReadAiStreamRequest>();
    assert_type::<ResetAiPrefsRequest>();
    assert_type::<SaveAiPrefsRequest>();
    assert_type::<SendAiMessageRequest>();
    assert_type::<SetAiConfigRequest>();
    assert_type::<SetAiPermissionsRequest>();
    assert_type::<ToolConfirmationReceipt>();
    assert_type::<ToolRunAccepted>();
}
