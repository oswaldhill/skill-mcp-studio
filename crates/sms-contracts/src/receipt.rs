//! Operation receipts, verification states and click-log summaries.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ReceiptStatus {
    #[serde(rename = "planned")]
    Planned,
    #[serde(rename = "succeeded")]
    Succeeded,
    #[serde(rename = "unchanged")]
    Unchanged,
    #[serde(rename = "partial")]
    Partial,
    #[serde(rename = "blocked")]
    Blocked,
    #[serde(rename = "failed")]
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum VerificationState {
    #[serde(rename = "planned")]
    Planned,
    #[serde(rename = "verified")]
    Verified,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "skipped")]
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RecoveryKind {
    #[serde(rename = "enable_skills")]
    EnableSkills,
    #[serde(rename = "restore_backup")]
    RestoreBackup,
    #[serde(rename = "retry")]
    Retry,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Sensitivity {
    #[serde(rename = "public")]
    Public,
    #[serde(rename = "internal")]
    Internal,
    #[serde(rename = "secret")]
    Secret,
}

/// Port for persisted operation receipts owned by `sms-data`.
pub trait OperationJournal: Send + Sync {
    fn append(&self, receipt: &mut OperationReceipt) -> Result<(), crate::error::AppError>;
    fn get(&self, id: &str) -> Result<Option<OperationReceipt>, crate::error::AppError>;
    fn list(
        &self,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<OperationPage, crate::error::AppError>;
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClickEvent {
    pub action: String,
    pub element: String,
    pub length: u32,
    pub path_kind: String,
    pub screen: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClickLogReceipt {
    pub receipt: Option<OperationReceipt>,
    pub recorded: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClickLogSummary {
    pub by_screen: std::collections::BTreeMap<String, u64>,
    pub latest_at: Option<chrono::DateTime<chrono::Utc>>,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OperationPage {
    pub has_more: bool,
    pub items: Vec<OperationReceipt>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OperationReceipt {
    pub action: String,
    pub backup: Option<crate::backup::BackupRecord>,
    pub changed: Vec<String>,
    pub id: String,
    pub items: Vec<OperationTargetReceipt>,
    pub occurred_at: chrono::DateTime<chrono::Utc>,
    pub recovery: Option<RecoveryHint>,
    pub sensitivity: Sensitivity,
    pub status: ReceiptStatus,
    pub targets: Vec<String>,
    pub verification: VerificationState,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OperationTargetReceipt {
    pub backup: Option<crate::backup::BackupRecord>,
    pub changed: bool,
    pub error: Option<crate::error::AppError>,
    pub recovery: Option<RecoveryHint>,
    pub status: ReceiptStatus,
    pub target: String,
    pub verification: VerificationState,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecoveryHint {
    pub clients: Vec<String>,
    pub kind: RecoveryKind,
    pub message: Option<String>,
    pub path: Option<String>,
    pub skill: Option<String>,
}

#[doc(hidden)]
pub const RECEIPT_CONTRACT_TYPE_NAMES: &[&str] = &[
    "ClickEvent",
    "ClickLogReceipt",
    "ClickLogSummary",
    "OperationPage",
    "OperationReceipt",
    "OperationTargetReceipt",
    "ReceiptStatus",
    "RecoveryHint",
    "RecoveryKind",
    "Sensitivity",
    "VerificationState",
];

#[doc(hidden)]
pub fn assert_receipt_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<ClickEvent>();
    assert_type::<ClickLogReceipt>();
    assert_type::<ClickLogSummary>();
    assert_type::<OperationPage>();
    assert_type::<OperationReceipt>();
    assert_type::<OperationTargetReceipt>();
    assert_type::<ReceiptStatus>();
    assert_type::<RecoveryHint>();
    assert_type::<RecoveryKind>();
    assert_type::<Sensitivity>();
    assert_type::<VerificationState>();
}
