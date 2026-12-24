use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use sms_contracts::ErrorCode;
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::{
    AlwaysReject, AlwaysVerify, AtomicFileStore, AtomicWriteOptions, FileMode, FnVerifyPolicy,
    VerifyPolicy,
};

fn file_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[cfg(unix)]
fn assert_mode(path: &std::path::Path, expected: u32) {
    use std::os::unix::fs::PermissionsExt;
    let actual = fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(actual, expected);
}

#[cfg(not(unix))]
fn assert_mode(_path: &std::path::Path, _expected: u32) {}

#[test]
fn atomic_write_preserves_mode_and_backs_up_real_bytes() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("config.yaml");
    fs::write(&target, b"old").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    }

    let store = AtomicFileStore::always();
    let receipt = store
        .atomic_write(&target, b"new", FileMode::Preserve)
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert!(receipt.verified);
    assert_eq!(receipt.bytes_written, 3);
    assert_eq!(receipt.sha256, sms_foundation::sha256_bytes(b"new"));
    #[cfg(unix)]
    {
        assert_eq!(receipt.mode, 0o640);
        assert_mode(&target, 0o640);
    }

    let backup = receipt
        .backup
        .expect("existing target must create a backup");
    let backup_path = std::path::PathBuf::from(&backup.path);
    assert!(backup_path.is_file());
    assert_eq!(fs::read(&backup_path).unwrap(), b"old");
    assert_eq!(backup.sha256, sms_foundation::sha256_bytes(b"old"));
    #[cfg(unix)]
    assert_mode(&backup_path, 0o640);

    let names = file_names(temp.path());
    assert_eq!(
        names.len(),
        2,
        "only target and backup may remain: {names:?}"
    );
    assert!(!names.iter().any(|name| name.starts_with(".atomic.")));
}

#[test]
fn secret_mode_is_exact_and_new_files_have_no_backup() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("ai_config.json");
    let store = AtomicFileStore::always();
    let receipt = store
        .atomic_write(&target, b"{}", FileMode::Secret0600)
        .unwrap();
    assert_eq!(receipt.mode, 0o600);
    assert!(receipt.backup.is_none());
    assert_mode(&target, 0o600);

    let exact = temp.path().join("exact.txt");
    let receipt = store
        .atomic_write(&exact, b"x", FileMode::Exact(0o600))
        .unwrap();
    assert_eq!(receipt.mode, 0o600);
    assert_mode(&exact, 0o600);
}

#[test]
fn verification_failure_restores_original_or_removes_new_target() {
    let temp = tempdir().unwrap();
    let existing = temp.path().join("existing.txt");
    fs::write(&existing, b"original").unwrap();
    let store = AtomicFileStore::new(Arc::new(AlwaysReject));
    let error = store
        .atomic_write(&existing, b"replacement", FileMode::Preserve)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    assert_eq!(fs::read(&existing).unwrap(), b"original");

    let new_target = temp.path().join("new.txt");
    let error = store
        .atomic_write(&new_target, b"replacement", FileMode::Secret0600)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    assert!(!new_target.exists());
    assert!(!file_names(temp.path())
        .iter()
        .any(|name| name.starts_with(".atomic.")));
}

#[test]
fn fn_verify_policy_adapter_is_called_and_no_backup_option_is_honored() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("file.txt");
    let called = Arc::new(AtomicBool::new(false));
    let called_clone = Arc::clone(&called);
    let policy = FnVerifyPolicy(move |path: &std::path::Path, expected: &[u8]| {
        assert_eq!(fs::read(path).unwrap(), expected);
        called_clone.store(true, Ordering::SeqCst);
        Ok(())
    });
    let store = AtomicFileStore::new(Arc::new(policy));
    store
        .atomic_write_with_options(
            &target,
            b"data",
            FileMode::Preserve,
            AtomicWriteOptions { backup: false },
        )
        .unwrap();
    assert!(called.load(Ordering::SeqCst));
    assert_eq!(file_names(temp.path()), vec!["file.txt".to_string()]);
}

#[test]
fn backup_and_sensitive_backup_return_existing_records() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("secret.json");
    fs::write(&target, b"{\"token\":\"value\"}").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let store = AtomicFileStore::always();
    let normal = store.backup(&target).unwrap();
    assert!(!normal.sensitive);
    assert!(std::path::Path::new(&normal.path).is_file());
    assert_eq!(
        sms_foundation::sha256_file(std::path::Path::new(&normal.path)).unwrap(),
        normal.sha256
    );

    let sensitive = store.backup_sensitive(&target).unwrap();
    assert!(sensitive.sensitive);
    assert_eq!(sensitive.mode, 0o600);
    assert_mode(std::path::Path::new(&sensitive.path), 0o600);
    assert_eq!(
        fs::read(&sensitive.path).unwrap(),
        fs::read(&target).unwrap()
    );
}

#[test]
fn always_verify_accepts_matching_target() {
    let temp = tempdir().unwrap();
    let target = temp.path().join("file.txt");
    fs::write(&target, b"abc").unwrap();
    AlwaysVerify.verify(&target, b"abc").unwrap();
    assert!(AlwaysVerify.verify(&target, b"different").is_err());
}
