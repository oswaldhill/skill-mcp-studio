//! Backup catalog, restore plans and recovery ports.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BackupScope {
    #[serde(rename = "icloud")]
    ICloud,
    #[serde(rename = "config_backups")]
    ConfigBackups,
    #[serde(rename = "skill_backups")]
    SkillBackups,
    #[serde(rename = "skill_workspace")]
    SkillWorkspace,
    #[serde(rename = "dsh_profile")]
    DshProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum BackupSourceKind {
    #[serde(rename = "icloud")]
    ICloud,
    #[serde(rename = "config_backup")]
    ConfigBackup,
    #[serde(rename = "skill_backup")]
    SkillBackup,
    #[serde(rename = "skill_workspace")]
    SkillWorkspace,
    #[serde(rename = "dsh_profile")]
    DshProfile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SyncDirection {
    #[serde(rename = "push")]
    Push,
    #[serde(rename = "pull")]
    Pull,
}

/// Internal restore payload. It intentionally never serializes into JSON DTOs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreFile {
    pub target: crate::paths::PolicyPath,
    pub bytes: Vec<u8>,
    pub sensitive: bool,
}

pub trait BackupSource: Send + Sync {
    fn describe(&self) -> Vec<BackupSourceDescriptor>;
}

pub trait StateValidator: Send + Sync {
    fn validate(
        &self,
        path: &crate::paths::PolicyPath,
        bytes: &[u8],
    ) -> Result<(), crate::error::AppError>;
}

pub trait BackupRestorer: Send + Sync {
    fn supports(&self, source_kind: BackupSourceKind) -> bool;
    fn plan_restore(
        &self,
        request: &RestoreBackupRequest,
    ) -> Result<RecoveryPlan, crate::error::AppError>;
    fn expand_restore(
        &self,
        plan: &RecoveryPlan,
    ) -> Result<Vec<RestoreFile>, crate::error::AppError>;
    fn validate_restore(
        &self,
        plan: &RecoveryPlan,
        files: &[RestoreFile],
    ) -> Result<(), crate::error::AppError>;
}

pub trait RestoreExecutor: Send + Sync {
    fn execute_plan(
        &self,
        plan: &RecoveryPlan,
        files: &[RestoreFile],
        dry_run: bool,
    ) -> Result<RestoreReceipt, crate::error::AppError>;
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupIntegrity {
    pub alg: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupRecord {
    pub bytes: u64,
    pub mode: u32,
    pub path: String,
    pub sensitive: bool,
    pub sha256: String,
    pub windows_acl: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSkillRequest {
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupSourceDescriptor {
    pub cloud_allowed: bool,
    pub contains_secrets: bool,
    pub cross_device_restore: bool,
    pub id: String,
    pub included_in_sync: bool,
    pub key_location: String,
    pub label: String,
    pub path: String,
    pub restore_kind: String,
    pub retention: String,
    pub scope: String,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BackupSourceEntry {
    pub backup_id: String,
    pub bytes: u64,
    pub cloud_allowed: bool,
    pub contains_secrets: bool,
    pub created_at: Option<chrono::DateTime<chrono::Utc>>,
    pub cross_device_restore: bool,
    pub included_in_sync: bool,
    pub key_location: String,
    pub label: String,
    pub path: String,
    pub restore_kind: String,
    pub retention: String,
    pub scope: String,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConfigBackupEntry {
    pub backup_id: String,
    pub mtime: Option<chrono::DateTime<chrono::Utc>>,
    pub path: String,
    pub size: u64,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConfigBackupList {
    pub backups: Vec<ConfigBackupEntry>,
    pub client: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBackupRequest {
    pub dry_run: bool,
    pub scope: BackupScope,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DataRecoveryOverview {
    pub config_backups: Vec<BackupSourceEntry>,
    pub dsh_backups: Vec<BackupSourceEntry>,
    pub generated_at: chrono::DateTime<chrono::Utc>,
    pub icloud: ICloudBackupStatus,
    pub operations: crate::receipt::OperationPage,
    pub skill_backups: Vec<BackupSourceEntry>,
    pub skill_workspace_backups: Vec<BackupSourceEntry>,
    pub skill_workspace_trash: Vec<BackupSourceEntry>,
    pub sources: Vec<BackupSourceDescriptor>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportConfigRequest {
    pub dry_run: bool,
    pub target: crate::paths::ExportConfigTarget,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportSkillRequest {
    pub destination: Option<crate::paths::PathGrantToken>,
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ICloudBackupEntry {
    pub backup_id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub has_integrity: bool,
    pub path: String,
    pub schema_version: u32,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ICloudBackupStatus {
    pub available: bool,
    pub backup_dir: String,
    pub backups: Vec<ICloudBackupEntry>,
    pub count: usize,
    pub cross_device_restore: bool,
    pub import_available: bool,
    pub key_location: String,
    pub key_state: crate::secrets::SecretState,
    pub latest_at: Option<chrono::DateTime<chrono::Utc>>,
    pub legacy_env_key_present: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportConfigRequest {
    pub dry_run: bool,
    pub source: crate::paths::ImportConfigSource,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyBackupKeyImportRequest {
    pub confirm: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListConfigBackupsRequest {
    pub client: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListSkillBackupsRequest {
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PruneICloudBackupsRequest {
    pub dry_run: bool,
    pub keep: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PruneSkillBackupsRequest {
    pub dry_run: bool,
    pub keep: Option<u32>,
    pub skill: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecoveryPlan {
    pub backup_id: String,
    pub preconditions: Vec<String>,
    pub rollback_available: bool,
    pub source_kind: String,
    pub targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreBackupRequest {
    pub backup_id: String,
    pub dry_run: bool,
    pub source_kind: BackupSourceKind,
    pub target_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreConfigBackupRequest {
    pub client: String,
    pub dry_run: bool,
    pub path: crate::paths::PathGrantToken,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RestoreReceipt {
    pub backup: Option<BackupRecord>,
    pub receipt: crate::receipt::OperationReceipt,
    pub restored: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreSkillBackupRequest {
    pub backup_id: String,
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackSkillRequest {
    pub backup_id: Option<String>,
    pub dry_run: bool,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWebdavCredentialRequest {
    pub credential: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetWebdavUrlRequest {
    pub dry_run: bool,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillBackupEntry {
    pub backup_id: String,
    pub bytes: u64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub current: bool,
    pub path: String,
    pub skills: Vec<String>,
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillBackupList {
    pub backups: Vec<SkillBackupEntry>,
    pub skill: String,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillBackupMaintenance {
    pub dry_run: bool,
    pub kept: usize,
    pub pruned: Vec<String>,
    pub receipt: Option<crate::receipt::OperationReceipt>,
    pub stats: SkillBackupStats,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SkillBackupStats {
    pub bytes: u64,
    pub count: usize,
    pub latest_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncWebdavRequest {
    pub direction: SyncDirection,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WebdavStatus {
    pub configured: bool,
    pub credential: crate::snapshot::CredentialMetadata,
    pub https_required: bool,
    pub last_synced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub pending_files: Vec<String>,
    pub url_host: Option<String>,
}

#[doc(hidden)]
pub const BACKUP_CONTRACT_TYPE_NAMES: &[&str] = &[
    "BackupIntegrity",
    "BackupRecord",
    "BackupScope",
    "BackupSkillRequest",
    "BackupSourceDescriptor",
    "BackupSourceEntry",
    "BackupSourceKind",
    "ConfigBackupEntry",
    "ConfigBackupList",
    "CreateBackupRequest",
    "DataRecoveryOverview",
    "ExportConfigRequest",
    "ExportSkillRequest",
    "ICloudBackupEntry",
    "ICloudBackupStatus",
    "ImportConfigRequest",
    "LegacyBackupKeyImportRequest",
    "ListConfigBackupsRequest",
    "ListSkillBackupsRequest",
    "PruneICloudBackupsRequest",
    "PruneSkillBackupsRequest",
    "RecoveryPlan",
    "RestoreBackupRequest",
    "RestoreConfigBackupRequest",
    "RestoreReceipt",
    "RestoreSkillBackupRequest",
    "RollbackSkillRequest",
    "SetWebdavCredentialRequest",
    "SetWebdavUrlRequest",
    "SkillBackupEntry",
    "SkillBackupList",
    "SkillBackupMaintenance",
    "SkillBackupStats",
    "SyncDirection",
    "SyncWebdavRequest",
    "WebdavStatus",
];

#[doc(hidden)]
pub fn assert_backup_contract_types_exist() {
    fn assert_type<T>() {}
    assert_type::<BackupIntegrity>();
    assert_type::<BackupRecord>();
    assert_type::<BackupScope>();
    assert_type::<BackupSkillRequest>();
    assert_type::<BackupSourceDescriptor>();
    assert_type::<BackupSourceEntry>();
    assert_type::<BackupSourceKind>();
    assert_type::<ConfigBackupEntry>();
    assert_type::<ConfigBackupList>();
    assert_type::<CreateBackupRequest>();
    assert_type::<DataRecoveryOverview>();
    assert_type::<ExportConfigRequest>();
    assert_type::<ExportSkillRequest>();
    assert_type::<ICloudBackupEntry>();
    assert_type::<ICloudBackupStatus>();
    assert_type::<ImportConfigRequest>();
    assert_type::<LegacyBackupKeyImportRequest>();
    assert_type::<ListConfigBackupsRequest>();
    assert_type::<ListSkillBackupsRequest>();
    assert_type::<PruneICloudBackupsRequest>();
    assert_type::<PruneSkillBackupsRequest>();
    assert_type::<RecoveryPlan>();
    assert_type::<RestoreBackupRequest>();
    assert_type::<RestoreConfigBackupRequest>();
    assert_type::<RestoreReceipt>();
    assert_type::<RestoreSkillBackupRequest>();
    assert_type::<RollbackSkillRequest>();
    assert_type::<SetWebdavCredentialRequest>();
    assert_type::<SetWebdavUrlRequest>();
    assert_type::<SkillBackupEntry>();
    assert_type::<SkillBackupList>();
    assert_type::<SkillBackupMaintenance>();
    assert_type::<SkillBackupStats>();
    assert_type::<SyncDirection>();
    assert_type::<SyncWebdavRequest>();
    assert_type::<WebdavStatus>();
}
