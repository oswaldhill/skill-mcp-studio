//! Atomic progress snapshot protocol compatible with the v0.60 UI.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::fs_atomic::{AtomicFileStore, AtomicWriteOptions, FileMode};

/// Whole-file JSON snapshot for `--progress-file` and `read_scan_progress`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub detail: String,
    pub done: u64,
    pub phase: String,
    pub pct: Option<u32>,
    pub seq: u64,
    pub stage: Option<String>,
    pub final_status: Option<String>,
    pub total: Option<u64>,
    pub ts: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProgressUpdate {
    pub detail: String,
    pub done: u64,
    pub final_status: Option<String>,
    pub phase: String,
    pub stage: Option<String>,
    pub total: Option<u64>,
}

impl ProgressUpdate {
    pub fn new(
        phase: impl Into<String>,
        detail: impl Into<String>,
        done: u64,
        total: Option<u64>,
    ) -> Self {
        Self {
            detail: detail.into(),
            done,
            final_status: None,
            phase: phase.into(),
            stage: None,
            total,
        }
    }

    pub fn stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = Some(stage.into());
        self
    }

    pub fn final_status(mut self, status: impl Into<String>) -> Self {
        self.final_status = Some(status.into());
        self
    }
}

fn percent(done: u64, total: Option<u64>) -> Option<u32> {
    let total = total?;
    if total == 0 {
        return None;
    }
    Some(((done as f64 * 100.0 / total as f64).round() as i64).clamp(0, 100) as u32)
}

fn timestamp_seconds(now: DateTime<Utc>) -> f64 {
    now.timestamp() as f64 + f64::from(now.timestamp_subsec_nanos()) / 1_000_000_000.0
}

impl ProgressSnapshot {
    pub fn from_update(update: &ProgressUpdate, seq: u64, now: DateTime<Utc>) -> Self {
        Self {
            detail: update.detail.clone(),
            done: update.done,
            phase: update.phase.clone(),
            pct: percent(update.done, update.total),
            seq,
            stage: update.stage.clone(),
            final_status: update.final_status.clone(),
            total: update.total,
            ts: timestamp_seconds(now),
        }
    }
}

/// Sequential writer for the whole-file progress snapshot.
pub struct ProgressTracker {
    dry_run: bool,
    path: PathBuf,
    seq: u64,
    store: AtomicFileStore,
}

impl ProgressTracker {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_dry_run(path, false)
    }

    /// A dry-run tracker computes snapshots but never creates or modifies the
    /// progress sidecar file.
    pub fn with_dry_run(path: impl Into<PathBuf>, dry_run: bool) -> Self {
        Self {
            dry_run,
            path: path.into(),
            seq: 0,
            store: AtomicFileStore::always(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn sequence(&self) -> u64 {
        self.seq
    }

    pub fn update(&mut self, update: ProgressUpdate) -> Result<ProgressSnapshot, AppError> {
        self.seq += 1;
        let snapshot = ProgressSnapshot::from_update(&update, self.seq, Utc::now());
        if !self.dry_run {
            write_with_store(&self.store, &self.path, &snapshot)?;
        }
        Ok(snapshot)
    }

    pub fn finish(
        &mut self,
        status: impl Into<String>,
        detail: impl Into<String>,
        done: u64,
        total: Option<u64>,
    ) -> Result<ProgressSnapshot, AppError> {
        self.update(ProgressUpdate::new("完成", detail, done, total).final_status(status))
    }
}

pub fn write_progress_snapshot(path: &Path, snapshot: &ProgressSnapshot) -> Result<(), AppError> {
    write_with_store(&AtomicFileStore::always(), path, snapshot)
}

fn write_with_store(
    store: &AtomicFileStore,
    path: &Path,
    snapshot: &ProgressSnapshot,
) -> Result<(), AppError> {
    let bytes = serde_json::to_vec(snapshot).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot encode progress snapshot: {error}"),
        )
    })?;
    store
        .atomic_write_with_options(
            path,
            &bytes,
            FileMode::Exact(0o644),
            AtomicWriteOptions { backup: false },
        )
        .map(|_| ())
}

pub fn read_progress_snapshot(path: &Path) -> Result<Option<ProgressSnapshot>, AppError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("invalid progress snapshot {}: {error}", path.display()),
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read progress snapshot {}: {error}", path.display()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn legacy_fields_are_present_and_pct_is_computed() {
        let update = ProgressUpdate::new("扫描", "技能 2/3", 2, Some(3)).stage("usage");
        let snapshot = ProgressSnapshot::from_update(
            &update,
            7,
            Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap(),
        );
        let value = serde_json::to_value(&snapshot).unwrap();
        for key in [
            "phase", "detail", "done", "total", "pct", "ts", "seq", "stage",
        ] {
            assert!(value.get(key).is_some(), "missing {key}");
        }
        assert_eq!(value["done"], 2);
        assert_eq!(value["total"], 3);
        assert_eq!(value["pct"], 67);
        assert_eq!(value["seq"], 7);
    }

    #[test]
    fn unknown_total_does_not_fake_percentage() {
        let update = ProgressUpdate::new("扫描", "目录中", 1, None);
        let snapshot = ProgressSnapshot::from_update(
            &update,
            1,
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        );
        assert_eq!(snapshot.pct, None);
    }
}
