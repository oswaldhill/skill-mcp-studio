use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sms_contracts::ErrorCode;
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::{
    AlwaysReject, AlwaysVerify, FaultPlan, FileMode, FileTransaction, RecoveryOutcome,
    TransactionLog, TransactionState, TransactionWrite,
};

fn write_file(path: &Path, bytes: &[u8], mode: u32) {
    fs::write(path, bytes).unwrap();
    set_mode(path, mode);
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

#[cfg(unix)]
fn assert_mode(path: &Path, expected: u32) {
    use std::os::unix::fs::PermissionsExt;
    let actual = fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(actual, expected);
}

#[cfg(not(unix))]
fn assert_mode(_path: &Path, _expected: u32) {}

fn log_files(log_dir: &Path) -> Vec<PathBuf> {
    if !log_dir.exists() {
        return Vec::new();
    }
    let mut paths: Vec<PathBuf> = fs::read_dir(log_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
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
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .collect()
}

#[test]
fn apply_commits_existing_and_new_files_and_keeps_backups() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let existing = temp.path().join("existing.txt");
    let created = temp.path().join("created.txt");
    write_file(&existing, b"old-existing", 0o640);

    let transaction = FileTransaction::new(log_dir.clone());
    let receipts = transaction
        .apply(&[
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

    assert_eq!(receipts.len(), 2);
    assert_eq!(fs::read(&existing).unwrap(), b"new-existing");
    assert_eq!(fs::read(&created).unwrap(), b"new-created");
    assert_mode(&existing, 0o640);
    assert_mode(&created, 0o600);
    assert!(receipts[0].backup.is_some());
    assert!(receipts[1].backup.is_none());
    let backup = receipts[0].backup.as_ref().unwrap();
    assert_eq!(fs::read(&backup.path).unwrap(), b"old-existing");
    assert_mode(Path::new(&backup.path), 0o640);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
    assert_eq!(backup_files(temp.path()).len(), 1);
}

#[test]
fn prepared_transaction_restores_before_commit() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("existing.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let log = transaction
        .prepare(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap();
    assert_eq!(log.state, TransactionState::Prepared);
    assert_eq!(fs::read(&target).unwrap(), b"old");

    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert_mode(&target, 0o640);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
    assert_eq!(backup_files(temp.path()).len(), 1);
    assert!(transaction.recover_pending().unwrap().is_empty());
}

#[test]
fn prepared_conflict_restores_replaced_entries_but_not_external_target() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let first = temp.path().join("first.txt");
    let second = temp.path().join("second.txt");
    write_file(&first, b"old-first", 0o640);
    write_file(&second, b"old-second", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let log = transaction
        .prepare(&[
            TransactionWrite {
                target: first.clone(),
                bytes: b"new-first".to_vec(),
                mode: FileMode::Preserve,
            },
            TransactionWrite {
                target: second.clone(),
                bytes: b"new-second".to_vec(),
                mode: FileMode::Preserve,
            },
        ])
        .unwrap();
    fs::rename(&log.entries[0].temp_path, &first).unwrap();
    fs::write(&second, b"external-edit").unwrap();

    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::StalePreview);
    assert_eq!(fs::read(&first).unwrap(), b"old-first");
    assert_eq!(fs::read(&second).unwrap(), b"external-edit");
    assert_eq!(log_files(&log_dir).len(), 1);
}

#[test]
fn interrupted_rollback_resumes_idempotently() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());

    let (log_path, mut log) = {
        let log = transaction
            .prepare(&[TransactionWrite {
                target: target.clone(),
                bytes: b"new".to_vec(),
                mode: FileMode::Preserve,
            }])
            .unwrap();
        let path = log_dir.join(format!("{}.json", log.id));
        fs::rename(&log.entries[0].temp_path, &target).unwrap();
        (path, log)
    };
    log.state = TransactionState::RollingBack;
    write_log(&log_path, &log);
    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
}

#[test]
fn rolled_back_transaction_verifies_pre_state_before_cleanup() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let (log_path, mut log) = {
        let log = transaction
            .prepare(&[TransactionWrite {
                target: target.clone(),
                bytes: b"new".to_vec(),
                mode: FileMode::Preserve,
            }])
            .unwrap();
        let path = log_dir.join(format!("{}.json", log.id));
        (path, log)
    };
    log.state = TransactionState::RolledBack;
    write_log(&log_path, &log);
    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::RolledBack {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert_mode(&target, 0o640);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
}

#[test]
fn recover_committed_rolls_forward_and_detects_mismatch() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    let created = temp.path().join("created.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());

    let (log_path, mut log) = {
        let log = transaction
            .prepare(&[
                TransactionWrite {
                    target: target.clone(),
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
        let path = log_dir.join(format!("{}.json", log.id));
        for entry in &log.entries {
            fs::rename(&entry.temp_path, &entry.target).unwrap();
        }
        (path, log)
    };
    log.state = TransactionState::Committed;
    write_log(&log_path, &log);
    let outcomes = transaction.recover_pending().unwrap();
    assert_eq!(
        outcomes,
        vec![RecoveryOutcome::Committed {
            transaction_id: log.id.clone()
        }]
    );
    assert_eq!(fs::read(&target).unwrap(), b"new");
    assert_eq!(fs::read(&created).unwrap(), b"created");
    assert_eq!(backup_files(temp.path()).len(), 1);
    assert!(log_files(&log_dir).is_empty());

    let (log_path, mut log) = {
        let log = transaction
            .prepare(&[TransactionWrite {
                target: target.clone(),
                bytes: b"again".to_vec(),
                mode: FileMode::Preserve,
            }])
            .unwrap();
        let path = log_dir.join(format!("{}.json", log.id));
        fs::rename(&log.entries[0].temp_path, &target).unwrap();
        (path, log)
    };
    log.state = TransactionState::Committed;
    write_log(&log_path, &log);
    fs::write(&target, b"tampered").unwrap();
    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(log_files(&log_dir).len(), 1);
}

#[test]
fn corrupt_transaction_log_fails_without_partial_write() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    fs::create_dir_all(&log_dir).unwrap();
    let broken = log_dir.join("broken.json");
    fs::write(&broken, b"{not-json").unwrap();
    let transaction = FileTransaction::new(log_dir);
    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(fs::read(&broken).unwrap(), b"{not-json");
}

fn assert_fault_rolls_back(faults: FaultPlan) {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let first = temp.path().join("first.txt");
    let second = temp.path().join("second.txt");
    write_file(&first, b"old-first", 0o640);
    write_file(&second, b"old-second", 0o640);
    let transaction = FileTransaction::with_faults(log_dir.clone(), Arc::new(AlwaysVerify), faults);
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
        ])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert_eq!(fs::read(&first).unwrap(), b"old-first");
    assert_eq!(fs::read(&second).unwrap(), b"old-second");
    assert_mode(&first, 0o640);
    assert_mode(&second, 0o640);
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
}

#[test]
fn commit_faults_roll_back_all_replaced_targets() {
    assert_fault_rolls_back(FaultPlan {
        fail_before_replace: Some(1),
        ..FaultPlan::default()
    });
    assert_fault_rolls_back(FaultPlan {
        fail_after_replace: Some(0),
        ..FaultPlan::default()
    });
    assert_fault_rolls_back(FaultPlan {
        fail_sync_dir: true,
        ..FaultPlan::default()
    });
}

#[test]
fn crash_after_commit_rolls_forward() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::with_faults(
        log_dir.clone(),
        Arc::new(AlwaysVerify),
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
    assert!(log_files(&log_dir).is_empty());
}

#[test]
fn verification_failure_in_prepare_leaves_original_untouched() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::with_verifier(log_dir.clone(), Arc::new(AlwaysReject));
    let error = transaction
        .apply(&[TransactionWrite {
            target: target.clone(),
            bytes: b"new".to_vec(),
            mode: FileMode::Preserve,
        }])
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    assert_eq!(fs::read(&target).unwrap(), b"old");
    assert!(log_files(&log_dir).is_empty());
    assert!(temp_files(temp.path()).is_empty());
    assert!(backup_files(temp.path()).is_empty());
}

#[test]
fn corrupt_backup_digest_is_detected_during_rollback() {
    let temp = tempdir().unwrap();
    let log_dir = temp.path().join("transactions");
    let target = temp.path().join("file.txt");
    write_file(&target, b"old", 0o640);
    let transaction = FileTransaction::new(log_dir.clone());
    let (log_path, mut log) = {
        let log = transaction
            .prepare(&[TransactionWrite {
                target: target.clone(),
                bytes: b"new".to_vec(),
                mode: FileMode::Preserve,
            }])
            .unwrap();
        let path = log_dir.join(format!("{}.json", log.id));
        fs::rename(&log.entries[0].temp_path, &target).unwrap();
        (path, log)
    };
    log.entries[0].backup_sha256 = Some("0".repeat(64));
    write_log(&log_path, &log);
    let error = transaction.recover_pending().unwrap_err();
    assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(log_files(&log_dir).len(), 1);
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
    let log_path = log_dir.join(format!("{}.json", log.id));
    let log_before = fs::read(&log_path).unwrap();
    let temp_before = temp_files(temp.path());
    write_file(&target, b"external-edit", 0o640);

    let error = transaction.commit_prepared(&mut log).unwrap_err();
    assert_eq!(error.code, ErrorCode::StalePreview);
    assert_eq!(fs::read(&target).unwrap(), b"external-edit");
    assert_eq!(fs::read(&log_path).unwrap(), log_before);
    assert_eq!(temp_files(temp.path()), temp_before);
}
