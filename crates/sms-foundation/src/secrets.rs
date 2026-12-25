use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rand::rngs::OsRng;
use rand::RngCore;
pub use sms_contracts::SecretState;
use sms_contracts::{AppError, ErrorCode};
use zeroize::Zeroizing;

use crate::fs_atomic::{AtomicFileStore, AtomicWriteOptions, FileMode};
use crate::paths::is_link_like;
use crate::permissions::{mode_matches, remove_file_if_exists, sync_parent_dir, SECRET_FILE_MODE};

pub const GENERATED_SECRET_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SecretKey {
    pub service: String,
    pub account: String,
}

impl SecretKey {
    pub fn new(service: impl Into<String>, account: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            account: account.into(),
        }
    }

    pub fn validate(&self) -> Result<(), AppError> {
        if self.service.trim().is_empty() || self.account.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "secret key service and account must be non-empty",
            ));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct SecretValue(Zeroizing<Vec<u8>>);

impl SecretValue {
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(Zeroizing::new(bytes.into()))
    }

    pub fn from_utf8(value: impl Into<String>) -> Self {
        Self::new(value.into().into_bytes())
    }

    pub fn expose_secret(&self) -> &[u8] {
        self.0.as_slice()
    }

    pub fn with_secret<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        f(self.expose_secret())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SecretValue([REDACTED])")
    }
}

impl std::fmt::Display for SecretValue {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

impl serde::Serialize for SecretValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str("[REDACTED]")
    }
}

pub trait SecretStore: Send + Sync {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError>;
    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError>;
    fn delete(&self, key: &SecretKey) -> Result<(), AppError>;
    fn state(&self, key: &SecretKey) -> SecretState;
}

/// Single-file secret store used for token/credential files.
pub struct SecretFileStore {
    path: PathBuf,
}

impl SecretFileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn inspect(&self) -> Result<Option<fs::Metadata>, SecretState> {
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(classify_io_error(&error)),
        }
    }
}

impl SecretStore for SecretFileStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        key.validate()?;
        let metadata = match self.inspect() {
            Ok(Some(metadata)) => metadata,
            Ok(None) => return Ok(None),
            Err(state) => return Err(state_to_error(state)),
        };
        if is_link_like(&metadata) || !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "credential file must be a regular file",
            ));
        }
        if !mode_matches(&self.path, SECRET_FILE_MODE).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect credential file permissions",
            )
        })? {
            return Err(AppError::new(
                ErrorCode::CredentialDenied,
                "credential file permissions are not owner-only",
            ));
        }
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(SecretValue::new(bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot read credential file: {:?}",
                    classify_io_error(&error)
                ),
            )),
        }
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        key.validate()?;
        AtomicFileStore::always().atomic_write_with_options(
            &self.path,
            value.expose_secret(),
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        key.validate()?;
        let removed = remove_file_if_exists(&self.path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot delete credential: {error}"),
            )
        })?;
        if removed {
            if let Some(parent) = self.path.parent() {
                sync_parent_dir(parent)?;
            }
        }
        Ok(())
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        if key.validate().is_err() {
            return SecretState::BackendError;
        }
        let metadata = match self.inspect() {
            Ok(Some(metadata)) => metadata,
            Ok(None) => return SecretState::Missing,
            Err(state) => return state,
        };
        if is_link_like(&metadata) || !metadata.is_file() {
            return SecretState::AccessDenied;
        }
        match mode_matches(&self.path, SECRET_FILE_MODE) {
            Ok(true) => SecretState::Present,
            Ok(false) => SecretState::AccessDenied,
            Err(_) => SecretState::BackendError,
        }
    }
}

/// Adapter over the platform keyring.
pub struct KeyringSecretStore;

impl KeyringSecretStore {
    pub fn new() -> Self {
        Self
    }
}

impl Default for KeyringSecretStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for KeyringSecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        key.validate()?;
        let entry = keyring::Entry::new(&key.service, &key.account).map_err(|_| {
            AppError::new(ErrorCode::ExecutionError, "credential backend unavailable")
        })?;
        match entry.get_password() {
            Ok(value) => Ok(Some(SecretValue::from_utf8(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(state_to_error(classify_keyring_error(&error))),
        }
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        key.validate()?;
        let text = std::str::from_utf8(value.expose_secret()).map_err(|_| {
            AppError::new(
                ErrorCode::InvalidArgument,
                "keyring secrets must be valid UTF-8",
            )
        })?;
        let entry = keyring::Entry::new(&key.service, &key.account).map_err(|_| {
            AppError::new(ErrorCode::ExecutionError, "credential backend unavailable")
        })?;
        entry
            .set_password(text)
            .map_err(|error| state_to_error(classify_keyring_error(&error)))
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        key.validate()?;
        let entry = keyring::Entry::new(&key.service, &key.account).map_err(|_| {
            AppError::new(ErrorCode::ExecutionError, "credential backend unavailable")
        })?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(state_to_error(classify_keyring_error(&error))),
        }
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        if key.validate().is_err() {
            return SecretState::BackendError;
        }
        let Ok(entry) = keyring::Entry::new(&key.service, &key.account) else {
            return SecretState::BackendError;
        };
        match entry.get_password() {
            Ok(_) => SecretState::Present,
            Err(error) => classify_keyring_error(&error),
        }
    }
}

pub fn classify_keyring_error(error: &keyring::Error) -> SecretState {
    match error {
        keyring::Error::NoEntry => SecretState::Missing,
        keyring::Error::NoStorageAccess(_) => SecretState::AccessDenied,
        keyring::Error::PlatformFailure(inner) => {
            let message = inner.to_string().to_ascii_lowercase();
            if message.contains("timeout")
                || message.contains("timed out")
                || message.contains("deadline")
            {
                SecretState::Timeout
            } else if message.contains("-25300")
                || message.contains("-25291")
                || message.contains("-25294")
                || message.contains("-25295")
                || message.contains("-25307")
                || message.contains("no keychain")
                || message.contains("no such keychain")
                || message.contains("no default keychain")
                || message.contains("default keychain could not be found")
            {
                SecretState::Missing
            } else {
                SecretState::BackendError
            }
        }
        keyring::Error::BadEncoding(_)
        | keyring::Error::TooLong(_, _)
        | keyring::Error::Invalid(_, _)
        | keyring::Error::Ambiguous(_) => SecretState::BackendError,
        _ => SecretState::BackendError,
    }
}

pub fn get_or_create_secret(
    store: &dyn SecretStore,
    key: &SecretKey,
    allow_create: bool,
) -> Result<SecretValue, AppError> {
    key.validate()?;
    match store.get(key)? {
        Some(value) => Ok(value),
        None if allow_create => {
            let generated = generate_secret_value();
            store.set(key, generated.clone())?;
            Ok(generated)
        }
        None => Err(AppError::new(
            ErrorCode::CredentialDenied,
            "credential is missing and creation is not allowed",
        )),
    }
}

pub fn generate_secret_value() -> SecretValue {
    let mut bytes = [0_u8; GENERATED_SECRET_BYTES];
    OsRng.fill_bytes(&mut bytes);
    SecretValue::from_utf8(hex::encode(bytes))
}

fn classify_io_error(error: &io::Error) -> SecretState {
    match error.kind() {
        io::ErrorKind::NotFound => SecretState::Missing,
        io::ErrorKind::PermissionDenied => SecretState::AccessDenied,
        io::ErrorKind::TimedOut => SecretState::Timeout,
        _ => SecretState::BackendError,
    }
}

fn state_to_error(state: SecretState) -> AppError {
    match state {
        SecretState::Present => {
            AppError::new(ErrorCode::ExecutionError, "unexpected credential state")
        }
        SecretState::Missing => AppError::new(ErrorCode::CredentialDenied, "credential is missing"),
        SecretState::AccessDenied => {
            AppError::new(ErrorCode::CredentialDenied, "credential access was denied")
        }
        SecretState::Timeout => {
            AppError::new(ErrorCode::ExecutionError, "credential backend timed out")
        }
        SecretState::BackendError => {
            AppError::new(ErrorCode::ExecutionError, "credential backend error")
        }
    }
}
