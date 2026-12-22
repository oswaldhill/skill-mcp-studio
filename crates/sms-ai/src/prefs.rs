use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sms_contracts::{
    AiAdviseResult, AiChatTurn, AiImageInfo, AiImagesView, AiOrganizeResult, AiPendingHistory,
    AiPrefs, AppError, ErrorCode, OperationReceipt, ReceiptStatus, Sensitivity,
};
use sms_foundation::paths::is_link_like;
use sms_foundation::paths::AppPaths;
use sms_foundation::{AtomicFileStore, AtomicWriteOptions, Clock, FileMode};

use crate::confirm::sanitize_prefs_pending;
use crate::model_specs::ensure_parent_dir;
use crate::operation_receipt;

pub const MAX_HISTORY: usize = 60;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
pub const READ_IMAGE_MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PREFS_BYTES: u64 = 8 * 1024 * 1024;
const RECENT_IMAGE_TURNS: usize = 10;

#[derive(Debug, Deserialize)]
struct RawPrefs {
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct AiPrefsStore {
    paths: AppPaths,
    files: AtomicFileStore,
    clock: Arc<dyn Clock>,
}

impl AiPrefsStore {
    pub fn new(paths: AppPaths, clock: Arc<dyn Clock>) -> Self {
        Self {
            paths,
            files: AtomicFileStore::always(),
            clock,
        }
    }

    pub fn with_files(paths: AppPaths, files: AtomicFileStore, clock: Arc<dyn Clock>) -> Self {
        Self {
            paths,
            files,
            clock,
        }
    }

    pub fn prefs_path(&self) -> PathBuf {
        self.paths.ai_prefs_path()
    }

    pub fn images_dir(&self) -> PathBuf {
        self.paths.ai_images_dir()
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub fn load(&self) -> Result<AiPrefs, AppError> {
        let path = self.prefs_path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(empty_prefs());
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect AI preferences: {error}"),
                ));
            }
        };
        if is_link_like(&metadata) || !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "AI preferences must be a regular non-symlink file",
            ));
        }
        if metadata.len() > MAX_PREFS_BYTES {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "AI preferences file is too large",
            ));
        }
        let bytes = fs::read(&path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read AI preferences: {error}"),
            )
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!(
                    "AI preferences contain invalid JSON at line {}, column {}",
                    error.line(),
                    error.column()
                ),
            )
        })?;
        let mut prefs = prefs_from_value(value)?;
        sanitize_prefs_executables(&mut prefs);
        Ok(prefs)
    }

    pub fn load_view(&self) -> Result<AiPrefs, AppError> {
        let mut prefs = self.load()?;
        let cutoff = prefs.history.len().saturating_sub(RECENT_IMAGE_TURNS);
        for (index, turn) in prefs.history.iter_mut().enumerate() {
            if turn.images.is_empty() {
                continue;
            }
            if index < cutoff {
                turn.has_images = Some(turn.images.len());
                turn.images.clear();
                continue;
            }
            let mut expanded = Vec::with_capacity(turn.images.len());
            for image in &turn.images {
                if image.starts_with("data:image/") {
                    expanded.push(image.clone());
                } else if let Some(data) = self.read_image_data_url(image) {
                    expanded.push(data);
                } else {
                    expanded.push(image.clone());
                }
            }
            turn.images = expanded;
        }
        Ok(prefs)
    }

    pub fn save(&self, mut prefs: AiPrefs, dry_run: bool) -> Result<OperationReceipt, AppError> {
        sanitize_prefs_executables(&mut prefs);
        if prefs.history.len() > MAX_HISTORY {
            let start = prefs.history.len() - MAX_HISTORY;
            prefs.history = prefs.history.split_off(start);
        }
        let now = self.clock.now();
        prefs.updated_at = Some(now);
        let path = self.prefs_path();
        let target = path.to_string_lossy().into_owned();
        if dry_run {
            return Ok(operation_receipt(
                "save_ai_prefs",
                &target,
                ReceiptStatus::Planned,
                false,
                Sensitivity::Internal,
                now,
            ));
        }
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if is_link_like(&metadata) || metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "AI preferences target must be a regular file",
                ));
            }
        }
        ensure_parent_dir(&path)?;
        let mut bytes = serde_json::to_vec_pretty(&prefs).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot serialize AI preferences: {error}"),
            )
        })?;
        bytes.push(b'\n');
        self.files.atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;
        Ok(operation_receipt(
            "save_ai_prefs",
            &target,
            ReceiptStatus::Succeeded,
            true,
            Sensitivity::Internal,
            now,
        ))
    }

    pub fn reset(&self, dry_run: bool) -> Result<OperationReceipt, AppError> {
        let path = self.prefs_path();
        let target = path.to_string_lossy().into_owned();
        let now = self.clock.now();
        let exists = match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if is_link_like(&metadata) || metadata.is_dir() {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        "AI preferences target must be a regular file",
                    ));
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect AI preferences: {error}"),
                ));
            }
        };
        if dry_run {
            return Ok(operation_receipt(
                "reset_ai_prefs",
                &target,
                ReceiptStatus::Planned,
                false,
                Sensitivity::Internal,
                now,
            ));
        }
        if !exists {
            return Ok(operation_receipt(
                "reset_ai_prefs",
                &target,
                ReceiptStatus::Unchanged,
                false,
                Sensitivity::Internal,
                now,
            ));
        }
        fs::remove_file(&path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot reset AI preferences: {error}"),
            )
        })?;
        Ok(operation_receipt(
            "reset_ai_prefs",
            &target,
            ReceiptStatus::Succeeded,
            true,
            Sensitivity::Internal,
            now,
        ))
    }

    pub fn clear_history(&self, dry_run: bool) -> Result<OperationReceipt, AppError> {
        let mut prefs = self.load()?;
        let changed = !prefs.history.is_empty();
        if !changed {
            let target = self.prefs_path().to_string_lossy().into_owned();
            return Ok(operation_receipt(
                "clear_ai_history",
                &target,
                if dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Unchanged
                },
                false,
                Sensitivity::Internal,
                self.clock.now(),
            ));
        }
        prefs.history.clear();
        let mut receipt = self.save(prefs, dry_run)?;
        receipt.action = "clear_ai_history".to_string();
        Ok(receipt)
    }

    pub fn merge_constraints(
        &self,
        exclude: &[String],
        include: &[String],
        notes: Option<&str>,
        dry_run: bool,
    ) -> Result<(AiPrefs, OperationReceipt), AppError> {
        let mut prefs = self.load()?;
        let mut merged = prefs.exclude.clone();
        for value in exclude {
            let trimmed = value.trim();
            if !trimmed.is_empty() && !merged.iter().any(|existing| existing == trimmed) {
                merged.push(trimmed.to_string());
            }
        }
        prefs.exclude = merged;
        if !include.is_empty() {
            let mut include_clean = Vec::new();
            for value in include {
                let trimmed = value.trim();
                if !trimmed.is_empty() && !include_clean.iter().any(|existing| existing == trimmed)
                {
                    include_clean.push(trimmed.to_string());
                }
            }
            prefs.include = include_clean;
        }
        if let Some(note) = notes {
            let trimmed = note.trim();
            if !trimmed.is_empty() {
                prefs.notes = trimmed.to_string();
            }
        }
        if dry_run {
            let path = self.prefs_path().to_string_lossy().into_owned();
            let receipt = operation_receipt(
                "save_ai_prefs",
                &path,
                ReceiptStatus::Planned,
                false,
                Sensitivity::Internal,
                self.clock.now(),
            );
            return Ok((prefs, receipt));
        }
        let receipt = self.save(prefs.clone(), false)?;
        Ok((prefs, receipt))
    }

    pub fn append_turn(
        &self,
        mut turn: AiChatTurn,
        dry_run: bool,
    ) -> Result<OperationReceipt, AppError> {
        crate::confirm::sanitize_turn_pending(&mut turn);
        if !dry_run {
            let mut images = Vec::with_capacity(turn.images.len());
            for image in &turn.images {
                if image.starts_with("data:image/") {
                    let info = self.save_image(image, false)?;
                    images.push(info.id);
                } else {
                    images.push(image.clone());
                }
            }
            turn.images = images;
        }
        if turn.at.is_none() {
            turn.at = Some(self.clock.now());
        }
        let mut prefs = self.load()?;
        if let Some(last) = prefs.history.last_mut() {
            if last.role == turn.role && last.text.trim() == turn.text.trim() {
                *last = turn;
                return self.save(prefs, dry_run);
            }
        }
        prefs.history.push(turn);
        self.save(prefs, dry_run)
    }

    pub fn attach_extra(
        &self,
        key: &str,
        value: Value,
        dry_run: bool,
    ) -> Result<OperationReceipt, AppError> {
        if !matches!(key, "tools" | "pending" | "error" | "advice" | "organize") {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "unsupported AI turn extra field",
            ));
        }
        let mut prefs = self.load()?;
        let Some(turn) = prefs
            .history
            .iter_mut()
            .rev()
            .find(|turn| turn.role == "assistant")
        else {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "no assistant turn exists to attach the field",
            ));
        };
        match key {
            "tools" => {
                turn.tools = if value.is_null() { None } else { Some(value) };
            }
            "pending" => {
                if value.is_null() {
                    turn.pending = None;
                } else {
                    turn.pending = sanitize_pending_value(&value);
                    if turn.pending.is_none() {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            "pending history payload is invalid",
                        ));
                    }
                }
            }
            "error" => {
                turn.error = if value.is_null() {
                    None
                } else {
                    value.as_str().map(str::to_string)
                };
            }
            "advice" => {
                turn.advice = if value.is_null() {
                    None
                } else {
                    Some(
                        serde_json::from_value::<AiAdviseResult>(value).map_err(|_| {
                            AppError::new(ErrorCode::InvalidArgument, "invalid advice payload")
                        })?,
                    )
                };
            }
            "organize" => {
                turn.organize = if value.is_null() {
                    None
                } else {
                    Some(
                        serde_json::from_value::<AiOrganizeResult>(value).map_err(|_| {
                            AppError::new(ErrorCode::InvalidArgument, "invalid organize payload")
                        })?,
                    )
                };
            }
            _ => {}
        }
        let mut receipt = self.save(prefs, dry_run)?;
        receipt.action = "add_ai_turn_extra".to_string();
        Ok(receipt)
    }

    pub fn save_image(&self, data_url: &str, dry_run: bool) -> Result<AiImageInfo, AppError> {
        let Some((header, payload)) = data_url.split_once(',') else {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "image must be a data URL",
            ));
        };
        let extension = if header.starts_with("data:image/png") {
            "png"
        } else if header.starts_with("data:image/jpeg") || header.starts_with("data:image/jpg") {
            "jpg"
        } else {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "only PNG and JPEG image data URLs are supported",
            ));
        };
        let compact: String = payload
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(compact.as_bytes())
            .map_err(|_| {
                AppError::new(ErrorCode::InvalidArgument, "image base64 data is invalid")
            })?;
        if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "image size is outside the allowed range",
            ));
        }
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let name = format!("{}.{}", &hex::encode(hasher.finalize())[..20], extension);
        let path = self.images_dir().join(&name);
        let now = self.clock.now();
        if dry_run {
            return Ok(AiImageInfo {
                bytes: bytes.len() as u64,
                created_at: Some(now),
                id: name,
                path: path.to_string_lossy().into_owned(),
            });
        }
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if is_link_like(&metadata) || !metadata.is_file() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "AI image target must be a regular file",
                ));
            }
        }
        if !path.exists() {
            ensure_parent_dir(&path)?;
            self.files.atomic_write_with_options(
                &path,
                &bytes,
                FileMode::Secret0600,
                AtomicWriteOptions { backup: false },
            )?;
        }
        let created_at = fs::metadata(&path)
            .ok()
            .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()).ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| {
                DateTime::<Utc>::from_timestamp(duration.as_secs() as i64, duration.subsec_nanos())
            })
            .or(Some(now));
        Ok(AiImageInfo {
            bytes: bytes.len() as u64,
            created_at,
            id: name,
            path: path.to_string_lossy().into_owned(),
        })
    }

    pub fn read_image_data_url(&self, name: &str) -> Option<String> {
        if !is_valid_image_name(name) {
            return None;
        }
        let path = self.images_dir().join(name);
        let metadata = fs::symlink_metadata(&path).ok()?;
        if is_link_like(&metadata) || !metadata.is_file() || metadata.len() > READ_IMAGE_MAX_BYTES {
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        let mime = if name.ends_with(".png") {
            "image/png"
        } else {
            "image/jpeg"
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Some(format!("data:{mime};base64,{encoded}"))
    }

    pub fn list_images(&self) -> Result<AiImagesView, AppError> {
        let dir = self.images_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AiImagesView { images: Vec::new() });
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot list AI images: {error}"),
                ));
            }
        };
        let mut images = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read AI image entry: {error}"),
                )
            })?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_valid_image_name(&name) {
                continue;
            }
            let path = entry.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_file() && !is_link_like(&metadata) => metadata,
                _ => continue,
            };
            let created_at = metadata
                .created()
                .or_else(|_| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|duration| {
                    DateTime::<Utc>::from_timestamp(
                        duration.as_secs() as i64,
                        duration.subsec_nanos(),
                    )
                });
            images.push(AiImageInfo {
                bytes: metadata.len(),
                created_at,
                id: name,
                path: path.to_string_lossy().into_owned(),
            });
        }
        images.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(AiImagesView { images })
    }
}

pub fn empty_prefs() -> AiPrefs {
    AiPrefs {
        exclude: Vec::new(),
        history: Vec::new(),
        include: Vec::new(),
        notes: String::new(),
        updated_at: None,
    }
}

pub fn constraint_block(prefs: &AiPrefs) -> String {
    if prefs.exclude.is_empty() && prefs.include.is_empty() && prefs.notes.trim().is_empty() {
        return String::new();
    }
    let mut lines = vec!["## 用户已确认的偏好（必须遵守，不得推翻）".to_string()];
    if !prefs.exclude.is_empty() {
        lines.push(format!(
            "**否决（不要再推荐这些领域或包）**：{}",
            prefs.exclude.join("、")
        ));
    }
    if !prefs.include.is_empty() {
        lines.push(format!("**明确要求**：{}", prefs.include.join("、")));
    }
    if !prefs.notes.trim().is_empty() {
        lines.push(format!("**其他说明**：{}", prefs.notes.trim()));
    }
    lines.push(
        "建议里不得再出现被否决的包；若否决导致原本的缺口无法填补，直接说明「按你的要求不做」。"
            .to_string(),
    );
    lines.join("\n")
}

fn prefs_from_value(value: Value) -> Result<AiPrefs, AppError> {
    if !value.is_object() {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "AI preferences root must be a JSON object",
        ));
    }
    let raw: RawPrefs = serde_json::from_value(value).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("AI preferences schema is invalid: {error}"),
        )
    })?;
    let mut history = Vec::new();
    for item in raw.history {
        if let Some(turn) = turn_from_value(item) {
            history.push(turn);
        }
    }
    if history.len() > MAX_HISTORY {
        let start = history.len() - MAX_HISTORY;
        history = history.split_off(start);
    }
    Ok(AiPrefs {
        exclude: raw.exclude,
        history,
        include: raw.include,
        notes: raw.notes,
        updated_at: raw.updated_at,
    })
}

fn turn_from_value(value: Value) -> Option<AiChatTurn> {
    let object = value.as_object()?;
    let role = object.get("role")?.as_str()?.trim();
    if role.is_empty() {
        return None;
    }
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let images = object
        .get("images")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let has_images = object
        .get("has_images")
        .and_then(Value::as_u64)
        .map(|value| value as usize);
    let pending = object.get("pending").and_then(sanitize_pending_value);
    let tokens = object
        .get("tokens")
        .cloned()
        .and_then(|value| serde_json::from_value::<BTreeMap<String, Value>>(value).ok());
    let advice = object
        .get("advice")
        .cloned()
        .and_then(|value| serde_json::from_value::<AiAdviseResult>(value).ok());
    let organize = object
        .get("organize")
        .cloned()
        .and_then(|value| serde_json::from_value::<AiOrganizeResult>(value).ok());
    let at = object
        .get("at")
        .cloned()
        .and_then(|value| serde_json::from_value::<DateTime<Utc>>(value).ok());
    Some(AiChatTurn {
        advice,
        at,
        error: object
            .get("error")
            .and_then(Value::as_str)
            .map(str::to_string),
        has_images,
        images,
        organize,
        pending,
        reasoning: object
            .get("reasoning")
            .and_then(Value::as_str)
            .map(str::to_string),
        role: role.to_string(),
        text,
        tokens,
        tools: object
            .get("tools")
            .cloned()
            .filter(|value| !value.is_null()),
    })
}

pub(crate) fn sanitize_pending_value(value: &Value) -> Option<AiPendingHistory> {
    let object = value.as_object()?;
    let tool = object
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if tool.is_empty() {
        return None;
    }
    let mut args_value = object
        .get("args")
        .cloned()
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Default::default()));
    strip_executable_receipts(&mut args_value);
    let args = args_value
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let preview = object
        .get("preview")
        .cloned()
        .filter(|value| !value.is_null())
        .map(|mut value| {
            strip_executable_receipts(&mut value);
            value
        });
    let summary = object
        .get("summary")
        .and_then(Value::as_str)
        .or_else(|| {
            object
                .get("confirmation")
                .and_then(Value::as_object)
                .and_then(|confirmation| confirmation.get("summary"))
                .and_then(Value::as_str)
        })
        .map(str::to_string);
    Some(AiPendingHistory {
        args,
        confirmable: false,
        preview,
        summary,
        tool,
    })
}

fn is_valid_image_name(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(extension, "png" | "jpg")
        && stem.len() == 20
        && stem.chars().all(|character| character.is_ascii_hexdigit())
}

pub(crate) fn sanitize_prefs_executables(prefs: &mut AiPrefs) {
    sanitize_prefs_pending(prefs);
    for turn in &mut prefs.history {
        if let Some(tools) = turn.tools.as_mut() {
            strip_executable_receipts(tools);
        }
    }
}

fn strip_executable_receipts(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.remove("confirmation_id");
            object.remove("consent_id");
            object.remove("confirmation");
            object.remove("egress_consent");
            for child in object.values_mut() {
                strip_executable_receipts(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_executable_receipts(item);
            }
        }
        _ => {}
    }
}
