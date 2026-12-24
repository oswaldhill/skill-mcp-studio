use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use sms_contracts::ErrorCode;
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::{
    AlwaysVerify, FaultPlan, FileLock, FileMode, FileTransaction, RecoveryOutcome, TransactionLog,
    TransactionState, TransactionWrite,
};

fn write_file(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).unwrap();
    set_mode(path, mode);
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

fn assert_mode(path: &Path, expected: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let actual = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(actual, expected, "mode mismatch for {}", path.display());
    }
    #[cfg(not(unix))]
    {
        let _ = (path, expected);
    }
}

fn files_with_extension(dir: &Path, extension: &str) -> Vec<PathBuf> {
    if !dir.exists() {
        return Vec::new();
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some(extension))
        .collect();
    paths.sort();
    paths
}

fn log_files(log_dir: &Path) -> Vec<PathBuf> {
    files_with_extension(log_dir, "json")
}

fn temp_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".transaction."))
        })
        .collect()
}

fn backup_files(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .collect();
    paths.sort();
    paths
}

fn read_single_log(log_dir: &Path) -> (PathBuf, TransactionLog) {
    let paths = log_files(log_dir);
    assert_eq!(paths.len(), 1, "expected one transaction log: {paths:?}");
    let log: TransactionLog = serde_json::from_slice(&fs::read(&paths[0]).unwrap()).unwrap();
    (paths[0].clone(), log)
}

fn write_log(path: &Path, log: &TransactionLog) {
    fs::write(path, serde_json::to_vec_pretty(log).unwrap()).unwrap();
}

fn log_path(log_dir: &Path, id: &str) -> PathBuf {
    log_dir.join(format!("{id}.json"))
}

#[test]
fn prepared_transaction_restores_before_commit() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let existing = temp.path().join("existing.txt");
    let created = temp.path().join("created.txt");
    write_file(&existing, b"old-existing", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let log = transaction
        .prepare(&[
            TransactionWrite {
                target: existing.clone(),
                bytes: b"new-existing".to_vec(),
                mode: FileMode::Preserve,
            },
            TransactionWrite {
                target: created.clone(),
                bytes: b"new-created".to_vec(),
                mode: FileMode::Secret0600,
            },
        ])
        .unwrap();
    assert_eq!(log.state, TransactionState::Prepared);
    assert_eq!(fs::read(&existing).unwrap(), b"old-existing");
    assert!(!created.exists());

    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&existing).unwrap(), b"old-existing");
    assert_mode(&existing, 0o640);
    assert!(!created.exists());
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
    assert_eq!(backup_files(temp.path()).len(), 1);
    assert!(transaction.recover_pending().unwrap().is_empty());
}

#[test]
fn interrupted_rollback_resumes_idempotently() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let targets = [
        temp.path().join("first.txt"),
        temp.path().join("second.txt"),
        temp.path().join("third.txt"),
    ];
    let old = [b"old-first".as_slice(), b"old-second", b"old-third"];
    let modes = [0o640, 0o600, 0o644];
    for ((target, bytes), mode) in targets.iter().zip(old).zip(modes) {
        write_file(target, bytes, mode);
    }
    let transaction = FileTransaction::new(log_dir.clone());
    let writes: Vec<TransactionWrite> = targets
        .iter()
        .enumerate()
        .map(|(index, target)| TransactionWrite {
            target: target.clone(),
            bytes: format!("new-{index}").into_bytes(),
            mode: FileMode::Preserve,
        })
        .collect();
    let log = transaction.prepare(&writes).unwrap();
    let mut log = log;
    for entry in &log.entries {
        fs::rename(&entry.temp_path, &entry.target).unwrap();
    }
    let path = log_path(&log_dir, &log.id);

    // Simulate an interrupted rollback: the last entry was restored and marked,
    // while the first two entries remain in their post-write state.
    let last = &log.entries[2];
    let backup = last.backup_path.as_ref().unwrap();
    fs::write(&last.target, fs::read(backup).unwrap()).unwrap();
    assert_mode(&last.target, modes[2]);
    log.state = TransactionState::RollingBack;
    log.entries[2].restored = true;
    write_log(&path, &log);

    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    for ((target, bytes), mode) in targets.iter().zip(old).zip(modes) {
        assert_eq!(fs::read(target).unwrap(), bytes);
        assert_mode(target, mode);
    }
    assert_eq!(backup_files(temp.path()).len(), 3);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
    assert!(transaction.recover_pending().unwrap().is_empty());
}

#[test]
fn rolled_back_transaction_verifies_pre_state_before_cleanup() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let existing = temp.path().join("existing.txt");
    let created = temp.path().join("created.txt");
    write_file(&existing, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let mut log = transaction
        .prepare(&[
            TransactionWrite {
                target: existing.clone(),
                bytes: b"new".to_vec(),
                mode: FileMode::Preserve,
            },
            TransactionWrite {
                target: created.clone(),
                bytes: b"created".to_vec(),
                mode: FileMode::Secret0600,
            },
        ])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    log.state = TransactionState::RolledBack;
    write_log(&path, &log);

    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&existing).unwrap(), b"old");
    assert_mode(&existing, 0o640);
    assert!(!created.exists());
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
}

#[test]
fn rolled_back_transaction_with_wrong_pre_state_is_blocked() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let mut log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    fs::rename(&log.entries[0].temp_path, &target).unwrap();
    log.state = TransactionState::RolledBack;
    write_log(&path, &log);

    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert!(path.is_file());
}

#[test]
fn crash_after_commit_rolls_forward() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::with_faults(
        log_dir.clone(),
        std::sync::Arc::new(AlwaysVerify),
        FaultPlan {
            fail_after_commit: true,
            ..FaultPlan::default()
        },
    );
    let error = transaction
        .apply(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert_eq!(fs::read(&target).unwrap(), b"new");
    let (_, log) = read_single_log(&log_dir);
    assert_eq!(log.state, TransactionState::Committed);

    let recovered = FileTransaction::new(log_dir.clone())
        .recover_pending()
        .unwrap();
    assert_eq!(
        recovered,
        vec![RecoveryOutcome::Committed {
            transaction_id: log.id
        }]
    );
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert_mode(&target, 0o640);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
}

#[test]
fn fault_injection_before_during_after_replace_rolls_back_all_targets() {
    let cases = [
        (
            "before first replace",
            FaultPlan {
                fail_before_replace: Some(0),
                ..FaultPlan::default()
            },
        ),
        (
            "before second replace",
            FaultPlan {
                fail_before_replace: Some(1),
                ..FaultPlan::default()
            },
        ),
        (
            "after first replace",
            FaultPlan {
                fail_after_replace: Some(0),
                ..FaultPlan::default()
            },
        ),
        (
            "after last replace",
            FaultPlan {
                fail_after_replace: Some(1),
                ..FaultPlan::default()
            },
        ),
        (
            "directory sync",
            FaultPlan {
                fail_sync_dir: true,
                ..FaultPlan::default()
            },
        ),
    ];

    for (label, faults) in cases {
        let temp = tempdir().unwrap();
        let log_dir = temp.path().join("transactions");
        let first = temp.path().join("first.txt");
        let second = temp.path().join("second.txt");
        let created = temp.path().join("created.txt");
        write_file(&first, b"old-first", 0o640);
        write_file(&second, b"old-second", 0o600);
        let transaction = FileTransaction::with_faults(
            log_dir.clone(),
            std::sync::Arc::new(AlwaysVerify),
            faults,
        );
        let error = transaction
            .apply(&[
                TransactionWrite {
                    target: first.clone(),
                    bytes: b"new-first".to_vec(),
                    mode: FileMode::Secret0600,
                },
                TransactionWrite {
                    target: second.clone(),
                    bytes: b"new-second".to_vec(),
                    mode: FileMode::Secret0600,
                },
                TransactionWrite {
                    target: created.clone(),
                    bytes: b"new-created".to_vec(),
                    mode: FileMode::Secret0600,
                },
            ])
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ExecutionError, "{label}");
        assert_eq!(fs::read(&first).unwrap(), b"old-first", "{label}");
        assert_eq!(fs::read(&second).unwrap(), b"old-second", "{label}");
        assert_mode(&first, 0o640);
        assert_mode(&second, 0o600);
        assert!(!created.exists(), "{label}");
        assert!(log_files(&log_dir).is_empty(), "{label}");
        assert!(temp_files(temp.path()).is_empty(), "{label}");
    }
}

#[test]
fn sha_conflict_aborts_before_any_write() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let mut log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    let log_before = fs::read(&path).unwrap();
    let temp_before = temp_files(temp.path());
    let backups_before = backup_files(temp.path());

    write_file(&target, b"external-edit", 0o640);
    let error = transaction.commit_prepared(&mut log).unwrap_err();
    assert_eq!(error.code, ErrorCode::StalePreview);
    assert_eq!(fs::read(&target).unwrap(), b"external-edit");
    assert_eq!(fs::read(&path).unwrap(), log_before);
    assert_eq!(temp_files(temp.path()), temp_before);
    assert_eq!(backup_files(temp.path()), backups_before);
}

#[test]
fn corrupt_transaction_log_fails_without_partial_write() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    fs::create_dir_all(&log_dir).unwrap();
    let broken = log_dir.join("broken.json");
    let original = b"{not-json";
    fs::write(&broken, original).unwrap();
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir);
    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(fs::read(&broken).unwrap(), original);
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert_eq!(backup_files(temp.path()).len(), 0);
}

#[test]
fn truncated_transaction_log_fails_without_partial_write() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    let full = fs::read(&path).unwrap();
    let truncated = full[..full.len() / 2].to_vec();
    fs::write(&path, &truncated).unwrap();
    let temps_before = temp_files(temp.path());

    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(fs::read(&path).unwrap(), truncated);
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert_eq!(temp_files(temp.path()), temps_before);
}

#[cfg(unix)]
#[test]
fn symlink_swap_and_parent_replacement_are_rejected() {
    use std::os::unix::fs::symlink;

    // Symlink swap of an existing target after prepare must not replace the link.
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("target.txt");
    let outside = temp.path().join("outside.txt");
    write_file(&target, b"old", 0o640);
    fs::write(&outside, b"outside-original").unwrap();
    let transaction = FileTransaction::new(log_dir.clone());
    let mut log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    let log_before = fs::read(&path).unwrap();
    fs::remove_file(&target).unwrap();
    symlink(&outside, &target).unwrap();

    let error = transaction.commit_prepared(&mut log).unwrap_err();
    assert_eq!(error.code, ErrorCode::StalePreview);
    assert_eq!(fs::read(&outside).unwrap(), b"outside-original");
    assert!(fs::symlink_metadata(&target)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&path).unwrap(), log_before);

    // Replacing the target parent with a symlink must abort before any write.
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let live = temp.path().join("live");
    let moved = temp.path().join("moved");
    let outside_dir = temp.path().join("outside");
    fs::create_dir_all(&live).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    let target = live.join("file.txt");
    let outside_file = outside_dir.join("file.txt");
    write_file(&target, b"old-inside", 0o640);
    fs::write(&outside_file, b"outside-must-stay").unwrap();
    let transaction = FileTransaction::new(log_dir.clone());
    let mut log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    let path = log_path(&log_dir, &log.id);
    let log_before = fs::read(&path).unwrap();
    fs::rename(&live, &moved).unwrap();
    symlink(&outside_dir, &live).unwrap();

    let error = transaction.commit_prepared(&mut log).unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(fs::read(&outside_file).unwrap(), b"outside-must-stay");
    assert!(fs::symlink_metadata(&live)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read(&path).unwrap(), log_before);
}

#[test]
fn transaction_lock_helper() {
    let Some(lock_path) = std::env::var_os("SMS_TX_LOCK_PATH") else {
        return;
    };
    let ready = PathBuf::from(std::env::var_os("SMS_TX_LOCK_READY").unwrap());
    let release = PathBuf::from(std::env::var_os("SMS_TX_LOCK_RELEASE").unwrap());
    let _held = FileLock::acquire(Path::new(&lock_path)).unwrap();
    fs::write(&ready, b"ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !release.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn concurrent_lock_prevents_apply_until_holder_releases() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    fs::create_dir_all(&log_dir).unwrap();
    let lock_path = log_dir.join(".transaction.lock");
    let ready = temp.path().join("lock-ready");
    let release = temp.path().join("lock-release");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);

    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "transaction_lock_helper", "--nocapture"])
        .env("SMS_TX_LOCK_PATH", &lock_path)
        .env("SMS_TX_LOCK_READY", &ready)
        .env("SMS_TX_LOCK_RELEASE", &release)
        .spawn()
        .unwrap();
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            Instant::now() < ready_deadline,
            "lock helper did not become ready"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(FileLock::try_acquire(&lock_path).unwrap().is_none());

    let (sender, receiver) = mpsc::channel();
    let worker_log_dir = log_dir.clone();
    let worker_target = target.clone();
    let worker = thread::spawn(move || {
        let transaction = FileTransaction::new(worker_log_dir);
        let result = transaction.apply(&[TransactionWrite {
            target: worker_target,
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }]);
        sender.send(result).unwrap();
    });
    match receiver.recv_timeout(Duration::from_millis(200)) {
        Err(RecvTimeoutError::Timeout) => {}
        other => panic!("transaction did not wait for the lock: {other:?}"),
    }

    fs::write(&release, b"release").unwrap();
    let receipts = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("transaction should finish after lock release")
        .unwrap();
    assert_eq!(receipts.len(), 1);
    worker.join().unwrap();
    assert!(holder.wait().unwrap().success());
    assert_eq!(fs::read(&target).unwrap(), b"new");
}
