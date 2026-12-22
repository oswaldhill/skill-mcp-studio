//! Endpoint credential references (`token`, `env`, `keychain`, `file`).
//!
//! Secret material is never serialized, logged or embedded in error strings.
//! Platform keychain/file access is routed through `sms-foundation::SecretStore`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sms_config::validate_config_text;
use sms_contracts::{
    AppError, AuthEntryStatus, AuthSecretStatus, ErrorCode, OperationReceipt, SecretState,
};
use sms_foundation::{SecretFileStore, SecretKey, SecretStore, SecretValue};

use crate::endpoint_store::{update_endpoint, EndpointWriteContext, UpdateEndpointOptions};
use crate::{invalid_argument, sanitize_arguments, sanitize_reference, sanitize_url};

pub const DEFAULT_ENV_VAR: &str = "HERMES_MCP_AUTH_TOKEN";
pub const REDACTED: &str = "<REDACTED>";

const KEYCHAIN_DEFAULT_ACCOUNT: &str = "default";
const FILE_STORE_SERVICE: &str = "endpoint-file";
const FILE_STORE_ACCOUNT: &str = "credential";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    Token,
    Env,
    Keychain,
    File,
}

impl AuthMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Env => "env",
            Self::Keychain => "keychain",
            Self::File => "file",
        }
    }

    pub fn parse_strict(raw: &str) -> Result<Self, AppError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "token" => Ok(Self::Token),
            "env" => Ok(Self::Env),
            "keychain" => Ok(Self::Keychain),
            "file" => Ok(Self::File),
            other => Err(invalid_argument(format!(
                "unsupported auth mode {other:?}; expected token, env, keychain or file"
            ))),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct AuthFields {
    pub mode: String,
    pub token: String,
    pub env_var: String,
    pub keychain_service: String,
    pub file_path: String,
    pub template_var: String,
    pub evaluated_token: String,
}

impl fmt::Debug for AuthFields {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthFields")
            .field("mode", &self.mode)
            .field("token", &(!self.token.is_empty()).then_some(REDACTED))
            .field("env_var", &sanitize_reference(&self.env_var))
            .field(
                "keychain_service",
                &sanitize_reference(&self.keychain_service),
            )
            .field("file_path", &sanitize_reference(&self.file_path))
            .field("template_var", &self.template_var)
            .field(
                "evaluated_token",
                &(!self.evaluated_token.is_empty()).then_some(REDACTED),
            )
            .finish()
    }
}

#[derive(Clone)]
pub struct ResolvedAuth {
    pub ok: bool,
    pub mode: AuthMode,
    pub source: String,
    pub state: SecretState,
    pub token: SecretValue,
    pub error: Option<String>,
}

impl fmt::Debug for ResolvedAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResolvedAuth")
            .field("ok", &self.ok)
            .field("mode", &self.mode)
            .field("source", &self.source)
            .field("state", &self.state)
            .field("token", &REDACTED)
            .field("error", &self.error)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthResolution {
    pub ok: bool,
    pub mode: AuthMode,
    pub source: String,
    pub error: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct SetAuthSecretRequest {
    pub endpoint_key: String,
    pub mode: String,
    pub secret: Option<String>,
    pub env_var: Option<String>,
    pub keychain_service: Option<String>,
    pub keychain_account: Option<String>,
    pub file_path: Option<PathBuf>,
    pub dry_run: bool,
}

impl fmt::Debug for SetAuthSecretRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let keychain_service = self.keychain_service.as_deref().map(sanitize_reference);
        let keychain_account = self.keychain_account.as_deref().map(sanitize_reference);
        let file_path = self
            .file_path
            .as_ref()
            .map(|path| sanitize_reference(&path.to_string_lossy()));
        formatter
            .debug_struct("SetAuthSecretRequest")
            .field("endpoint_key", &self.endpoint_key)
            .field("mode", &self.mode)
            .field("secret", &self.secret.as_ref().map(|_| REDACTED))
            .field("env_var", &self.env_var.as_deref().map(sanitize_reference))
            .field("keychain_service", &keychain_service)
            .field("keychain_account", &keychain_account)
            .field("file_path", &file_path)
            .field("dry_run", &self.dry_run)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetAuthSecretResult {
    pub status: String,
    pub endpoint_key: String,
    pub mode: String,
    pub source: String,
    pub stored: bool,
    pub deleted: bool,
    pub dry_run: bool,
    pub backup: Option<String>,
    pub receipt: Option<OperationReceipt>,
}

pub fn normalize_auth_mode(profile: &Value) -> &'static str {
    let raw = profile
        .get("auth_mode")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "env" => "env",
        "keychain" => "keychain",
        "file" => "file",
        _ => "token",
    }
}

pub fn auth_mode(profile: &Value) -> AuthMode {
    match normalize_auth_mode(profile) {
        "env" => AuthMode::Env,
        "keychain" => AuthMode::Keychain,
        "file" => AuthMode::File,
        _ => AuthMode::Token,
    }
}

pub fn mask_token(token: &str) -> String {
    if token.trim().is_empty() {
        String::new()
    } else {
        REDACTED.to_string()
    }
}

fn key_is_secret(lower: &str) -> bool {
    matches!(
        lower,
        "auth_token"
            | "token"
            | "authorization"
            | "api_key"
            | "apikey"
            | "secret"
            | "password"
            | "credential"
    ) || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("authorization")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.ends_with("_secret")
        || lower.ends_with("-secret")
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || lower.ends_with("_password")
        || lower.ends_with("-password")
}

fn redact_value(value: &mut Value) {
    match value {
        Value::Object(object) => {
            for (key, child) in object.iter_mut() {
                let lower = key.to_ascii_lowercase();
                if lower == "args" {
                    if let Value::Array(items) = child {
                        let all_strings = items.iter().all(Value::is_string);
                        let args: Vec<String> = items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect();
                        let sanitized = sanitize_arguments(&args);
                        if all_strings {
                            *child =
                                Value::Array(sanitized.into_iter().map(Value::String).collect());
                        } else {
                            let mut index = 0;
                            for item in items.iter_mut() {
                                if item.is_string() {
                                    if let Some(replacement) = sanitized.get(index) {
                                        *item = Value::String(replacement.clone());
                                    }
                                    index += 1;
                                } else {
                                    redact_value(item);
                                }
                            }
                        }
                    } else {
                        redact_value(child);
                    }
                } else if lower == "url" {
                    if let Some(raw) = child.as_str() {
                        *child = Value::String(sanitize_url(raw));
                    } else {
                        redact_value(child);
                    }
                } else if lower == "command" {
                    if let Some(raw) = child.as_str() {
                        *child = Value::String(crate::sanitize_command(raw));
                    } else {
                        redact_value(child);
                    }
                } else if matches!(
                    lower.as_str(),
                    "auth_keychain" | "auth_file" | "auth_token_env"
                ) {
                    if let Some(raw) = child.as_str() {
                        *child = Value::String(sanitize_reference(raw));
                    }
                } else if key_is_secret(&lower) {
                    if child.as_str().is_some_and(|text| !text.is_empty()) {
                        *child = Value::String(REDACTED.to_string());
                    } else if child.is_array() || child.is_object() {
                        redact_value(child);
                    }
                } else if let Some(text) = child.as_str() {
                    if crate::text_contains_url_credentials(text) {
                        *child = Value::String(crate::sanitize_embedded_urls(text));
                    }
                } else {
                    redact_value(child);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_value(item);
            }
        }
        _ => {}
    }
}

pub fn redact_profile(profile: &Value) -> Value {
    let mut clone = profile.clone();
    redact_value(&mut clone);
    clone
}

pub fn auth_configured(profile: &Value) -> bool {
    match auth_mode(profile) {
        AuthMode::Token => profile
            .get("auth_token")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty()),
        AuthMode::Env => profile
            .get("auth_token_env")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty()),
        AuthMode::Keychain => profile
            .get("auth_keychain")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty()),
        AuthMode::File => profile
            .get("auth_file")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty()),
    }
}

pub fn derive_env_name_for_name(name: &str) -> String {
    let mut slug: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    while slug.contains("__") {
        slug = slug.replace("__", "_");
    }
    slug = slug.trim_matches('_').to_string();
    if slug.is_empty() || !slug.as_bytes()[0].is_ascii_alphabetic() {
        slug = format!("MCP_{slug}");
    }
    format!("{slug}_MCP_TOKEN")
}

pub fn derive_env_name(profile: &Value) -> String {
    let raw = profile
        .get("name")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .or_else(|| {
            profile
                .get("key")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
        })
        .unwrap_or("mcp");
    derive_env_name_for_name(raw)
}

pub fn valid_env_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
}

pub fn env_var_for(auth: &AuthFields, fallback: &str) -> String {
    match auth.mode.as_str() {
        "env" => {
            if valid_env_name(&auth.env_var) {
                auth.env_var.clone()
            } else {
                String::new()
            }
        }
        "token" => String::new(),
        _ => {
            if valid_env_name(&auth.template_var) {
                auth.template_var.clone()
            } else if valid_env_name(&auth.keychain_service) {
                auth.keychain_service.clone()
            } else if valid_env_name(fallback) {
                fallback.to_string()
            } else {
                String::new()
            }
        }
    }
}

pub fn resolve_auth_fields(profile: &Value) -> AuthFields {
    let mode = auth_mode(profile);
    let template = profile
        .get("auth_env_name")
        .and_then(Value::as_str)
        .filter(|value| valid_env_name(value))
        .map(str::to_string)
        .unwrap_or_else(|| derive_env_name(profile));
    AuthFields {
        mode: mode.as_str().to_string(),
        token: if mode == AuthMode::Token {
            profile
                .get("auth_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        },
        env_var: if mode == AuthMode::Env {
            profile
                .get("auth_token_env")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        },
        keychain_service: if mode == AuthMode::Keychain {
            profile
                .get("auth_keychain")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        },
        file_path: if mode == AuthMode::File {
            profile
                .get("auth_file")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        },
        template_var: template,
        evaluated_token: String::new(),
    }
}

pub fn resolve_for_fix(profile: &Value) -> AuthResolution {
    let mode = auth_mode(profile);
    let configured = auth_configured(profile);
    let source = match mode {
        AuthMode::Token => {
            if configured {
                "auth_token".to_string()
            } else {
                String::new()
            }
        }
        AuthMode::Env => profile
            .get("auth_token_env")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        AuthMode::Keychain => profile
            .get("auth_keychain")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        AuthMode::File => profile
            .get("auth_file")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    AuthResolution {
        ok: configured,
        mode,
        source: sanitize_reference(&source),
        error: (!configured).then(|| format!("auth_mode={} 但未声明对应的来源字段", mode.as_str())),
    }
}

fn keychain_key(service: &str, account: &str) -> SecretKey {
    let account = if account.trim().is_empty() {
        KEYCHAIN_DEFAULT_ACCOUNT
    } else {
        account.trim()
    };
    SecretKey::new(service.trim(), account)
}

fn file_store_key() -> SecretKey {
    SecretKey::new(FILE_STORE_SERVICE, FILE_STORE_ACCOUNT)
}

fn expand_tilde_using(raw: &str, home: &std::path::Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home.join(rest.replace('\\', "/"));
    }
    PathBuf::from(trimmed)
}

fn expand_tilde(raw: &str) -> PathBuf {
    match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        Some(home) => expand_tilde_using(raw, std::path::Path::new(&home)),
        None => PathBuf::from(raw.trim()),
    }
}

fn state_from_error(error: &AppError) -> SecretState {
    match error.code {
        ErrorCode::CredentialDenied | ErrorCode::BlockedPolicy => SecretState::AccessDenied,
        _ => {
            let message = error.message.to_ascii_lowercase();
            if message.contains("timeout") || message.contains("timed out") {
                SecretState::Timeout
            } else if message.contains("missing") || message.contains("not found") {
                SecretState::Missing
            } else {
                SecretState::BackendError
            }
        }
    }
}

fn resolve_auth_with_lookup<F>(profile: &Value, store: &dyn SecretStore, lookup: F) -> ResolvedAuth
where
    F: Fn(&str) -> Option<String>,
{
    let mode = auth_mode(profile);
    match mode {
        AuthMode::Token => {
            let token = profile
                .get("auth_token")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ok = !token.is_empty();
            ResolvedAuth {
                ok,
                mode,
                source: if ok {
                    "auth_token".to_string()
                } else {
                    String::new()
                },
                state: if ok {
                    SecretState::Present
                } else {
                    SecretState::Missing
                },
                token: SecretValue::from_utf8(token),
                error: None,
            }
        }
        AuthMode::Env => {
            let name = profile
                .get("auth_token_env")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(DEFAULT_ENV_VAR)
                .trim()
                .to_string();
            let display_name = sanitize_reference(&name);
            match lookup(&name) {
                Some(value) if !value.is_empty() => ResolvedAuth {
                    ok: true,
                    mode,
                    source: display_name,
                    state: SecretState::Present,
                    token: SecretValue::from_utf8(value),
                    error: None,
                },
                _ => ResolvedAuth {
                    ok: false,
                    mode,
                    source: display_name.clone(),
                    state: SecretState::Missing,
                    token: SecretValue::new(Vec::new()),
                    error: Some(format!(
                        "environment variable {display_name} is not set or empty"
                    )),
                },
            }
        }
        AuthMode::Keychain => {
            let service = profile
                .get("auth_keychain")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if service.is_empty() {
                return ResolvedAuth {
                    ok: false,
                    mode,
                    source: String::new(),
                    state: SecretState::Missing,
                    token: SecretValue::new(Vec::new()),
                    error: Some("keychain service name is not configured".to_string()),
                };
            }
            let account = profile
                .get("auth_keychain_account")
                .and_then(Value::as_str)
                .unwrap_or("");
            let key = keychain_key(&service, account);
            match store.get(&key) {
                Ok(Some(value)) if !value.is_empty() => ResolvedAuth {
                    ok: true,
                    mode,
                    source: sanitize_reference(&service),
                    state: SecretState::Present,
                    token: value,
                    error: None,
                },
                Ok(_) => ResolvedAuth {
                    ok: false,
                    mode,
                    source: sanitize_reference(&service),
                    state: SecretState::Missing,
                    token: SecretValue::new(Vec::new()),
                    error: Some("keychain credential is missing".to_string()),
                },
                Err(error) => ResolvedAuth {
                    ok: false,
                    mode,
                    source: sanitize_reference(&service),
                    state: state_from_error(&error),
                    token: SecretValue::new(Vec::new()),
                    error: Some("keychain credential is unavailable".to_string()),
                },
            }
        }
        AuthMode::File => {
            let raw_path = profile
                .get("auth_file")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if raw_path.is_empty() {
                return ResolvedAuth {
                    ok: false,
                    mode,
                    source: String::new(),
                    state: SecretState::Missing,
                    token: SecretValue::new(Vec::new()),
                    error: Some("credential file path is not configured".to_string()),
                };
            }
            let path = expand_tilde(raw_path);
            let file_store = SecretFileStore::new(&path);
            let source = sanitize_reference(raw_path);
            match file_store.get(&file_store_key()) {
                Ok(Some(value)) => {
                    let text = std::str::from_utf8(value.expose_secret())
                        .map(str::trim)
                        .unwrap_or("");
                    if text.is_empty() {
                        ResolvedAuth {
                            ok: false,
                            mode,
                            source,
                            state: SecretState::Missing,
                            token: SecretValue::new(Vec::new()),
                            error: Some("credential file is empty".to_string()),
                        }
                    } else {
                        ResolvedAuth {
                            ok: true,
                            mode,
                            source,
                            state: SecretState::Present,
                            token: SecretValue::from_utf8(text.to_string()),
                            error: None,
                        }
                    }
                }
                Ok(None) => ResolvedAuth {
                    ok: false,
                    mode,
                    source,
                    state: SecretState::Missing,
                    token: SecretValue::new(Vec::new()),
                    error: Some("credential file is missing".to_string()),
                },
                Err(error) => ResolvedAuth {
                    ok: false,
                    mode,
                    source,
                    state: state_from_error(&error),
                    token: SecretValue::new(Vec::new()),
                    error: Some("credential file is unavailable".to_string()),
                },
            }
        }
    }
}

pub fn resolve_auth(profile: &Value, store: &dyn SecretStore) -> ResolvedAuth {
    resolve_auth_with_lookup(profile, store, |name| std::env::var(name).ok())
}

pub fn resolve_auth_with_env(
    profile: &Value,
    store: &dyn SecretStore,
    env: &BTreeMap<String, String>,
) -> ResolvedAuth {
    resolve_auth_with_lookup(profile, store, |name| env.get(name).cloned())
}

fn describe_auth_with_lookup<F>(
    profile: &Value,
    store: &dyn SecretStore,
    endpoint_key: &str,
    check: bool,
    lookup: F,
) -> AuthEntryStatus
where
    F: Fn(&str) -> Option<String> + Copy,
{
    let mode = auth_mode(profile);
    let configured = auth_configured(profile);
    let declared_source = match mode {
        AuthMode::Token => {
            if configured {
                "auth_token".to_string()
            } else {
                String::new()
            }
        }
        AuthMode::Env => profile
            .get("auth_token_env")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        AuthMode::Keychain => profile
            .get("auth_keychain")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
        AuthMode::File => profile
            .get("auth_file")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string(),
    };
    let mut source = sanitize_reference(&declared_source);
    let mut entry_exists = None;
    let mut available = false;
    let mut error = None;

    if mode == AuthMode::Keychain && configured {
        let account = profile
            .get("auth_keychain_account")
            .and_then(Value::as_str)
            .unwrap_or("");
        let state = store.state(&keychain_key(&declared_source, account));
        entry_exists = match state {
            SecretState::Present => Some(true),
            SecretState::Missing => Some(false),
            _ => None,
        };
    } else if mode == AuthMode::File && configured {
        let file_store = SecretFileStore::new(expand_tilde(&declared_source));
        let state = file_store.state(&file_store_key());
        entry_exists = match state {
            SecretState::Present => Some(true),
            SecretState::Missing => Some(false),
            _ => None,
        };
    }

    if check {
        let resolved = resolve_auth_with_lookup(profile, store, lookup);
        available = resolved.ok;
        if !resolved.source.is_empty() {
            source = resolved.source;
        }
        error = resolved.error;
    } else if configured {
        available = match mode {
            AuthMode::Token => true,
            AuthMode::Env => {
                let name = profile
                    .get("auth_token_env")
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .unwrap_or(DEFAULT_ENV_VAR);
                lookup(name).is_some_and(|value| !value.is_empty())
            }
            AuthMode::Keychain => {
                let account = profile
                    .get("auth_keychain_account")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                store.state(&keychain_key(&declared_source, account)) == SecretState::Present
            }
            AuthMode::File => {
                let file_store = SecretFileStore::new(expand_tilde(&declared_source));
                match file_store.get(&file_store_key()) {
                    Ok(Some(value)) => !std::str::from_utf8(value.expose_secret())
                        .unwrap_or("")
                        .trim()
                        .is_empty(),
                    Ok(None) | Err(_) => false,
                }
            }
        };
    } else if mode != AuthMode::Token {
        available = false;
        error = None;
    }

    AuthEntryStatus {
        available,
        configured,
        endpoint_key: endpoint_key.to_string(),
        entry_exists,
        error,
        mode: mode.as_str().to_string(),
        source,
    }
}

pub fn describe_auth(
    profile: &Value,
    store: &dyn SecretStore,
    endpoint_key: &str,
    check: bool,
) -> AuthEntryStatus {
    describe_auth_with_lookup(profile, store, endpoint_key, check, |name| {
        std::env::var(name).ok()
    })
}

pub fn describe_auth_with_env(
    profile: &Value,
    store: &dyn SecretStore,
    endpoint_key: &str,
    check: bool,
    env: &BTreeMap<String, String>,
) -> AuthEntryStatus {
    describe_auth_with_lookup(profile, store, endpoint_key, check, |name| {
        env.get(name).cloned()
    })
}

pub fn describe_all_auth(config: &Value, store: &dyn SecretStore, check: bool) -> AuthSecretStatus {
    let entries = crate::endpoint_library::profiles_in_order(config)
        .map(|profiles| {
            profiles
                .iter()
                .map(|(key, profile)| describe_auth(profile, store, key, check))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    AuthSecretStatus { entries }
}

pub fn injection_hint(mode: &str, var_name: &str) -> String {
    if var_name.is_empty() {
        return String::new();
    }
    match mode {
        "keychain" => {
            format!("export {var_name}=$(security find-generic-password -s <service> -w)")
        }
        "file" => format!("export {var_name}=$(cat <credential-file>)"),
        "env" => format!("export {var_name}=<token>"),
        _ => String::new(),
    }
}

pub fn scrub_env(token: &str, environ: &BTreeMap<String, String>) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    environ
        .iter()
        .find(|(_, value)| value.as_str() == token)
        .map(|(name, _)| name.clone())
}

pub fn scrub_current_env(token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    std::env::vars_os().find_map(|(name, value)| {
        if value.to_str() == Some(token) {
            name.into_string().ok()
        } else {
            None
        }
    })
}

fn endpoint_profile<'a>(config: &'a Value, key: &str) -> Option<&'a Value> {
    config
        .get("profiles")
        .and_then(Value::as_object)
        .and_then(|profiles| profiles.get(key))
        .filter(|profile| profile.is_object())
}

fn auth_fields_json(pairs: &[(&str, Option<&str>)]) -> Value {
    let mut object = Map::new();
    for (key, value) in pairs {
        if let Some(value) = value {
            object.insert((*key).to_string(), Value::String((*value).to_string()));
        }
    }
    Value::Object(object)
}

pub fn set_auth_secret(
    context: &EndpointWriteContext,
    config: &Value,
    request: &SetAuthSecretRequest,
) -> Result<SetAuthSecretResult, AppError> {
    let mode = AuthMode::parse_strict(&request.mode)?;
    let resolved_config = crate::endpoint_library::resolved_mcp_config_in(
        &context.base_dir,
        &context.home_root,
        config,
    )?;
    let Some(profile) = endpoint_profile(&resolved_config, &request.endpoint_key) else {
        return Err(invalid_argument(format!(
            "endpoint {:?} does not exist",
            request.endpoint_key
        )));
    };
    let secret = request.secret.as_deref().unwrap_or("").trim().to_string();
    let source;
    let mut stored = false;
    let mut deleted = false;
    let mut auth_update: Value;
    let mut token_update: Option<String> = None;
    let mut keychain_operation: Option<(SecretKey, bool)> = None;
    let mut file_operation: Option<(PathBuf, bool)> = None;

    match mode {
        AuthMode::Token => {
            if secret.is_empty() {
                return Err(invalid_argument("token mode requires a non-empty secret"));
            }
            source = "auth_token".to_string();
            auth_update = auth_fields_json(&[("auth_mode", Some("token"))]);
            token_update = Some(secret.clone());
            stored = true;
        }
        AuthMode::Env => {
            let env_name = request
                .env_var
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    profile
                        .get("auth_token_env")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                })
                .ok_or_else(|| {
                    invalid_argument("env mode requires an environment variable name")
                })?;
            if !valid_env_name(env_name) {
                return Err(invalid_argument("environment variable name is invalid"));
            }
            source = sanitize_reference(env_name);
            auth_update = auth_fields_json(&[
                ("auth_mode", Some("env")),
                ("auth_token_env", Some(env_name)),
            ]);
        }
        AuthMode::Keychain => {
            let service = request
                .keychain_service
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    profile
                        .get("auth_keychain")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                })
                .ok_or_else(|| invalid_argument("keychain mode requires a service name"))?;
            let account = request
                .keychain_account
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .or_else(|| {
                    profile
                        .get("auth_keychain_account")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                })
                .unwrap_or(KEYCHAIN_DEFAULT_ACCOUNT);
            source = sanitize_reference(service);
            let key = keychain_key(service, account);
            if request.dry_run {
                stored = !secret.is_empty();
                deleted = secret.is_empty();
            } else {
                keychain_operation = Some((key, !secret.is_empty()));
            }
            auth_update = auth_fields_json(&[
                ("auth_mode", Some("keychain")),
                ("auth_keychain", Some(service)),
                ("auth_keychain_account", Some(account)),
            ]);
        }
        AuthMode::File => {
            let raw_path = request
                .file_path
                .as_deref()
                .map(|path| path.to_string_lossy().into_owned())
                .or_else(|| {
                    profile
                        .get("auth_file")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| invalid_argument("file mode requires a credential file path"))?;
            let path = expand_tilde_using(&raw_path, &context.home_root);
            let parent = path
                .parent()
                .ok_or_else(|| invalid_argument("credential file path has no parent directory"))?;
            context.policy.roots().ensure_contains(parent)?;
            crate::validate_write_target_for_dry_run(&context.policy, &path)?;
            source = sanitize_reference(&raw_path);
            if request.dry_run {
                stored = !secret.is_empty();
                deleted = secret.is_empty();
            } else {
                file_operation = Some((path, !secret.is_empty()));
            }
            auth_update =
                auth_fields_json(&[("auth_mode", Some("file")), ("auth_file", Some(&raw_path))]);
        }
    }

    if mode == AuthMode::Token {
        if let Some(object) = auth_update.as_object_mut() {
            object.insert("auth_token_env".to_string(), Value::String(String::new()));
        }
    } else if let Some(object) = auth_update.as_object_mut() {
        if mode != AuthMode::Token {
            object.insert("auth_token".to_string(), Value::String(String::new()));
        }
    }
    let options = UpdateEndpointOptions {
        auth_token: if mode == AuthMode::Token {
            token_update
        } else {
            Some(String::new())
        },
        auth_fields: Some(auth_update),
        dry_run: request.dry_run,
        ..UpdateEndpointOptions::default()
    };
    if !request.dry_run {
        update_endpoint(
            context,
            &resolved_config,
            &request.endpoint_key,
            &UpdateEndpointOptions {
                dry_run: true,
                ..options.clone()
            },
        )?;
        if let Some((key, should_store)) = keychain_operation {
            if should_store {
                context
                    .secrets
                    .set(&key, SecretValue::from_utf8(secret.clone()))?;
                stored = true;
            } else {
                context.secrets.delete(&key)?;
                deleted = true;
            }
        }
        if let Some((path, should_store)) = file_operation {
            crate::ensure_parent_allowed(&context.policy, &path)?;
            let file_store = SecretFileStore::new(&path);
            if should_store {
                file_store.set(
                    &file_store_key(),
                    SecretValue::from_utf8(format!("{secret}\n")),
                )?;
                stored = true;
            } else {
                file_store.delete(&file_store_key())?;
                deleted = true;
            }
        }
    }
    let update = update_endpoint(context, &resolved_config, &request.endpoint_key, &options)?;
    let status = if request.dry_run { "dry-run" } else { "ok" };
    Ok(SetAuthSecretResult {
        status: status.to_string(),
        endpoint_key: request.endpoint_key.clone(),
        mode: mode.as_str().to_string(),
        source,
        stored,
        deleted,
        dry_run: request.dry_run,
        backup: update.backup.map(|record| record.path),
        receipt: update.receipt,
    })
}

pub fn config_looks_valid(text: &str, format: &str) -> bool {
    validate_config_text(format, text).is_ok()
}
