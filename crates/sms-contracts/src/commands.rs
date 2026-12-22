//! Typed command request and response DTOs.

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddClientRequest {
    pub app_bundles: Vec<crate::paths::PathGrantToken>,
    pub client_type: Option<String>,
    pub commands: Vec<String>,
    pub config_path: Option<crate::paths::PathGrantToken>,
    pub config_paths: Vec<crate::paths::PathGrantToken>,
    pub dry_run: bool,
    pub mcp_attach: Vec<String>,
    pub mcp_format: Option<String>,
    pub mcp_key_path: Vec<String>,
    pub name: String,
    pub scan_dir: Option<crate::paths::PathGrantToken>,
    pub skills_path: Option<crate::paths::PathGrantToken>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddGitSourceRequest {
    pub dry_run: bool,
    pub label: Option<String>,
    pub path: crate::paths::PathGrantToken,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdoptGitSourceRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplySharedRulesRequest {
    pub client: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachRequest {
    pub client: String,
    pub dry_run: bool,
    pub endpoint_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttachmentReceipt {
    pub attached: Vec<String>,
    pub client: String,
    pub config_path: Option<String>,
    pub endpoint_keys: Vec<String>,
    pub receipt: crate::receipt::OperationReceipt,
    pub skipped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthStatusRequest {
    pub check_credential: bool,
    pub key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelJobRequest {
    pub job_id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckGitSourcesRequest {
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckMarketUpdatesRequest {
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CleanupConfigRequest {
    pub client: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloneGitSourceRequest {
    pub branch: Option<String>,
    pub dry_run: bool,
    pub target: Option<crate::paths::PathGrantToken>,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitGitSourcesRequest {
    pub dry_run: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteProfileRequest {
    pub confirm_name: String,
    pub dry_run: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteSkillRequest {
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoverClientsRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoverGitSourceRequest {
    pub path: crate::paths::PathGrantToken,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveryResult {
    pub found: Vec<crate::snapshot::ClientCandidate>,
    pub receipt: Option<crate::receipt::OperationReceipt>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DshListRequest {
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DshMarketRequest {
    pub category: Option<String>,
    pub mode: String,
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyRequest {}

#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct EmptyResponse {}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixRequest {
    pub client: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixSkillLinksRequest {
    pub client: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenerateSnapshotRequest {
    pub dry_run: bool,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetLocaleBundleRequest {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetLocaleTemplateRequest {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetPriorityQueueRequest {
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetSettingRequest {
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetSnapshotRequest {
    pub only: Vec<String>,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IgnoreChangeRequest {
    pub dry_run: bool,
    pub fingerprint: String,
    pub ignore: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportLocaleRequest {
    pub code: String,
    pub dry_run: bool,
    pub overwrite: bool,
    pub path: crate::paths::PathGrantToken,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallDshRequest {
    pub dry_run: bool,
    pub name: String,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallMarketSkillRequest {
    pub dry_run: bool,
    pub skills: Vec<String>,
    pub source: String,
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListOperationsRequest {
    pub cursor: Option<String>,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSkillsRequest {
    pub client: Option<String>,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpMarketInstallRequest {
    pub dry_run: bool,
    pub registry_name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpMarketRequest {
    pub mode: String,
    pub query: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeSkillsRequest {
    pub dry_run: bool,
    pub fold: Vec<String>,
    pub keep: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrateSkillLinksRequest {
    pub client: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpenUrlRequest {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewFixSkillLinksRequest {
    pub client: Option<String>,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewMarketInstallRequest {
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileRequest {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PruneIgnoredRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PruneSkillLockRequest {
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PullGitSourcesRequest {
    pub dry_run: bool,
    pub id: Option<String>,
    pub merge: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PushGitSourcesRequest {
    pub dry_run: bool,
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRulesRequest {
    pub client: String,
    pub index: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordClickEventsRequest {
    pub dry_run: bool,
    pub events: Vec<crate::receipt::ClickEvent>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveClientRequest {
    pub dry_run: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveEndpointRequest {
    pub dry_run: bool,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveGitSourceRequest {
    pub dry_run: bool,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveLegacyMcpRequest {
    pub client: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveMarketSourceRequest {
    pub dry_run: bool,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveMcpClassRequest {
    pub client: String,
    pub dry_run: bool,
    pub include_high_risk: bool,
    pub mcp_class: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoveMcpEntryRequest {
    pub client: String,
    pub dry_run: bool,
    pub force_high_risk: bool,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameSkillRequest {
    pub dry_run: bool,
    pub new_description: Option<String>,
    pub new_name: Option<String>,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResetClientPathRequest {
    pub dry_run: bool,
    pub field: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResetToolPathRequest {
    pub client: String,
    pub dry_run: bool,
    pub field: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevealPathRequest {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunAuditRequest {
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCliRequest {
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchSkillMarketRequest {
    pub owner: Option<String>,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetActiveProfileRequest {
    pub dry_run: bool,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAutoDiscoverRequest {
    pub dry_run: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetClientDisabledRequest {
    pub disabled: bool,
    pub dry_run: bool,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetClientPathRequest {
    pub dry_run: bool,
    pub field: String,
    pub name: String,
    pub values: Vec<crate::paths::PathGrantToken>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetEndpointSecretRequest {
    pub auth_file: Option<crate::paths::PathGrantToken>,
    pub dry_run: bool,
    pub key: String,
    pub keychain_account: Option<String>,
    pub keychain_service: Option<String>,
    pub mode: String,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetGithubTokenRequest {
    pub dry_run: bool,
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetLanguageRequest {
    pub code: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetMarketSourceRequest {
    pub dry_run: bool,
    pub id: String,
    pub kind: String,
    pub label: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetPrimaryGitSourceRequest {
    pub dry_run: bool,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSettingRequest {
    pub dry_run: bool,
    pub key: String,
    pub value: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSharedRulesRequest {
    pub content: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSkillUsageAutoRefreshRequest {
    pub dry_run: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetToolPathRequest {
    pub client: String,
    pub dry_run: bool,
    pub field: String,
    pub values: Vec<crate::paths::ToolPathValue>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetUnifiedDirRequest {
    pub dry_run: bool,
    pub path: crate::paths::PathGrantToken,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShowMainWindowRequest {
    pub page: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillInsightRequest {
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestEndpointRequest {
    pub args: Vec<String>,
    pub auth_env: Option<String>,
    pub auth_file: Option<crate::paths::PathGrantToken>,
    pub auth_keychain: Option<String>,
    pub auth_keychain_account: Option<String>,
    pub auth_mode: Option<String>,
    pub command: Option<String>,
    pub key: String,
    pub token: Option<String>,
    pub transport: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleSharedRulesRequest {
    pub client: String,
    pub dry_run: bool,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToggleSkillRequest {
    pub client: String,
    pub dry_run: bool,
    pub enabled: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallDshRequest {
    pub dry_run: bool,
    pub name: String,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallSkillRequest {
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateClientRequest {
    pub app_bundles: Option<Vec<crate::paths::PathGrantToken>>,
    pub commands: Option<Vec<String>>,
    pub config_paths: Option<Vec<crate::paths::PathGrantToken>>,
    pub dry_run: bool,
    pub mcp_config_path: Option<crate::paths::PathGrantToken>,
    pub name: String,
    pub scan_dir: Option<crate::paths::PathGrantToken>,
    pub skills_path: Option<crate::paths::PathGrantToken>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateEndpointRequest {
    pub dry_run: bool,
    pub key: String,
    pub patch: crate::snapshot::EndpointPatch,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateGitSourceRequest {
    pub dry_run: bool,
    pub enabled: Option<bool>,
    pub id: String,
    pub label: Option<String>,
    pub path: Option<crate::paths::PathGrantToken>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpgradeMarketSkillRequest {
    pub dry_run: bool,
    pub names: Vec<String>,
    pub yes: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertEndpointRequest {
    pub dry_run: bool,
    pub input: crate::snapshot::EndpointInput,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRequest {
    pub discover: bool,
    pub profile: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteRulesRequest {
    pub client: String,
    pub dry_run: bool,
    pub index: Option<u32>,
    pub source: crate::paths::RulesSource,
}

#[doc(hidden)]
pub const COMMANDS_CONTRACT_TYPE_NAMES: &[&str] = &[
    "AddClientRequest",
    "AddGitSourceRequest",
    "AdoptGitSourceRequest",
    "ApplySharedRulesRequest",
    "AttachRequest",
    "AttachmentReceipt",
    "AuthStatusRequest",
    "CancelJobRequest",
    "CheckGitSourcesRequest",
    "CheckMarketUpdatesRequest",
    "CleanupConfigRequest",
    "CloneGitSourceRequest",
    "CommitGitSourcesRequest",
    "DeleteProfileRequest",
    "DeleteSkillRequest",
    "DiscoverClientsRequest",
    "DiscoverGitSourceRequest",
    "DiscoveryResult",
    "DshListRequest",
    "DshMarketRequest",
    "EmptyRequest",
    "EmptyResponse",
    "FixRequest",
    "FixSkillLinksRequest",
    "GenerateSnapshotRequest",
    "GetLocaleBundleRequest",
    "GetLocaleTemplateRequest",
    "GetPriorityQueueRequest",
    "GetSettingRequest",
    "GetSnapshotRequest",
    "IgnoreChangeRequest",
    "ImportLocaleRequest",
    "InstallDshRequest",
    "InstallMarketSkillRequest",
    "ListOperationsRequest",
    "ListSkillsRequest",
    "McpMarketInstallRequest",
    "McpMarketRequest",
    "MergeSkillsRequest",
    "MigrateSkillLinksRequest",
    "OpenUrlRequest",
    "PreviewFixSkillLinksRequest",
    "PreviewMarketInstallRequest",
    "ProfileRequest",
    "PruneIgnoredRequest",
    "PruneSkillLockRequest",
    "PullGitSourcesRequest",
    "PushGitSourcesRequest",
    "ReadRulesRequest",
    "RecordClickEventsRequest",
    "RemoveClientRequest",
    "RemoveEndpointRequest",
    "RemoveGitSourceRequest",
    "RemoveLegacyMcpRequest",
    "RemoveMarketSourceRequest",
    "RemoveMcpClassRequest",
    "RemoveMcpEntryRequest",
    "RenameSkillRequest",
    "ResetClientPathRequest",
    "ResetToolPathRequest",
    "RevealPathRequest",
    "RunAuditRequest",
    "RunCliRequest",
    "SearchSkillMarketRequest",
    "SetActiveProfileRequest",
    "SetAutoDiscoverRequest",
    "SetClientDisabledRequest",
    "SetClientPathRequest",
    "SetEndpointSecretRequest",
    "SetGithubTokenRequest",
    "SetLanguageRequest",
    "SetMarketSourceRequest",
    "SetPrimaryGitSourceRequest",
    "SetSettingRequest",
    "SetSharedRulesRequest",
    "SetSkillUsageAutoRefreshRequest",
    "SetToolPathRequest",
    "SetUnifiedDirRequest",
    "ShowMainWindowRequest",
    "SkillInsightRequest",
    "TestEndpointRequest",
    "ToggleSharedRulesRequest",
    "ToggleSkillRequest",
    "UninstallDshRequest",
    "UninstallSkillRequest",
    "UpdateClientRequest",
    "UpdateEndpointRequest",
    "UpdateGitSourceRequest",
    "UpgradeMarketSkillRequest",
    "UpsertEndpointRequest",
    "WorkspaceRequest",
    "WriteRulesRequest",
];

#[doc(hidden)]
pub fn assert_commands_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<AddClientRequest>();
    assert_type::<AddGitSourceRequest>();
    assert_type::<AdoptGitSourceRequest>();
    assert_type::<ApplySharedRulesRequest>();
    assert_type::<AttachRequest>();
    assert_type::<AttachmentReceipt>();
    assert_type::<AuthStatusRequest>();
    assert_type::<CancelJobRequest>();
    assert_type::<CheckGitSourcesRequest>();
    assert_type::<CheckMarketUpdatesRequest>();
    assert_type::<CleanupConfigRequest>();
    assert_type::<CloneGitSourceRequest>();
    assert_type::<CommitGitSourcesRequest>();
    assert_type::<DeleteProfileRequest>();
    assert_type::<DeleteSkillRequest>();
    assert_type::<DiscoverClientsRequest>();
    assert_type::<DiscoverGitSourceRequest>();
    assert_type::<DiscoveryResult>();
    assert_type::<DshListRequest>();
    assert_type::<DshMarketRequest>();
    assert_type::<EmptyRequest>();
    assert_type::<EmptyResponse>();
    assert_type::<FixRequest>();
    assert_type::<FixSkillLinksRequest>();
    assert_type::<GenerateSnapshotRequest>();
    assert_type::<GetLocaleBundleRequest>();
    assert_type::<GetLocaleTemplateRequest>();
    assert_type::<GetPriorityQueueRequest>();
    assert_type::<GetSettingRequest>();
    assert_type::<GetSnapshotRequest>();
    assert_type::<IgnoreChangeRequest>();
    assert_type::<ImportLocaleRequest>();
    assert_type::<InstallDshRequest>();
    assert_type::<InstallMarketSkillRequest>();
    assert_type::<ListOperationsRequest>();
    assert_type::<ListSkillsRequest>();
    assert_type::<McpMarketInstallRequest>();
    assert_type::<McpMarketRequest>();
    assert_type::<MergeSkillsRequest>();
    assert_type::<MigrateSkillLinksRequest>();
    assert_type::<OpenUrlRequest>();
    assert_type::<PreviewFixSkillLinksRequest>();
    assert_type::<PreviewMarketInstallRequest>();
    assert_type::<ProfileRequest>();
    assert_type::<PruneIgnoredRequest>();
    assert_type::<PruneSkillLockRequest>();
    assert_type::<PullGitSourcesRequest>();
    assert_type::<PushGitSourcesRequest>();
    assert_type::<ReadRulesRequest>();
    assert_type::<RecordClickEventsRequest>();
    assert_type::<RemoveClientRequest>();
    assert_type::<RemoveEndpointRequest>();
    assert_type::<RemoveGitSourceRequest>();
    assert_type::<RemoveLegacyMcpRequest>();
    assert_type::<RemoveMarketSourceRequest>();
    assert_type::<RemoveMcpClassRequest>();
    assert_type::<RemoveMcpEntryRequest>();
    assert_type::<RenameSkillRequest>();
    assert_type::<ResetClientPathRequest>();
    assert_type::<ResetToolPathRequest>();
    assert_type::<RevealPathRequest>();
    assert_type::<RunAuditRequest>();
    assert_type::<RunCliRequest>();
    assert_type::<SearchSkillMarketRequest>();
    assert_type::<SetActiveProfileRequest>();
    assert_type::<SetAutoDiscoverRequest>();
    assert_type::<SetClientDisabledRequest>();
    assert_type::<SetClientPathRequest>();
    assert_type::<SetEndpointSecretRequest>();
    assert_type::<SetGithubTokenRequest>();
    assert_type::<SetLanguageRequest>();
    assert_type::<SetMarketSourceRequest>();
    assert_type::<SetPrimaryGitSourceRequest>();
    assert_type::<SetSettingRequest>();
    assert_type::<SetSharedRulesRequest>();
    assert_type::<SetSkillUsageAutoRefreshRequest>();
    assert_type::<SetToolPathRequest>();
    assert_type::<SetUnifiedDirRequest>();
    assert_type::<ShowMainWindowRequest>();
    assert_type::<SkillInsightRequest>();
    assert_type::<TestEndpointRequest>();
    assert_type::<ToggleSharedRulesRequest>();
    assert_type::<ToggleSkillRequest>();
    assert_type::<UninstallDshRequest>();
    assert_type::<UninstallSkillRequest>();
    assert_type::<UpdateClientRequest>();
    assert_type::<UpdateEndpointRequest>();
    assert_type::<UpdateGitSourceRequest>();
    assert_type::<UpgradeMarketSkillRequest>();
    assert_type::<UpsertEndpointRequest>();
    assert_type::<WorkspaceRequest>();
    assert_type::<WriteRulesRequest>();
}
