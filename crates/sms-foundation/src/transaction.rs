use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use sms_contracts::{AppError, BackupRecord, ErrorCode};
use uuid::Uuid;

use crate::fs_atomic::{
    AlwaysVerify, AtomicFileStore, AtomicWriteOptions, FileMode, VerifyPolicy, WriteReceipt,
};
use crate::hash::{is_lower_sha256_hex, sha256_bytes, sha256_file};
use crate::lock::FileLock;
use crate::paths::is_link_like;
use crate::permissions::{
    apply_file_mode, create_new_secure_file, file_mode_bits, mode_matches, remove_file_if_exists,
    replace_file_atomic, sync_parent_dir, DEFAULT_FILE_MODE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionState {
    Prepared,
    RollingBack,
    RolledBack,
    Committed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TransactionEntry {
    pub target: PathBuf,
    pub pre_exists: bool,
    pub pre_sha256: Option<String>,
    pub pre_mode: Option<u32>,
    pub post_sha256: String,
    pub post_mode: u32,
    pub backup_path: Option<PathBuf>,
    pub backup_sha256: Option<String>,
    pub temp_path: PathBuf,
    #[serde(default)]
    pub restored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TransactionLog {
    pub version: u32,
    pub id: String,
    pub state: TransactionState,
    pub entries: Vec<TransactionEntry>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionWrite {
    pub target: PathBuf,
    pub bytes: Vec<u8>,
    pub mode: FileMode,
}

#[doc(hidden)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultPlan {
    pub fail_before_replace: Option<usize>,
    pub fail_after_replace: Option<usize>,
    pub fail_after_commit: bool,
    pub fail_sync_dir: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Committed { transaction_id: String },
    RolledBack { transaction_id: String },
}

pub struct FileTransaction {
    log_dir: PathBuf,
    verifier: Arc<dyn VerifyPolicy>,
    faults: FaultPlan,
}

impl FileTransaction {
    pub fn new(log_dir: PathBuf) -> Self {
        Self::with_verifier(log_dir, Arc::new(AlwaysVerify))
    }

    pub fn with_verifier(log_dir: PathBuf, verifier: Arc<dyn VerifyPolicy>) -> Self {
        Self {
            log_dir,
            verifier,
            faults: FaultPlan::default(),
        }
    }

    #[doc(hidden)]
    pub fn with_faults(
        log_dir: PathBuf,
        verifier: Arc<dyn VerifyPolicy>,
        faults: FaultPlan,
    ) -> Self {
        Self {
            log_dir,
            verifier,
            faults,
        }
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    pub fn prepare(&self, writes: &[TransactionWrite]) -> Result<TransactionLog, AppError> {
        if writes.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "transaction requires at least one write",
            ));
        }
        self.ensure_log_dir()?;
        let _lock = FileLock::acquire(&self.lock_path())?;

        let mut seen_targets = BTreeSet::new();
        let mut entries = Vec::with_capacity(writes.len());
        let mut created_temps = Vec::new();
        let mut created_backups = Vec::new();

        let prepare_result = (|| -> Result<(), AppError> {
            for write in writes {
                validate_absolute_path(&write.target)?;
                if !seen_targets.insert(write.target.clone()) {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        format!("duplicate transaction target: {}", write.target.display()),
                    ));
                }
                let parent = write.target.parent().ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        format!(
                            "transaction target has no parent: {}",
                            write.target.display()
                        ),
                    )
                })?;
                if !parent.is_dir() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        format!("transaction parent does not exist: {}", parent.display()),
                    ));
                }
                ensure_regular_parent(&write.target)?;

                let existing = match fs::symlink_metadata(&write.target) {
                    Ok(metadata) => Some(metadata),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    Err(error) => {
                        return Err(AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot inspect {}: {error}", write.target.display()),
                        ));
                    }
                };
                if let Some(metadata) = &existing {
                    if is_link_like(metadata) || metadata.file_type().is_dir() {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            format!(
                                "transaction target must be a regular file: {}",
                                write.target.display()
                            ),
                        ));
                    }
                }

                let pre_exists = existing.is_some();
                let pre_mode = existing
                    .as_ref()
                    .map(|metadata| file_mode_bits(metadata, DEFAULT_FILE_MODE));
                let pre_sha256 = if pre_exists {
                    Some(sha256_file(&write.target)?)
                } else {
                    None
                };
                let backup = if pre_exists {
                    let record = AtomicFileStore::always().backup(&write.target)?;
                    created_backups.push(PathBuf::from(&record.path));
                    Some(record)
                } else {
                    None
                };

                let post_sha256 = sha256_bytes(&write.bytes);
                let post_mode = write.mode.resolve(pre_mode);
                let (temp_path, mut temp_file) = create_new_secure_file(parent, "transaction")?;
                created_temps.push(temp_path.clone());
                temp_file.write_all(&write.bytes).map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!(
                            "cannot write transaction temp {}: {error}",
                            temp_path.display()
                        ),
                    )
                })?;
                temp_file.flush().map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!(
                            "cannot flush transaction temp {}: {error}",
                            temp_path.display()
                        ),
                    )
                })?;
                temp_file.sync_all().map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!(
                            "cannot sync transaction temp {}: {error}",
                            temp_path.display()
                        ),
                    )
                })?;
                drop(temp_file);
                apply_file_mode(&temp_path, post_mode)?;
                self.verifier.verify(&temp_path, &write.bytes)?;

                entries.push(TransactionEntry {
                    target: write.target.clone(),
                    pre_exists,
                    pre_sha256,
                    pre_mode,
                    post_sha256,
                    post_mode,
                    backup_path: backup.as_ref().map(|record| PathBuf::from(&record.path)),
                    backup_sha256: backup.map(|record| record.sha256),
                    temp_path,
                    restored: false,
                });
            }
            Ok(())
        })();

        if let Err(error) = prepare_result {
            cleanup_files(&created_temps);
            cleanup_files(&created_backups);
            return Err(error);
        }

        let log = TransactionLog {
            version: 1,
            id: Uuid::new_v4().to_string(),
            state: TransactionState::Prepared,
            entries,
            updated_at: Utc::now(),
        };
        if let Err(error) = self.persist_log(&log) {
            cleanup_files(&created_temps);
            cleanup_files(&created_backups);
            return Err(error);
        }
        Ok(log)
    }

    pub fn commit_prepared(&self, log: &mut TransactionLog) -> Result<Vec<WriteReceipt>, AppError> {
        validate_log(log, None)?;
        if log.state != TransactionState::Prepared {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("transaction {} is not prepared", log.id),
            ));
        }
        let _lock = FileLock::acquire(&self.lock_path())?;
        self.verify_pre_commit(log)?;

        for (index, entry) in log.entries.iter().enumerate() {
            if self.faults.fail_before_replace == Some(index) {
                return Err(self.fail_commit(
                    log,
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("injected replace failure before entry {index}"),
                    ),
                ));
            }
            if let Err(error) = replace_file_atomic(&entry.temp_path, &entry.target) {
                return Err(self.fail_commit(log, error));
            }
            if self.faults.fail_after_replace == Some(index) {
                return Err(self.fail_commit(
                    log,
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("injected replace failure after entry {index}"),
                    ),
                ));
            }
        }

        let parents = unique_parents(&log.entries);
        for parent in &parents {
            if self.faults.fail_sync_dir {
                return Err(self.fail_commit(
                    log,
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("injected directory sync failure: {}", parent.display()),
                    ),
                ));
            }
            if let Err(error) = sync_parent_dir(parent) {
                return Err(self.fail_commit(log, error));
            }
        }

        log.state = TransactionState::Committed;
        log.updated_at = Utc::now();
        if let Err(error) = self.persist_log(log) {
            return Err(self.fail_commit(log, error));
        }
        if self.faults.fail_after_commit {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "injected crash after durable commit",
            ));
        }

        if let Err(error) = self.verify_committed(log) {
            return Err(self.fail_commit(log, error));
        }
        let receipts = self.committed_receipts(log)?;
        self.cleanup_log_and_temps(log)?;
        Ok(receipts)
    }

    pub fn apply(&self, writes: &[TransactionWrite]) -> Result<Vec<WriteReceipt>, AppError> {
        let mut log = self.prepare(writes)?;
        self.commit_prepared(&mut log)
    }

    pub fn recover_pending(&self) -> Result<Vec<RecoveryOutcome>, AppError> {
        if !self.log_dir.exists() {
            return Ok(Vec::new());
        }
        if !self.log_dir.is_dir() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                format!(
                    "transaction log path is not a directory: {}",
                    self.log_dir.display()
                ),
            ));
        }
        let _lock = FileLock::acquire(&self.lock_path())?;
        let mut log_paths: Vec<PathBuf> = fs::read_dir(&self.log_dir)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot list transaction logs: {error}"),
                )
            })?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
            .collect();
        log_paths.sort();

        let mut outcomes = Vec::new();
        for path in log_paths {
            let bytes = fs::read(&path).map_err(|error| {
                AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    format!("cannot read transaction log {}: {error}", path.display()),
                )
            })?;
            let mut log: TransactionLog = serde_json::from_slice(&bytes).map_err(|error| {
                AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    format!("corrupt transaction log {}: {error}", path.display()),
                )
            })?;
            validate_log(&log, Some(&path))?;

            match log.state {
                TransactionState::Committed => {
                    self.verify_committed(&log)?;
                    self.cleanup_log_and_temps(&log)?;
                    outcomes.push(RecoveryOutcome::Committed {
                        transaction_id: log.id.clone(),
                    });
                }
                TransactionState::Prepared => {
                    if self.has_conflict(&log)? {
                        self.resolve_prepared_conflict(&mut log)?;
                        return Err(AppError::new(
                            ErrorCode::StalePreview,
                            format!("transaction {} conflicts with external changes", log.id),
                        ));
                    }
                    self.rollback_log(&mut log)?;
                    outcomes.push(RecoveryOutcome::RolledBack {
                        transaction_id: log.id.clone(),
                    });
                }
                TransactionState::RollingBack => {
                    if self.resolve_rolling_back(&mut log)? {
                        outcomes.push(RecoveryOutcome::RolledBack {
                            transaction_id: log.id.clone(),
                        });
                    } else {
                        return Err(AppError::new(
                            ErrorCode::StalePreview,
                            format!(
                                "transaction {} still conflicts with external changes",
                                log.id
                            ),
                        ));
                    }
                }
                TransactionState::RolledBack => {
                    self.verify_pre_states(&log)?;
                    self.cleanup_log_and_temps(&log)?;
                    outcomes.push(RecoveryOutcome::RolledBack {
                        transaction_id: log.id.clone(),
                    });
                }
            }
        }
        Ok(outcomes)
    }

    fn fail_commit(&self, log: &mut TransactionLog, original: AppError) -> AppError {
        match self.rollback_log(log) {
            Ok(()) => original,
            Err(rollback_error) => {
                rollback_error.with_detail(format!("original failure: {original}"))
            }
        }
    }

    fn verify_pre_commit(&self, log: &TransactionLog) -> Result<(), AppError> {
        for entry in &log.entries {
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if !entry_pre_matches(entry, &state) {
                return Err(AppError::new(
                    ErrorCode::StalePreview,
                    format!(
                        "transaction {} target changed before commit: {}",
                        log.id,
                        entry.target.display()
                    ),
                ));
            }
            if entry.pre_exists {
                let expected_mode = entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE);
                if !mode_matches(&entry.target, expected_mode)? {
                    return Err(AppError::new(
                        ErrorCode::StalePreview,
                        format!(
                            "transaction {} target mode changed before commit: {}",
                            log.id,
                            entry.target.display()
                        ),
                    ));
                }
            }
            ensure_regular_parent(&entry.temp_path)?;
            let temp_state = observe_target(&entry.temp_path)?;
            if !entry_post_matches(entry, &temp_state) {
                return Err(AppError::new(
                    ErrorCode::StalePreview,
                    format!(
                        "transaction {} temporary file is missing or changed: {}",
                        log.id,
                        entry.temp_path.display()
                    ),
                ));
            }
            if !mode_matches(&entry.temp_path, entry.post_mode)? {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!(
                        "transaction {} temporary file mode mismatch: {}",
                        log.id,
                        entry.temp_path.display()
                    ),
                ));
            }
            verify_backup(entry)?;
        }
        Ok(())
    }

    fn rollback_log(&self, log: &mut TransactionLog) -> Result<(), AppError> {
        log.state = TransactionState::RollingBack;
        log.updated_at = Utc::now();
        self.persist_log(log)?;

        for index in (0..log.entries.len()).rev() {
            if log.entries[index].restored {
                continue;
            }
            let entry = log.entries[index].clone();
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if entry_pre_state_matches(&entry, &state)? {
                log.entries[index].restored = true;
                log.updated_at = Utc::now();
                self.persist_log(log)?;
                continue;
            }
            if entry_post_matches(&entry, &state) || entry_pre_matches(&entry, &state) {
                restore_entry_to_pre(&entry)?;
                log.entries[index].restored = true;
                log.updated_at = Utc::now();
                self.persist_log(log)?;
                continue;
            }
            return Err(AppError::new(
                ErrorCode::StalePreview,
                format!(
                    "transaction {} target was modified externally during rollback: {}",
                    log.id,
                    entry.target.display()
                ),
            ));
        }

        log.state = TransactionState::RolledBack;
        log.updated_at = Utc::now();
        self.persist_log(log)?;
        self.verify_pre_states(log)?;
        self.cleanup_log_and_temps(log)?;
        Ok(())
    }

    fn resolve_prepared_conflict(&self, log: &mut TransactionLog) -> Result<(), AppError> {
        log.state = TransactionState::RollingBack;
        log.updated_at = Utc::now();
        self.persist_log(log)?;
        // Restore entries that were already replaced, but leave conflicting targets
        // untouched so external data is never overwritten.
        for index in (0..log.entries.len()).rev() {
            let entry = log.entries[index].clone();
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if entry_pre_state_matches(&entry, &state)? {
                log.entries[index].restored = true;
            } else if entry_post_matches(&entry, &state) || entry_pre_matches(&entry, &state) {
                restore_entry_to_pre(&entry)?;
                log.entries[index].restored = true;
            }
            log.updated_at = Utc::now();
            self.persist_log(log)?;
        }
        Ok(())
    }

    fn resolve_rolling_back(&self, log: &mut TransactionLog) -> Result<bool, AppError> {
        for index in (0..log.entries.len()).rev() {
            if log.entries[index].restored {
                continue;
            }
            let entry = log.entries[index].clone();
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if entry_pre_state_matches(&entry, &state)? {
                log.entries[index].restored = true;
            } else if entry_post_matches(&entry, &state) || entry_pre_matches(&entry, &state) {
                restore_entry_to_pre(&entry)?;
                log.entries[index].restored = true;
            } else {
                return Ok(false);
            }
            log.updated_at = Utc::now();
            self.persist_log(log)?;
        }
        log.state = TransactionState::RolledBack;
        log.updated_at = Utc::now();
        self.persist_log(log)?;
        self.verify_pre_states(log)?;
        self.cleanup_log_and_temps(log)?;
        Ok(true)
    }

    fn has_conflict(&self, log: &TransactionLog) -> Result<bool, AppError> {
        for entry in &log.entries {
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if !entry_pre_matches(entry, &state) && !entry_post_matches(entry, &state) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn verify_committed(&self, log: &TransactionLog) -> Result<(), AppError> {
        for entry in &log.entries {
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if !entry_post_matches(entry, &state) {
                return Err(AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    format!(
                        "committed target does not match post SHA-256: {}",
                        entry.target.display()
                    ),
                ));
            }
            if !mode_matches(&entry.target, entry.post_mode)? {
                return Err(AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    format!("committed target mode mismatch: {}", entry.target.display()),
                ));
            }
            verify_backup(entry)?;
        }
        Ok(())
    }

    fn verify_pre_states(&self, log: &TransactionLog) -> Result<(), AppError> {
        for entry in &log.entries {
            ensure_regular_parent(&entry.target)?;
            let state = observe_target(&entry.target)?;
            if !entry_pre_matches(entry, &state) {
                return Err(AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    format!(
                        "rolled-back target does not match pre state: {}",
                        entry.target.display()
                    ),
                ));
            }
            if entry.pre_exists {
                let expected_mode = entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE);
                if !mode_matches(&entry.target, expected_mode)? {
                    return Err(AppError::new(
                        ErrorCode::SnapshotCorrupt,
                        format!(
                            "rolled-back target mode mismatch: {}",
                            entry.target.display()
                        ),
                    ));
                }
            }
            verify_backup(entry)?;
        }
        Ok(())
    }

    fn committed_receipts(&self, log: &TransactionLog) -> Result<Vec<WriteReceipt>, AppError> {
        let mut receipts = Vec::with_capacity(log.entries.len());
        for entry in &log.entries {
            let metadata = fs::symlink_metadata(&entry.target).map_err(|error| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!(
                        "cannot inspect committed {}: {error}",
                        entry.target.display()
                    ),
                )
            })?;
            let backup = if entry.pre_exists {
                let backup_path = entry.backup_path.as_ref().ok_or_else(|| {
                    AppError::new(
                        ErrorCode::SnapshotCorrupt,
                        "transaction entry is missing backup path",
                    )
                })?;
                let sha256 = entry.backup_sha256.clone().ok_or_else(|| {
                    AppError::new(
                        ErrorCode::SnapshotCorrupt,
                        "transaction entry is missing backup digest",
                    )
                })?;
                let backup_metadata = fs::metadata(backup_path).map_err(|error| {
                    AppError::new(
                        ErrorCode::SnapshotCorrupt,
                        format!(
                            "cannot read backup metadata {}: {error}",
                            backup_path.display()
                        ),
                    )
                })?;
                Some(BackupRecord {
                    path: backup_path.to_string_lossy().into_owned(),
                    sha256,
                    bytes: backup_metadata.len(),
                    mode: entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE),
                    windows_acl: None,
                    sensitive: false,
                })
            } else {
                None
            };
            receipts.push(WriteReceipt {
                path: entry.target.clone(),
                bytes_written: metadata.len(),
                sha256: entry.post_sha256.clone(),
                mode: entry.post_mode,
                backup,
                verified: true,
            });
        }
        Ok(receipts)
    }

    fn persist_log(&self, log: &TransactionLog) -> Result<(), AppError> {
        let path = self.log_path(&log.id)?;
        let mut bytes = serde_json::to_vec_pretty(log).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize transaction log: {error}"),
            )
        })?;
        bytes.push(b'\n');
        AtomicFileStore::always().atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }

    fn cleanup_log_and_temps(&self, log: &TransactionLog) -> Result<(), AppError> {
        for entry in &log.entries {
            remove_file_if_exists(&entry.temp_path)?;
        }
        let path = self.log_path(&log.id)?;
        remove_file_if_exists(&path)?;
        if path.parent().is_some() {
            sync_parent_dir(&self.log_dir)?;
        }
        Ok(())
    }

    fn ensure_log_dir(&self) -> Result<(), AppError> {
        if self.log_dir.exists() {
            if !self.log_dir.is_dir() {
                return Err(AppError::new(
                    ErrorCode::ConfigError,
                    format!(
                        "transaction log path is not a directory: {}",
                        self.log_dir.display()
                    ),
                ));
            }
            return Ok(());
        }
        fs::create_dir_all(&self.log_dir).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot create transaction log directory {}: {error}",
                    self.log_dir.display()
                ),
            )
        })?;
        apply_file_mode(&self.log_dir, 0o700)?;
        sync_parent_dir(self.log_dir.parent().unwrap_or_else(|| Path::new(".")))
    }

    fn log_path(&self, id: &str) -> Result<PathBuf, AppError> {
        validate_log_id(id)?;
        Ok(self.log_dir.join(format!("{id}.json")))
    }

    fn lock_path(&self) -> PathBuf {
        self.log_dir.join(".transaction.lock")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetState {
    Missing,
    Sha(String),
    Conflict,
}

fn observe_target(path: &Path) -> Result<TargetState, AppError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(TargetState::Missing),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect {}: {error}", path.display()),
        )),
        Ok(metadata) if is_link_like(&metadata) || metadata.file_type().is_dir() => {
            Ok(TargetState::Conflict)
        }
        Ok(_) => Ok(TargetState::Sha(sha256_file(path)?)),
    }
}

fn entry_pre_matches(entry: &TransactionEntry, state: &TargetState) -> bool {
    if entry.pre_exists {
        matches!(state, TargetState::Sha(hash) if Some(hash) == entry.pre_sha256.as_ref())
    } else {
        matches!(state, TargetState::Missing)
    }
}

fn entry_pre_state_matches(
    entry: &TransactionEntry,
    state: &TargetState,
) -> Result<bool, AppError> {
    if !entry_pre_matches(entry, state) {
        return Ok(false);
    }
    if entry.pre_exists {
        let expected_mode = entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE);
        return mode_matches(&entry.target, expected_mode);
    }
    Ok(true)
}

fn entry_post_matches(entry: &TransactionEntry, state: &TargetState) -> bool {
    matches!(state, TargetState::Sha(hash) if hash == &entry.post_sha256)
}

fn ensure_regular_parent(path: &Path) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("transaction path has no parent: {}", path.display()),
        )
    })?;
    let metadata = fs::symlink_metadata(parent).map_err(|error| {
        AppError::new(
            ErrorCode::BlockedPolicy,
            format!(
                "transaction parent directory is not accessible: {}: {error}",
                parent.display()
            ),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            format!(
                "transaction parent must be a regular directory: {}",
                parent.display()
            ),
        ));
    }
    Ok(())
}

fn restore_entry_to_pre(entry: &TransactionEntry) -> Result<(), AppError> {
    ensure_regular_parent(&entry.target)?;
    if entry.pre_exists {
        let backup_path = entry.backup_path.as_ref().ok_or_else(|| {
            AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("missing backup path for {}", entry.target.display()),
            )
        })?;
        let expected_sha = entry.backup_sha256.as_ref().ok_or_else(|| {
            AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("missing backup digest for {}", entry.target.display()),
            )
        })?;
        let bytes = fs::read(backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("cannot read backup {}: {error}", backup_path.display()),
            )
        })?;
        if sha256_bytes(&bytes) != *expected_sha {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("backup digest mismatch: {}", backup_path.display()),
            ));
        }
        AtomicFileStore::always().atomic_write_with_options(
            &entry.target,
            &bytes,
            FileMode::Exact(entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE)),
            AtomicWriteOptions { backup: false },
        )?;
        let state = observe_target(&entry.target)?;
        if !entry_pre_matches(entry, &state) {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!(
                    "target does not match pre SHA-256 after rollback: {}",
                    entry.target.display()
                ),
            ));
        }
        if !mode_matches(&entry.target, entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE))? {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!(
                    "target mode mismatch after rollback: {}",
                    entry.target.display()
                ),
            ));
        }
    } else {
        let removed = remove_file_if_exists(&entry.target)?;
        if removed {
            if let Some(parent) = entry.target.parent() {
                sync_parent_dir(parent)?;
            }
        }
        if !matches!(observe_target(&entry.target)?, TargetState::Missing) {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!(
                    "newly created target still exists after rollback: {}",
                    entry.target.display()
                ),
            ));
        }
    }
    Ok(())
}

fn verify_backup(entry: &TransactionEntry) -> Result<(), AppError> {
    if !entry.pre_exists {
        return Ok(());
    }
    let backup_path = entry.backup_path.as_ref().ok_or_else(|| {
        AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("missing backup path for {}", entry.target.display()),
        )
    })?;
    let expected_sha = entry.backup_sha256.as_ref().ok_or_else(|| {
        AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("missing backup digest for {}", entry.target.display()),
        )
    })?;
    let actual_sha = sha256_file(backup_path).map_err(|error| {
        AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("cannot verify backup {}: {error}", backup_path.display()),
        )
    })?;
    if actual_sha != *expected_sha {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("backup digest mismatch: {}", backup_path.display()),
        ));
    }
    let expected_mode = entry.pre_mode.unwrap_or(DEFAULT_FILE_MODE);
    if !mode_matches(backup_path, expected_mode)? {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("backup mode mismatch: {}", backup_path.display()),
        ));
    }
    Ok(())
}

fn validate_absolute_path(path: &Path) -> Result<(), AppError> {
    if !path.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("transaction path must be absolute: {}", path.display()),
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            format!(
                "transaction path contains parent traversal: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn validate_log_id(id: &str) -> Result<(), AppError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            "invalid transaction id",
        ));
    }
    Ok(())
}

fn validate_log(log: &TransactionLog, path: Option<&Path>) -> Result<(), AppError> {
    if log.version != 1 {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            format!("unsupported transaction log version {}", log.version),
        ));
    }
    validate_log_id(&log.id)?;
    if let Some(path) = path {
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        if stem != Some(log.id.as_str()) {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!(
                    "transaction log file name does not match id: {}",
                    path.display()
                ),
            ));
        }
    }
    if log.entries.is_empty() {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            "transaction log has no entries",
        ));
    }
    let mut targets = BTreeSet::new();
    for entry in &log.entries {
        validate_absolute_path(&entry.target).map_err(|error| {
            AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("invalid transaction target: {error}"),
            )
        })?;
        validate_absolute_path(&entry.temp_path).map_err(|error| {
            AppError::new(
                ErrorCode::SnapshotCorrupt,
                format!("invalid transaction temp path: {error}"),
            )
        })?;
        if !targets.insert(entry.target.clone()) {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                "transaction log contains duplicate targets",
            ));
        }
        if !is_lower_sha256_hex(&entry.post_sha256) || entry.post_mode > 0o7777 {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                "invalid post-write transaction metadata",
            ));
        }
        if entry.pre_exists {
            if !entry
                .pre_sha256
                .as_ref()
                .is_some_and(|sha| is_lower_sha256_hex(sha))
                || !entry.pre_mode.is_some_and(|mode| mode <= 0o7777)
                || entry.backup_path.is_none()
                || !entry
                    .backup_sha256
                    .as_ref()
                    .is_some_and(|sha| is_lower_sha256_hex(sha))
            {
                return Err(AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    "invalid pre-write transaction metadata",
                ));
            }
            if let Some(backup_path) = &entry.backup_path {
                validate_absolute_path(backup_path).map_err(|error| {
                    AppError::new(
                        ErrorCode::SnapshotCorrupt,
                        format!("invalid transaction backup path: {error}"),
                    )
                })?;
            }
        } else if entry.pre_sha256.is_some()
            || entry.pre_mode.is_some()
            || entry.backup_path.is_some()
            || entry.backup_sha256.is_some()
        {
            return Err(AppError::new(
                ErrorCode::SnapshotCorrupt,
                "new-file transaction entry must not contain pre-state metadata",
            ));
        }
    }
    Ok(())
}

fn unique_parents(entries: &[TransactionEntry]) -> Vec<PathBuf> {
    let mut parents = BTreeSet::new();
    for entry in entries {
        if let Some(parent) = entry.target.parent() {
            parents.insert(parent.to_path_buf());
        }
    }
    parents.into_iter().collect()
}

fn cleanup_files(paths: &[PathBuf]) {
    for path in paths {
        let _ = remove_file_if_exists(path);
    }
}
