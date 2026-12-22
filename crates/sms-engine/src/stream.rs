//! AI streaming NDJSON protocol shared with the v0.60 WebView.
//!
//! Disk output is append-only NDJSON (`{"k":...,"t":...}`), while the memory
//! ring buffer serves byte-offset replay to the UI without partial lines.

use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::{AiStreamChunk, AiStreamEvent, AppError, ErrorCode};

pub const DEFAULT_STREAM_MAX_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_STREAM_RETENTION: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamLimits {
    pub max_bytes: usize,
    pub retention: Duration,
}

impl Default for StreamLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_STREAM_MAX_BYTES,
            retention: DEFAULT_STREAM_RETENTION,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WireEvent<'a> {
    k: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    t: Option<&'a str>,
}

fn wire_line(kind: &str, text: &str, done: bool) -> Result<String, AppError> {
    match kind {
        "reasoning" | "content" | "stage" | "error" => {
            let wire = WireEvent {
                k: kind,
                t: Some(text),
            };
            serde_json::to_string(&wire)
        }
        "done" if done => {
            let wire = WireEvent { k: kind, t: None };
            serde_json::to_string(&wire)
        }
        _ => {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("unsupported AI stream event kind: {kind}"),
            ))
        }
    }
    .map(|mut line| {
        line.push('\n');
        line
    })
    .map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot encode AI stream event: {error}"),
        )
    })
}

struct StreamState {
    allowed_offsets: BTreeSet<usize>,
    bytes: Vec<u8>,
    done: bool,
    finished_at: Option<DateTime<Utc>>,
    generation: u64,
    next_seq: u64,
}

/// Bounded in-memory byte stream supporting late subscribers and safe replay.
pub struct AiStreamBuffer {
    inner: Arc<Mutex<StreamState>>,
    limits: StreamLimits,
}

impl Clone for AiStreamBuffer {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            limits: self.limits,
        }
    }
}

impl AiStreamBuffer {
    pub fn new() -> Self {
        Self::with_limits(StreamLimits::default())
    }

    pub fn with_limits(limits: StreamLimits) -> Self {
        let mut allowed_offsets = BTreeSet::new();
        allowed_offsets.insert(0);
        Self {
            inner: Arc::new(Mutex::new(StreamState {
                allowed_offsets,
                bytes: Vec::new(),
                done: false,
                finished_at: None,
                generation: 0,
                next_seq: 0,
            })),
            limits: StreamLimits {
                max_bytes: limits.max_bytes.max(128),
                retention: limits.retention,
            },
        }
    }

    pub fn append(&self, kind: &str, text: &str) -> Result<AiStreamEvent, AppError> {
        self.append_at(kind, text, Utc::now())
    }

    pub fn append_at(
        &self,
        kind: &str,
        text: &str,
        at: DateTime<Utc>,
    ) -> Result<AiStreamEvent, AppError> {
        let done = kind == "done";
        let line = wire_line(kind, text, done)?;
        let line_bytes = line.as_bytes();
        if line_bytes.len() > self.limits.max_bytes {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "AI stream event exceeds the configured stream buffer limit",
            ));
        }
        let mut state = self.lock();
        if state.done {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "AI stream is already finished",
            ));
        }
        if state.bytes.len() + line_bytes.len() > self.limits.max_bytes {
            state.generation += 1;
            state.bytes.clear();
            state.allowed_offsets.clear();
            state.allowed_offsets.insert(0);
        }
        let start_offset = state.bytes.len();
        state.bytes.extend_from_slice(line_bytes);
        state.next_seq += 1;
        if done {
            state.done = true;
            state.finished_at = Some(at);
        }
        Ok(AiStreamEvent {
            done,
            kind: kind.to_string(),
            offset: start_offset,
            text: if done {
                String::new()
            } else {
                text.to_string()
            },
        })
    }

    pub fn read(&self, offset: usize) -> AiStreamChunk {
        let mut state = self.lock();
        Self::read_locked(&mut state, offset)
    }

    fn read_locked(state: &mut StreamState, offset: usize) -> AiStreamChunk {
        if offset > state.bytes.len() || !state.allowed_offsets.contains(&offset) {
            return AiStreamChunk {
                done: false,
                offset: 0,
                reset_required: true,
                text: String::new(),
            };
        }
        if offset == state.bytes.len() {
            return AiStreamChunk {
                done: state.done,
                offset,
                reset_required: false,
                text: String::new(),
            };
        }
        let tail = &state.bytes[offset..];
        let Some(last_newline) = tail.iter().rposition(|byte| *byte == b'\n') else {
            return AiStreamChunk {
                done: false,
                offset,
                reset_required: false,
                text: String::new(),
            };
        };
        let complete = &tail[..=last_newline];
        let text = String::from_utf8_lossy(complete).into_owned();
        let next_offset = offset + complete.len();
        state.allowed_offsets.insert(next_offset);
        let done = state.done && next_offset == state.bytes.len();
        AiStreamChunk {
            done,
            offset: next_offset,
            reset_required: false,
            text,
        }
    }

    pub fn is_done(&self) -> bool {
        self.lock().done
    }

    pub fn generation(&self) -> u64 {
        self.lock().generation
    }

    pub fn len(&self) -> usize {
        self.lock().bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop a completed stream after the retention window. Any client holding
    /// a previous non-zero offset receives `reset_required` and restarts at 0.
    pub fn prune_expired(&self, now: DateTime<Utc>) -> bool {
        let mut state = self.lock();
        let Some(finished_at) = state.finished_at else {
            return false;
        };
        let elapsed = now.signed_duration_since(finished_at);
        let retention = chrono::Duration::from_std(self.limits.retention)
            .unwrap_or_else(|_| chrono::Duration::seconds(600));
        if elapsed < retention {
            return false;
        }
        state.generation += 1;
        state.bytes.clear();
        state.allowed_offsets.clear();
        state.allowed_offsets.insert(0);
        true
    }

    pub fn reset(&self) {
        let mut state = self.lock();
        state.generation += 1;
        state.bytes.clear();
        state.allowed_offsets.clear();
        state.allowed_offsets.insert(0);
        state.done = false;
        state.finished_at = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StreamState> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for AiStreamBuffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Append-only NDJSON sidecar coupled to an in-memory replay buffer.
pub struct AiStreamFile {
    buffer: AiStreamBuffer,
    path: PathBuf,
}

impl AiStreamFile {
    pub fn create(path: impl Into<PathBuf>, limits: StreamLimits) -> Result<Self, AppError> {
        let path = path.into();
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create AI stream file {}: {error}", path.display()),
                )
            })?;
        Ok(Self {
            buffer: AiStreamBuffer::with_limits(limits),
            path,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn buffer(&self) -> &AiStreamBuffer {
        &self.buffer
    }

    pub fn append(&self, kind: &str, text: &str) -> Result<AiStreamEvent, AppError> {
        self.append_at(kind, text, Utc::now())
    }

    pub fn append_at(
        &self,
        kind: &str,
        text: &str,
        at: DateTime<Utc>,
    ) -> Result<AiStreamEvent, AppError> {
        let done = kind == "done";
        let line = wire_line(kind, text, done)?;
        let event = self.buffer.append_at(kind, text, at)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!(
                        "cannot open AI stream file {}: {error}",
                        self.path.display()
                    ),
                )
            })?;
        file.write_all(line.as_bytes()).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot append AI stream file {}: {error}",
                    self.path.display()
                ),
            )
        })?;
        file.flush().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot flush AI stream file {}: {error}",
                    self.path.display()
                ),
            )
        })?;
        file.sync_data().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "cannot sync AI stream file {}: {error}",
                    self.path.display()
                ),
            )
        })?;
        Ok(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;

    #[test]
    fn reads_only_complete_lines_and_tracks_next_offset() {
        let buffer = AiStreamBuffer::new();
        buffer.append("reasoning", "想").unwrap();
        let first = buffer.read(0);
        assert!(!first.reset_required);
        assert!(!first.done);
        assert!(first.text.contains("\"k\":\"reasoning\""));
        assert!(first.text.contains("\"t\":\"想\""));
        assert!(first.text.ends_with('\n'));
        buffer.append("content", "答").unwrap();
        let second = buffer.read(first.offset);
        assert!(!second.done);
        buffer.append("done", "").unwrap();
        let third = buffer.read(second.offset);
        assert!(third.done);
        assert!(third.text.contains("\"k\":\"done\""));
        assert!(!third.text.contains("\"t\""));
        assert_eq!(buffer.read(third.offset).offset, third.offset);
    }

    #[test]
    fn invalid_or_mid_line_offset_requests_reset() {
        let buffer = AiStreamBuffer::new();
        buffer.append("content", "abc").unwrap();
        let reset = buffer.read(2);
        assert!(reset.reset_required);
        assert_eq!(reset.offset, 0);
        assert!(buffer.read(999).reset_required);
    }

    #[test]
    fn overflow_rotates_generation_and_old_offsets_reset() {
        let buffer = AiStreamBuffer::with_limits(StreamLimits {
            max_bytes: 160,
            retention: Duration::from_secs(60),
        });
        buffer.append("content", "first").unwrap();
        let first = buffer.read(0);
        for index in 0..8 {
            buffer
                .append("content", &format!("payload-{index}"))
                .unwrap();
        }
        assert!(buffer.generation() >= 1);
        let stale = buffer.read(first.offset);
        assert!(stale.reset_required);
        let fresh = buffer.read(0);
        assert!(!fresh.reset_required);
    }

    #[test]
    fn finished_buffer_expires_after_retention_and_supports_done_retry() {
        let buffer = AiStreamBuffer::with_limits(StreamLimits {
            max_bytes: 1024,
            retention: Duration::from_secs(10),
        });
        let at = Utc::now();
        buffer.append_at("done", "", at).unwrap();
        assert!(buffer.prune_expired(at + ChronoDuration::seconds(11)));
        let reset = buffer.read(1);
        assert!(reset.reset_required);
        let done = buffer.read(0);
        assert!(done.done);
        assert!(!done.reset_required);
    }
}
