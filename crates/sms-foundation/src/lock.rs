use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use fs2::FileExt;
use sms_contracts::{AppError, ErrorCode};

#[derive(Debug)]
pub struct FileLock {
    file: File,
    path: PathBuf,
}

impl FileLock {
    pub fn acquire(path: &Path) -> Result<Self, AppError> {
        let file = open_lock_file(path)?;
        FileExt::lock_exclusive(&file).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot acquire lock {}: {error}", path.display()),
            )
        })?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    pub fn try_acquire(path: &Path) -> Result<Option<Self>, AppError> {
        let file = open_lock_file(path)?;
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => Ok(Some(Self {
                file,
                path: path.to_path_buf(),
            })),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot try-lock {}: {error}", path.display()),
            )),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

fn open_lock_file(path: &Path) -> Result<File, AppError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if !parent.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("lock parent directory does not exist: {}", parent.display()),
            ));
        }
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot open lock file {}: {error}", path.display()),
        )
    })
}
