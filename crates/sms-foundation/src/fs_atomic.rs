use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use sms_contracts::{AppError, BackupRecord, ErrorCode};
use uuid::Uuid;

use crate::hash::{sha256_bytes, sha256_file};
use crate::paths::is_link_like;
use crate::permissions::{
    apply_file_mode, create_new_secure_file, file_mode_bits, mode_matches, remove_file_if_exists,
    replace_file_atomic, sync_parent_dir, DEFAULT_FILE_MODE, SECRET_FILE_MODE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileMode {
    Preserve,
    Exact(u32),
    Secret0600,
}

impl FileMode {
    pub fn resolve(self, existing: Option<u32>) -> u32 {
        match self {
            Self::Preserve => existing.unwrap_or(DEFAULT_FILE_MODE),
            Self::Exact(mode) => mode & 0o7777,
            Self::Secret0600 => SECRET_FILE_MODE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtomicWriteOptions {
    pub backup: bool,
}

impl Default for AtomicWriteOptions {
    fn default() -> Self {
        Self { backup: true }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WriteReceipt {
    pub path: PathBuf,
    pub bytes_written: u64,
    pub sha256: String,
    pub mode: u32,
    pub backup: Option<BackupRecord>,
    pub verified: bool,
}

pub trait VerifyPolicy: Send + Sync {
    fn verify(&self, target: &Path, expected: &[u8]) -> Result<(), AppError>;
}

pub struct FnVerifyPolicy<F>(pub F);

impl<F> VerifyPolicy for FnVerifyPolicy<F>
where
    F: Fn(&Path, &[u8]) -> Result<(), AppError> + Send + Sync,
{
    fn verify(&self, target: &Path, expected: &[u8]) -> Result<(), AppError> {
        (self.0)(target, expected)
    }
}

#[derive(Debug, Default)]
pub struct AlwaysVerify;

impl VerifyPolicy for AlwaysVerify {
    fn verify(&self, target: &Path, expected: &[u8]) -> Result<(), AppError> {
        let actual = fs::read(target).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("cannot verify {}: {error}", target.display()),
            )
        })?;
        if actual != expected {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                format!(
                    "written bytes do not match expected content: {}",
                    target.display()
                ),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct AlwaysReject;

impl VerifyPolicy for AlwaysReject {
    fn verify(&self, target: &Path, _expected: &[u8]) -> Result<(), AppError> {
        Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("verification rejected: {}", target.display()),
        ))
    }
}

#[derive(Clone)]
pub struct AtomicFileStore {
    verifier: Arc<dyn VerifyPolicy>,
}

impl AtomicFileStore {
    pub fn new(verifier: Arc<dyn VerifyPolicy>) -> Self {
        Self { verifier }
    }

    pub fn always() -> Self {
        Self::new(Arc::new(AlwaysVerify))
    }

    pub fn atomic_write(
        &self,
        target: &Path,
        bytes: &[u8],
        mode: FileMode,
    ) -> Result<WriteReceipt, AppError> {
        self.atomic_write_with_options(target, bytes, mode, AtomicWriteOptions::default())
    }

    pub fn atomic_write_with_options(
        &self,
        target: &Path,
        bytes: &[u8],
        mode: FileMode,
        options: AtomicWriteOptions,
    ) -> Result<WriteReceipt, AppError> {
        let parent = target.parent().ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("write target has no parent: {}", target.display()),
            )
        })?;
        if !parent.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("parent directory does not exist: {}", parent.display()),
            ));
        }
        if target.file_name().is_none() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("write target has no file name: {}", target.display()),
            ));
        }

        let existing_metadata = match fs::symlink_metadata(target) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect {}: {error}", target.display()),
                ));
            }
        };
        if let Some(metadata) = &existing_metadata {
            if is_link_like(metadata) {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("refusing to overwrite symlink: {}", target.display()),
                ));
            }
            if metadata.file_type().is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("refusing to overwrite directory: {}", target.display()),
                ));
            }
        }

        let existing_mode = existing_metadata
            .as_ref()
            .map(|metadata| file_mode_bits(metadata, DEFAULT_FILE_MODE));
        let desired_mode = mode.resolve(existing_mode);
        let existing_before = existing_metadata.is_some();
        let original_bytes = if existing_before {
            Some(fs::read(target).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read existing {}: {error}", target.display()),
                )
            })?)
        } else {
            None
        };
        let original_mode = existing_mode.unwrap_or(desired_mode);

        let (temp_path, mut temp_file) = create_new_secure_file(parent, "atomic")?;
        let write_result = (|| -> Result<(), AppError> {
            temp_file.write_all(bytes).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot write temporary file {}: {error}",
                        temp_path.display()
                    ),
                )
            })?;
            temp_file.flush().map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot flush temporary file {}: {error}",
                        temp_path.display()
                    ),
                )
            })?;
            temp_file.sync_all().map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot sync temporary file {}: {error}",
                        temp_path.display()
                    ),
                )
            })?;
            drop(temp_file);
            apply_file_mode(&temp_path, desired_mode)
        })();
        if let Err(error) = write_result {
            let _ = remove_file_if_exists(&temp_path);
            return Err(error);
        }

        let backup = if options.backup && existing_before {
            match self.backup(target) {
                Ok(record) => Some(record),
                Err(error) => {
                    let _ = remove_file_if_exists(&temp_path);
                    return Err(error);
                }
            }
        } else {
            None
        };

        if let Err(error) = replace_file_atomic(&temp_path, target) {
            let _ = remove_file_if_exists(&temp_path);
            return Err(error);
        }

        let post_check = (|| -> Result<(), AppError> {
            sync_parent_dir(parent)?;
            self.verifier.verify(target, bytes)?;
            if !mode_matches(target, desired_mode)? {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!("file mode mismatch after write: {}", target.display()),
                ));
            }
            Ok(())
        })();
        if let Err(error) = post_check {
            let rollback = self.rollback_target(
                target,
                existing_before,
                original_bytes.as_deref(),
                original_mode,
                backup.as_ref(),
            );
            return match rollback {
                Ok(()) => Err(error),
                Err(rollback_error) => {
                    Err(error.with_detail(format!("rollback also failed: {rollback_error}")))
                }
            };
        }

        Ok(WriteReceipt {
            path: target.to_path_buf(),
            bytes_written: bytes.len() as u64,
            sha256: sha256_bytes(bytes),
            mode: desired_mode,
            backup,
            verified: true,
        })
    }

    pub fn backup(&self, target: &Path) -> Result<BackupRecord, AppError> {
        self.backup_as(target, false, None)
    }

    pub fn backup_sensitive(&self, target: &Path) -> Result<BackupRecord, AppError> {
        self.backup_as(target, true, Some(SECRET_FILE_MODE))
    }

    fn backup_as(
        &self,
        target: &Path,
        sensitive: bool,
        forced_mode: Option<u32>,
    ) -> Result<BackupRecord, AppError> {
        let metadata = fs::symlink_metadata(target).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("cannot back up {}: {error}", target.display()),
            )
        })?;
        if is_link_like(&metadata) || metadata.file_type().is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("cannot back up non-regular file: {}", target.display()),
            ));
        }
        let parent = target.parent().ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("backup target has no parent: {}", target.display()),
            )
        })?;
        let file_name = target
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("backup target has no UTF-8 file name: {}", target.display()),
                )
            })?;
        let bytes = fs::read(target).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read {} for backup: {error}", target.display()),
            )
        })?;
        let source_mode = file_mode_bits(&metadata, DEFAULT_FILE_MODE);
        let backup_mode = forced_mode.unwrap_or(source_mode);
        let stamp = Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
        let suffix = Uuid::new_v4().simple().to_string();
        let backup_name = format!("{file_name}.bak-{stamp}-{}", &suffix[..8]);
        let backup_path = parent.join(backup_name);
        AtomicFileStore::always().atomic_write_with_options(
            &backup_path,
            &bytes,
            FileMode::Exact(backup_mode),
            AtomicWriteOptions { backup: false },
        )?;
        let sha256 = sha256_file(&backup_path)?;
        let written = fs::metadata(&backup_path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot verify backup {}: {error}", backup_path.display()),
            )
        })?;
        Ok(BackupRecord {
            path: backup_path.to_string_lossy().into_owned(),
            sha256,
            bytes: written.len(),
            mode: backup_mode,
            windows_acl: None,
            sensitive,
        })
    }

    fn rollback_target(
        &self,
        target: &Path,
        existing_before: bool,
        original_bytes: Option<&[u8]>,
        original_mode: u32,
        backup: Option<&BackupRecord>,
    ) -> Result<(), AppError> {
        if existing_before {
            let (bytes, mode) = if let Some(record) = backup {
                let bytes = fs::read(&record.path).map_err(|error| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        format!("cannot read rollback backup {}: {error}", record.path),
                    )
                })?;
                (bytes, record.mode)
            } else if let Some(bytes) = original_bytes {
                (bytes.to_vec(), original_mode)
            } else {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "no original content is available for rollback",
                ));
            };
            AtomicFileStore::always().atomic_write_with_options(
                target,
                &bytes,
                FileMode::Exact(mode),
                AtomicWriteOptions { backup: false },
            )?;
        } else {
            remove_file_if_exists(target)?;
            if let Some(parent) = target.parent() {
                sync_parent_dir(parent)?;
            }
        }
        Ok(())
    }
}
