use std::fs;
use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use sms_config::yaml_doc::parse_yaml_tolerant;
use sms_contracts::cleanup::{CleanupState, CleanupStateReceipt, SetSnoozeRequest, SnoozeAction};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{sha256_file, AtomicFileStore, AtomicWriteOptions, FileMode};

pub const CLEANUP_STATE_VERSION: u32 = 1;

pub fn default_state() -> CleanupState {
    CleanupState {
        version: CLEANUP_STATE_VERSION,
        dismissed: false,
        dismissed_at: None,
        updated_at: Utc
            .with_ymd_and_hms(1970, 1, 1, 0, 0, 0)
            .single()
            .expect("valid epoch"),
    }
}

pub fn load_state(paths: &AppPaths) -> Result<CleanupState, AppError> {
    let path = paths.cleanup_state_path();
    if !path.is_file() {
        return Ok(default_state());
    }
    let text = fs::read_to_string(&path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read cleanup state: {error}"),
        )
    })?;
    parse_state_text(&text)
}

pub fn parse_state_text(text: &str) -> Result<CleanupState, AppError> {
    let value = parse_yaml_tolerant(text)?;
    let object = value.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "skill_cleanup_state.yaml root must be a mapping",
        )
    })?;
    let version = object
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigError,
                "skill_cleanup_state.yaml version must be an integer",
            )
        })?;
    if version != CLEANUP_STATE_VERSION as u64 {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            format!("unknown cleanup state version: {version}"),
        ));
    }
    let dismissed = object
        .get("dismissed")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigError,
                "skill_cleanup_state.yaml dismissed must be a boolean",
            )
        })?;
    let dismissed_at = parse_optional_timestamp(object.get("dismissed_at"), "dismissed_at")?;
    let updated_at = object
        .get("updated_at")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigError,
                "skill_cleanup_state.yaml updated_at must be a timestamp",
            )
        })
        .and_then(|text| parse_timestamp(text, "updated_at"))?;
    Ok(CleanupState {
        version: CLEANUP_STATE_VERSION,
        dismissed,
        dismissed_at,
        updated_at,
    })
}

fn parse_optional_timestamp(
    value: Option<&serde_json::Value>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, AppError> {
    match value {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => parse_timestamp(text, field).map(Some),
        Some(_) => Err(AppError::new(
            ErrorCode::ConfigError,
            format!("skill_cleanup_state.yaml {field} must be null or a timestamp"),
        )),
    }
}

fn parse_timestamp(text: &str, field: &str) -> Result<DateTime<Utc>, AppError> {
    DateTime::parse_from_rfc3339(text)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("invalid cleanup state {field}: {error}"),
            )
        })
}

pub fn serialize_state(state: &CleanupState) -> String {
    let dismissed_at = state
        .dismissed_at
        .map(|value| format!("\"{}\"", format_timestamp(value)))
        .unwrap_or_else(|| "null".to_string());
    format!(
        "version: {}\ndismissed: {}\ndismissed_at: {}\nupdated_at: \"{}\"\n",
        state.version,
        state.dismissed,
        dismissed_at,
        format_timestamp(state.updated_at)
    )
}

fn format_timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

pub fn set_dismissed(
    store: &AtomicFileStore,
    paths: &AppPaths,
    request: &SetSnoozeRequest,
) -> Result<CleanupStateReceipt, AppError> {
    set_dismissed_at(store, paths, request, Utc::now())
}

pub fn set_dismissed_at(
    store: &AtomicFileStore,
    paths: &AppPaths,
    request: &SetSnoozeRequest,
    now: DateTime<Utc>,
) -> Result<CleanupStateReceipt, AppError> {
    let path = paths.cleanup_state_path();
    let current = load_state(paths)?;
    let path_text = path.to_string_lossy().into_owned();
    if request.dry_run {
        return Ok(CleanupStateReceipt {
            status: "dry-run".to_string(),
            message: match request.action {
                SnoozeAction::Dismiss => "将关闭清理提醒".to_string(),
                SnoozeAction::Restore => "将恢复清理提醒".to_string(),
            },
            path: path_text,
            backup: None,
            previous_dismissed: current.dismissed,
            changed: false,
            rolled_back: false,
            state: current,
        });
    }
    let target_dismissed = matches!(request.action, SnoozeAction::Dismiss);
    if current.dismissed == target_dismissed {
        return Ok(CleanupStateReceipt {
            status: "unchanged".to_string(),
            message: if target_dismissed {
                "清理提醒已关闭".to_string()
            } else {
                "清理提醒已开启".to_string()
            },
            path: path_text,
            backup: None,
            previous_dismissed: current.dismissed,
            changed: false,
            rolled_back: false,
            state: current,
        });
    }
    let previous_dismissed = current.dismissed;
    let next = CleanupState {
        version: CLEANUP_STATE_VERSION,
        dismissed: target_dismissed,
        dismissed_at: target_dismissed.then_some(now),
        updated_at: now,
    };
    let rendered = serialize_state(&next);
    let previous_bytes = if path.is_file() {
        Some(fs::read(&path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read prior cleanup state: {error}"),
            )
        })?)
    } else {
        None
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create cleanup state directory: {error}"),
            )
        })?;
    }
    let receipt = store.atomic_write_with_options(
        &path,
        rendered.as_bytes(),
        FileMode::Preserve,
        AtomicWriteOptions { backup: true },
    )?;
    if let Err(error) = parse_state_text(&rendered) {
        rollback_state(store, &path, previous_bytes.as_deref());
        return Err(AppError::new(
            ErrorCode::ConfigError,
            format!(
                "cleanup state validation failed; rolled back: {}",
                error.message
            ),
        ));
    }
    let backup = receipt.backup.and_then(|record| {
        let valid = Path::new(&record.path).is_file()
            && sha256_file(Path::new(&record.path)).ok().as_deref() == Some(record.sha256.as_str());
        valid.then_some(record)
    });
    Ok(CleanupStateReceipt {
        status: "ok".to_string(),
        message: if target_dismissed {
            "已关闭清理提醒".to_string()
        } else {
            "已恢复清理提醒".to_string()
        },
        path: path_text,
        backup,
        previous_dismissed,
        changed: true,
        rolled_back: false,
        state: next,
    })
}

fn rollback_state(store: &AtomicFileStore, path: &Path, previous: Option<&[u8]>) {
    if let Some(previous) = previous {
        let _ = store.atomic_write_with_options(
            path,
            previous,
            FileMode::Preserve,
            AtomicWriteOptions { backup: false },
        );
    } else {
        let _ = fs::remove_file(path);
    }
}
