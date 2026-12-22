//! Data, backup, configuration import/export and recovery support for
//! Skill MCP Studio v1.0.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::is_link_like;
use sms_foundation::permissions::apply_file_mode;
use sms_foundation::{
    FileMode, FileTransaction, TransactionLog, TransactionState, TransactionWrite, WriteReceipt,
};

pub mod backup_catalog;
pub mod click_log;
pub mod cloud_backup;
pub mod config_backups;
pub mod config_porter;
pub mod crypto;
pub mod operations;
pub mod recovery;
pub mod webdav;

pub use backup_catalog::BackupCatalog;
pub use click_log::{append_events, read_events, summarize, ClickLogService};
pub use cloud_backup::{
    backup_status, create_backup, keychain_key, list_backups, load_backup_document,
    parse_backup_name, prune_backups, restore_backup, CloudBackupService, CreateBackupResult,
    LegacyBackupKeySource, LoadedBackup, PruneBackupResult, RestoreBackupResult,
};
pub use config_backups::{
    create_config_backup, list_config_backups, restore_config_backup, ConfigBackupService,
    ConfigFormat, ConfigRestoreResult,
};
pub use config_porter::{
    build_export_payload, export_config, import_config, read_export_bytes, read_export_file,
    redact_profiles, resolve_export_target, resolve_icloud_export_path, resolve_import_source,
    ConfigExportOutcome, ConfigExportPackage, ConfigImportOutcome, ConfigPorter, REDACTED,
};
pub use crypto::{
    canonical_envelope, compute_integrity, decrypt_bytes, encode_openssl_base64, encrypt_bytes,
    encrypt_bytes_with_salt, verify_integrity, BACKUP_KIND, BACKUP_SCHEMA_VERSION, ENCRYPTION_ALG,
    HMAC_ALG, LEGACY_PLAINTEXT_SCHEMA,
};
pub use operations::{format_record, ops_log, FileOperationJournal};
pub use recovery::DataRestoreExecutor;
pub use sms_contracts::{ICloudBackupEntry, ICloudBackupStatus};
pub use webdav::{
    check_remote, config_path, credential_path, pull, push, read_config, read_credential,
    set_credential, set_url, status as webdav_status, WebDavConfig, WebDavRemoteStatus,
    WebDavService, SYNC_FILES,
};

pub(crate) struct PreparedSensitiveTransaction {
    pub(crate) log: TransactionLog,
    original_modes: Vec<(PathBuf, u32)>,
}

impl PreparedSensitiveTransaction {
    pub(crate) fn commit(
        self,
        transaction: &FileTransaction,
    ) -> Result<Vec<WriteReceipt>, AppError> {
        let mut log = self.log;
        match transaction.commit_prepared(&mut log) {
            Ok(receipts) => Ok(receipts),
            Err(error) => {
                if log.state == TransactionState::RolledBack {
                    if let Err(restore_error) = restore_modes(&self.original_modes) {
                        return Err(error.with_detail(format!(
                            "failed to restore original file modes: {restore_error}"
                        )));
                    }
                }
                Err(error)
            }
        }
    }
}

/// Prepare a transaction whose existing targets get owner-only safety backups.
///
/// `FileTransaction` derives a safety backup's mode from the target's pre-write
/// mode. To guarantee sensitive `.bak` files are 0600 without rewriting the
/// transaction log after it is persisted, temporarily set existing targets to
/// 0600 before preparing, then use the original mode as the committed target
/// mode. The original modes are restored if preparation or rollback fails.
pub(crate) fn prepare_sensitive_transaction(
    transaction: &FileTransaction,
    writes: &[TransactionWrite],
) -> Result<PreparedSensitiveTransaction, AppError> {
    let mut seen_targets = BTreeSet::new();
    for write in writes {
        if !write.target.is_absolute() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "transaction target must be absolute",
            ));
        }
        if !seen_targets.insert(write.target.clone()) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("duplicate transaction target: {}", write.target.display()),
            ));
        }
    }

    let mut original_modes = Vec::with_capacity(writes.len());
    let mut adjusted = Vec::with_capacity(writes.len());
    for write in writes {
        let mode = match fs::symlink_metadata(&write.target) {
            Ok(metadata) => {
                if is_link_like(&metadata) || !metadata.is_file() {
                    let _ = restore_modes(&original_modes);
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        format!(
                            "transaction target must be a regular file: {}",
                            write.target.display()
                        ),
                    ));
                }
                #[cfg(unix)]
                {
                    let original = sms_foundation::permissions::file_mode_bits(&metadata, 0o644);
                    original_modes.push((write.target.clone(), original));
                    if let Err(error) = apply_file_mode(&write.target, 0o600) {
                        let _ = restore_modes(&original_modes);
                        return Err(error);
                    }
                    match write.mode {
                        FileMode::Preserve => FileMode::Exact(original),
                        other => other,
                    }
                }
                #[cfg(not(unix))]
                {
                    write.mode
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => write.mode,
            Err(error) => {
                let _ = restore_modes(&original_modes);
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot inspect transaction target {}: {error}",
                        write.target.display()
                    ),
                ));
            }
        };
        adjusted.push(TransactionWrite {
            target: write.target.clone(),
            bytes: write.bytes.clone(),
            mode,
        });
    }
    match transaction.prepare(&adjusted) {
        Ok(log) => {
            // FileTransaction derives backup permissions from the target
            // metadata. Windows does not expose DACL bits through
            // `file_mode_bits`, so harden every safety backup before any
            // replacement is attempted.
            #[cfg(windows)]
            {
                for entry in &log.entries {
                    if let Some(backup_path) = &entry.backup_path {
                        if let Err(error) = apply_file_mode(backup_path, 0o600) {
                            let _ = restore_modes(&original_modes);
                            return Err(error);
                        }
                    }
                }
            }
            Ok(PreparedSensitiveTransaction {
                log,
                original_modes,
            })
        }
        Err(error) => {
            let _ = restore_modes(&original_modes);
            Err(error)
        }
    }
}

fn restore_modes(modes: &[(PathBuf, u32)]) -> Result<(), AppError> {
    for (path, mode) in modes {
        if path_is_regular_file(path) {
            apply_file_mode(path, *mode)?;
        }
    }
    Ok(())
}

fn path_is_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| !is_link_like(&metadata) && metadata.is_file())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sms_foundation::permissions::mode_matches;
    use sms_foundation::{AlwaysVerify, FaultPlan};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn sensitive_transaction_keeps_backup_0600_and_restores_mode_on_rollback() {
        let temp = tempdir().unwrap();
        let target = temp.path().join("config.json");
        fs::write(&target, b"before").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let transaction = FileTransaction::with_faults(
            temp.path().join("transactions"),
            Arc::new(AlwaysVerify),
            FaultPlan {
                fail_after_replace: Some(0),
                ..FaultPlan::default()
            },
        );
        let writes = [TransactionWrite {
            target: target.clone(),
            bytes: b"after".to_vec(),
            mode: FileMode::Preserve,
        }];
        let prepared = prepare_sensitive_transaction(&transaction, &writes).unwrap();
        let backup_path = prepared.log.entries[0]
            .backup_path
            .clone()
            .expect("existing target must have a safety backup");
        assert!(mode_matches(&backup_path, 0o600).unwrap());

        let error = prepared.commit(&transaction).unwrap_err();
        assert_eq!(error.code, ErrorCode::ExecutionError);
        assert_eq!(fs::read(&target).unwrap(), b"before");
        #[cfg(unix)]
        assert!(mode_matches(&target, 0o644).unwrap());
        assert!(mode_matches(&backup_path, 0o600).unwrap());
    }
}
