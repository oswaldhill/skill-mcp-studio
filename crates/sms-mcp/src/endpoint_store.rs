//! Endpoint library persistence via `profile_sources` overlays.
//!
//! Mutations always target the highest-precedence existing profile source (last
//! in `profile_sources`). Existing YAML is edited in place so unrelated bytes,
//! comments, anchors, quoting and CRLF survive. Backups are real and sensitive
//! (0600), and post-write parser/semantic validation triggers rollback.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sms_contracts::{
    AppError, BackupRecord, ErrorCode, OperationJournal, OperationReceipt, OperationTargetReceipt,
    ReceiptStatus, Sensitivity, VerificationState,
};
use sms_foundation::paths::{AppPaths, PathPolicy};
use sms_foundation::{sha256_bytes, SecretStore};
use uuid::Uuid;

use crate::credentials::{valid_env_name, AuthMode};
use crate::endpoint_library::resolved_mcp_config_in;
use crate::render::{emit_yaml_document, parse_yaml_document, yaml_remove_path, yaml_set_path};
use crate::{
    config_error, invalid_argument, sanitize_arguments, sanitize_command, sanitize_reference,
    sanitize_url, validate_write_target_for_dry_run, write_config_text, ConfigWriteOutcome,
    WriteModePolicy,
};

#[derive(Clone)]
pub struct EndpointWriteContext {
    pub config_path: PathBuf,
    pub base_dir: PathBuf,
    pub home_root: PathBuf,
    pub policy: PathPolicy,
    pub secrets: Arc<dyn SecretStore>,
    pub journal: Option<Arc<dyn OperationJournal>>,
}

impl EndpointWriteContext {
    pub fn new(
        config_path: PathBuf,
        base_dir: PathBuf,
        home_root: PathBuf,
        policy: PathPolicy,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self {
            config_path,
            base_dir,
            home_root,
            policy,
            secrets,
            journal: None,
        }
    }

    pub fn with_journal(mut self, journal: Arc<dyn OperationJournal>) -> Self {
        self.journal = Some(journal);
        self
    }

    pub fn from_paths(paths: &AppPaths, policy: PathPolicy, secrets: Arc<dyn SecretStore>) -> Self {
        let config_path = paths.config_path();
        let base_dir = config_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        Self::new(
            config_path,
            base_dir,
            paths.user_home().to_path_buf(),
            policy,
            secrets,
        )
    }
}

#[derive(Clone, Default)]
pub struct AddEndpointOptions {
    pub dry_run: bool,
    pub active: bool,
    pub auth_token: Option<String>,
    pub auth_fields: Option<Value>,
}

impl fmt::Debug for AddEndpointOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AddEndpointOptions")
            .field("dry_run", &self.dry_run)
            .field("active", &self.active)
            .field(
                "auth_token",
                &self
                    .auth_token
                    .as_ref()
                    .map(|_| crate::credentials::REDACTED),
            )
            .field(
                "auth_fields",
                &self
                    .auth_fields
                    .as_ref()
                    .map(crate::credentials::redact_profile),
            )
            .finish()
    }
}

#[derive(Clone, Default)]
pub struct UpdateEndpointOptions {
    pub url: Option<String>,
    pub name: Option<String>,
    pub auth_token: Option<String>,
    pub command: Option<String>,
    pub transport: Option<String>,
    pub auth_fields: Option<Value>,
    pub dry_run: bool,
}

impl fmt::Debug for UpdateEndpointOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UpdateEndpointOptions")
            .field("url", &self.url.as_deref().map(sanitize_url))
            .field("name", &self.name)
            .field(
                "auth_token",
                &self
                    .auth_token
                    .as_ref()
                    .map(|_| crate::credentials::REDACTED),
            )
            .field("command", &self.command.as_deref().map(sanitize_command))
            .field("transport", &self.transport)
            .field(
                "auth_fields",
                &self
                    .auth_fields
                    .as_ref()
                    .map(crate::credentials::redact_profile),
            )
            .field("dry_run", &self.dry_run)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
pub struct RemoveEndpointOptions {
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreResult {
    pub status: String,
    pub message: String,
    pub path: PathBuf,
    pub backup: Option<BackupRecord>,
    pub changed: bool,
    pub dry_run: bool,
    pub sha256: Option<String>,
    pub receipt: Option<OperationReceipt>,
}

#[derive(Clone)]
pub struct EndpointStore {
    context: EndpointWriteContext,
}

impl EndpointStore {
    pub fn new(context: EndpointWriteContext) -> Self {
        Self { context }
    }

    pub fn context(&self) -> &EndpointWriteContext {
        &self.context
    }

    pub fn add(
        &self,
        config: &Value,
        key: &str,
        profile: &Value,
        options: &AddEndpointOptions,
    ) -> Result<StoreResult, AppError> {
        add_endpoint(&self.context, config, key, profile, options)
    }

    pub fn remove(
        &self,
        config: &Value,
        key: &str,
        options: &RemoveEndpointOptions,
    ) -> Result<StoreResult, AppError> {
        remove_endpoint(&self.context, config, key, options)
    }

    pub fn update(
        &self,
        config: &Value,
        key: &str,
        options: &UpdateEndpointOptions,
    ) -> Result<StoreResult, AppError> {
        update_endpoint(&self.context, config, key, options)
    }

    pub fn set_client_attach(
        &self,
        config: &Value,
        client_name: &str,
        endpoints: &[String],
        dry_run: bool,
    ) -> Result<StoreResult, AppError> {
        set_client_attach(&self.context, config, client_name, endpoints, dry_run)
    }
}

fn source_paths(context: &EndpointWriteContext, config: &Value) -> Result<Vec<PathBuf>, AppError> {
    let raw = sms_config::profile_source_strings(config)?;
    Ok(raw
        .into_iter()
        .map(|item| {
            sms_config::overlays::expand_config_path(&item, &context.base_dir, &context.home_root)
        })
        .collect())
}

pub fn write_target(context: &EndpointWriteContext, config: &Value) -> Result<PathBuf, AppError> {
    let paths = source_paths(context, config)?;
    if paths.is_empty() {
        return Err(config_error(
            "no profile_sources configured; add one before modifying endpoints",
        ));
    }
    if let Some(existing) = paths.iter().rev().find(|path| path.is_file()) {
        return Ok(existing.clone());
    }
    Ok(paths
        .last()
        .cloned()
        .expect("profile_sources checked non-empty"))
}

fn read_yaml_text(path: &Path) -> Result<Option<String>, AppError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(AppError::new(
            ErrorCode::ExecutionError,
            "cannot read endpoint overlay",
        )),
    }
}

fn ensure_object<'a>(
    value: &'a mut Value,
    message: &str,
) -> Result<&'a mut Map<String, Value>, AppError> {
    if value.is_null() {
        *value = Value::Object(Map::new());
    }
    value
        .as_object_mut()
        .ok_or_else(|| config_error(message.to_string()))
}

fn profile_object(profile: &Value) -> Result<Map<String, Value>, AppError> {
    profile
        .as_object()
        .cloned()
        .ok_or_else(|| config_error("endpoint profile must be a mapping"))
}

fn apply_auth_fields(
    profile: &mut Map<String, Value>,
    auth_fields: Option<&Value>,
    auth_token: Option<&str>,
    enforce_existing: bool,
    strict_profile_mix: bool,
) -> Result<(), AppError> {
    let touching_auth = enforce_existing || auth_fields.is_some() || auth_token.is_some();
    if !touching_auth {
        return Ok(());
    }
    let mut supplied_refs: Vec<(AuthMode, &'static str)> = Vec::new();
    let mut supplied_mode: Option<AuthMode> = None;
    if let Some(fields) = auth_fields {
        let object = fields
            .as_object()
            .ok_or_else(|| invalid_argument("auth_fields must be an object"))?;
        if let Some(mode_value) = object.get("auth_mode") {
            match mode_value {
                Value::Null => {}
                Value::String(text) if text.trim().is_empty() => {}
                Value::String(text) => {
                    supplied_mode = Some(AuthMode::parse_strict(text)?);
                }
                _ => {
                    return Err(invalid_argument("auth field auth_mode must be a string"));
                }
            }
        }
        for (field, mode) in [
            ("auth_token_env", AuthMode::Env),
            ("auth_keychain", AuthMode::Keychain),
            ("auth_keychain_account", AuthMode::Keychain),
            ("auth_file", AuthMode::File),
        ] {
            let Some(value) = object.get(field) else {
                continue;
            };
            match value {
                Value::Null => {}
                Value::String(text) if text.trim().is_empty() => {}
                Value::String(_) => supplied_refs.push((mode, field)),
                _ => {
                    return Err(invalid_argument(format!(
                        "auth field {field} must be a string"
                    )));
                }
            }
        }
    }
    let supplied_token_nonempty = auth_token.is_some_and(|token| !token.is_empty());
    if let Some(mode) = supplied_mode {
        if mode == AuthMode::Token {
            if let Some((_, field)) = supplied_refs.first() {
                return Err(invalid_argument(format!(
                    "{field} cannot be combined with auth_mode=token"
                )));
            }
        } else {
            if supplied_token_nonempty {
                return Err(invalid_argument(
                    "token secret cannot be mixed with a reference auth mode",
                ));
            }
            for (ref_mode, field) in &supplied_refs {
                if *ref_mode != mode {
                    return Err(invalid_argument(format!(
                        "{field} cannot be combined with auth_mode={}",
                        mode.as_str()
                    )));
                }
            }
        }
    } else {
        if supplied_token_nonempty {
            if let Some((_, field)) = supplied_refs.first() {
                return Err(invalid_argument(format!(
                    "{field} cannot be combined with a token secret"
                )));
            }
        }
        for (index, (first_mode, first_field)) in supplied_refs.iter().enumerate() {
            for (other_mode, other_field) in supplied_refs.iter().skip(index + 1) {
                if first_mode != other_mode {
                    return Err(invalid_argument(format!(
                        "{first_field} cannot be combined with {other_field}"
                    )));
                }
            }
        }
    }
    if strict_profile_mix {
        let existing_mode = profile
            .get("auth_mode")
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(AuthMode::parse_strict)
            .transpose()?;
        let existing_token = profile
            .get("auth_token")
            .and_then(Value::as_str)
            .is_some_and(|token| !token.is_empty());
        let mut existing_refs: Vec<(AuthMode, &'static str)> = Vec::new();
        for (field, mode) in [
            ("auth_token_env", AuthMode::Env),
            ("auth_keychain", AuthMode::Keychain),
            ("auth_keychain_account", AuthMode::Keychain),
            ("auth_file", AuthMode::File),
        ] {
            if profile
                .get(field)
                .and_then(Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
            {
                existing_refs.push((mode, field));
            }
        }
        let effective_mode = existing_mode.unwrap_or(AuthMode::Token);
        if effective_mode == AuthMode::Token {
            if let Some((_, field)) = existing_refs.first() {
                return Err(invalid_argument(format!(
                    "{field} cannot be combined with auth_mode=token"
                )));
            }
        } else {
            if existing_token {
                return Err(invalid_argument(
                    "token secret cannot be mixed with a reference auth mode",
                ));
            }
            for (ref_mode, field) in &existing_refs {
                if *ref_mode != effective_mode {
                    return Err(invalid_argument(format!(
                        "{field} cannot be combined with auth_mode={}",
                        effective_mode.as_str()
                    )));
                }
            }
        }
    }
    let nonempty_supplied = supplied_refs;
    let existing_mode = profile
        .get("auth_mode")
        .and_then(Value::as_str)
        .map(AuthMode::parse_strict)
        .transpose()?
        .unwrap_or(AuthMode::Token);
    let target_mode = supplied_mode.unwrap_or(existing_mode);
    let supplied_token_nonempty = auth_token.is_some_and(|token| !token.is_empty());
    if target_mode == AuthMode::Token {
        if !nonempty_supplied.is_empty() || supplied_token_nonempty {
            if let Some((_, field)) = nonempty_supplied.first() {
                return Err(invalid_argument(format!(
                    "{field} cannot be combined with auth_mode=token"
                )));
            }
        }
    } else {
        for (mode, field) in &nonempty_supplied {
            if *mode != target_mode {
                return Err(invalid_argument(format!(
                    "{field} cannot be combined with auth_mode={}",
                    target_mode.as_str()
                )));
            }
        }
        if supplied_token_nonempty {
            return Err(invalid_argument(
                "token secret cannot be mixed with a reference auth mode",
            ));
        }
    }
    if let Some(fields) = auth_fields {
        let object = fields
            .as_object()
            .ok_or_else(|| invalid_argument("auth_fields must be an object"))?;
        for field in [
            "auth_mode",
            "auth_token_env",
            "auth_keychain",
            "auth_keychain_account",
            "auth_file",
        ] {
            let Some(value) = object.get(field) else {
                continue;
            };
            match value {
                Value::Null => {
                    profile.remove(field);
                }
                Value::String(text) if text.trim().is_empty() => {
                    profile.remove(field);
                }
                Value::String(text) => {
                    let cleaned = if field == "auth_mode" {
                        text.trim().to_ascii_lowercase()
                    } else {
                        text.trim().to_string()
                    };
                    profile.insert(field.to_string(), Value::String(cleaned));
                }
                _ => {
                    return Err(invalid_argument(format!(
                        "auth field {field} must be a string"
                    )));
                }
            }
        }
    }
    if let Some(token) = auth_token {
        if token.trim().is_empty() {
            profile.remove("auth_token");
        } else {
            profile.insert("auth_token".to_string(), Value::String(token.to_string()));
        }
    }
    if target_mode == AuthMode::Token {
        for field in [
            "auth_token_env",
            "auth_keychain",
            "auth_keychain_account",
            "auth_file",
        ] {
            profile.remove(field);
        }
    } else {
        profile.remove("auth_token");
        if target_mode != AuthMode::Env {
            profile.remove("auth_token_env");
        }
        if target_mode != AuthMode::Keychain {
            profile.remove("auth_keychain");
            profile.remove("auth_keychain_account");
        }
        if target_mode != AuthMode::File {
            profile.remove("auth_file");
        }
        if target_mode == AuthMode::Env {
            if let Some(name) = profile.get("auth_token_env").and_then(Value::as_str) {
                if !name.is_empty() && !valid_env_name(name) {
                    return Err(invalid_argument(
                        "auth_token_env must be a valid variable name",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn render_profile_update(
    text: &str,
    document: &Value,
    key: &str,
    old_profile: Option<&Value>,
    new_profile: &Value,
) -> Result<String, AppError> {
    let new_map = new_profile
        .as_object()
        .ok_or_else(|| config_error("endpoint profile must be a mapping"))?;
    let local_has_profiles = document
        .get("profiles")
        .and_then(Value::as_object)
        .is_some();
    if local_has_profiles {
        if let Some(old_profile) = old_profile.and_then(Value::as_object) {
            let mut fields: Vec<String> = old_profile.keys().cloned().collect();
            for field in new_map.keys() {
                if !fields.contains(field) {
                    fields.push(field.clone());
                }
            }
            let mut updated = text.to_string();
            for field in fields {
                if old_profile.get(&field) == new_map.get(&field) {
                    continue;
                }
                let path = vec!["profiles".to_string(), key.to_string(), field.clone()];
                updated = if let Some(value) = new_map.get(&field) {
                    yaml_set_path(&updated, &path, value)?
                } else {
                    yaml_remove_path(&updated, &path)?
                };
            }
            return Ok(updated);
        }
    }
    yaml_set_path(
        text,
        &["profiles".to_string(), key.to_string()],
        new_profile,
    )
}

struct OverlayWrite<'a> {
    action: &'a str,
    changed_keys: Vec<String>,
    changed: bool,
}

fn persist_overlay(
    context: &EndpointWriteContext,
    target: &Path,
    original: Option<&str>,
    rendered: &str,
    expected: &Value,
    dry_run: bool,
    request: OverlayWrite<'_>,
) -> Result<StoreResult, AppError> {
    let OverlayWrite {
        action,
        changed_keys,
        changed,
    } = request;
    if original == Some(rendered) {
        validate_write_target_for_dry_run(&context.policy, target)?;
        return Ok(StoreResult {
            status: "unchanged".to_string(),
            message: "endpoint overlay already contains the requested state".to_string(),
            path: target.to_path_buf(),
            backup: None,
            changed: false,
            dry_run,
            sha256: None,
            receipt: None,
        });
    }
    if dry_run {
        validate_write_target_for_dry_run(&context.policy, target)?;
        let receipt = build_receipt(
            action,
            target,
            None,
            changed_keys,
            ReceiptStatus::Planned,
            VerificationState::Planned,
            false,
        );
        return Ok(StoreResult {
            status: "dry-run".to_string(),
            message: "dry-run: endpoint overlay was not modified".to_string(),
            path: target.to_path_buf(),
            backup: None,
            changed,
            dry_run: true,
            sha256: Some(sha256_bytes(rendered.as_bytes())),
            receipt: Some(receipt),
        });
    }
    let expected_owned = expected.clone();
    let outcome: ConfigWriteOutcome = write_config_text(
        &context.policy,
        target,
        rendered.as_bytes(),
        WriteModePolicy::AlwaysSecret,
        "yaml",
        move |written| {
            let parsed = parse_yaml_document(written).map_err(|_| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "written endpoint overlay is not valid YAML",
                )
            })?;
            if parsed != expected_owned {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "endpoint overlay semantic validation failed",
                ));
            }
            Ok(())
        },
    )?;
    let mut receipt = build_receipt(
        action,
        target,
        outcome.backup.clone(),
        changed_keys,
        ReceiptStatus::Succeeded,
        VerificationState::Verified,
        true,
    );
    if let Some(journal) = &context.journal {
        journal.append(&mut receipt)?;
    }
    Ok(StoreResult {
        status: "ok".to_string(),
        message: "endpoint overlay updated".to_string(),
        path: target.to_path_buf(),
        backup: outcome.backup,
        changed,
        dry_run: false,
        sha256: Some(outcome.sha256),
        receipt: Some(receipt),
    })
}

fn build_receipt(
    action: &str,
    target: &Path,
    backup: Option<BackupRecord>,
    changed: Vec<String>,
    status: ReceiptStatus,
    verification: VerificationState,
    changed_flag: bool,
) -> OperationReceipt {
    let target_string = target.to_string_lossy().into_owned();
    OperationReceipt {
        action: action.to_string(),
        backup: backup.clone(),
        changed: changed.clone(),
        id: Uuid::new_v4().to_string(),
        items: vec![OperationTargetReceipt {
            backup,
            changed: changed_flag,
            error: None,
            recovery: None,
            status,
            target: target_string.clone(),
            verification,
        }],
        occurred_at: Utc::now(),
        recovery: None,
        sensitivity: Sensitivity::Secret,
        status,
        targets: vec![target_string],
        verification,
    }
}

pub fn add_endpoint(
    context: &EndpointWriteContext,
    config: &Value,
    key: &str,
    profile: &Value,
    options: &AddEndpointOptions,
) -> Result<StoreResult, AppError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(invalid_argument("endpoint key must not be empty"));
    }
    let target = write_target(context, config)?;
    validate_write_target_for_dry_run(&context.policy, &target)?;
    let original = read_yaml_text(&target)?;
    let mut document = match original.as_deref() {
        Some(text) => parse_yaml_document(text)?,
        None => Value::Object(Map::new()),
    };
    ensure_object(&mut document, "endpoint overlay root must be a mapping")?;
    let mut profile_map = profile_object(profile)?;
    apply_auth_fields(
        &mut profile_map,
        options.auth_fields.as_ref(),
        options.auth_token.as_deref(),
        true,
        true,
    )?;
    let profile_value = Value::Object(profile_map);
    let old_profile = document
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(key))
        .cloned();
    let mut expected = document.clone();
    {
        let root = ensure_object(&mut expected, "endpoint overlay root must be a mapping")?;
        let profiles = root
            .entry("profiles".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if profiles.is_null() {
            *profiles = Value::Object(Map::new());
        }
        if matches!(profiles, Value::Array(items) if items.is_empty()) {
            *profiles = Value::Object(Map::new());
        }
        let profiles = profiles
            .as_object_mut()
            .ok_or_else(|| config_error("'profiles:' must be a mapping"))?;
        profiles.insert(key.to_string(), profile_value.clone());
        if options.active {
            root.insert("active_profile".to_string(), Value::String(key.to_string()));
        }
    }
    let rendered = match original.as_deref() {
        Some(text) => {
            let mut updated =
                render_profile_update(text, &document, key, old_profile.as_ref(), &profile_value)?;
            if options.active {
                updated = yaml_set_path(
                    &updated,
                    &["active_profile".to_string()],
                    &Value::String(key.to_string()),
                )?;
            }
            updated
        }
        None => emit_yaml_document(&expected)?,
    };
    persist_overlay(
        context,
        &target,
        original.as_deref(),
        &rendered,
        &expected,
        options.dry_run,
        OverlayWrite {
            action: "mcp.add_endpoint",
            changed_keys: vec![key.to_string()],
            changed: true,
        },
    )
}

pub fn update_endpoint(
    context: &EndpointWriteContext,
    config: &Value,
    key: &str,
    options: &UpdateEndpointOptions,
) -> Result<StoreResult, AppError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(invalid_argument("endpoint key must not be empty"));
    }
    let target = write_target(context, config)?;
    validate_write_target_for_dry_run(&context.policy, &target)?;
    let original = read_yaml_text(&target)?;
    let mut document = match original.as_deref() {
        Some(text) => parse_yaml_document(text)?,
        None => Value::Object(Map::new()),
    };
    ensure_object(&mut document, "endpoint overlay root must be a mapping")?;
    let resolved = resolved_mcp_config_in(&context.base_dir, &context.home_root, config)?;
    let local_profile = document
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(key))
        .and_then(Value::as_object)
        .cloned();
    let mut profile_map = local_profile
        .clone()
        .or_else(|| {
            resolved
                .get("profiles")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(key))
                .and_then(Value::as_object)
                .cloned()
        })
        .ok_or_else(|| config_error(format!("endpoint {key:?} not present")))?;
    if options.url.is_some() && options.command.is_some() {
        return Err(invalid_argument("url and command cannot be set together"));
    }
    if let Some(url) = &options.url {
        profile_map.insert("url".to_string(), Value::String(url.clone()));
        profile_map.remove("command");
        profile_map.remove("args");
        if options.transport.is_none() {
            profile_map.insert(
                "transport".to_string(),
                Value::String("streamable-http".to_string()),
            );
        }
    }
    if let Some(name) = &options.name {
        profile_map.insert("name".to_string(), Value::String(name.clone()));
    }
    if let Some(command) = &options.command {
        profile_map.insert("command".to_string(), Value::String(command.clone()));
        profile_map.remove("url");
        if options.transport.is_none() {
            profile_map.insert("transport".to_string(), Value::String("stdio".to_string()));
        }
    }
    if let Some(transport) = &options.transport {
        profile_map.insert("transport".to_string(), Value::String(transport.clone()));
    }
    apply_auth_fields(
        &mut profile_map,
        options.auth_fields.as_ref(),
        options.auth_token.as_deref(),
        options.auth_fields.is_some() || options.auth_token.is_some(),
        false,
    )?;
    let profile_value = Value::Object(profile_map);
    let mut expected = document.clone();
    {
        let root = ensure_object(&mut expected, "endpoint overlay root must be a mapping")?;
        let profiles = root
            .entry("profiles".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if profiles.is_null() {
            *profiles = Value::Object(Map::new());
        }
        let profiles = profiles
            .as_object_mut()
            .ok_or_else(|| config_error("'profiles:' must be a mapping"))?;
        profiles.insert(key.to_string(), profile_value.clone());
    }
    let rendered = match original.as_deref() {
        Some(text) => render_profile_update(
            text,
            &document,
            key,
            local_profile
                .as_ref()
                .map(|profile| Value::Object(profile.clone()))
                .as_ref(),
            &profile_value,
        )?,
        None => emit_yaml_document(&expected)?,
    };
    persist_overlay(
        context,
        &target,
        original.as_deref(),
        &rendered,
        &expected,
        options.dry_run,
        OverlayWrite {
            action: "mcp.update_endpoint",
            changed_keys: vec![key.to_string()],
            changed: true,
        },
    )
}

pub fn remove_endpoint(
    context: &EndpointWriteContext,
    config: &Value,
    key: &str,
    options: &RemoveEndpointOptions,
) -> Result<StoreResult, AppError> {
    let key = key.trim();
    if key.is_empty() {
        return Err(invalid_argument("endpoint key must not be empty"));
    }
    let target = write_target(context, config)?;
    validate_write_target_for_dry_run(&context.policy, &target)?;
    let original = read_yaml_text(&target)?;
    let mut document = match original.as_deref() {
        Some(text) => parse_yaml_document(text)?,
        None => Value::Object(Map::new()),
    };
    ensure_object(&mut document, "endpoint overlay root must be a mapping")?;
    let resolved = resolved_mcp_config_in(&context.base_dir, &context.home_root, config)?;
    let in_target = document
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(key))
        .is_some_and(|profile| !profile.is_null());
    let in_lower_layer = resolved
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(key))
        .is_some_and(|profile| !profile.is_null());
    let mut expected = document.clone();
    let mut soft_delete = false;
    if in_target {
        if let Some(profiles) = expected.get_mut("profiles").and_then(Value::as_object_mut) {
            profiles.remove(key);
        }
    } else if in_lower_layer {
        soft_delete = true;
        let root = ensure_object(&mut expected, "endpoint overlay root must be a mapping")?;
        let profiles = root
            .entry("profiles".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if profiles.is_null() {
            *profiles = Value::Object(Map::new());
        }
        profiles
            .as_object_mut()
            .ok_or_else(|| config_error("'profiles:' must be a mapping"))?
            .insert(key.to_string(), Value::Null);
    } else {
        return Ok(StoreResult {
            status: "unchanged".to_string(),
            message: format!("endpoint {key:?} not present"),
            path: target,
            backup: None,
            changed: false,
            dry_run: options.dry_run,
            sha256: None,
            receipt: None,
        });
    }
    let clears_active = document.get("active_profile").and_then(Value::as_str) == Some(key)
        || resolved.get("active_profile").and_then(Value::as_str) == Some(key);
    if clears_active {
        if let Some(root) = expected.as_object_mut() {
            root.insert("active_profile".to_string(), Value::String(String::new()));
        }
    }
    let rendered = match original.as_deref() {
        Some(text) => {
            let mut updated = if soft_delete {
                yaml_set_path(
                    text,
                    &["profiles".to_string(), key.to_string()],
                    &Value::Null,
                )?
            } else {
                let profiles_empty = expected
                    .get("profiles")
                    .and_then(Value::as_object)
                    .is_some_and(|profiles| profiles.is_empty());
                if profiles_empty {
                    yaml_set_path(text, &["profiles".to_string()], &Value::Object(Map::new()))?
                } else {
                    yaml_remove_path(text, &["profiles".to_string(), key.to_string()])?
                }
            };
            if clears_active {
                updated = yaml_set_path(
                    &updated,
                    &["active_profile".to_string()],
                    &Value::String(String::new()),
                )?;
            }
            updated
        }
        None => emit_yaml_document(&expected)?,
    };
    persist_overlay(
        context,
        &target,
        original.as_deref(),
        &rendered,
        &expected,
        options.dry_run,
        OverlayWrite {
            action: "mcp.remove_endpoint",
            changed_keys: vec![key.to_string()],
            changed: true,
        },
    )
}

pub fn set_client_attach(
    context: &EndpointWriteContext,
    config: &Value,
    client_name: &str,
    endpoints: &[String],
    dry_run: bool,
) -> Result<StoreResult, AppError> {
    let client_name = client_name.trim();
    if client_name.is_empty() {
        return Err(invalid_argument("client name must not be empty"));
    }
    let mut available = merged_endpoint_profiles(config)?;
    for source in source_paths(context, config)? {
        if !source.is_file() {
            continue;
        }
        let text = read_yaml_text(&source)?.unwrap_or_default();
        let document = parse_yaml_document(&text)?;
        let Some(profiles) = document.get("profiles") else {
            continue;
        };
        match profiles {
            Value::Null => {}
            Value::Array(items) if items.is_empty() => {}
            Value::Object(map) => {
                for (key, value) in map {
                    if value.is_null() {
                        available.remove(key);
                    } else if value.is_object() {
                        available.insert(key.clone(), value.clone());
                    } else {
                        return Err(config_error("overlay profile entries must be mappings"));
                    }
                }
            }
            _ => {
                return Err(config_error("overlay 'profiles:' must be a mapping"));
            }
        }
    }
    let available_keys: Vec<String> = available.keys().cloned().collect();
    let mut unique = Vec::new();
    for endpoint in endpoints {
        let endpoint = endpoint.trim();
        if endpoint.is_empty() {
            return Err(invalid_argument("endpoint key must not be empty"));
        }
        if !available.contains_key(endpoint) {
            return Err(invalid_argument(format!(
                "unknown endpoint {endpoint:?}; available: {}",
                available_keys.join(", ")
            )));
        }
        if !unique.iter().any(|existing| existing == endpoint) {
            unique.push(endpoint.to_string());
        }
    }
    let target = write_target(context, config)?;
    validate_write_target_for_dry_run(&context.policy, &target)?;
    let original = read_yaml_text(&target)?;
    let mut document = match original.as_deref() {
        Some(text) => parse_yaml_document(text)?,
        None => Value::Object(Map::new()),
    };
    ensure_object(&mut document, "endpoint overlay root must be a mapping")?;
    let values = Value::Array(
        unique
            .iter()
            .map(|item| Value::String(item.clone()))
            .collect(),
    );
    let mut expected = document.clone();
    {
        let root = ensure_object(&mut expected, "endpoint overlay root must be a mapping")?;
        let attach = root
            .entry("client_mcp_attach".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !attach.is_object() {
            *attach = Value::Object(Map::new());
        }
        attach
            .as_object_mut()
            .expect("attach object ensured")
            .insert(client_name.to_string(), values.clone());
    }
    let rendered = match original.as_deref() {
        Some(text) => yaml_set_path(
            text,
            &["client_mcp_attach".to_string(), client_name.to_string()],
            &values,
        )?,
        None => emit_yaml_document(&expected)?,
    };
    persist_overlay(
        context,
        &target,
        original.as_deref(),
        &rendered,
        &expected,
        dry_run,
        OverlayWrite {
            action: "mcp.set_client_attach",
            changed_keys: vec![client_name.to_string()],
            changed: true,
        },
    )
}

pub(crate) fn sanitized_auth_ref(profile: &Value) -> Option<String> {
    match AuthMode::parse_strict(crate::credentials::normalize_auth_mode(profile)).ok()? {
        AuthMode::Token => None,
        AuthMode::Env => profile
            .get("auth_token_env")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(|value| crate::sanitize_reference(value.trim())),
        AuthMode::Keychain => profile
            .get("auth_keychain")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(|value| crate::sanitize_reference(value.trim())),
        AuthMode::File => profile
            .get("auth_file")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(|value| crate::sanitize_reference(value.trim())),
    }
}

pub(crate) fn sanitized_profile_for_display(profile: &Value) -> Value {
    let mut display = crate::credentials::redact_profile(profile);
    if let Some(object) = display.as_object_mut() {
        if let Some(url) = object
            .get("url")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            object.insert("url".to_string(), Value::String(sanitize_url(&url)));
        }
        if let Some(command) = object
            .get("command")
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            object.insert(
                "command".to_string(),
                Value::String(sanitize_command(&command)),
            );
        }
        if let Some(args) = object.get("args").and_then(Value::as_array).cloned() {
            let texts: Vec<String> = args
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let sanitized = sanitize_arguments(&texts);
            let mut index = 0usize;
            let sanitized_args = args
                .into_iter()
                .map(|arg| match arg {
                    Value::String(_) => {
                        let replacement = sanitized.get(index).cloned().unwrap_or_default();
                        index += 1;
                        Value::String(replacement)
                    }
                    other => other,
                })
                .collect();
            object.insert("args".to_string(), Value::Array(sanitized_args));
        }
        for field in ["auth_keychain", "auth_file", "auth_token_env"] {
            if let Some(value) = object
                .get(field)
                .and_then(Value::as_str)
                .map(str::to_string)
            {
                object.insert(field.to_string(), Value::String(sanitize_reference(&value)));
            }
        }
    }
    display
}

pub(crate) fn endpoint_record_from_profile(
    key: &str,
    profile: &Value,
) -> sms_contracts::EndpointRecord {
    let auth_mode = crate::credentials::normalize_auth_mode(profile).to_string();
    let raw_args: Vec<String> = profile
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let args = sanitize_arguments(&raw_args);
    let legacy_names = profile
        .get("legacy_names")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mcp_attach = profile
        .get("mcp_attach")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    sms_contracts::EndpointRecord {
        args,
        auth_mode,
        auth_ref: sanitized_auth_ref(profile),
        command: profile
            .get("command")
            .and_then(Value::as_str)
            .map(sanitize_command),
        key: key.to_string(),
        legacy_names,
        mcp_attach,
        name: profile
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(key)
            .to_string(),
        required_yaml: profile
            .get("required_yaml")
            .and_then(Value::as_str)
            .map(str::to_string),
        transport: profile
            .get("transport")
            .and_then(Value::as_str)
            .unwrap_or("streamable-http")
            .to_string(),
        url: profile.get("url").and_then(Value::as_str).map(sanitize_url),
    }
}

pub(crate) fn merged_endpoint_profiles(config: &Value) -> Result<Map<String, Value>, AppError> {
    match config.get("profiles") {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Array(items)) if items.is_empty() => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()),
        Some(Value::Array(_)) => Err(config_error("'profiles:' must be a mapping")),
        Some(_) => Err(config_error("'profiles:' must be a mapping")),
    }
}
