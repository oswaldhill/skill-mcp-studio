use std::fs;
use std::path::Path;
use std::process::Command;

use sms_contracts::ErrorCode;
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::FileLock;

#[test]
fn try_acquire_releases_after_drop() {
    let temp = tempdir().unwrap();
    let lock_path = temp.path().join("work.lock");
    let first = FileLock::acquire(&lock_path).unwrap();
    assert_eq!(first.path(), lock_path.as_path());
    assert!(FileLock::try_acquire(&lock_path).unwrap().is_none());
    drop(first);
    let second = FileLock::try_acquire(&lock_path).unwrap();
    assert!(second.is_some());
}

#[test]
fn missing_lock_parent_is_rejected() {
    let temp = tempdir().unwrap();
    let error = FileLock::acquire(&temp.path().join("missing/work.lock")).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
}

#[test]
fn lock_probe_helper() {
    let Some(lock_path) = std::env::var_os("SMS_LOCK_PROBE_LOCK") else {
        return;
    };
    let result_path = std::env::var_os("SMS_LOCK_PROBE_RESULT").expect("probe result path");
    let acquired = FileLock::try_acquire(Path::new(&lock_path))
        .unwrap()
        .is_some();
    fs::write(result_path, if acquired { "true" } else { "false" }).unwrap();
}

#[test]
fn cross_process_lock_is_exclusive() {
    let temp = tempdir().unwrap();
    let lock_path = temp.path().join("cross-process.lock");
    let first = FileLock::acquire(&lock_path).unwrap();
    assert_eq!(run_probe(temp.path(), &lock_path, "held"), "false");
    drop(first);
    assert_eq!(run_probe(temp.path(), &lock_path, "released"), "true");
}

fn run_probe(dir: &Path, lock_path: &Path, label: &str) -> String {
    let result_path = dir.join(format!("probe-{label}.txt"));
    let executable = std::env::current_exe().unwrap();
    let status = Command::new(executable)
        .args(["--exact", "lock_probe_helper", "--nocapture"])
        .env("SMS_LOCK_PROBE_LOCK", lock_path)
        .env("SMS_LOCK_PROBE_RESULT", &result_path)
        .status()
        .unwrap();
    assert!(status.success(), "lock helper process failed");
    fs::read_to_string(result_path).unwrap()
}
