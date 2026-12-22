use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use url::Url;

use crate::hash::sha256_bytes;
use crate::lock::FileLock;
use crate::permissions::sync_parent_dir;
use crate::ssrf::sanitize_url_for_error;
use crate::time::{Clock, SystemClock};

pub const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_LOG_FILES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeLogEvent {
    pub event: String,
    pub stage: Option<String>,
    pub outcome: Option<String>,
    pub duration_ms: Option<u64>,
    pub location: Option<String>,
    pub fields: BTreeMap<String, String>,
}

impl SafeLogEvent {
    pub fn new(event: impl Into<String>) -> Self {
        Self {
            event: event.into(),
            stage: None,
            outcome: None,
            duration_ms: None,
            location: None,
            fields: BTreeMap::new(),
        }
    }

    pub fn stage(mut self, stage: impl Into<String>) -> Self {
        self.stage = Some(stage.into());
        self
    }

    pub fn outcome(mut self, outcome: impl Into<String>) -> Self {
        self.outcome = Some(outcome.into());
        self
    }

    pub fn duration_ms(mut self, duration_ms: u64) -> Self {
        self.duration_ms = Some(duration_ms);
        self
    }

    pub fn location(mut self, location: impl Into<String>) -> Self {
        self.location = Some(location.into());
        self
    }

    pub fn field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.fields.insert(key.into(), value.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeLogRecord {
    pub timestamp: DateTime<Utc>,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location_hash: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
}

pub struct SafeJsonlLog {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    clock: Arc<dyn Clock>,
}

impl SafeJsonlLog {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_clock(path, Arc::new(SystemClock))
    }

    pub fn with_clock(path: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        Self {
            path: path.into(),
            max_bytes: MAX_LOG_BYTES,
            max_files: MAX_LOG_FILES,
            clock,
        }
    }

    pub fn with_limits(
        path: impl Into<PathBuf>,
        max_bytes: u64,
        max_files: usize,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            path: path.into(),
            max_bytes: max_bytes.max(1),
            max_files: max_files.max(1),
            clock,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn append(&self, event: SafeLogEvent) -> Result<SafeLogRecord, AppError> {
        let record = sanitize_record(event, self.clock.now())?;
        let line = encode_line(&record)?;
        if line.len() as u64 > self.max_bytes {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "log record exceeds maximum log file size",
            ));
        }
        let _lock = FileLock::acquire(&lock_path(&self.path))?;
        repair_tail_locked(&self.path)?;
        self.rotate_if_needed_locked(line.len() as u64)?;
        append_synced(&self.path, &line)?;
        Ok(record)
    }

    pub fn read_records(&self) -> Result<Vec<serde_json::Value>, AppError> {
        read_jsonl_compatible(&self.path)
    }

    pub fn repair_corrupt_tail(&self) -> Result<Option<usize>, AppError> {
        let _lock = FileLock::acquire(&lock_path(&self.path))?;
        repair_tail_locked(&self.path)
    }

    fn rotate_if_needed_locked(&self, incoming_bytes: u64) -> Result<(), AppError> {
        let size = match fs::metadata(&self.path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect log file: {error}"),
                ));
            }
        };
        if size == 0 || size.saturating_add(incoming_bytes) <= self.max_bytes {
            return Ok(());
        }
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        for index in (1..self.max_files).rev() {
            let source = numbered_path(&self.path, index);
            let destination = numbered_path(&self.path, index + 1);
            if destination.exists() && index + 1 >= self.max_files {
                let _ = fs::remove_file(&destination);
            }
            if source.exists() {
                if index + 1 >= self.max_files {
                    let _ = fs::remove_file(&source);
                } else {
                    let _ = fs::remove_file(&destination);
                    fs::rename(&source, &destination).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot rotate log file: {error}"),
                        )
                    })?;
                }
            }
        }
        if self.max_files > 1 {
            let destination = numbered_path(&self.path, 1);
            let _ = fs::remove_file(&destination);
            fs::rename(&self.path, &destination).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot rotate active log file: {error}"),
                )
            })?;
        } else {
            fs::remove_file(&self.path).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot replace log file: {error}"),
                )
            })?;
        }
        sync_parent_dir(parent)?;
        // Remove any legacy rotation files beyond the configured retention.
        let prefix = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if let Some(suffix) = name
                    .strip_prefix(prefix)
                    .and_then(|rest| rest.strip_prefix('.'))
                {
                    if let Ok(number) = suffix.parse::<usize>() {
                        if number >= self.max_files {
                            let _ = fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn read_jsonl_compatible(path: &Path) -> Result<Vec<serde_json::Value>, AppError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read log file: {error}"),
            ));
        }
    };
    let mut records = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice::<serde_json::Value>(line) {
            Ok(value) => records.push(value),
            Err(_) => break,
        }
    }
    Ok(records)
}

fn sanitize_record(
    event: SafeLogEvent,
    timestamp: DateTime<Utc>,
) -> Result<SafeLogRecord, AppError> {
    let event_name = sanitize_identifier(&event.event, "event")?;
    let stage = event
        .stage
        .as_deref()
        .map(|value| sanitize_identifier(value, "stage"))
        .transpose()?;
    let outcome = event
        .outcome
        .as_deref()
        .map(|value| sanitize_identifier(value, "outcome"))
        .transpose()?;
    let (location, location_hash) = event
        .location
        .map(|raw| sanitize_location(&raw))
        .map_or((None, None), |(name, hash)| (Some(name), Some(hash)));
    let mut fields = BTreeMap::new();
    for (key, value) in event.fields {
        let key = normalize_field_key(&key)?;
        fields.insert(key.clone(), sanitize_field_value(&key, &value));
    }
    Ok(SafeLogRecord {
        timestamp,
        event: event_name,
        stage,
        outcome,
        duration_ms: event.duration_ms,
        location,
        location_hash,
        fields,
    })
}

fn sanitize_identifier(value: &str, label: &str) -> Result<String, AppError> {
    if value.is_empty()
        || value.len() > 96
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | ':'))
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("{label} must be a bounded identifier"),
        ));
    }
    Ok(value.to_string())
}

fn normalize_field_key(key: &str) -> Result<String, AppError> {
    if key.is_empty()
        || key.len() > 64
        || !key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "log field key must be a bounded identifier",
        ));
    }
    Ok(key.to_ascii_lowercase())
}

fn sanitize_location(raw: &str) -> (String, String) {
    let hash = sha256_bytes(raw.as_bytes());
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let name = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("unknown");
    (sanitize_identifier_lossy(name), hash)
}

fn sanitize_identifier_lossy(value: &str) -> String {
    let filtered: String = value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        .take(96)
        .collect();
    if filtered.is_empty() {
        "unknown".to_string()
    } else {
        filtered
    }
}

fn sanitize_field_value(key: &str, value: &str) -> String {
    const SENSITIVE_PARTS: &[&str] = &[
        "argv",
        "arg",
        "panic",
        "payload",
        "token",
        "secret",
        "redacted",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "query",
        "config",
        "content",
        "prompt",
        "message",
        "input",
        "value",
        "body",
        "response",
    ];
    let lowered_key = key.to_ascii_lowercase();
    if lowered_key.contains("path") {
        return sanitize_location(value).0;
    }
    if SENSITIVE_PARTS
        .iter()
        .any(|part| lowered_key.contains(part))
    {
        return "[REDACTED]".to_string();
    }
    if value.len() > 256
        || value.chars().any(char::is_control)
        || value.to_ascii_lowercase().contains("bearer ")
    {
        return "[REDACTED]".to_string();
    }
    if value.contains("://") {
        return Url::parse(value)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .map(|url| sanitize_url_for_error(&url))
            .unwrap_or_else(|| "[REDACTED_URL]".to_string());
    }
    if value.contains('?') && value.contains('=') {
        return "[REDACTED_URL]".to_string();
    }
    if value.contains('\\') || value.starts_with('/') {
        let (name, _) = sanitize_location(value);
        return name;
    }
    value.to_string()
}

fn encode_line(record: &SafeLogRecord) -> Result<Vec<u8>, AppError> {
    let mut line = serde_json::to_vec(record).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot encode safe log record: {error}"),
        )
    })?;
    line.push(b'\n');
    Ok(line)
}

fn append_synced(path: &Path, line: &[u8]) -> Result<(), AppError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        if !parent.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("log directory does not exist: {}", parent.display()),
            ));
        }
    }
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
            format!("cannot open log file: {error}"),
        )
    })?;
    file.write_all(line).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot append log record: {error}"),
        )
    })?;
    file.sync_all().map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot sync log file: {error}"),
        )
    })
}

fn repair_tail_locked(path: &Path) -> Result<Option<usize>, AppError> {
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect log tail: {error}"),
            ));
        }
    };
    let length = file
        .metadata()
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot stat log file: {error}"),
            )
        })?
        .len();
    if length == 0 {
        return Ok(None);
    }
    file.seek(SeekFrom::End(-1)).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot seek log tail: {error}"),
        )
    })?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read log tail: {error}"),
        )
    })?;
    if last[0] == b'\n' {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot rewind log file: {error}"),
        )
    })?;
    file.read_to_end(&mut bytes).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read log file for tail repair: {error}"),
        )
    })?;
    let valid_end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    let tail = &bytes[valid_end..];
    if serde_json::from_slice::<serde_json::Value>(tail).is_ok() {
        file.seek(SeekFrom::End(0)).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot seek valid log tail: {error}"),
            )
        })?;
        file.write_all(b"\n").map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot terminate valid log tail: {error}"),
            )
        })?;
        file.sync_all().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot sync repaired log tail: {error}"),
            )
        })?;
        return Ok(None);
    }
    let truncated = bytes.len().saturating_sub(valid_end);
    file.set_len(valid_end as u64).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot truncate corrupt log tail: {error}"),
        )
    })?;
    file.sync_all().map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot sync truncated log: {error}"),
        )
    })?;
    Ok(Some(truncated))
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
