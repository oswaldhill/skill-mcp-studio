//! Unused-skill cleanup and usage coverage DTOs.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CleanupFilter {
    #[serde(rename = "never")]
    Never,
    #[serde(rename = "7")]
    Days7,
    #[serde(rename = "14")]
    Days14,
    #[serde(rename = "30")]
    Days30,
    #[serde(rename = "90")]
    Days90,
}

impl CleanupFilter {
    pub const VALUES: [Self; 5] = [
        Self::Never,
        Self::Days7,
        Self::Days14,
        Self::Days30,
        Self::Days90,
    ];
    pub const DEFAULT: Self = Self::Days14;
}

impl Default for CleanupFilter {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CoverageQuality {
    #[serde(rename = "sufficient")]
    Sufficient,
    #[serde(rename = "partial")]
    Partial,
    #[serde(rename = "insufficient")]
    Insufficient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SkillLinkForm {
    #[serde(rename = "per_skill")]
    PerSkill,
    #[serde(rename = "root")]
    Root,
    #[serde(rename = "mixed")]
    Mixed,
    #[serde(rename = "unknown")]
    Unknown,
    #[serde(rename = "n/a")]
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SnoozeAction {
    #[serde(rename = "dismiss")]
    Dismiss,
    #[serde(rename = "restore")]
    Restore,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StateRevision {
    pub usage: String,
    pub clients: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
pub struct ConfigView {
    pub active_profile: String,
    pub clients: Vec<crate::snapshot::ClientCandidate>,
    pub unified_skills_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
pub struct ScanResult {
    pub clients: Vec<crate::snapshot::ClientCandidate>,
    pub skills: Vec<crate::snapshot::SkillRow>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyCleanupRequest {
    pub dry_run: bool,
    pub expected_preview_revision: Option<String>,
    pub filter: CleanupFilter,
    pub skill_names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApplyCleanupResult {
    pub coverage: UsageCoverage,
    pub dry_run: bool,
    pub filter: CleanupFilter,
    pub kind: String,
    pub ok: bool,
    pub post_preview: Option<CleanupPreview>,
    pub preview_revision: String,
    pub receipt: crate::receipt::OperationReceipt,
    pub requested: Vec<String>,
    pub results: Vec<SkillCleanupResult>,
    pub state_changed_since_preview: Option<bool>,
    pub summary: serde_json::Value,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupClientGuidance {
    pub actionable: bool,
    pub fix_supported: bool,
    pub manual_steps: Vec<String>,
    pub migrate_command: Option<String>,
    pub name: String,
    pub skill_link_form: SkillLinkForm,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupItem {
    pub actionable_clients: Vec<String>,
    pub actionable_links: usize,
    pub blocked_clients: Vec<String>,
    pub eligible_filters: Vec<CleanupFilter>,
    pub enabled_clients: Vec<String>,
    pub enabled_count: usize,
    pub idle_days: Option<u32>,
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
    pub name: String,
    pub reason: String,
    pub total_clients: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupPreview {
    pub clients: Vec<CleanupClientGuidance>,
    pub coverage: UsageCoverage,
    pub default_filter: CleanupFilter,
    pub default_selection_allowed: bool,
    pub filter: CleanupFilter,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub items: Vec<CleanupItem>,
    pub kind: String,
    pub now: chrono::DateTime<chrono::Utc>,
    pub ok: bool,
    pub preview_revision: String,
    pub snoozed: bool,
    pub source: String,
    pub summary: CleanupPreviewSummary,
    pub summary_by_filter: std::collections::BTreeMap<String, CleanupPreviewSummary>,
    pub used_unknown_time: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupPreviewSummary {
    pub actionable_links: usize,
    pub actionable_skills: usize,
    pub blocked_skills: usize,
    pub never: usize,
    pub stale: usize,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupState {
    pub dismissed: bool,
    pub dismissed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CleanupStateReceipt {
    pub backup: Option<crate::backup::BackupRecord>,
    pub changed: bool,
    pub message: String,
    pub path: String,
    pub previous_dismissed: bool,
    pub rolled_back: bool,
    pub state: CleanupState,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClientCleanupResult {
    pub client: String,
    pub manual_steps: Vec<String>,
    pub message: String,
    pub migrate_command: Option<String>,
    pub path: String,
    pub reason: String,
    pub status: String,
    pub verification: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    pub filter: CleanupFilter,
    pub now: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSnoozeRequest {
    pub action: SnoozeAction,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillCleanupResult {
    pub actionable_clients: Vec<String>,
    pub blocked_clients: Vec<String>,
    pub clients: Vec<ClientCleanupResult>,
    pub message: String,
    pub name: String,
    pub reason: String,
    pub skill_body_retained: bool,
    pub status: String,
    pub undo_action: Option<UndoAction>,
    pub verification: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillClientRow {
    pub fix_supported: bool,
    pub install_state: String,
    pub name: String,
    pub skill_link_form: SkillLinkForm,
    pub skills_paths: Vec<String>,
    pub states: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillUsage {
    pub browse: usize,
    pub edit: usize,
    pub first_used: Option<chrono::DateTime<chrono::Utc>>,
    pub idle_days: Option<u32>,
    pub in_candidates: bool,
    pub last_edit: Option<chrono::DateTime<chrono::Utc>>,
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
    pub last_used_utc: Option<chrono::DateTime<chrono::Utc>>,
    pub load: usize,
    pub name: String,
    pub reason: String,
    pub sessions: usize,
    pub tools: std::collections::BTreeMap<String, u64>,
    pub used: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillUsageRanking {
    pub browse: usize,
    pub edit: usize,
    pub last_used: Option<chrono::DateTime<chrono::Utc>>,
    pub load: usize,
    pub name: String,
    pub used: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillUsageRequest {
    pub filter: Option<CleanupFilter>,
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UndoAction {
    pub clients: Vec<String>,
    pub kind: String,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UsageCoverage {
    pub dirs: Vec<String>,
    pub earliest: Option<chrono::DateTime<chrono::Utc>>,
    pub invalid_line_ratio: f64,
    pub invalid_lines: usize,
    pub latest: Option<chrono::DateTime<chrono::Utc>>,
    pub missing_timestamp_records: usize,
    pub parsed_files: usize,
    pub quality: CoverageQuality,
    pub scan_errors: usize,
    pub scanned_files: usize,
    pub total_records: usize,
    pub valid_timestamp_records: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UsageReport {
    pub coverage: UsageCoverage,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub ranking: Vec<SkillUsageRanking>,
    pub since: Option<String>,
    pub skills: std::collections::BTreeMap<String, SkillUsage>,
    pub source: String,
    pub summary: UsageSummary,
    pub tool_calls: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UsageSummary {
    pub browse_only: usize,
    pub installed: usize,
    pub installed_names: Vec<String>,
    pub loaded: usize,
    pub never_used: Vec<String>,
    pub unused_load: Vec<String>,
    pub used: usize,
}

#[doc(hidden)]
pub const CLEANUP_CONTRACT_TYPE_NAMES: &[&str] = &[
    "ApplyCleanupRequest",
    "ApplyCleanupResult",
    "CleanupClientGuidance",
    "CleanupFilter",
    "CleanupItem",
    "CleanupPreview",
    "CleanupPreviewSummary",
    "CleanupState",
    "CleanupStateReceipt",
    "ClientCleanupResult",
    "CoverageQuality",
    "PreviewRequest",
    "SetSnoozeRequest",
    "SkillCleanupResult",
    "SkillClientRow",
    "SkillLinkForm",
    "SkillUsage",
    "SkillUsageRanking",
    "SkillUsageRequest",
    "SnoozeAction",
    "UndoAction",
    "UsageCoverage",
    "UsageReport",
    "UsageSummary",
];

#[doc(hidden)]
pub fn assert_cleanup_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<ApplyCleanupRequest>();
    assert_type::<ApplyCleanupResult>();
    assert_type::<CleanupClientGuidance>();
    assert_type::<CleanupFilter>();
    assert_type::<CleanupItem>();
    assert_type::<CleanupPreview>();
    assert_type::<CleanupPreviewSummary>();
    assert_type::<CleanupState>();
    assert_type::<CleanupStateReceipt>();
    assert_type::<ClientCleanupResult>();
    assert_type::<CoverageQuality>();
    assert_type::<PreviewRequest>();
    assert_type::<SetSnoozeRequest>();
    assert_type::<SkillCleanupResult>();
    assert_type::<SkillClientRow>();
    assert_type::<SkillLinkForm>();
    assert_type::<SkillUsage>();
    assert_type::<SkillUsageRanking>();
    assert_type::<SkillUsageRequest>();
    assert_type::<SnoozeAction>();
    assert_type::<UndoAction>();
    assert_type::<UsageCoverage>();
    assert_type::<UsageReport>();
    assert_type::<UsageSummary>();
}
