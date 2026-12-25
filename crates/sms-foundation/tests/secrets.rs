use std::fs;
use std::sync::Mutex;

use sms_contracts::{AppError, ErrorCode};
use sms_foundation::permissions::mode_matches;
use sms_foundation::secrets::{
    classify_keyring_error, generate_secret_value, get_or_create_secret, KeyringSecretStore,
    SecretFileStore, SecretKey, SecretState, SecretStore, SecretValue,
};
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, FileMode};

fn key() -> SecretKey {
    SecretKey::new("skill-mcp-studio", "synthetic-account")
}

#[test]
fn secret_value_redacts_debug_display_and_serialization() {
    let value = SecretValue::from_utf8("synthetic-secret-material");
    assert_eq!(format!("{value:?}"), "SecretValue([REDACTED])");
    assert_eq!(format!("{value}"), "[REDACTED]");
    assert_eq!(serde_json::to_string(&value).unwrap(), "\"[REDACTED]\"");
    assert_eq!(
        value.with_secret(|bytes| bytes.to_vec()),
        b"synthetic-secret-material"
    );
    assert_eq!(value.expose_secret().len(), 25);
    assert_eq!(value.len(), 25);
    assert!(!value.is_empty());
}

#[test]
fn secret_file_store_round_trips_atomically_with_owner_only_permissions() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("credential");
    let store = SecretFileStore::new(&path);
    assert!(matches!(store.state(&key()), SecretState::Missing));
    assert!(store.get(&key()).unwrap().is_none());

    store
        .set(&key(), SecretValue::from_utf8("first-value"))
        .unwrap();
    assert!(matches!(store.state(&key()), SecretState::Present));
    assert_eq!(
        store.get(&key()).unwrap().unwrap().expose_secret(),
        b"first-value"
    );
    assert!(sms_foundation::permissions::mode_matches(&path, 0o600).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    store
        .set(&key(), SecretValue::from_utf8("second-value"))
        .unwrap();
    assert_eq!(
        store.get(&key()).unwrap().unwrap().expose_secret(),
        b"second-value"
    );
    let entries: Vec<String> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["credential"]);

    store.delete(&key()).unwrap();
    assert!(matches!(store.state(&key()), SecretState::Missing));
    assert!(store.get(&key()).unwrap().is_none());
    store.delete(&key()).unwrap();
}

#[test]
fn windows_protected_dacl() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("credential");
    fs::write(&path, b"loose-existing").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let store = SecretFileStore::new(&path);
    store
        .set(&key(), SecretValue::from_utf8("replacement-secret"))
        .unwrap();
    assert!(mode_matches(&path, 0o600).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        store.get(&key()).unwrap().unwrap().expose_secret(),
        b"replacement-secret"
    );

    let legacy_backup = temp.path().join("credential.bak-20200101T000000Z-deadbeef");
    fs::write(&legacy_backup, b"old-loose-backup").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&legacy_backup, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let backup = AtomicFileStore::always().backup_sensitive(&path).unwrap();
    assert_ne!(std::path::Path::new(&backup.path), legacy_backup.as_path());
    assert_eq!(backup.mode, 0o600);
    assert!(backup.sensitive);
    assert!(mode_matches(std::path::Path::new(&backup.path), 0o600).unwrap());
    assert_eq!(fs::read(&legacy_backup).unwrap(), b"old-loose-backup");
}

#[test]
fn windows_secret_file_protected_dacl() {
    let temp = tempdir().unwrap();
    let source = temp.path().join("source-config");
    fs::write(&source, b"synthetic-secret-config").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let store = SecretFileStore::new(temp.path().join("credential"));
    store
        .set(&key(), SecretValue::from_utf8("synthetic-file-secret"))
        .unwrap();
    assert!(mode_matches(store.path(), 0o600).unwrap());
    let backup = AtomicFileStore::always().backup_sensitive(&source).unwrap();
    assert_eq!(backup.mode, 0o600);
    assert!(backup.sensitive);
    assert!(mode_matches(std::path::Path::new(&backup.path), 0o600).unwrap());
    #[cfg(windows)]
    {
        assert!(mode_matches(store.path(), 0o600).unwrap());
    }
    let receipt = AtomicFileStore::always()
        .atomic_write_with_options(
            store.path(),
            b"synthetic-replacement",
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )
        .unwrap();
    assert!(receipt.verified);
    assert!(mode_matches(store.path(), 0o600).unwrap());
}

#[test]
fn unix_secret_created_0600_without_chmod_window() {
    let temp = tempdir().unwrap();
    let (probe, probe_file) =
        sms_foundation::permissions::create_new_secure_file(temp.path(), "mode-probe").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&probe).unwrap().permissions().mode() & 0o777,
            0o600,
            "temporary secret file must be born owner-only before any chmod"
        );
    }
    drop(probe_file);
    fs::remove_file(&probe).unwrap();

    let path = temp.path().join("credential");
    let store = SecretFileStore::new(&path);
    store
        .set(&key(), SecretValue::from_utf8("first-synthetic-"))
        .unwrap();
    assert!(mode_matches(&path, 0o600).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    store
        .set(&key(), SecretValue::from_utf8("second-synthetic-"))
        .unwrap();
    assert!(mode_matches(&path, 0o600).unwrap());
    let names: Vec<String> = fs::read_dir(temp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["credential"]);
}

#[cfg(unix)]
#[test]
fn secret_file_store_rejects_symlinks_and_loose_permissions() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let temp = tempdir().unwrap();
    let target = temp.path().join("target");
    std::fs::write(&target, b"secret").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = temp.path().join("credential-link");
    symlink(&target, &link).unwrap();
    let store = SecretFileStore::new(&link);
    assert_eq!(store.state(&key()), SecretState::AccessDenied);
    assert_eq!(
        store.get(&key()).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        store
            .set(&key(), SecretValue::from_utf8("replacement"))
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let loose = temp.path().join("loose");
    std::fs::write(&loose, b"secret").unwrap();
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();
    let loose_store = SecretFileStore::new(&loose);
    assert_eq!(loose_store.state(&key()), SecretState::AccessDenied);
    assert_eq!(
        loose_store.get(&key()).unwrap_err().code,
        ErrorCode::CredentialDenied
    );
}

#[test]
fn keyring_errors_map_to_the_shared_secret_state_enum() {
    assert_eq!(
        classify_keyring_error(&keyring::Error::NoEntry),
        SecretState::Missing
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::NoStorageAccess(Box::new(
            std::io::Error::new(std::io::ErrorKind::PermissionDenied, "locked")
        ))),
        SecretState::AccessDenied
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::PlatformFailure(Box::new(
            std::io::Error::new(std::io::ErrorKind::TimedOut, "timed out")
        ))),
        SecretState::Timeout
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::PlatformFailure(Box::new(
            std::io::Error::other("backend failure")
        ))),
        SecretState::BackendError
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::PlatformFailure(Box::new(
            std::io::Error::other("OSStatus error -25300")
        ))),
        SecretState::Missing
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::PlatformFailure(Box::new(
            std::io::Error::other("OSStatus error -25294")
        ))),
        SecretState::Missing
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::PlatformFailure(Box::new(
            std::io::Error::other("OSStatus error -25307")
        ))),
        SecretState::Missing
    );
    assert_eq!(
        classify_keyring_error(&keyring::Error::BadEncoding(vec![0xff])),
        SecretState::BackendError
    );
    assert_eq!(
        KeyringSecretStore::new().state(&SecretKey::new("", "x")),
        SecretState::BackendError
    );
}

struct FakeStore {
    state: SecretState,
    value: Mutex<Option<SecretValue>>,
    set_calls: Mutex<usize>,
}

impl FakeStore {
    fn new(state: SecretState, value: Option<SecretValue>) -> Self {
        Self {
            state,
            value: Mutex::new(value),
            set_calls: Mutex::new(0),
        }
    }
}

impl SecretStore for FakeStore {
    fn get(&self, _key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        if let Some(value) = self.value.lock().unwrap().clone() {
            return Ok(Some(value));
        }
        match self.state {
            SecretState::Present => Ok(None),
            SecretState::Missing => Ok(None),
            SecretState::AccessDenied => {
                Err(AppError::new(ErrorCode::CredentialDenied, "access denied"))
            }
            SecretState::Timeout => Err(AppError::new(
                ErrorCode::ExecutionError,
                "credential backend timed out",
            )),
            SecretState::BackendError => Err(AppError::new(
                ErrorCode::ExecutionError,
                "credential backend error",
            )),
        }
    }

    fn set(&self, _key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        *self.set_calls.lock().unwrap() += 1;
        *self.value.lock().unwrap() = Some(value);
        Ok(())
    }

    fn delete(&self, _key: &SecretKey) -> Result<(), AppError> {
        *self.value.lock().unwrap() = None;
        Ok(())
    }

    fn state(&self, _key: &SecretKey) -> SecretState {
        self.state
    }
}

#[test]
fn get_or_create_only_generates_on_explicit_missing_with_permission() {
    let missing = FakeStore::new(SecretState::Missing, None);
    let error = get_or_create_secret(&missing, &key(), false).unwrap_err();
    assert_eq!(error.code, ErrorCode::CredentialDenied);
    assert_eq!(*missing.set_calls.lock().unwrap(), 0);

    let created = get_or_create_secret(&missing, &key(), true).unwrap();
    assert_eq!(created.expose_secret().len(), 64);
    assert_eq!(*missing.set_calls.lock().unwrap(), 1);
    let again = get_or_create_secret(&missing, &key(), true).unwrap();
    assert_eq!(again.expose_secret(), created.expose_secret());
    assert_eq!(*missing.set_calls.lock().unwrap(), 1);

    for state in [
        SecretState::AccessDenied,
        SecretState::Timeout,
        SecretState::BackendError,
    ] {
        let store = FakeStore::new(state, None);
        assert!(get_or_create_secret(&store, &key(), true).is_err());
        assert_eq!(*store.set_calls.lock().unwrap(), 0);
    }

    let generated = generate_secret_value();
    assert_eq!(generated.expose_secret().len(), 64);
    assert_ne!(generated.expose_secret(), created.expose_secret());
}
