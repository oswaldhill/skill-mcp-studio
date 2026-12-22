//! Privacy-preserving UI interaction log.
//!
//! New records contain only an action label, an element locator, an input
//! length, a coarse path kind and a screen identifier (plus a timestamp).
//! Legacy JSONL records written by v0.60 are mapped onto the same fields, so
//! summaries remain available after upgrade without carrying raw input text
//! forward.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use sms_contracts::{
    AppError, ClickEvent, ClickLogReceipt, ClickLogSummary, ErrorCode, OperationReceipt,
    OperationTargetReceipt, ReceiptStatus, RecordClickEventsRequest, Sensitivity,
    VerificationState,
};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_foundation::permissions::sync_parent_dir;
use sms_foundation::{Clock, FileLock, SystemClock};
use uuid::Uuid;

use crate::operations::{redact_sensitive_text, strip_controls};

pub const MAX_CLICK_LOG_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_CLICK_LOG_FILES: usize = 3;
const MAX_ACTION_CHARS: usize = 96;
const MAX_ELEMENT_CHARS: usize = 128;
const MAX_SCREEN_CHARS: usize = 64;
const MAX_PATH_KIND_CHARS: usize = 32;

pub struct ClickLogService {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    clock: Arc<dyn Clock>,
}

impl ClickLogService {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_limits(path, MAX_CLICK_LOG_BYTES, MAX_CLICK_LOG_FILES)
    }

    pub fn from_paths(paths: &AppPaths) -> Self {
        Self::new(paths.click_log_path())
    }

    pub fn with_limits(path: impl Into<PathBuf>, max_bytes: u64, max_files: usize) -> Self {
        Self {
            path: path.into(),
            max_bytes: max_bytes.max(1),
            max_files: max_files.max(1),
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_request(
        &self,
        request: &RecordClickEventsRequest,
    ) -> Result<ClickLogReceipt, AppError> {
        self.record_events(&request.events, request.dry_run)
    }

    pub fn record_events(
        &self,
        events: &[ClickEvent],
        dry_run: bool,
    ) -> Result<ClickLogReceipt, AppError> {
        let sanitized: Vec<ClickEvent> = events.iter().filter_map(sanitize_click_event).collect();
        if sanitized.is_empty() {
            return Ok(ClickLogReceipt {
                receipt: None,
                recorded: 0,
            });
        }
        let now = self.clock.now();
        if dry_run {
            let target = self.path.to_string_lossy().into_owned();
            let receipt = click_receipt(
                &target,
                ReceiptStatus::Planned,
                VerificationState::Planned,
                now,
            );
            return Ok(ClickLogReceipt {
                receipt: Some(receipt),
                recorded: 0,
            });
        }

        let records: Vec<StoredClickRecord<'_>> = sanitized
            .iter()
            .map(|event| StoredClickRecord {
                action: &event.action,
                element: &event.element,
                length: event.length,
                path_kind: &event.path_kind,
                screen: &event.screen,
                occurred_at: now,
            })
            .collect();
        let mut batch = Vec::new();
        for record in &records {
            let mut line = serde_json::to_vec(record).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot serialize click log event: {error}"),
                )
            })?;
            line.push(b'\n');
            batch.extend_from_slice(&line);
        }
        if batch.len() as u64 > self.max_bytes {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "click log batch exceeds maximum log file size",
            ));
        }

        self.ensure_parent_dir()?;
        let _lock = FileLock::acquire(&lock_path(&self.path))?;
        ensure_regular_or_missing(&self.path)?;
        if repair_tail_locked(&self.path)? {
            tracing::warn!("click log tail was truncated before append");
        }
        self.rotate_if_needed_locked(batch.len() as u64)?;
        append_synced(&self.path, &batch)?;

        let target = self.path.to_string_lossy().into_owned();
        let receipt = click_receipt(
            &target,
            ReceiptStatus::Succeeded,
            VerificationState::Verified,
            now,
        );
        Ok(ClickLogReceipt {
            receipt: Some(receipt),
            recorded: sanitized.len(),
        })
    }

    pub fn read_events(&self) -> Result<Vec<ClickEvent>, AppError> {
        let mut events = Vec::new();
        for path in self.file_paths_oldest_first() {
            let Some(bytes) = read_regular_or_missing(&path)? else {
                continue;
            };
            for line in bytes.split(|byte| *byte == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                if let Some(event) = parse_click_value(&value) {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }

    pub fn summary(&self) -> Result<ClickLogSummary, AppError> {
        let mut by_screen = BTreeMap::new();
        let mut total = 0usize;
        let mut latest_at: Option<DateTime<Utc>> = None;
        for path in self.file_paths_oldest_first() {
            let Some(bytes) = read_regular_or_missing(&path)? else {
                continue;
            };
            for line in bytes.split(|byte| *byte == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let Ok(value) = serde_json::from_slice::<Value>(line) else {
                    continue;
                };
                let Some((event, timestamp)) = parse_click_event_with_time(&value) else {
                    continue;
                };
                total += 1;
                *by_screen.entry(event.screen).or_insert(0) += 1;
                if let Some(timestamp) = timestamp {
                    if latest_at.is_none_or(|current| timestamp > current) {
                        latest_at = Some(timestamp);
                    }
                }
            }
        }
        Ok(ClickLogSummary {
            by_screen,
            latest_at,
            total,
        })
    }

    fn file_paths_oldest_first(&self) -> Vec<PathBuf> {
        let mut paths = Vec::with_capacity(self.max_files);
        for index in (1..self.max_files).rev() {
            paths.push(numbered_path(&self.path, index));
        }
        paths.push(self.path.clone());
        paths
    }

    fn ensure_parent_dir(&self) -> Result<(), AppError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        if parent.is_dir() {
            return Ok(());
        }
        if parent.exists() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                format!("click log parent is not a directory: {}", parent.display()),
            ));
        }
        fs::create_dir_all(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot create click log directory {}: {error}",
                    parent.display()
                ),
            )
        })
    }

    fn rotate_if_needed_locked(&self, incoming_bytes: u64) -> Result<(), AppError> {
        let size = match fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect click log: {error}"),
                ));
            }
        };
        if size == 0 || size.saturating_add(incoming_bytes) <= self.max_bytes {
            return Ok(());
        }
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        if self.max_files > 1 {
            for index in (1..self.max_files).rev() {
                let source = numbered_path(&self.path, index);
                let destination = numbered_path(&self.path, index + 1);
                if !source.exists() {
                    continue;
                }
                if index + 1 >= self.max_files {
                    remove_if_exists(&source)?;
                } else {
                    remove_if_exists(&destination)?;
                    fs::rename(&source, &destination).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot rotate click log: {error}"),
                        )
                    })?;
                }
            }
            let destination = numbered_path(&self.path, 1);
            remove_if_exists(&destination)?;
            fs::rename(&self.path, &destination).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot rotate active click log: {error}"),
                )
            })?;
        } else {
            remove_if_exists(&self.path)?;
        }
        sync_parent_dir(parent)?;
        Ok(())
    }
}

#[derive(Serialize)]
struct StoredClickRecord<'a> {
    action: &'a str,
    element: &'a str,
    length: u32,
    path_kind: &'a str,
    screen: &'a str,
    occurred_at: DateTime<Utc>,
}

pub fn append_events(
    path: &Path,
    events: &[ClickEvent],
    dry_run: bool,
) -> Result<ClickLogReceipt, AppError> {
    ClickLogService::new(path).record_events(events, dry_run)
}

pub fn read_events(path: &Path) -> Result<Vec<ClickEvent>, AppError> {
    ClickLogService::new(path).read_events()
}

pub fn summarize(path: &Path) -> Result<ClickLogSummary, AppError> {
    ClickLogService::new(path).summary()
}

fn click_receipt(
    target: &str,
    status: ReceiptStatus,
    verification: VerificationState,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let changed = if status == ReceiptStatus::Succeeded {
        vec![target.to_string()]
    } else {
        Vec::new()
    };
    let item = OperationTargetReceipt {
        backup: None,
        changed: status == ReceiptStatus::Succeeded,
        error: None,
        recovery: None,
        status,
        target: target.to_string(),
        verification,
    };
    OperationReceipt {
        action: "record_click_events".to_string(),
        backup: None,
        changed,
        id: Uuid::new_v4().to_string(),
        items: vec![item],
        occurred_at: now,
        recovery: None,
        sensitivity: Sensitivity::Internal,
        status,
        targets: vec![target.to_string()],
        verification,
    }
}

fn parse_click_value(value: &Value) -> Option<ClickEvent> {
    parse_click_event_with_time(value).map(|(event, _)| event)
}

fn parse_click_event_with_time(value: &Value) -> Option<(ClickEvent, Option<DateTime<Utc>>)> {
    let object = value.as_object()?;
    let occurred_at = object
        .get("occurred_at")
        .and_then(Value::as_str)
        .and_then(parse_timestamp)
        .or_else(|| {
            object
                .get("t")
                .and_then(Value::as_str)
                .and_then(parse_timestamp)
        });

    let event = if object.contains_key("screen")
        && object.contains_key("path_kind")
        && object.contains_key("element")
    {
        serde_json::from_value::<ClickEvent>(value.clone()).ok()?
    } else {
        let action =
            first_string(object, &["action", "kind", "target", "id", "tag"]).unwrap_or("unknown");
        let element =
            first_string(object, &["element", "target", "id", "tag", "cls"]).unwrap_or("");
        let length = object
            .get("length")
            .or_else(|| object.get("value_len"))
            .and_then(Value::as_u64)
            .map(|value| value.min(u64::from(u32::MAX)) as u32)
            .unwrap_or(0);
        let path_kind = object
            .get("path_kind")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                object
                    .get("has_path_like")
                    .and_then(Value::as_bool)
                    .map(|has| if has { "path" } else { "text" }.to_string())
            })
            .unwrap_or_else(|| "none".to_string());
        let screen = first_string(object, &["screen", "page", "kind"]).unwrap_or("unknown");
        ClickEvent {
            action: action.to_string(),
            element: element.to_string(),
            length,
            path_kind,
            screen: screen.to_string(),
        }
    };
    sanitize_click_event(&event).map(|event| (event, occurred_at))
}

fn first_string<'a>(object: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn parse_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(raw) {
        return Some(parsed.with_timezone(&Utc));
    }
    NaiveDateTime::parse_from_str(raw.trim(), "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|naive| naive.and_utc())
}

fn sanitize_click_event(event: &ClickEvent) -> Option<ClickEvent> {
    let action = sanitize_ui_label(&event.action, MAX_ACTION_CHARS);
    let element = sanitize_ui_label(&event.element, MAX_ELEMENT_CHARS);
    let screen = sanitize_ui_label(&event.screen, MAX_SCREEN_CHARS);
    if action.is_empty() && element.is_empty() && screen.is_empty() {
        return None;
    }
    Some(ClickEvent {
        action: if action.is_empty() {
            "unknown".to_string()
        } else {
            action
        },
        element,
        length: event.length,
        path_kind: sanitize_path_kind(&event.path_kind),
        screen: if screen.is_empty() {
            "unknown".to_string()
        } else {
            screen
        },
    })
}

fn sanitize_ui_label(raw: &str, max_chars: usize) -> String {
    let mut value = redact_sensitive_text(raw);
    value = strip_controls(&value);
    let trimmed = value.trim();
    if looks_like_path(trimmed) || trimmed.contains("://") || trimmed.contains('/') {
        return "<path>".to_string();
    }
    let collapsed = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

fn looks_like_path(value: &str) -> bool {
    value.starts_with('/')
        || value.starts_with("~/")
        || value.starts_with("..\\")
        || value.starts_with(".\\")
        || value.contains('\\')
        || (value.len() >= 3
            && value.as_bytes()[0].is_ascii_alphabetic()
            && value.as_bytes()[1] == b':'
            && matches!(value.as_bytes()[2], b'\\' | b'/'))
}

fn sanitize_path_kind(raw: &str) -> String {
    let lowered = raw.trim().to_ascii_lowercase();
    if lowered.is_empty() {
        return "none".to_string();
    }
    if lowered.contains('/') || lowered.contains('\\') || lowered.contains("://") {
        return "path".to_string();
    }
    let cleaned: String = lowered
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
        .take(MAX_PATH_KIND_CHARS)
        .collect();
    if cleaned.is_empty() {
        "none".to_string()
    } else {
        cleaned
    }
}

fn repair_tail_locked(path: &Path) -> Result<bool, AppError> {
    ensure_regular_or_missing(path)?;
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read click log for tail repair: {error}"),
            ));
        }
    };
    if bytes.is_empty() || bytes.last() == Some(&b'\n') {
        return Ok(false);
    }
    let valid_end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let tail = &bytes[valid_end..];
    if serde_json::from_slice::<Value>(tail)
        .ok()
        .is_some_and(|value| value.is_object())
    {
        let mut file = OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot open click log tail: {error}"),
                )
            })?;
        file.write_all(b"\n").map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot terminate click log tail: {error}"),
            )
        })?;
        file.sync_all().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot sync click log tail: {error}"),
            )
        })?;
        return Ok(false);
    }
    let file = OpenOptions::new().write(true).open(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot open click log for truncation: {error}"),
        )
    })?;
    file.set_len(valid_end as u64).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot truncate click log tail: {error}"),
        )
    })?;
    file.sync_all().map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot sync truncated click log: {error}"),
        )
    })?;
    Ok(true)
}

fn ensure_regular_or_missing(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_link_like(&metadata) || !metadata.is_file() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "click log must be a regular file",
                ));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect click log: {error}"),
        )),
    }
}

fn read_regular_or_missing(path: &Path) -> Result<Option<Vec<u8>>, AppError> {
    ensure_regular_or_missing(path)?;
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read click log: {error}"),
        )),
    }
}

fn append_synced(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    let existed = path.exists();
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot open click log: {error}"),
        )
    })?;
    file.write_all(bytes).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot append click log: {error}"),
        )
    })?;
    file.sync_all().map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot sync click log: {error}"),
        )
    })?;
    if !existed {
        if let Some(parent) = path.parent() {
            sync_parent_dir(parent)?;
        }
    }
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<(), AppError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot remove rotated click log: {error}"),
        )),
    }
}

fn lock_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".lock");
    path.with_file_name(name)
}

fn numbered_path(path: &Path, index: usize) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!(".{index}"));
    path.with_file_name(name)
}
