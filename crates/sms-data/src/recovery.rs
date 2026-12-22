//! Generic multi-file restore execution.
//!
//! Domain crates own planning, path validation and expansion into internal
//! [`RestoreFile`] values. This module only executes an already-validated plan
//! through a real safety backup, [`FileTransaction`] and post-write
//! verification. It never inspects DSH, skill or other domain internals.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use sms_contracts::{
    AppError, BackupRecord, ErrorCode, OperationReceipt, OperationTargetReceipt, ReceiptStatus,
    RecoveryPlan, RestoreExecutor, RestoreFile, RestoreReceipt, Sensitivity, VerificationState,
};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_foundation::permissions::{file_mode_bits, mode_matches, remove_file_if_exists};
use sms_foundation::{
    AlwaysVerify, AtomicFileStore, AtomicWriteOptions, Clock, FaultPlan, FileMode, FileTransaction,
    SystemClock, TransactionWrite, VerifyPolicy, WriteReceipt,
};
use uuid::Uuid;

use crate::prepare_sensitive_transaction;

const DEFAULT_MODE: u32 = 0o644;
const OWNER_ONLY_MODE: u32 = 0o600;

#[derive(Clone)]
pub struct DataRestoreExecutor {
    log_dir: PathBuf,
    verifier: Arc<dyn VerifyPolicy>,
    faults: FaultPlan,
    clock: Arc<dyn Clock>,
}

impl DataRestoreExecutor {
    pub fn new(log_dir: impl Into<PathBuf>) -> Self {
        Self {
            log_dir: log_dir.into(),
            verifier: Arc::new(AlwaysVerify),
            faults: FaultPlan::default(),
            clock: Arc::new(SystemClock),
        }
    }

    pub fn from_paths(paths: &AppPaths) -> Self {
        Self::new(paths.transaction_log_dir())
    }

    /// Build an executor with an injected fault plan for rollback tests.
    #[doc(hidden)]
    pub fn with_faults(log_dir: impl Into<PathBuf>, faults: FaultPlan) -> Self {
        Self {
            log_dir: log_dir.into(),
            verifier: Arc::new(AlwaysVerify),
            faults,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn transaction_log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Inherent convenience wrapper around [`RestoreExecutor::execute_plan`].
    pub fn restore(
        &self,
        plan: &RecoveryPlan,
        files: &[RestoreFile],
        dry_run: bool,
    ) -> Result<RestoreReceipt, AppError> {
        self.execute_plan(plan, files, dry_run)
    }

    fn execute_validated(
        &self,
        plan: &RecoveryPlan,
        files: &[RestoreFile],
        dry_run: bool,
    ) -> Result<RestoreReceipt, AppError> {
        let sensitivity = if files.iter().any(|file| file.sensitive) {
            Sensitivity::Secret
        } else {
            Sensitivity::Internal
        };
        let targets: Vec<String> = files
            .iter()
            .map(|file| file.target.as_path().to_string_lossy().into_owned())
            .collect();
        let now = self.clock.now();

        if dry_run {
            let items = targets
                .iter()
                .map(|target| OperationTargetReceipt {
                    backup: None,
                    changed: false,
                    error: None,
                    recovery: None,
                    status: ReceiptStatus::Planned,
                    target: target.clone(),
                    verification: VerificationState::Planned,
                })
                .collect();
            let receipt = OperationReceipt {
                action: "restore_backup".to_string(),
                backup: None,
                changed: Vec::new(),
                id: Uuid::new_v4().to_string(),
                items,
                occurred_at: now,
                recovery: None,
                sensitivity,
                status: ReceiptStatus::Planned,
                targets,
                verification: VerificationState::Planned,
            };
            return Ok(RestoreReceipt {
                backup: None,
                receipt,
                restored: Vec::new(),
            });
        }

        let pre_states = snapshot_pre_states(files)?;
        let created_dirs = create_missing_directories(files)?;
        let writes: Vec<TransactionWrite> = files
            .iter()
            .map(|file| TransactionWrite {
                target: file.target.as_path().to_path_buf(),
                bytes: file.bytes.clone(),
                mode: if file.sensitive {
                    FileMode::Secret0600
                } else {
                    FileMode::Preserve
                },
            })
            .collect();
        let transaction = FileTransaction::with_faults(
            self.log_dir.clone(),
            self.verifier.clone(),
            self.faults.clone(),
        );
        let prepared = match prepare_sensitive_transaction(&transaction, &writes) {
            Ok(prepared) => prepared,
            Err(error) => return Err(with_dir_cleanup(error, &created_dirs)),
        };
        let mut receipts = match prepared.commit(&transaction) {
            Ok(receipts) => receipts,
            Err(error) => return Err(with_dir_cleanup(error, &created_dirs)),
        };

        if let Err(error) = enrich_backup_records(&mut receipts, files) {
            return Err(rollback_after_commit_error(
                error,
                &pre_states,
                files,
                &receipts,
                &created_dirs,
            ));
        }
        if let Err(error) = verify_committed_files(files, &pre_states, &receipts) {
            return Err(rollback_after_commit_error(
                error,
                &pre_states,
                files,
                &receipts,
                &created_dirs,
            ));
        }
        build_restore_receipt(plan, receipts, sensitivity, now)
    }
}

impl RestoreExecutor for DataRestoreExecutor {
    fn execute_plan(
        &self,
        plan: &RecoveryPlan,
        files: &[RestoreFile],
        dry_run: bool,
    ) -> Result<RestoreReceipt, AppError> {
        validate_restore_plan(plan, files)?;
        self.execute_validated(plan, files, dry_run)
    }
}

#[derive(Debug, Clone)]
struct PreState {
    target: PathBuf,
    existed: bool,
    mode: Option<u32>,
}

fn validate_restore_plan(plan: &RecoveryPlan, files: &[RestoreFile]) -> Result<(), AppError> {
    if plan.backup_id.trim().is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "recovery plan requires a non-empty backup id",
        ));
    }
    if plan.source_kind.trim().is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "recovery plan requires a non-empty source kind",
        ));
    }
    if plan.targets.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "recovery plan requires at least one target boundary",
        ));
    }
    if files.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "restore execution requires at least one file",
        ));
    }

    let mut roots = Vec::with_capacity(plan.targets.len());
    for raw in &plan.targets {
        let root = validate_absolute_clean_path(Path::new(raw), "recovery plan target")?;
        if root.parent().is_none() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "recovery plan target must not be the filesystem root",
            ));
        }
        if let Ok(metadata) = fs::symlink_metadata(&root) {
            if is_link_like(&metadata) {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!(
                        "recovery plan target must not be a symlink: {}",
                        root.display()
                    ),
                ));
            }
            if !metadata.is_file() && !metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!(
                        "recovery plan target must be a regular file or directory: {}",
                        root.display()
                    ),
                ));
            }
        }
        roots.push(root);
    }

    let mut seen = BTreeSet::new();
    for file in files {
        let target = validate_absolute_clean_path(file.target.as_path(), "restore file target")?;
        if target.parent().is_none() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "restore file target must not be the filesystem root",
            ));
        }
        let matching_root = roots
            .iter()
            .filter(|root| target == **root || target.starts_with(root))
            .max_by_key(|root| root.components().count())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!(
                        "restore file target escapes every recovery plan boundary: {}",
                        target.display()
                    ),
                )
            })?;
        if !seen.insert(target.clone()) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("duplicate restore file target: {}", target.display()),
            ));
        }
        validate_target_chain(matching_root, &target)?;
    }
    Ok(())
}

fn validate_absolute_clean_path(path: &Path, label: &str) -> Result<PathBuf, AppError> {
    if !path.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("{label} must be absolute"),
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            format!("{label} contains an unsafe path component"),
        ));
    }
    if path.file_name().is_none() && !path.is_dir() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("{label} has no file name"),
        ));
    }
    Ok(path.to_path_buf())
}

fn validate_target_chain(root: &Path, target: &Path) -> Result<(), AppError> {
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if is_link_like(&metadata) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("restore target must not be a symlink: {}", target.display()),
            ));
        }
        if !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!(
                    "restore target must be a regular file: {}",
                    target.display()
                ),
            ));
        }
    }

    if target == root {
        return Ok(());
    }
    if let Ok(metadata) = fs::symlink_metadata(root) {
        if is_link_like(&metadata) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!(
                    "restore path must not traverse a symlink: {}",
                    root.display()
                ),
            ));
        }
        if !metadata.is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("restore path parent is not a directory: {}", root.display()),
            ));
        }
    }
    let relative = target.strip_prefix(root).map_err(|_| {
        AppError::new(
            ErrorCode::BlockedPolicy,
            "restore target escapes the recovery plan target",
        )
    })?;
    let mut current = root.to_path_buf();
    let components: Vec<_> = relative.components().collect();
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(part) = component else {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "restore target contains an unsafe path component",
            ));
        };
        current.push(part);
        if index + 1 == components.len() {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if is_link_like(&metadata) {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        format!(
                            "restore path must not traverse a symlink: {}",
                            current.display()
                        ),
                    ));
                }
                if !metadata.is_dir() {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        format!(
                            "restore path parent is not a directory: {}",
                            current.display()
                        ),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect restore path {}: {error}", current.display()),
                ));
            }
        }
    }
    Ok(())
}

fn snapshot_pre_states(files: &[RestoreFile]) -> Result<Vec<PreState>, AppError> {
    let mut states = Vec::with_capacity(files.len());
    for file in files {
        let target = file.target.as_path().to_path_buf();
        match fs::symlink_metadata(&target) {
            Ok(metadata) => {
                if is_link_like(&metadata) || !metadata.is_file() {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        format!(
                            "restore target must be a regular file: {}",
                            target.display()
                        ),
                    ));
                }
                states.push(PreState {
                    target,
                    existed: true,
                    mode: Some(file_mode_bits(&metadata, DEFAULT_MODE)),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                states.push(PreState {
                    target,
                    existed: false,
                    mode: None,
                });
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot inspect restore target {}: {error}",
                        target.display()
                    ),
                ));
            }
        }
    }
    Ok(states)
}

fn create_missing_directories(files: &[RestoreFile]) -> Result<Vec<PathBuf>, AppError> {
    let mut missing = BTreeSet::new();
    for file in files {
        let parent = file.target.as_path().parent().ok_or_else(|| {
            AppError::new(ErrorCode::InvalidArgument, "restore target has no parent")
        })?;
        let mut current = Some(parent);
        while let Some(path) = current {
            match fs::symlink_metadata(path) {
                Ok(metadata) => {
                    if is_link_like(&metadata) {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            format!("restore parent must not be a symlink: {}", path.display()),
                        ));
                    }
                    if !metadata.is_dir() {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            format!("restore parent is not a directory: {}", path.display()),
                        ));
                    }
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing.insert(path.to_path_buf());
                    current = path.parent();
                }
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot inspect restore parent {}: {error}", path.display()),
                    ));
                }
            }
        }
    }
    let mut ordered: Vec<PathBuf> = missing.into_iter().collect();
    ordered.sort_by_key(|path| path.components().count());
    let mut created = Vec::with_capacity(ordered.len());
    for path in ordered {
        if let Err(error) = fs::create_dir(&path) {
            let cleanup = clean_created_dirs(&created);
            let base = AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot create restore directory {}: {error}",
                    path.display()
                ),
            );
            return Err(if cleanup.is_empty() {
                base
            } else {
                base.with_detail(format!("created directory cleanup failed: {cleanup}"))
            });
        }
        created.push(path);
    }
    Ok(created)
}

fn clean_created_dirs(dirs: &[PathBuf]) -> String {
    let mut errors = Vec::new();
    for dir in dirs.iter().rev() {
        match fs::remove_dir(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == std::io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => errors.push(format!("{}: {error}", dir.display())),
        }
    }
    errors.join("; ")
}

fn with_dir_cleanup(error: AppError, dirs: &[PathBuf]) -> AppError {
    let detail = clean_created_dirs(dirs);
    if detail.is_empty() {
        error
    } else {
        error.with_detail(format!("created directory cleanup failed: {detail}"))
    }
}

fn rollback_after_commit_error(
    error: AppError,
    pre_states: &[PreState],
    files: &[RestoreFile],
    receipts: &[WriteReceipt],
    created_dirs: &[PathBuf],
) -> AppError {
    let rollback = rollback_committed_files(pre_states, files, receipts);
    let mut combined = error;
    if let Err(rollback_error) = rollback {
        combined = combined.with_detail(format!("post-commit rollback failed: {rollback_error}"));
    }
    with_dir_cleanup(combined, created_dirs)
}

fn enrich_backup_records(
    receipts: &mut [WriteReceipt],
    files: &[RestoreFile],
) -> Result<(), AppError> {
    for (receipt, file) in receipts.iter_mut().zip(files.iter()) {
        let Some(record) = receipt.backup.as_mut() else {
            continue;
        };
        let backup_path = PathBuf::from(&record.path);
        let metadata = fs::symlink_metadata(&backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("restore safety backup is missing: {error}"),
            )
        })?;
        if is_link_like(&metadata) || !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "restore safety backup must be a regular file",
            ));
        }
        if !mode_matches(&backup_path, OWNER_ONLY_MODE)? {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                format!(
                    "restore safety backup is not owner-only: {}",
                    backup_path.display()
                ),
            ));
        }
        let actual_bytes = fs::read(&backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("cannot verify restore safety backup: {error}"),
            )
        })?;
        let actual_hash = sms_foundation::sha256_bytes(&actual_bytes);
        if actual_hash != record.sha256 || actual_bytes.len() as u64 != record.bytes {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "restore safety backup hash does not match recorded digest",
            ));
        }
        record.mode = OWNER_ONLY_MODE;
        record.sensitive = file.sensitive || record.sensitive;
        record.windows_acl = cfg!(windows).then(|| "protected-current-user-dacl".to_string());
    }
    Ok(())
}

fn verify_committed_files(
    files: &[RestoreFile],
    pre_states: &[PreState],
    receipts: &[WriteReceipt],
) -> Result<(), AppError> {
    if receipts.len() != files.len() {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "transaction returned an unexpected number of write receipts",
        ));
    }
    for ((file, pre), receipt) in files.iter().zip(pre_states.iter()).zip(receipts.iter()) {
        let target = file.target.as_path();
        let actual = fs::read(target).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("cannot verify restored file {}: {error}", target.display()),
            )
        })?;
        if actual != file.bytes || sms_foundation::sha256_bytes(&actual) != receipt.sha256 {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                format!(
                    "restored file does not match expected bytes: {}",
                    target.display()
                ),
            ));
        }
        let expected_mode = if file.sensitive {
            OWNER_ONLY_MODE
        } else if pre.existed {
            pre.mode.unwrap_or(DEFAULT_MODE)
        } else {
            DEFAULT_MODE
        };
        if !mode_matches(target, expected_mode)? {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                format!(
                    "restored file mode does not match expected permissions: {}",
                    target.display()
                ),
            ));
        }
    }
    Ok(())
}

fn rollback_committed_files(
    pre_states: &[PreState],
    files: &[RestoreFile],
    receipts: &[WriteReceipt],
) -> Result<(), AppError> {
    let mut first_error = None;
    for (pre, _file) in pre_states.iter().zip(files.iter()) {
        let outcome = (|| -> Result<(), AppError> {
            if pre.existed {
                let backup_path = receipts
                    .iter()
                    .find(|receipt| receipt.path == pre.target)
                    .and_then(|receipt| receipt.backup.as_ref())
                    .map(|record| PathBuf::from(&record.path))
                    .ok_or_else(|| {
                        AppError::new(
                            ErrorCode::IntegrityMismatch,
                            "pre-existing restore target has no safety backup",
                        )
                    })?;
                let original = fs::read(&backup_path).map_err(|error| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        format!("cannot read rollback backup: {error}"),
                    )
                })?;
                AtomicFileStore::always().atomic_write_with_options(
                    &pre.target,
                    &original,
                    FileMode::Exact(pre.mode.unwrap_or(DEFAULT_MODE)),
                    AtomicWriteOptions { backup: false },
                )?;
                Ok(())
            } else if pre.target.exists() {
                remove_file_if_exists(&pre.target)?;
                Ok(())
            } else {
                Ok(())
            }
        })();
        if let Err(error) = outcome {
            if first_error.is_none() {
                first_error = Some(error);
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn build_restore_receipt(
    plan: &RecoveryPlan,
    receipts: Vec<WriteReceipt>,
    sensitivity: Sensitivity,
    now: chrono::DateTime<Utc>,
) -> Result<RestoreReceipt, AppError> {
    let restored: Vec<String> = receipts
        .iter()
        .map(|receipt| receipt.path.to_string_lossy().into_owned())
        .collect();
    let first_backup: Option<BackupRecord> = receipts.iter().find_map(|item| item.backup.clone());
    let items: Vec<OperationTargetReceipt> = receipts
        .iter()
        .map(|receipt| OperationTargetReceipt {
            backup: receipt.backup.clone(),
            changed: true,
            error: None,
            recovery: Some(sms_contracts::RecoveryHint {
                clients: Vec::new(),
                kind: sms_contracts::RecoveryKind::RestoreBackup,
                message: Some(format!("restore again from backup id {}", plan.backup_id)),
                path: receipt.backup.as_ref().map(|backup| backup.path.clone()),
                skill: None,
            }),
            status: ReceiptStatus::Succeeded,
            target: receipt.path.to_string_lossy().into_owned(),
            verification: VerificationState::Verified,
        })
        .collect();
    let receipt = OperationReceipt {
        action: "restore_backup".to_string(),
        backup: first_backup.clone(),
        changed: restored.clone(),
        id: Uuid::new_v4().to_string(),
        items,
        occurred_at: now,
        recovery: None,
        sensitivity,
        status: ReceiptStatus::Succeeded,
        targets: restored.clone(),
        verification: VerificationState::Verified,
    };
    Ok(RestoreReceipt {
        backup: first_backup,
        receipt,
        restored,
    })
}
