//! Management snapshots, settings and inventory views.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SnapshotComparisonStatus {
    #[serde(rename = "fresh")]
    Fresh,
    #[serde(rename = "changed")]
    Changed,
    #[serde(rename = "unchanged")]
    Unchanged,
    #[serde(rename = "corrupt")]
    Corrupt,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AgentSnapshot {
    pub aliases: Vec<String>,
    pub app_paths: Vec<String>,
    pub auto_configurable: bool,
    pub cli_paths: Vec<String>,
    pub config_paths: Vec<String>,
    pub expanded_paths: Vec<String>,
    pub fix_supported: bool,
    pub has_explicit_attach: bool,
    pub install_state: String,
    pub installed: bool,
    pub is_agent: bool,
    pub mcp_attach: Vec<String>,
    pub mcp_config_path: Option<String>,
    pub name: String,
    pub skill_link_form: crate::cleanup::SkillLinkForm,
    pub skills_compliant: bool,
    pub skills_dir_found: bool,
    pub skills_enabled_count: usize,
    pub skills_paths: Vec<String>,
    pub skills_total: usize,
    pub supports_mcp: bool,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AppInfo {
    pub build: u64,
    pub build_number: u64,
    pub full: String,
    pub semver_ok: bool,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditFinding {
    pub detail: String,
    pub fixable: bool,
    pub id: String,
    pub layer: String,
    pub severity: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditReport {
    pub findings: Vec<AuditFinding>,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub ok: bool,
    pub summary: AuditSummary,
    pub verdict: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditSummary {
    pub error: usize,
    pub ok: usize,
    pub total: usize,
    pub warning: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuthEntryStatus {
    pub available: bool,
    pub configured: bool,
    pub endpoint_key: String,
    pub entry_exists: Option<bool>,
    pub error: Option<String>,
    pub mode: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuthSecretStatus {
    pub entries: Vec<AuthEntryStatus>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClientCandidate {
    pub config_path: Option<String>,
    pub name: String,
    pub skills_paths: Vec<String>,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClientSkillState {
    pub name: String,
    pub skill_link_form: crate::cleanup::SkillLinkForm,
    pub states: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CredentialMetadata {
    pub backend: String,
    pub configured: bool,
    pub exists: bool,
    pub permissions_ok: Option<bool>,
    pub resolution_state: String,
    pub source: String,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshMarketItem {
    pub description: String,
    pub name: String,
    pub official: bool,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshMarketResult {
    pub cache_hit: bool,
    pub categories: Vec<String>,
    pub fetched_at: Option<chrono::DateTime<chrono::Utc>>,
    pub items: Vec<DshMarketItem>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshPatchStats {
    pub entries: usize,
    pub has_secrets: bool,
    pub layers: usize,
    pub redacted: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshPluginInfo {
    pub enabled: bool,
    pub kind: String,
    pub name: String,
    pub patch_file: String,
    pub source_path: Option<String>,
    pub spec: Option<String>,
    pub state: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshPluginsReport {
    pub dsh_home: String,
    pub profiles: Vec<DshProfileReport>,
    pub profiles_dir: String,
    pub reason: String,
    pub secrets_redacted: bool,
    pub summary: DshSummary,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshProfileReport {
    pub broken_count: usize,
    pub enabled_count: usize,
    pub installed_only_count: usize,
    pub name: String,
    pub patch: DshPatchStats,
    pub path: String,
    pub plugin_count: usize,
    pub plugins: Vec<DshPluginInfo>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DshSummary {
    pub broken: usize,
    pub enabled: usize,
    pub installed_only: usize,
    pub plugins: usize,
    pub profiles: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointInput {
    pub args: Vec<String>,
    pub auth_env: Option<String>,
    pub auth_file: Option<crate::paths::PathGrantToken>,
    pub auth_keychain: Option<String>,
    pub auth_keychain_account: Option<String>,
    pub auth_mode: Option<String>,
    pub auth_token: Option<String>,
    pub command: Option<String>,
    pub key: String,
    pub legacy_names: Vec<String>,
    pub mcp_attach: Vec<String>,
    pub name: String,
    pub required_yaml: Option<String>,
    pub transport: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointList {
    pub endpoints: Vec<EndpointRecord>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointPatch {
    pub args: Option<Vec<String>>,
    pub auth_env: Option<String>,
    pub auth_file: Option<crate::paths::PathGrantToken>,
    pub auth_keychain: Option<String>,
    pub auth_keychain_account: Option<String>,
    pub auth_mode: Option<String>,
    pub auth_token: Option<String>,
    pub command: Option<String>,
    pub mcp_attach: Option<Vec<String>>,
    pub name: Option<String>,
    pub required_yaml: Option<String>,
    pub transport: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EndpointRecord {
    pub args: Vec<String>,
    pub auth_mode: String,
    pub auth_ref: Option<String>,
    pub command: Option<String>,
    pub key: String,
    pub legacy_names: Vec<String>,
    pub mcp_attach: Vec<String>,
    pub name: String,
    pub required_yaml: Option<String>,
    pub transport: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitOperationSummary {
    pub failed: usize,
    pub ok: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitSourceDiscovery {
    pub branch: Option<String>,
    pub is_git_repo: bool,
    pub path: String,
    pub remote: Option<String>,
    pub skills: Vec<String>,
    pub suggested_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitSourceItem {
    pub ahead: u32,
    pub behind: u32,
    pub branch: Option<String>,
    pub dirty: bool,
    pub enabled: bool,
    pub id: String,
    pub label: String,
    pub last_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    pub path: String,
    pub remote: Option<String>,
    pub skills: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitSourceResult {
    pub ahead: u32,
    pub behind: u32,
    pub dirty: bool,
    pub id: String,
    pub message: String,
    pub ok: bool,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitSourcesResult {
    pub dry_run: bool,
    pub receipt: Option<crate::receipt::OperationReceipt>,
    pub results: Vec<GitSourceResult>,
    pub summary: GitOperationSummary,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GitSourcesView {
    pub ahead: usize,
    pub auto_adopted: Option<GitSourceItem>,
    pub behind: usize,
    pub dirty: usize,
    pub enabled: usize,
    pub skills: usize,
    pub sources: Vec<GitSourceItem>,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IgnoredChange {
    pub fingerprint: String,
    pub ignored_at: chrono::DateTime<chrono::Utc>,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct IgnoredChangesView {
    pub items: Vec<IgnoredChange>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LanguagesView {
    pub builtin: Vec<LocaleInfo>,
    pub current: String,
    pub custom: Vec<LocaleInfo>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LocaleBundle {
    pub code: String,
    pub entries: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LocaleInfo {
    pub code: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LocaleTemplate {
    pub code: String,
    pub content: String,
    pub target_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ManagementSnapshot {
    pub active_profile: String,
    pub agents: Vec<AgentSnapshot>,
    pub app: AppInfo,
    pub discovered_candidates: Vec<ClientCandidate>,
    pub dsh: DshPluginsReport,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub mcp: McpWorkspace,
    pub schema_version: u32,
    pub settings: SettingsView,
    pub skills: SkillsSnapshot,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MarketSourceItem {
    pub builtin: bool,
    pub enabled: bool,
    pub id: String,
    pub kind: String,
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MarketSourcesView {
    pub sources: Vec<MarketSourceItem>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpClientInventory {
    pub config_path: Option<String>,
    pub entries: Vec<McpInventoryEntry>,
    pub missing_attach: Vec<String>,
    pub name: String,
    pub undeclared_attach: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpClientState {
    pub auto_configurable: bool,
    pub config_path: Option<String>,
    pub expected_attach: Vec<String>,
    pub format: String,
    pub missing_attach: Vec<String>,
    pub name: String,
    pub observed_attach: Vec<String>,
    pub supports_mcp: bool,
    pub undeclared_attach: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpInventory {
    pub clients: Vec<McpClientInventory>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpInventoryEntry {
    pub classification: String,
    pub endpoint_key: Option<String>,
    pub has_credential: bool,
    pub high_risk: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpMarketItem {
    pub description: Option<String>,
    pub latest_version: Option<String>,
    pub name: String,
    pub source: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpMarketPage {
    pub cache_hit: bool,
    pub fetched_at: Option<chrono::DateTime<chrono::Utc>>,
    pub servers: Vec<McpMarketItem>,
    pub source: String,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct McpWorkspace {
    pub clients: Vec<McpClientState>,
    pub endpoint_keys: Vec<String>,
    pub endpoint_status: Vec<crate::diagnostics::EndpointProbeResult>,
    pub endpoints: Vec<EndpointRecord>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeAdvice {
    pub count: usize,
    pub groups: Vec<MergeGroup>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MergeGroup {
    pub candidates: Vec<String>,
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PriorityItem {
    pub action: String,
    pub area: String,
    pub id: String,
    pub severity: String,
    pub target: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PriorityQueue {
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub items: Vec<PriorityItem>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProfileDeletePreview {
    pub allowed: bool,
    pub backup_required: bool,
    pub name: String,
    pub plugin_count: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RuleClient {
    pub files: Vec<RuleFileInfo>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RuleDocument {
    pub client: String,
    pub content: String,
    pub exists: bool,
    pub index: Option<u32>,
    pub path: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RuleFileInfo {
    pub exists: bool,
    pub index: u32,
    pub mtime: Option<chrono::DateTime<chrono::Utc>>,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RulesList {
    pub clients: Vec<RuleClient>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingValue {
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingsView {
    pub active_profile: String,
    pub auto_discover: bool,
    pub github_token: CredentialMetadata,
    pub language: String,
    pub patrol_enabled: bool,
    pub patrol_interval_minutes: u32,
    pub skill_usage_auto_refresh: bool,
    pub tool_paths: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    pub unified_skills_dir: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedRulesAudit {
    pub clients: Vec<SharedRulesClientAudit>,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedRulesClientAudit {
    pub diff: String,
    pub name: String,
    pub status: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedRulesClientSetting {
    pub enabled: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedRulesSettings {
    pub clients: Vec<SharedRulesClientSetting>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SharedRulesView {
    pub audit: SharedRulesAudit,
    pub content: String,
    pub settings: SharedRulesSettings,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillFixItem {
    pub action: String,
    pub error: Option<String>,
    pub path: String,
    pub status: String,
    pub tool: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillFixPreview {
    pub changed_count: usize,
    pub dry_run: bool,
    pub scan: Vec<SkillFixItem>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillInsightReport {
    pub cleanup_preview: Option<crate::cleanup::CleanupPreview>,
    pub merge_advice: MergeAdvice,
    pub usage: crate::cleanup::UsageReport,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillLockPruneResult {
    pub dry_run: bool,
    pub receipt: Option<crate::receipt::OperationReceipt>,
    pub removed_entries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketInstalledItem {
    pub name: String,
    pub source: Option<String>,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketInstalledView {
    pub installed: Vec<SkillMarketInstalledItem>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketItem {
    pub description: Option<String>,
    pub installed: bool,
    pub installs: Option<u64>,
    pub latest_version: Option<String>,
    pub name: String,
    pub owner: Option<String>,
    pub package: String,
    pub source: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketPage {
    pub cache_hit: bool,
    pub query: Option<String>,
    pub results: Vec<SkillMarketItem>,
    pub source: String,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketPreview {
    pub declared_count: usize,
    pub installed_count: usize,
    pub new_count: usize,
    pub ok: bool,
    pub parsed_count: usize,
    pub reason: String,
    pub skills: Vec<SkillMarketPreviewItem>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMarketPreviewItem {
    pub description: Option<String>,
    pub installed: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillProvenance {
    pub groups: Vec<SkillProvenanceGroup>,
    pub summary: SkillProvenanceSummary,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillProvenanceGroup {
    pub count: usize,
    pub skills: Vec<SkillProvenanceItem>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillProvenanceItem {
    pub installed_at: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillProvenanceSummary {
    pub installed_total: Option<usize>,
    pub recorded: usize,
    pub sources: usize,
    pub unrecorded: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillRow {
    pub description: Option<String>,
    pub enabled_clients: Vec<String>,
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
    pub link_state: String,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillMeta {
    pub cli: String,
    pub cli_basis: String,
    pub description: String,
    pub homepage: String,
    pub is_cli: bool,
    pub name: String,
    pub updated_at: Option<chrono::DateTime<chrono::Utc>>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillUpdateCheck {
    pub checked_at: chrono::DateTime<chrono::Utc>,
    pub errors: Vec<String>,
    pub up_to_date: usize,
    pub updates: Vec<SkillUpdateItem>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillUpdateItem {
    pub current: Option<String>,
    pub latest: Option<String>,
    pub name: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillsSnapshot {
    pub clients_states: Vec<ClientSkillState>,
    pub nested_meta: std::collections::BTreeMap<String, SkillMeta>,
    pub skill_count: usize,
    pub skill_meta: std::collections::BTreeMap<String, SkillMeta>,
    pub skill_nesting: std::collections::BTreeMap<String, Vec<String>>,
    pub skills: Vec<String>,
    pub unified_dir: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillsView {
    pub clients: Vec<ClientSkillState>,
    pub skills: Vec<SkillRow>,
    pub total: usize,
    pub unified_dir: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotChange {
    pub detail: String,
    pub keys: Vec<String>,
    pub name: String,
    pub new: Option<serde_json::Value>,
    pub old: Option<serde_json::Value>,
    pub r#type: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotComparison {
    pub corrupt_reason: Option<String>,
    pub dimensions: SnapshotDiff,
    pub has_changes: bool,
    pub is_first: bool,
    pub status: SnapshotComparisonStatus,
    pub summary: SnapshotSummary,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotDiff {
    pub agents: Vec<SnapshotChange>,
    pub mcp: Vec<SnapshotChange>,
    pub skills: Vec<SnapshotChange>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SnapshotSummary {
    pub agents: usize,
    pub mcp: usize,
    pub skills: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolPathClient {
    pub fields: std::collections::BTreeMap<String, String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolPathsView {
    pub clients: Vec<ToolPathClient>,
}

#[doc(hidden)]
pub const SNAPSHOT_CONTRACT_TYPE_NAMES: &[&str] = &[
    "AgentSnapshot",
    "AppInfo",
    "AuditFinding",
    "AuditReport",
    "AuditSummary",
    "AuthEntryStatus",
    "AuthSecretStatus",
    "ClientCandidate",
    "ClientSkillState",
    "CredentialMetadata",
    "DshMarketItem",
    "DshMarketResult",
    "DshPatchStats",
    "DshPluginInfo",
    "DshPluginsReport",
    "DshProfileReport",
    "DshSummary",
    "EndpointInput",
    "EndpointList",
    "EndpointPatch",
    "EndpointRecord",
    "GitOperationSummary",
    "GitSourceDiscovery",
    "GitSourceItem",
    "GitSourceResult",
    "GitSourcesResult",
    "GitSourcesView",
    "IgnoredChange",
    "IgnoredChangesView",
    "LanguagesView",
    "LocaleBundle",
    "LocaleInfo",
    "LocaleTemplate",
    "ManagementSnapshot",
    "MarketSourceItem",
    "MarketSourcesView",
    "McpClientInventory",
    "McpClientState",
    "McpInventory",
    "McpInventoryEntry",
    "McpMarketItem",
    "McpMarketPage",
    "McpWorkspace",
    "MergeAdvice",
    "MergeGroup",
    "PriorityItem",
    "PriorityQueue",
    "ProfileDeletePreview",
    "RuleClient",
    "RuleDocument",
    "RuleFileInfo",
    "RulesList",
    "SettingValue",
    "SettingsView",
    "SharedRulesAudit",
    "SharedRulesClientAudit",
    "SharedRulesClientSetting",
    "SharedRulesSettings",
    "SharedRulesView",
    "SkillFixItem",
    "SkillFixPreview",
    "SkillInsightReport",
    "SkillLockPruneResult",
    "SkillMarketInstalledItem",
    "SkillMarketInstalledView",
    "SkillMarketItem",
    "SkillMarketPage",
    "SkillMarketPreview",
    "SkillMarketPreviewItem",
    "SkillMeta",
    "SkillProvenance",
    "SkillProvenanceGroup",
    "SkillProvenanceItem",
    "SkillProvenanceSummary",
    "SkillRow",
    "SkillUpdateCheck",
    "SkillUpdateItem",
    "SkillsSnapshot",
    "SkillsView",
    "SnapshotChange",
    "SnapshotComparison",
    "SnapshotComparisonStatus",
    "SnapshotDiff",
    "SnapshotSummary",
    "ToolPathClient",
    "ToolPathsView",
];

#[doc(hidden)]
pub fn assert_snapshot_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<AgentSnapshot>();
    assert_type::<AppInfo>();
    assert_type::<AuditFinding>();
    assert_type::<AuditReport>();
    assert_type::<AuditSummary>();
    assert_type::<AuthEntryStatus>();
    assert_type::<AuthSecretStatus>();
    assert_type::<ClientCandidate>();
    assert_type::<ClientSkillState>();
    assert_type::<CredentialMetadata>();
    assert_type::<DshMarketItem>();
    assert_type::<DshMarketResult>();
    assert_type::<DshPatchStats>();
    assert_type::<DshPluginInfo>();
    assert_type::<DshPluginsReport>();
    assert_type::<DshProfileReport>();
    assert_type::<DshSummary>();
    assert_type::<EndpointInput>();
    assert_type::<EndpointList>();
    assert_type::<EndpointPatch>();
    assert_type::<EndpointRecord>();
    assert_type::<GitOperationSummary>();
    assert_type::<GitSourceDiscovery>();
    assert_type::<GitSourceItem>();
    assert_type::<GitSourceResult>();
    assert_type::<GitSourcesResult>();
    assert_type::<GitSourcesView>();
    assert_type::<IgnoredChange>();
    assert_type::<IgnoredChangesView>();
    assert_type::<LanguagesView>();
    assert_type::<LocaleBundle>();
    assert_type::<LocaleInfo>();
    assert_type::<LocaleTemplate>();
    assert_type::<ManagementSnapshot>();
    assert_type::<MarketSourceItem>();
    assert_type::<MarketSourcesView>();
    assert_type::<McpClientInventory>();
    assert_type::<McpClientState>();
    assert_type::<McpInventory>();
    assert_type::<McpInventoryEntry>();
    assert_type::<McpMarketItem>();
    assert_type::<McpMarketPage>();
    assert_type::<McpWorkspace>();
    assert_type::<MergeAdvice>();
    assert_type::<MergeGroup>();
    assert_type::<PriorityItem>();
    assert_type::<PriorityQueue>();
    assert_type::<ProfileDeletePreview>();
    assert_type::<RuleClient>();
    assert_type::<RuleDocument>();
    assert_type::<RuleFileInfo>();
    assert_type::<RulesList>();
    assert_type::<SettingValue>();
    assert_type::<SettingsView>();
    assert_type::<SharedRulesAudit>();
    assert_type::<SharedRulesClientAudit>();
    assert_type::<SharedRulesClientSetting>();
    assert_type::<SharedRulesSettings>();
    assert_type::<SharedRulesView>();
    assert_type::<SkillFixItem>();
    assert_type::<SkillFixPreview>();
    assert_type::<SkillInsightReport>();
    assert_type::<SkillLockPruneResult>();
    assert_type::<SkillMarketInstalledItem>();
    assert_type::<SkillMarketInstalledView>();
    assert_type::<SkillMarketItem>();
    assert_type::<SkillMarketPage>();
    assert_type::<SkillMarketPreview>();
    assert_type::<SkillMarketPreviewItem>();
    assert_type::<SkillMeta>();
    assert_type::<SkillProvenance>();
    assert_type::<SkillProvenanceGroup>();
    assert_type::<SkillProvenanceItem>();
    assert_type::<SkillProvenanceSummary>();
    assert_type::<SkillRow>();
    assert_type::<SkillUpdateCheck>();
    assert_type::<SkillUpdateItem>();
    assert_type::<SkillsSnapshot>();
    assert_type::<SkillsView>();
    assert_type::<SnapshotChange>();
    assert_type::<SnapshotComparison>();
    assert_type::<SnapshotComparisonStatus>();
    assert_type::<SnapshotDiff>();
    assert_type::<SnapshotSummary>();
    assert_type::<ToolPathClient>();
    assert_type::<ToolPathsView>();
}
