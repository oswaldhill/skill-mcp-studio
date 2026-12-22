//! Encrypted iCloud backup lifecycle for configuration and small data files.
//!
//! The backup source is always resolved through [`AppPaths`]. The encryption
//! key is always resolved through the injected [`SecretStore`] (the production
//! adapter uses the OS keychain). `SMS_BACKUP_KEY` is never used for normal
//! encryption, restore or status key selection. It can be probed as a boolean
//! import hint and read exactly once by an explicitly confirmed
//! `import_legacy_backup_key` action.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::{DateTime, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Serialize;
use sms_contracts::{
    AppError, BackupIntegrity, BackupRecord, ErrorCode, LegacyBackupKeyImportRequest,
    OperationReceipt, OperationTargetReceipt, PruneICloudBackupsRequest, ReceiptStatus,
    SecretState, Sensitivity, VerificationState,
};
pub use sms_contracts::{ICloudBackupEntry, ICloudBackupStatus};
use sms_foundation::paths::{is_link_like, AllowedRoots, AppPaths, PathPolicy, SymlinkPolicy};
use sms_foundation::{
    AtomicFileStore, AtomicWriteOptions, Clock, FileMode, FileTransaction, SecretKey, SecretStore,
    SecretValue, SystemClock, TransactionWrite,
};
use zeroize::Zeroizing;

use crate::crypto;
use crate::prepare_sensitive_transaction;

pub use crate::crypto::{
    BACKUP_KIND, BACKUP_SCHEMA_VERSION, ENCRYPTION_ALG, LEGACY_PLAINTEXT_SCHEMA,
};

pub const DEFAULT_KEEP: u32 = 1;
pub const KEYCHAIN_SERVICE: &str = "io.skillmcp.studio.cloud-backup";
pub const KEYCHAIN_ACCOUNT: &str = "default";
pub const LEGACY_KEY_ENV: &str = "SMS_BACKUP_KEY";
pub const ICLOUD_BACKUP_REL: &str =
    "Library/Mobile Documents/com~apple~CloudDocs/skill-mcp-studio/backups";
pub const WARNING_UNAUTHENTICATED_LEGACY: &str = "unauthenticated_legacy_backup";

pub const BACKUP_FILES: [&str; 6] = [
    "config.yaml",
    "data/local_overrides.yaml",
    "data/discovered_tools.yaml",
    "data/git_sources.yaml",
    "data/market_sources.yaml",
    "data/github_token",
];

const RESTORE_KEY_ORDER: [&str; 17] = [
    "config.yaml",
    "config_path",
    "data/local_overrides.yaml",
    "local_overrides.yaml",
    "local_overrides_path",
    "data/discovered_tools.yaml",
    "discovered_tools.yaml",
    "discovered_tools_path",
    "data/git_sources.yaml",
    "git_sources.yaml",
    "git_sources_path",
    "data/market_sources.yaml",
    "market_sources.yaml",
    "market_sources_path",
    "data/github_token",
    "github_token",
    "github_token_path",
];

const OPTIONAL_FILES: [&str; 2] = ["data/market_sources.yaml", "data/github_token"];
const SECRET_FILES: [&str; 2] = ["data/github_token", "github_token"];

static BACKUP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBackupName {
    pub stamp: String,
    pub timestamp: DateTime<Utc>,
    pub sequence: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LoadedBackup {
    pub kind: String,
    pub schema_version: u32,
    pub created_at: Option<String>,
    pub app_version: Option<String>,
    pub files: BTreeMap<String, String>,
    pub has_integrity: bool,
    pub warnings: Vec<String>,
}

impl std::fmt::Debug for LoadedBackup {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let file_keys: Vec<&str> = self.files.keys().map(String::as_str).collect();
        formatter
            .debug_struct("LoadedBackup")
            .field("kind", &self.kind)
            .field("schema_version", &self.schema_version)
            .field("created_at", &self.created_at)
            .field("app_version", &self.app_version)
            .field("file_keys", &file_keys)
            .field("has_integrity", &self.has_integrity)
            .field("warnings", &self.warnings)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateBackupResult {
    pub status: String,
    pub backup_id: String,
    pub path: String,
    pub files: usize,
    pub bytes: u64,
    pub pruned: usize,
    pub kept: usize,
    pub pruned_paths: Vec<String>,
    pub warnings: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneBackupResult {
    pub status: String,
    pub removed: usize,
    pub kept: usize,
    pub paths: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RestoreBackupResult {
    pub status: String,
    pub backup_id: String,
    pub path: String,
    pub files: Vec<String>,
    pub restored: Vec<String>,
    pub backups: Vec<BackupRecord>,
    pub warnings: Vec<String>,
    pub message: String,
}

pub trait LegacyBackupKeySource: Send + Sync {
    /// Boolean-only presence probe used by `get_icloud_status`.
    fn is_present(&self) -> bool;
    /// Reads the legacy value once for an explicitly confirmed import.
    fn read_once(&self) -> Result<Option<String>, AppError>;
}

#[derive(Debug, Default)]
pub struct ProcessLegacyBackupKeySource;

impl LegacyBackupKeySource for ProcessLegacyBackupKeySource {
    fn is_present(&self) -> bool {
        std::env::var_os(LEGACY_KEY_ENV).is_some()
    }

    fn read_once(&self) -> Result<Option<String>, AppError> {
        match std::env::var(LEGACY_KEY_ENV) {
            Ok(value) => Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(AppError::new(
                ErrorCode::InvalidArgument,
                "legacy backup key is not valid UTF-8",
            )),
        }
    }
}

pub fn backup_root(paths: &AppPaths) -> Result<PathBuf, AppError> {
    backup_root_for_home(paths.user_home(), cfg!(target_os = "macos"))
}

pub fn backup_root_for_home(
    user_home: &Path,
    platform_supported: bool,
) -> Result<PathBuf, AppError> {
    if !platform_supported {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "iCloud 备份仅在 macOS 可用；其他平台请导出配置到自定义路径",
        ));
    }
    Ok(user_home.join(ICLOUD_BACKUP_REL))
}

pub fn keychain_key() -> SecretKey {
    SecretKey::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
}

fn generate_backup_key() -> SecretValue {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    SecretValue::from_utf8(hex::encode(bytes))
}

fn secret_to_passphrase(value: &SecretValue) -> Result<Zeroizing<String>, AppError> {
    String::from_utf8(value.expose_secret().to_vec())
        .map(Zeroizing::new)
        .map_err(|_| AppError::new(ErrorCode::CredentialDenied, "backup key is not valid UTF-8"))
}

fn state_error(state: SecretState) -> AppError {
    match state {
        SecretState::AccessDenied => AppError::new(
            ErrorCode::CredentialDenied,
            "无法读取备份密钥（钥匙串拒绝访问）",
        ),
        SecretState::Timeout => {
            AppError::new(ErrorCode::ExecutionError, "credential backend timed out")
        }
        SecretState::BackendError => {
            AppError::new(ErrorCode::ExecutionError, "credential backend error")
        }
        SecretState::Missing => AppError::new(
            ErrorCode::CredentialDenied,
            "本机钥匙串里没有备份密钥；换机或清空钥匙串后请使用脱敏配置导出迁移",
        ),
        SecretState::Present => {
            AppError::new(ErrorCode::ExecutionError, "unexpected credential state")
        }
    }
}

fn parse_backup_stamp(stamp: &str) -> Option<(DateTime<Utc>, u64)> {
    let parts: Vec<&str> = stamp.split('-').collect();
    if parts.len() == 4
        && parts[0].len() == 8
        && parts[1].len() == 6
        && !parts[2].is_empty()
        && parts[2].len() <= 3
        && parts[3].len() >= 4
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let millis: u32 = parts[2].parse().ok()?;
        let sequence: u64 = parts[3].parse().ok()?;
        let micros = millis.checked_mul(1_000)?;
        let parsed = NaiveDateTime::parse_from_str(
            &format!("{}-{}-{micros:06}", parts[0], parts[1]),
            "%Y%m%d-%H%M%S-%f",
        )
        .ok()?;
        return Some((Utc.from_utc_datetime(&parsed), sequence));
    }
    if parts.len() == 3
        && parts[0].len() == 8
        && parts[1].len() == 6
        && parts[2].len() == 6
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let parsed = NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S-%f").ok()?;
        return Some((Utc.from_utc_datetime(&parsed), 0));
    }
    if parts.len() == 2
        && parts[0].len() == 8
        && parts[1].len() == 6
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let parsed = NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S").ok()?;
        return Some((Utc.from_utc_datetime(&parsed), 0));
    }
    None
}

pub fn parse_backup_name(name: &str) -> Option<ParsedBackupName> {
    let stamp = name.strip_prefix("backup-")?.strip_suffix(".json")?;
    let (timestamp, sequence) = parse_backup_stamp(stamp)?;
    Some(ParsedBackupName {
        stamp: stamp.to_string(),
        timestamp,
        sequence,
    })
}

fn source_paths(paths: &AppPaths) -> Vec<(&'static str, PathBuf, bool)> {
    vec![
        ("config.yaml", paths.config_path(), false),
        (
            "data/local_overrides.yaml",
            paths.local_overrides_path(),
            false,
        ),
        (
            "data/discovered_tools.yaml",
            paths.discovered_tools_path(),
            false,
        ),
        ("data/git_sources.yaml", paths.git_sources_path(), false),
        (
            "data/market_sources.yaml",
            paths.market_sources_path(),
            OPTIONAL_FILES.contains(&"data/market_sources.yaml"),
        ),
        (
            "data/github_token",
            paths.github_token_path(),
            OPTIONAL_FILES.contains(&"data/github_token"),
        ),
    ]
}

fn collect_files(paths: &AppPaths) -> Result<Vec<(String, String)>, AppError> {
    let mut files = Vec::new();
    for (key, path, optional) in source_paths(paths) {
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && optional => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    format!("备份源文件缺失或不可读：{key}"),
                ));
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read backup source {key}: {error}"),
                ));
            }
        };
        let text = String::from_utf8(bytes).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("backup source is not valid UTF-8: {key}"),
            )
        })?;
        files.push((key.to_string(), text));
    }
    Ok(files)
}

fn files_to_json_map(files: &[(String, String)]) -> serde_json::Map<String, serde_json::Value> {
    let mut map = serde_json::Map::new();
    for (key, content) in files {
        map.insert(key.clone(), serde_json::Value::String(content.clone()));
    }
    map
}

fn resolve_key_for_service(
    secrets: &dyn SecretStore,
    allow_create: bool,
) -> Result<SecretValue, AppError> {
    let key = keychain_key();
    match secrets.state(&key) {
        SecretState::Present => secrets.get(&key)?.ok_or_else(|| {
            AppError::new(
                ErrorCode::ExecutionError,
                "credential backend returned no value for a present key",
            )
        }),
        SecretState::Missing if allow_create => {
            let generated = generate_backup_key();
            secrets.set(&key, generated.clone())?;
            Ok(generated)
        }
        state => Err(state_error(state)),
    }
}

#[derive(Clone)]
pub struct CloudBackupService {
    paths: AppPaths,
    backup_dir: PathBuf,
    platform_supported: bool,
    secrets: Arc<dyn SecretStore>,
    legacy_key: Arc<dyn LegacyBackupKeySource>,
    clock: Arc<dyn Clock>,
    app_version: String,
    sequence: Arc<AtomicU64>,
}

impl CloudBackupService {
    pub fn new(paths: AppPaths, secrets: Arc<dyn SecretStore>) -> Self {
        let platform_supported = cfg!(target_os = "macos");
        let backup_dir = if platform_supported {
            backup_root(&paths).unwrap_or_default()
        } else {
            PathBuf::new()
        };
        Self::with_backup_dir(paths, backup_dir, secrets, platform_supported)
    }

    pub fn with_backup_dir(
        paths: AppPaths,
        backup_dir: impl Into<PathBuf>,
        secrets: Arc<dyn SecretStore>,
        platform_supported: bool,
    ) -> Self {
        Self {
            paths,
            backup_dir: backup_dir.into(),
            platform_supported,
            secrets,
            legacy_key: Arc::new(ProcessLegacyBackupKeySource),
            clock: Arc::new(SystemClock),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            sequence: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn with_legacy_key_source(mut self, source: Arc<dyn LegacyBackupKeySource>) -> Self {
        self.legacy_key = source;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_app_version(mut self, app_version: impl Into<String>) -> Self {
        self.app_version = app_version.into();
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn backup_dir(&self) -> Result<&Path, AppError> {
        if !self.platform_supported {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "iCloud 备份仅在 macOS 可用",
            ));
        }
        Ok(&self.backup_dir)
    }

    pub fn key_state(&self) -> SecretState {
        self.secrets.state(&keychain_key())
    }

    pub fn resolve_key(&self, allow_create: bool) -> Result<SecretValue, AppError> {
        resolve_key_for_service(self.secrets.as_ref(), allow_create)
    }

    pub fn status(&self) -> ICloudBackupStatus {
        let key_state = self.key_state();
        let legacy_env_key_present = if key_state == SecretState::Missing {
            self.legacy_key.is_present()
        } else {
            false
        };
        let entries = if self.platform_supported {
            self.list_backups().unwrap_or_default()
        } else {
            Vec::new()
        };
        let latest_at = entries.first().map(|entry| entry.created_at);
        ICloudBackupStatus {
            available: self.platform_supported,
            backup_dir: if self.platform_supported {
                self.backup_dir.to_string_lossy().into_owned()
            } else {
                String::new()
            },
            count: entries.len(),
            backups: entries,
            cross_device_restore: false,
            import_available: key_state == SecretState::Missing && legacy_env_key_present,
            key_location: "local_os_keychain".to_string(),
            key_state,
            latest_at,
            legacy_env_key_present,
        }
    }

    pub fn backup_status(&self) -> ICloudBackupStatus {
        self.status()
    }

    pub fn list_backups(&self) -> Result<Vec<ICloudBackupEntry>, AppError> {
        let dir = self.backup_dir()?;
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut listed: Vec<(DateTime<Utc>, u64, String, ICloudBackupEntry)> = Vec::new();
        let entries = fs::read_dir(dir).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot list iCloud backups: {error}"),
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect iCloud backup entry: {error}"),
                )
            })?;
            let name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(_) => continue,
            };
            let Some(parsed) = parse_backup_name(&name) else {
                continue;
            };
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if is_link_like(&metadata) || !metadata.is_file() {
                continue;
            }
            let (schema_version, has_integrity) = read_envelope_metadata(&entry.path());
            let created_at = parsed.timestamp;
            let full = entry.path();
            let item = ICloudBackupEntry {
                backup_id: name.clone(),
                created_at,
                has_integrity,
                path: full.to_string_lossy().into_owned(),
                schema_version,
                size: metadata.len(),
            };
            listed.push((parsed.timestamp, parsed.sequence, name, item));
        }
        listed.sort_by(|left, right| (right.0, right.1, &right.2).cmp(&(left.0, left.1, &left.2)));
        Ok(listed.into_iter().map(|(_, _, _, item)| item).collect())
    }

    pub fn create_backup(&self, dry_run: bool) -> Result<CreateBackupResult, AppError> {
        self.create_backup_with_keep(dry_run, None)
    }

    pub fn create_backup_with_keep(
        &self,
        dry_run: bool,
        keep: Option<u32>,
    ) -> Result<CreateBackupResult, AppError> {
        let dir = self.backup_dir()?;
        let keep = keep.unwrap_or(DEFAULT_KEEP);
        if keep < 1 {
            return Err(AppError::new(ErrorCode::InvalidArgument, "keep 必须 >= 1"));
        }
        let files = collect_files(&self.paths)?;
        let now = self.clock.now();
        let created_at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
        let inner = serde_json::json!({
            "kind": BACKUP_KIND,
            "schema_version": BACKUP_SCHEMA_VERSION,
            "created_at": created_at,
            "app_version": self.app_version,
            "files": files_to_json_map(&files),
        });
        let plaintext = serde_json::to_string_pretty(&inner).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize backup payload: {error}"),
            )
        })?;

        let passphrase = match self.key_state() {
            SecretState::Present => secret_to_passphrase(&self.resolve_key(false)?)?,
            SecretState::Missing if dry_run => {
                let ephemeral = generate_backup_key();
                secret_to_passphrase(&ephemeral)?
            }
            state if dry_run => return Err(state_error(state)),
            _ => secret_to_passphrase(&self.resolve_key(true)?)?,
        };

        let payload = crypto::encrypt_bytes(plaintext.as_bytes(), passphrase.as_str())?;
        let integrity = crypto::compute_integrity(
            BACKUP_KIND,
            BACKUP_SCHEMA_VERSION,
            ENCRYPTION_ALG,
            &payload,
            passphrase.as_str(),
        )?;
        let envelope = BackupEnvelope {
            kind: BACKUP_KIND,
            schema_version: BACKUP_SCHEMA_VERSION,
            encoding: ENCRYPTION_ALG,
            payload: &payload,
            integrity,
        };
        let rendered = serde_json::to_string_pretty(&envelope).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize backup envelope: {error}"),
            )
        })? + "\n";

        let backup_id = self.next_backup_id(now)?;
        let path = dir.join(&backup_id);
        let bytes = rendered.len() as u64;
        if dry_run {
            let existing = self.list_backups()?;
            let existing_count = existing.len();
            let victims: Vec<ICloudBackupEntry> = existing
                .into_iter()
                .skip((keep as usize).saturating_sub(1))
                .collect();
            let pruned = victims.len();
            let kept = existing_count + 1 - pruned;
            let pruned_paths = victims.into_iter().map(|item| item.path).collect();
            return Ok(CreateBackupResult {
                status: "dry-run".to_string(),
                backup_id,
                path: path.to_string_lossy().into_owned(),
                files: files.len(),
                bytes,
                pruned,
                kept,
                pruned_paths,
                warnings: Vec::new(),
                message: format!(
                    "[dry-run] will back up {} files to {}",
                    files.len(),
                    path.display()
                ),
            });
        }

        fs::create_dir_all(dir).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create iCloud backup directory: {error}"),
            )
        })?;
        AtomicFileStore::always().atomic_write_with_options(
            &path,
            rendered.as_bytes(),
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;

        let mut warnings = Vec::new();
        let mut pruned = 0_usize;
        let mut pruned_paths = Vec::new();
        let kept;
        match self.prune_backups(keep, false) {
            Ok(result) => {
                pruned = result.removed;
                kept = result.kept;
                pruned_paths = result.paths;
            }
            Err(error) => {
                warnings.push(format!("旧备份清理失败：{error}"));
                kept = self.list_backups().map(|items| items.len()).unwrap_or(0);
            }
        }

        Ok(CreateBackupResult {
            status: "ok".to_string(),
            backup_id,
            path: path.to_string_lossy().into_owned(),
            files: files.len(),
            bytes,
            pruned,
            kept,
            pruned_paths,
            warnings,
            message: "已创建加密 iCloud 备份；密钥仅存于本机系统钥匙串。".to_string(),
        })
    }

    pub fn prune_backups(&self, keep: u32, dry_run: bool) -> Result<PruneBackupResult, AppError> {
        if keep < 1 {
            return Err(AppError::new(ErrorCode::InvalidArgument, "keep 必须 >= 1"));
        }
        let items = self.list_backups()?;
        let total = items.len();
        let victims: Vec<ICloudBackupEntry> = items.into_iter().skip(keep as usize).collect();
        if dry_run {
            let victim_count = victims.len();
            let paths: Vec<String> = victims.into_iter().map(|item| item.path).collect();
            return Ok(PruneBackupResult {
                status: "dry-run".to_string(),
                removed: victim_count,
                kept: total - victim_count,
                paths,
                message: format!("[dry-run] will remove {victim_count} old iCloud backups"),
            });
        }
        let mut removed_paths = Vec::new();
        for victim in victims {
            let path = PathBuf::from(&victim.path);
            if sms_foundation::permissions::remove_file_if_exists(&path)? {
                removed_paths.push(victim.path);
            }
        }
        let removed = removed_paths.len();
        Ok(PruneBackupResult {
            status: "ok".to_string(),
            removed,
            kept: total - removed,
            paths: removed_paths,
            message: format!("已删除 {removed} 份旧 iCloud 备份"),
        })
    }

    pub fn prune(
        &self,
        request: &PruneICloudBackupsRequest,
    ) -> Result<PruneBackupResult, AppError> {
        self.prune_backups(request.keep.unwrap_or(DEFAULT_KEEP), request.dry_run)
    }

    pub fn load_backup_path(&self, path: &Path) -> Result<LoadedBackup, AppError> {
        let metadata = fs::symlink_metadata(path).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup file is missing or unreadable: {error}"),
            )
        })?;
        if is_link_like(&metadata) || !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "backup must be a regular file",
            ));
        }
        let bytes = fs::read(path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read backup file: {error}"),
            )
        })?;
        let document = String::from_utf8(bytes).map_err(|_| {
            AppError::new(ErrorCode::InvalidArgument, "backup file is not valid UTF-8")
        })?;
        let header: serde_json::Value = serde_json::from_str(&document).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup file is not valid JSON: {error}"),
            )
        })?;
        let needs_key = header.as_object().is_some_and(|object| {
            object.get("integrity").is_some()
                || object
                    .get("schema_version")
                    .and_then(serde_json::Value::as_u64)
                    == Some(u64::from(BACKUP_SCHEMA_VERSION))
        });
        let passphrase = if needs_key {
            Some(secret_to_passphrase(&self.resolve_key(false)?)?)
        } else {
            None
        };
        load_backup_document(&document, passphrase.as_ref().map(|value| value.as_str()))
    }

    pub fn load_backup(&self, backup_id: &str) -> Result<LoadedBackup, AppError> {
        let dir = self.backup_dir()?;
        let path = validate_backup_id(dir, backup_id)?;
        self.load_backup_path(&path)
    }

    pub fn restore_backup(
        &self,
        backup_id: &str,
        dry_run: bool,
    ) -> Result<RestoreBackupResult, AppError> {
        let dir = self.backup_dir()?;
        let path = validate_backup_id(dir, backup_id)?;
        let loaded = self.load_backup_path(&path)?;
        let targets = resolve_targets(&self.paths, &loaded.files)?;
        validate_restore_contents(&targets)?;

        if dry_run {
            return Ok(RestoreBackupResult {
                status: "dry-run".to_string(),
                backup_id: backup_id.to_string(),
                path: path.to_string_lossy().into_owned(),
                files: targets
                    .iter()
                    .map(|target| target.logical.clone())
                    .collect(),
                restored: Vec::new(),
                backups: Vec::new(),
                warnings: loaded.warnings,
                message: format!("[dry-run] will restore {} files", targets.len()),
            });
        }

        for target in &targets {
            if let Some(parent) = target.path.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot create restore directory: {error}"),
                    )
                })?;
            }
        }
        let policy = restore_policy(&targets);
        for target in &targets {
            policy.validate(&target.path)?;
        }

        let writes: Vec<TransactionWrite> = targets
            .iter()
            .map(|target| TransactionWrite {
                target: target.path.clone(),
                bytes: target.content.as_bytes().to_vec(),
                mode: if target.secret {
                    FileMode::Secret0600
                } else {
                    FileMode::Preserve
                },
            })
            .collect();
        let transaction = FileTransaction::new(self.paths.transaction_log_dir());
        let prepared = prepare_sensitive_transaction(&transaction, &writes)?;
        let receipts = prepared.commit(&transaction)?;

        for (target, write) in targets.iter().zip(writes.iter()) {
            let actual = fs::read(&target.path).map_err(|error| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!("cannot verify restored file: {error}"),
                )
            })?;
            if actual != write.bytes {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!(
                        "restored file does not match backup: {}",
                        target.path.display()
                    ),
                ));
            }
        }

        let backups = receipts
            .into_iter()
            .filter_map(|receipt| receipt.backup)
            .map(|mut record| {
                record.sensitive = true;
                record.mode = 0o600;
                record.windows_acl =
                    cfg!(windows).then(|| "protected-current-user-dacl".to_string());
                record
            })
            .collect();
        Ok(RestoreBackupResult {
            status: "ok".to_string(),
            backup_id: backup_id.to_string(),
            path: path.to_string_lossy().into_owned(),
            files: targets
                .iter()
                .map(|target| target.logical.clone())
                .collect(),
            restored: targets
                .iter()
                .map(|target| target.path.to_string_lossy().into_owned())
                .collect(),
            backups,
            warnings: loaded.warnings,
            message: "已从加密 iCloud 备份恢复；失败路径通过事务完整回滚。".to_string(),
        })
    }

    pub fn import_legacy_backup_key(
        &self,
        request: &LegacyBackupKeyImportRequest,
    ) -> Result<OperationReceipt, AppError> {
        let key = keychain_key();
        let key_state = self.secrets.state(&key);
        if request.dry_run {
            if matches!(
                key_state,
                SecretState::AccessDenied | SecretState::Timeout | SecretState::BackendError
            ) {
                return Err(state_error(key_state));
            }
            return Ok(self.import_receipt(
                false,
                ReceiptStatus::Planned,
                VerificationState::Skipped,
            ));
        }
        if !request.confirm {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "explicit confirmation is required to import the legacy backup key",
            ));
        }
        if matches!(
            key_state,
            SecretState::AccessDenied | SecretState::Timeout | SecretState::BackendError
        ) {
            return Err(state_error(key_state));
        }
        let legacy = self.legacy_key.read_once()?.map(Zeroizing::new);

        if key_state == SecretState::Present {
            let current = secret_to_passphrase(&self.resolve_key(false)?)?;
            return match legacy {
                Some(legacy_key) if legacy_key.as_str() == current.as_str() => Ok(self
                    .import_receipt(false, ReceiptStatus::Unchanged, VerificationState::Verified)),
                Some(_) => Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "keychain already contains a different backup key; refusing to overwrite",
                )),
                None => Err(AppError::new(
                    ErrorCode::CredentialDenied,
                    "legacy backup key is not present",
                )),
            };
        }
        if key_state != SecretState::Missing {
            return Err(state_error(key_state));
        }
        let Some(legacy_key) = legacy else {
            return Err(AppError::new(
                ErrorCode::CredentialDenied,
                "legacy backup key is not present",
            ));
        };
        if legacy_key.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "legacy backup key is empty",
            ));
        }
        self.validate_legacy_key_sample(legacy_key.as_str())?;
        self.secrets.set(
            &key,
            SecretValue::from_utf8(legacy_key.as_str().to_string()),
        )?;
        Ok(self.import_receipt(true, ReceiptStatus::Succeeded, VerificationState::Verified))
    }

    fn validate_legacy_key_sample(&self, legacy_key: &str) -> Result<(), AppError> {
        if !self.platform_supported || !self.backup_dir.is_dir() {
            return Ok(());
        }
        let items = self.list_backups()?;
        let mut checked = 0_usize;
        for item in items {
            if item.schema_version != BACKUP_SCHEMA_VERSION {
                continue;
            }
            checked += 1;
            let path = PathBuf::from(&item.path);
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(document) = String::from_utf8(bytes) else {
                continue;
            };
            if load_backup_document(&document, Some(legacy_key)).is_ok() {
                return Ok(());
            }
        }
        if checked == 0 {
            return Ok(());
        }
        Err(AppError::new(
            ErrorCode::CredentialDenied,
            "legacy backup key cannot decrypt any existing backup",
        ))
    }

    fn next_backup_id(&self, now: DateTime<Utc>) -> Result<String, AppError> {
        let stamp = now.format("%Y%m%d-%H%M%S-%3f").to_string();
        let mut attempt = 0_u64;
        loop {
            let sequence = self.sequence.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            let global_sequence = BACKUP_SEQUENCE.fetch_add(1, Ordering::SeqCst);
            let rendered_sequence = sequence.max(global_sequence + 1);
            let name = format!("backup-{stamp}-{rendered_sequence:04}.json");
            if !self.backup_dir.join(&name).exists() {
                return Ok(name);
            }
            attempt += 1;
            if attempt > 10_000 {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot allocate a unique backup name",
                ));
            }
        }
    }

    fn import_receipt(
        &self,
        changed: bool,
        status: ReceiptStatus,
        verification: VerificationState,
    ) -> OperationReceipt {
        let target = "keychain:io.skillmcp.studio.cloud-backup/default".to_string();
        let item = OperationTargetReceipt {
            backup: None,
            changed,
            error: None,
            recovery: None,
            status,
            target: target.clone(),
            verification,
        };
        OperationReceipt {
            action: "import_legacy_backup_key".to_string(),
            backup: None,
            changed: if changed {
                vec![target.clone()]
            } else {
                Vec::new()
            },
            id: uuid::Uuid::new_v4().to_string(),
            items: vec![item],
            occurred_at: self.clock.now(),
            recovery: None,
            sensitivity: Sensitivity::Secret,
            status,
            targets: vec![target],
            verification,
        }
    }
}

#[derive(Debug, Serialize)]
struct BackupEnvelope<'a> {
    kind: &'a str,
    schema_version: u32,
    encoding: &'a str,
    payload: &'a str,
    integrity: BackupIntegrity,
}

#[derive(Debug)]
struct ResolvedTarget {
    logical: String,
    path: PathBuf,
    content: String,
    secret: bool,
}

fn read_envelope_metadata(path: &Path) -> (u32, bool) {
    let Ok(bytes) = fs::read(path) else {
        return (0, false);
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (0, false);
    };
    let schema_version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let has_integrity = value
        .get("integrity")
        .is_some_and(|integrity| integrity.is_object());
    (schema_version, has_integrity)
}

fn integrity_field_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::IntegrityMismatch, message)
}

fn document_schema_version(document: &str) -> Result<u32, AppError> {
    let value: serde_json::Value = serde_json::from_str(document).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("backup file is not valid JSON: {error}"),
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "backup file root must be a JSON object",
        )
    })?;
    let kind = object
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "backup file is missing kind"))?;
    if kind != BACKUP_KIND {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "不是 skill-mcp-studio 的 iCloud 备份文件（kind 不符）",
        ));
    }
    let version = object
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                "backup file has unsupported schema_version",
            )
        })?;
    if version != BACKUP_SCHEMA_VERSION && version != LEGACY_PLAINTEXT_SCHEMA {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("不支持的备份 schema_version：{version:?}"),
        ));
    }
    Ok(version)
}

pub fn load_backup_document(
    document: &str,
    passphrase: Option<&str>,
) -> Result<LoadedBackup, AppError> {
    let value: serde_json::Value = serde_json::from_str(document).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("backup file is not valid JSON: {error}"),
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "backup file root must be a JSON object",
        )
    })?;
    let integrity_present = object.contains_key("integrity");
    if integrity_present {
        let passphrase = passphrase.ok_or_else(|| {
            AppError::new(
                ErrorCode::CredentialDenied,
                "本机钥匙串里没有备份密钥，这份备份无法解密",
            )
        })?;
        let kind = object
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| integrity_field_error("backup kind is missing or malformed"))?;
        let schema_version = object
            .get("schema_version")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| {
                integrity_field_error("backup schema_version is missing or malformed")
            })?;
        let encoding = object
            .get("encoding")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| integrity_field_error("backup encoding is missing or malformed"))?;
        let payload = object
            .get("payload")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| integrity_field_error("backup payload is missing or malformed"))?;
        let integrity: BackupIntegrity = serde_json::from_value(object["integrity"].clone())
            .map_err(|_| integrity_field_error("backup integrity field is malformed"))?;
        crypto::verify_integrity(
            kind,
            schema_version,
            encoding,
            payload,
            passphrase,
            &integrity,
        )?;
    }
    let schema_version = document_schema_version(document)?;
    let mut warnings = Vec::new();
    let has_integrity = integrity_present;
    let inner: serde_json::Value = match schema_version {
        LEGACY_PLAINTEXT_SCHEMA => {
            if !integrity_present {
                warnings.push(WARNING_UNAUTHENTICATED_LEGACY.to_string());
            }
            value
        }
        BACKUP_SCHEMA_VERSION => {
            let encoding = object
                .get("encoding")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "backup file is missing encoding",
                    )
                })?;
            if encoding != ENCRYPTION_ALG {
                return Err(AppError::new(
                    ErrorCode::UnsupportedFormat,
                    format!("不支持的备份编码：{encoding:?}"),
                ));
            }
            let payload = object
                .get("payload")
                .and_then(serde_json::Value::as_str)
                .filter(|payload| !payload.trim().is_empty())
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "备份文件缺少加密内容（payload 为空）",
                    )
                })?;
            let passphrase = passphrase.ok_or_else(|| {
                AppError::new(
                    ErrorCode::CredentialDenied,
                    "本机钥匙串里没有备份密钥，这份备份无法解密",
                )
            })?;
            if !integrity_present {
                warnings.push(WARNING_UNAUTHENTICATED_LEGACY.to_string());
            }
            let plaintext = crypto::decrypt_bytes(payload, passphrase)?;
            let plaintext = String::from_utf8(plaintext).map_err(|_| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "decrypted backup payload is not valid UTF-8",
                )
            })?;
            serde_json::from_str(&plaintext).map_err(|error| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("decrypted backup payload is not valid JSON: {error}"),
                )
            })?
        }
        _ => unreachable!("schema_version validated above"),
    };

    let inner_object = inner.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "backup payload root must be a JSON object",
        )
    })?;
    if let Some(kind) = inner_object.get("kind").and_then(serde_json::Value::as_str) {
        if kind != BACKUP_KIND {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "backup payload kind does not match",
            ));
        }
    }
    if let Some(inner_version) = inner_object
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
    {
        if inner_version != 1 && inner_version != 2 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "backup payload schema_version is unsupported",
            ));
        }
    }
    let files_value = inner_object
        .get("files")
        .and_then(serde_json::Value::as_object)
        .filter(|files| !files.is_empty())
        .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "备份文件里没有可恢复的文件"))?;
    let mut files = BTreeMap::new();
    for (key, value) in files_value {
        let content = value.as_str().ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup file content must be a string: {key}"),
            )
        })?;
        files.insert(key.clone(), content.to_string());
    }
    Ok(LoadedBackup {
        kind: BACKUP_KIND.to_string(),
        schema_version,
        created_at: inner_object
            .get("created_at")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        app_version: inner_object
            .get("app_version")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        files,
        has_integrity,
        warnings,
    })
}

fn validate_backup_id(dir: &Path, backup_id: &str) -> Result<PathBuf, AppError> {
    if backup_id.is_empty()
        || backup_id.contains('/')
        || backup_id.contains('\\')
        || backup_id.contains("..")
        || !backup_id.starts_with("backup-")
        || !backup_id.ends_with(".json")
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "invalid backup id",
        ));
    }
    Ok(dir.join(backup_id))
}

fn map_backup_key(paths: &AppPaths, key: &str) -> Option<(PathBuf, bool)> {
    match key {
        "config.yaml" | "config_path" => Some((paths.config_path(), false)),
        "data/local_overrides.yaml" | "local_overrides.yaml" | "local_overrides_path" => {
            Some((paths.local_overrides_path(), false))
        }
        "data/discovered_tools.yaml" | "discovered_tools.yaml" | "discovered_tools_path" => {
            Some((paths.discovered_tools_path(), false))
        }
        "data/git_sources.yaml" | "git_sources.yaml" | "git_sources_path" => {
            Some((paths.git_sources_path(), false))
        }
        "data/market_sources.yaml" | "market_sources.yaml" | "market_sources_path" => {
            Some((paths.market_sources_path(), false))
        }
        "data/github_token" | "github_token" | "github_token_path" => {
            Some((paths.github_token_path(), true))
        }
        _ => None,
    }
}

fn resolve_targets(
    paths: &AppPaths,
    files: &BTreeMap<String, String>,
) -> Result<Vec<ResolvedTarget>, AppError> {
    let mut targets = Vec::with_capacity(files.len());
    let mut seen_paths = BTreeSet::new();
    for (logical, content) in files {
        let (path, secret) = map_backup_key(paths, logical).ok_or_else(|| {
            AppError::new(
                ErrorCode::BlockedPolicy,
                format!("备份里含白名单之外的文件：{logical}"),
            )
        })?;
        if !seen_paths.insert(path.clone()) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup contains duplicate target mapping for {logical}"),
            ));
        }
        targets.push(ResolvedTarget {
            logical: logical.clone(),
            path,
            content: content.clone(),
            secret: secret || SECRET_FILES.contains(&logical.as_str()),
        });
    }
    targets.sort_by_key(|target| {
        RESTORE_KEY_ORDER
            .iter()
            .position(|candidate| target.logical.as_str() == *candidate)
            .unwrap_or(usize::MAX)
    });
    Ok(targets)
}

fn validate_restore_contents(targets: &[ResolvedTarget]) -> Result<(), AppError> {
    for target in targets {
        if target.content.contains('\0') {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup file contains NUL bytes: {}", target.logical),
            ));
        }
        if target.secret && target.content.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup secret file is empty: {}", target.logical),
            ));
        }
        if matches!(target.logical.as_str(), "config.yaml" | "config_path")
            && target.content.trim().is_empty()
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "backup configuration file is empty",
            ));
        }
    }
    Ok(())
}

fn restore_policy(targets: &[ResolvedTarget]) -> PathPolicy {
    let mut roots = BTreeSet::new();
    for target in targets {
        if let Some(parent) = target.path.parent() {
            roots.insert(parent.to_path_buf());
        }
    }
    PathPolicy::new(AllowedRoots::new(roots), SymlinkPolicy::RejectSymlink)
}

pub fn verify_backup_name_sort_order(left: &str, right: &str) -> std::cmp::Ordering {
    let left_key = parse_backup_name(left);
    let right_key = parse_backup_name(right);
    match (left_key, right_key) {
        (Some(left), Some(right)) => (left.timestamp, left.sequence, left.stamp).cmp(&(
            right.timestamp,
            right.sequence,
            right.stamp,
        )),
        _ => left.cmp(right),
    }
}

pub fn create_backup(
    service: &CloudBackupService,
    dry_run: bool,
) -> Result<CreateBackupResult, AppError> {
    service.create_backup(dry_run)
}

pub fn list_backups(service: &CloudBackupService) -> Result<Vec<ICloudBackupEntry>, AppError> {
    service.list_backups()
}

pub fn restore_backup(
    service: &CloudBackupService,
    backup_id: &str,
    dry_run: bool,
) -> Result<RestoreBackupResult, AppError> {
    service.restore_backup(backup_id, dry_run)
}

pub fn prune_backups(
    service: &CloudBackupService,
    keep: u32,
    dry_run: bool,
) -> Result<PruneBackupResult, AppError> {
    service.prune_backups(keep, dry_run)
}

pub fn backup_status(service: &CloudBackupService) -> ICloudBackupStatus {
    service.status()
}
