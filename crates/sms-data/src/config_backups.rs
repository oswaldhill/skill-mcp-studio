//! Client configuration backup discovery and restore.
//!
//! Every restored or imported client configuration is first backed up with
//! owner-only permissions (0600 on Unix, current-user-only DACL on Windows).
//! Restore validates the backup text before touching the live file and uses
//! `FileTransaction` so a failed write rolls back the current configuration.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDateTime, Utc};
use sms_contracts::{AppError, BackupRecord, ConfigBackupEntry, ConfigBackupList, ErrorCode};
use sms_foundation::paths::{is_link_like, AllowedRoots, PathPolicy, SymlinkPolicy};
use sms_foundation::{sha256_bytes, AtomicFileStore, FileMode, FileTransaction, TransactionWrite};

use crate::prepare_sensitive_transaction;

const BACKUP_MARKER: &str = ".bak-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigFormat {
    Json,
    Jsonc,
    Yaml,
    Toml,
    CordisYaml,
    PlainText,
}

impl ConfigFormat {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "json" | "reasonix" => Some(Self::Json),
            "jsonc" | "json5" => Some(Self::Jsonc),
            "yaml" | "yml" => Some(Self::Yaml),
            "toml" | "reasonix_toml" | "reasonix-toml" => Some(Self::Toml),
            "cordis_yaml" | "cordis-yaml" | "cordis" => Some(Self::CordisYaml),
            "text" | "plain" | "plaintext" => Some(Self::PlainText),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigRestoreResult {
    pub status: String,
    pub client: String,
    pub path: String,
    pub backup_id: String,
    pub backup: Option<BackupRecord>,
    pub restored_sha256: String,
    pub dry_run: bool,
    pub message: String,
}

fn invalid_config(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message)
}

fn strip_json_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if in_string {
            output.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if byte == b'"' {
            in_string = true;
            output.push(b'"');
            index += 1;
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
            output.push(b' ');
            output.push(b' ');
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' && bytes[index] != b'\r' {
                output.push(b' ');
                index += 1;
            }
            continue;
        }
        if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            output.push(b' ');
            output.push(b' ');
            index += 2;
            while index < bytes.len() {
                if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    output.push(b' ');
                    output.push(b' ');
                    index += 2;
                    break;
                }
                output.push(if matches!(bytes[index], b'\n' | b'\r') {
                    bytes[index]
                } else {
                    b' '
                });
                index += 1;
            }
            continue;
        }
        output.push(byte);
        index += 1;
    }
    String::from_utf8(output).expect("JSONC comment masking preserves UTF-8")
}

pub fn validate_config_text(format: ConfigFormat, content: &str) -> Result<(), AppError> {
    if content.trim().is_empty() {
        return Err(invalid_config("config content is empty"));
    }
    match format {
        ConfigFormat::Json => {
            let value: serde_json::Value = serde_json::from_str(content)
                .map_err(|error| invalid_config(format!("config is not valid JSON: {error}")))?;
            if !value.is_object() {
                return Err(invalid_config("JSON config root must be an object"));
            }
        }
        ConfigFormat::Jsonc => {
            let stripped = strip_json_comments(content);
            let value: serde_json::Value = serde_json::from_str(&stripped)
                .map_err(|error| invalid_config(format!("config is not valid JSONC: {error}")))?;
            if !value.is_object() {
                return Err(invalid_config("JSONC config root must be an object"));
            }
        }
        ConfigFormat::Yaml => {
            let docs = yaml_rust2::YamlLoader::load_from_str(content)
                .map_err(|error| invalid_config(format!("config is not valid YAML: {error}")))?;
            if docs.len() != 1 {
                return Err(invalid_config(
                    "YAML config must contain exactly one document",
                ));
            }
        }
        ConfigFormat::Toml => {
            toml::from_str::<toml::Value>(content)
                .map_err(|error| invalid_config(format!("config is not valid TOML: {error}")))?;
        }
        ConfigFormat::CordisYaml => validate_cordis_yaml(content)?,
        ConfigFormat::PlainText => {}
    }
    Ok(())
}

fn validate_cordis_yaml(content: &str) -> Result<(), AppError> {
    if let Ok(docs) = yaml_rust2::YamlLoader::load_from_str(content) {
        if docs.len() == 1 {
            return Ok(());
        }
    }
    // yaml-rust2 does not understand Cordis' `!!js` tag. Strip only that tag
    // and re-parse so malformed brackets/quotes are still rejected.
    let sanitized = content.replace("!!js", "");
    let docs = yaml_rust2::YamlLoader::load_from_str(&sanitized)
        .map_err(|error| invalid_config(format!("config is not valid Cordis YAML: {error}")))?;
    if docs.len() != 1 {
        return Err(invalid_config(
            "Cordis YAML config must contain exactly one document",
        ));
    }
    Ok(())
}

fn parse_suffix_sort_key(suffix: &str) -> (i64, u64, String) {
    if let Some((timestamp, sequence)) = parse_hyphen_suffix(suffix) {
        return (timestamp, sequence, suffix.to_string());
    }
    if let Some((timestamp, suffix_uuid)) = suffix.split_once('Z') {
        let stamp = format!("{timestamp}Z");
        if let Ok(parsed) = DateTime::parse_from_rfc3339(&stamp) {
            return (parsed.timestamp(), 0, suffix_uuid.to_string());
        }
        if let Ok(parsed) = NaiveDateTime::parse_from_str(timestamp, "%Y%m%dT%H%M%S%.f") {
            return (parsed.and_utc().timestamp(), 0, suffix_uuid.to_string());
        }
    }
    (0, 0, suffix.to_string())
}

fn parse_hyphen_suffix(suffix: &str) -> Option<(i64, u64)> {
    let parts: Vec<&str> = suffix.split('-').collect();
    if parts.len() == 4
        && parts[0].len() == 8
        && parts[1].len() == 6
        && !parts[2].is_empty()
        && (parts[2].len() <= 3 || parts[2].len() == 6)
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let fraction: u32 = parts[2].parse().ok()?;
        let micros = if parts[2].len() == 6 {
            fraction
        } else {
            fraction.checked_mul(1_000)?
        };
        let sequence: u64 = parts[3].parse().ok()?;
        let parsed = NaiveDateTime::parse_from_str(
            &format!("{}-{}-{:06}", parts[0], parts[1], micros),
            "%Y%m%d-%H%M%S-%f",
        )
        .ok()?;
        return Some((parsed.and_utc().timestamp(), sequence));
    }
    if parts.len() == 3
        && parts[0].len() == 8
        && parts[1].len() == 6
        && parts[2].len() == 6
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let parsed = NaiveDateTime::parse_from_str(suffix, "%Y%m%d-%H%M%S-%f").ok()?;
        return Some((parsed.and_utc().timestamp(), 0));
    }
    if parts.len() == 2
        && parts[0].len() == 8
        && parts[1].len() == 6
        && parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        let parsed = NaiveDateTime::parse_from_str(suffix, "%Y%m%d-%H%M%S").ok()?;
        return Some((parsed.and_utc().timestamp(), 0));
    }
    None
}

fn backup_prefix(config_path: &Path) -> Option<(PathBuf, String)> {
    let parent = config_path.parent()?.to_path_buf();
    let name = config_path.file_name()?.to_str()?.to_string();
    Some((parent, format!("{name}{BACKUP_MARKER}")))
}

pub fn list_config_backups(
    config_path: &Path,
    format: ConfigFormat,
) -> Result<Vec<ConfigBackupEntry>, AppError> {
    let Some((directory, prefix)) = backup_prefix(config_path) else {
        return Ok(Vec::new());
    };
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    let read_dir = fs::read_dir(&directory).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot list config backups: {error}"),
        )
    })?;
    for entry in read_dir {
        let entry = entry.map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect config backup entry: {error}"),
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(&prefix) {
            continue;
        }
        let path = entry.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        if is_link_like(&metadata) || !metadata.is_file() {
            continue;
        }
        let content = fs::read_to_string(&path).unwrap_or_default();
        let verified = validate_config_text(format, &content).is_ok();
        let mtime = metadata.modified().ok().map(DateTime::<Utc>::from);
        let suffix = name.strip_prefix(&prefix).unwrap_or(&name).to_string();
        entries.push((
            parse_suffix_sort_key(&suffix),
            ConfigBackupEntry {
                backup_id: name,
                path: path.to_string_lossy().into_owned(),
                mtime,
                size: metadata.len(),
                verified,
            },
        ));
    }
    entries.sort_by(|left, right| {
        (right.0 .0, right.0 .1, &right.0 .2, &right.1.backup_id).cmp(&(
            left.0 .0,
            left.0 .1,
            &left.0 .2,
            &left.1.backup_id,
        ))
    });
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

pub fn list_config_backups_for_client(
    client: &str,
    config_path: &Path,
    format: ConfigFormat,
) -> Result<ConfigBackupList, AppError> {
    Ok(ConfigBackupList {
        backups: list_config_backups(config_path, format)?,
        client: client.to_string(),
    })
}

pub fn create_config_backup(
    config_path: &Path,
    format: ConfigFormat,
) -> Result<ConfigBackupEntry, AppError> {
    let metadata = fs::symlink_metadata(config_path).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("config file is missing or unreadable: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "config backup requires a regular configuration file",
        ));
    }
    let content = fs::read_to_string(config_path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read config file: {error}"),
        )
    })?;
    validate_config_text(format, &content)?;
    let record = AtomicFileStore::always().backup_sensitive(config_path)?;
    let backup_path = PathBuf::from(&record.path);
    let backup_id = backup_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    let backup_meta = fs::metadata(&backup_path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect config backup: {error}"),
        )
    })?;
    let verified = fs::read_to_string(&backup_path)
        .map(|content| validate_config_text(format, &content).is_ok())
        .unwrap_or(false);
    Ok(ConfigBackupEntry {
        backup_id,
        path: backup_path.to_string_lossy().into_owned(),
        mtime: backup_meta.modified().ok().map(DateTime::<Utc>::from),
        size: backup_meta.len(),
        verified,
    })
}

pub struct ConfigBackupService {
    transaction_log_dir: PathBuf,
}

impl ConfigBackupService {
    pub fn new(transaction_log_dir: impl Into<PathBuf>) -> Self {
        Self {
            transaction_log_dir: transaction_log_dir.into(),
        }
    }

    pub fn list(
        &self,
        config_path: &Path,
        format: ConfigFormat,
    ) -> Result<Vec<ConfigBackupEntry>, AppError> {
        list_config_backups(config_path, format)
    }

    pub fn create_backup(
        &self,
        config_path: &Path,
        format: ConfigFormat,
    ) -> Result<ConfigBackupEntry, AppError> {
        create_config_backup(config_path, format)
    }

    pub fn restore_by_id(
        &self,
        config_path: &Path,
        format: ConfigFormat,
        backup_id: &str,
        dry_run: bool,
    ) -> Result<ConfigRestoreResult, AppError> {
        if backup_id.is_empty() || backup_id.contains('/') || backup_id.contains('\\') {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "invalid config backup id",
            ));
        }
        let Some((directory, prefix)) = backup_prefix(config_path) else {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "config path has no parent directory",
            ));
        };
        if !backup_id.starts_with(&prefix) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "backup is not a backup of the requested client configuration",
            ));
        }
        let backup_path = directory.join(backup_id);
        self.restore_path(config_path, format, &backup_path, "", dry_run)
    }

    pub fn restore_external(
        &self,
        client: &str,
        config_path: &Path,
        format: ConfigFormat,
        backup_path: &Path,
        dry_run: bool,
    ) -> Result<ConfigRestoreResult, AppError> {
        self.restore_path(config_path, format, backup_path, client, dry_run)
    }

    fn restore_path(
        &self,
        config_path: &Path,
        format: ConfigFormat,
        backup_path: &Path,
        client: &str,
        dry_run: bool,
    ) -> Result<ConfigRestoreResult, AppError> {
        let config_meta = fs::symlink_metadata(config_path).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("configuration file is missing or unreadable: {error}"),
            )
        })?;
        if is_link_like(&config_meta) || !config_meta.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "configuration file must be a regular file",
            ));
        }
        let backup_meta = fs::symlink_metadata(backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("configuration backup is missing or unreadable: {error}"),
            )
        })?;
        if is_link_like(&backup_meta) || !backup_meta.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "configuration backup must be a regular file",
            ));
        }
        let content = fs::read_to_string(backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot read configuration backup: {error}"),
            )
        })?;
        validate_config_text(format, &content)?;

        let backup_id = backup_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let restored_sha256 = sha256_bytes(content.as_bytes());
        if dry_run {
            return Ok(ConfigRestoreResult {
                status: "dry-run".to_string(),
                client: client.to_string(),
                path: config_path.to_string_lossy().into_owned(),
                backup_id,
                backup: None,
                restored_sha256,
                dry_run: true,
                message: "将用该备份覆盖当前配置".to_string(),
            });
        }

        let mut roots = Vec::new();
        if let Some(parent) = config_path.parent() {
            roots.push(parent.to_path_buf());
        }
        if let Some(parent) = backup_path.parent() {
            roots.push(parent.to_path_buf());
        }
        let policy = PathPolicy::new(AllowedRoots::new(roots), SymlinkPolicy::RejectSymlink);
        policy.validate_existing(config_path)?;
        policy.validate_existing(backup_path)?;

        let transaction = FileTransaction::new(self.transaction_log_dir.clone());
        let writes = [TransactionWrite {
            target: config_path.to_path_buf(),
            bytes: content.as_bytes().to_vec(),
            mode: FileMode::Preserve,
        }];
        let prepared = prepare_sensitive_transaction(&transaction, &writes)?;
        let receipts = prepared.commit(&transaction)?;

        let actual = fs::read(config_path).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("cannot verify restored configuration: {error}"),
            )
        })?;
        if sha256_bytes(&actual) != restored_sha256 {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "restored configuration does not match backup content",
            ));
        }
        let mut backup = receipts.first().and_then(|receipt| receipt.backup.clone());
        if let Some(record) = &mut backup {
            record.sensitive = true;
            record.mode = 0o600;
            record.windows_acl = cfg!(windows).then(|| "protected-current-user-dacl".to_string());
            if let Ok(metadata) = fs::metadata(&record.path) {
                record.bytes = metadata.len();
            }
        }
        Ok(ConfigRestoreResult {
            status: "updated".to_string(),
            client: client.to_string(),
            path: config_path.to_string_lossy().into_owned(),
            backup_id,
            backup,
            restored_sha256,
            dry_run: false,
            message: "已从备份还原（还原前的当前配置也已备份）".to_string(),
        })
    }
}

pub fn restore_config_backup(
    config_path: &Path,
    format: ConfigFormat,
    backup_path: &Path,
    dry_run: bool,
    transaction_log_dir: &Path,
) -> Result<ConfigRestoreResult, AppError> {
    ConfigBackupService::new(transaction_log_dir.to_path_buf()).restore_external(
        "",
        config_path,
        format,
        backup_path,
        dry_run,
    )
}
