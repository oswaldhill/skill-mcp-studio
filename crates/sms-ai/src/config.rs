use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sms_contracts::CredentialMetadata as ApiKeyMetadata;
use sms_contracts::{
    AiConfigPatch, AiPermissionPolicy, AiStatus, AppError, ErrorCode, PathGrantToken,
    SetAiPermissionsRequest,
};
use sms_foundation::paths::is_link_like;
use sms_foundation::paths::AppPaths;
use sms_foundation::{
    permissions::mode_matches, AtomicFileStore, AtomicWriteOptions, FileMode, SecretValue,
};
use url::Url;

use crate::model_specs::{ensure_parent_dir, ModelSpecCatalog};

const MAX_CONFIG_BYTES: u64 = 1_048_576;

const DEFAULT_MAX_TOKENS: u64 = 8_192;
const DEFAULT_TEMPERATURE: f64 = 0.3;

#[derive(Clone)]
pub struct AiConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: SecretValue,
    pub model: String,
    pub max_tokens: u64,
    pub temperature: f64,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub permissions: AiPermissionPolicy,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            api_key: SecretValue::new(Vec::new()),
            model: String::new(),
            max_tokens: DEFAULT_MAX_TOKENS,
            temperature: DEFAULT_TEMPERATURE,
            context_window: None,
            max_output_tokens: None,
            permissions: AiPermissionPolicy::default(),
        }
    }
}

impl std::fmt::Debug for AiConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AiConfig")
            .field("enabled", &self.enabled)
            .field("base_url", &self.base_url)
            .field(
                "api_key",
                &if self.api_key.is_empty() {
                    "[missing]"
                } else {
                    "[REDACTED]"
                },
            )
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .field("temperature", &self.temperature)
            .field("context_window", &self.context_window)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("permissions", &self.permissions)
            .finish()
    }
}

impl PartialEq for AiConfig {
    fn eq(&self, other: &Self) -> bool {
        self.enabled == other.enabled
            && self.base_url == other.base_url
            && self.api_key.expose_secret() == other.api_key.expose_secret()
            && self.model == other.model
            && self.max_tokens == other.max_tokens
            && self.temperature.to_bits() == other.temperature.to_bits()
            && self.context_window == other.context_window
            && self.max_output_tokens == other.max_output_tokens
            && self.permissions == other.permissions
    }
}

impl AiConfig {
    pub fn is_configured(&self) -> bool {
        !self.base_url.trim().is_empty()
            && !self.model.trim().is_empty()
            && !self.api_key.is_empty()
    }

    pub fn is_ready(&self) -> bool {
        self.enabled && self.is_configured()
    }

    pub fn base_url_host(&self) -> Option<String> {
        if self.base_url.trim().is_empty() {
            return None;
        }
        parse_base_url(&self.base_url)
            .ok()
            .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()))
    }

    pub fn endpoint_label(&self) -> Option<String> {
        if self.base_url.trim().is_empty() {
            return None;
        }
        endpoint_label(&self.base_url).ok()
    }

    pub fn config_fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"enabled=");
        hasher.update(if self.enabled { b"1" } else { b"0" });
        hasher.update(b"\nbase_url=");
        hasher.update(self.base_url.trim().trim_end_matches('/').as_bytes());
        hasher.update(b"\nmodel=");
        hasher.update(self.model.trim().as_bytes());
        hasher.update(b"\nmax_tokens=");
        hasher.update(self.max_tokens.to_string().as_bytes());
        hasher.update(b"\ntemperature=");
        hasher.update(self.temperature.to_bits().to_string().as_bytes());
        hasher.update(b"\ncontext_window=");
        hasher.update(
            self.context_window
                .map(|value| value.to_string())
                .unwrap_or_else(|| "none".to_string())
                .as_bytes(),
        );
        hasher.update(b"\nmax_output_tokens=");
        hasher.update(
            self.max_output_tokens
                .map(|value| value.to_string())
                .unwrap_or_else(|| "none".to_string())
                .as_bytes(),
        );
        hasher.update(b"\napi_key_digest=");
        let mut key_hasher = Sha256::new();
        self.api_key.with_secret(|bytes| key_hasher.update(bytes));
        hasher.update(hex::encode(key_hasher.finalize()));
        hasher.update(b"\npermissions=");
        if let Ok(permissions) = serde_json::to_vec(&self.permissions) {
            hasher.update(permissions);
        }
        hex::encode(hasher.finalize())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedAiConfig {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    model: String,
    #[serde(default = "default_max_tokens")]
    max_tokens: u64,
    #[serde(default = "default_temperature")]
    temperature: f64,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    max_output_tokens: Option<u64>,
    #[serde(default)]
    permissions: AiPermissionPolicy,
}

fn default_max_tokens() -> u64 {
    DEFAULT_MAX_TOKENS
}

fn default_temperature() -> f64 {
    DEFAULT_TEMPERATURE
}

fn invalid_argument(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, message)
}

fn blocked(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, message)
}

pub fn parse_base_url(raw: &str) -> Result<Url, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_argument("AI base URL is empty"));
    }
    let url = Url::parse(trimmed).map_err(|_| invalid_argument("AI base URL is invalid"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(blocked("AI base URL must use http or https"));
    }
    if url.host_str().is_none() {
        return Err(invalid_argument("AI base URL has no host"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(blocked("AI base URL must not contain credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(blocked(
            "AI base URL must not contain query parameters or fragments",
        ));
    }
    if url.scheme() == "http" && !host_is_loopback(url.host_str().unwrap_or_default()) {
        return Err(blocked(
            "remote AI endpoints must use HTTPS; plain HTTP is limited to loopback",
        ));
    }
    Ok(url)
}

pub fn normalize_base_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let url = parse_base_url(trimmed)?;
    let mut normalized = url.to_string();
    while normalized.ends_with('/') {
        normalized.pop();
    }
    Ok(normalized)
}

pub fn endpoint_label(base_url: &str) -> Result<String, AppError> {
    let url = parse_base_url(base_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| invalid_argument("AI base URL has no host"))?;
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let mut label = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        label.push(':');
        label.push_str(&port.to_string());
    }
    Ok(label)
}

pub fn host_is_loopback(host: &str) -> bool {
    let trimmed = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if trimmed == "localhost" || trimmed.ends_with(".localhost") {
        return true;
    }
    trimmed
        .parse::<std::net::IpAddr>()
        .is_ok_and(|address| address.is_loopback())
}

#[derive(Clone)]
pub struct AiConfigStore {
    paths: AppPaths,
    files: AtomicFileStore,
}

impl AiConfigStore {
    pub fn new(paths: AppPaths) -> Self {
        Self {
            paths,
            files: AtomicFileStore::always(),
        }
    }

    pub fn with_files(paths: AppPaths, files: AtomicFileStore) -> Self {
        Self { paths, files }
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn config_path(&self) -> PathBuf {
        self.paths.ai_config_path()
    }

    pub fn load(&self) -> Result<AiConfig, AppError> {
        let path = self.config_path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AiConfig::default());
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot inspect AI configuration: {error}"),
                ));
            }
        };
        if is_link_like(&metadata) || !metadata.is_file() {
            return Err(blocked(
                "AI configuration must be a regular non-symlink file",
            ));
        }
        if metadata.len() > MAX_CONFIG_BYTES {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "AI configuration file is too large",
            ));
        }
        let bytes = fs::read(&path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read AI configuration: {error}"),
            )
        })?;
        let persisted: PersistedAiConfig = serde_json::from_slice(&bytes).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!(
                    "AI configuration is invalid JSON at line {}, column {}",
                    error.line(),
                    error.column()
                ),
            )
        })?;
        let base_url = if persisted.base_url.trim().is_empty() {
            String::new()
        } else {
            normalize_base_url(&persisted.base_url)?
        };
        let max_tokens = if persisted.max_tokens == 0 {
            DEFAULT_MAX_TOKENS
        } else {
            persisted.max_tokens
        };
        let temperature =
            if persisted.temperature.is_finite() && (0.0..=2.0).contains(&persisted.temperature) {
                persisted.temperature
            } else {
                DEFAULT_TEMPERATURE
            };
        Ok(AiConfig {
            enabled: persisted.enabled,
            base_url,
            api_key: SecretValue::from_utf8(persisted.api_key),
            model: persisted.model.trim().to_string(),
            max_tokens,
            temperature,
            context_window: persisted.context_window,
            max_output_tokens: persisted.max_output_tokens,
            permissions: persisted.permissions,
        })
    }

    pub fn save(&self, config: &AiConfig, dry_run: bool) -> Result<(), AppError> {
        let path = self.config_path();
        if let Ok(metadata) = fs::symlink_metadata(&path) {
            if is_link_like(&metadata) || metadata.is_dir() {
                return Err(blocked("AI configuration target must be a regular file"));
            }
        }
        let base_url = normalize_base_url(&config.base_url)?;
        let api_key = config
            .api_key
            .with_secret(|bytes| String::from_utf8_lossy(bytes).into_owned());
        let persisted = PersistedAiConfig {
            enabled: config.enabled,
            base_url,
            api_key,
            model: config.model.trim().to_string(),
            max_tokens: config.max_tokens.max(1),
            temperature: if config.temperature.is_finite() {
                config.temperature
            } else {
                DEFAULT_TEMPERATURE
            },
            context_window: config.context_window,
            max_output_tokens: config.max_output_tokens,
            permissions: config.permissions.clone(),
        };
        if dry_run {
            return Ok(());
        }
        ensure_parent_dir(&path)?;
        let mut bytes = serde_json::to_vec_pretty(&persisted).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot serialize AI configuration: {error}"),
            )
        })?;
        bytes.push(b'\n');
        self.files.atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }

    pub fn apply_patch(&self, patch: &AiConfigPatch, dry_run: bool) -> Result<AiStatus, AppError> {
        let mut config = self.load()?;
        let original = config.clone();
        let mut key_updated = false;
        if let Some(api_key) = &patch.api_key {
            let trimmed = api_key.trim();
            config.api_key = SecretValue::from_utf8(trimmed.to_string());
            key_updated = !trimmed.is_empty();
        }
        if let Some(base_url) = &patch.base_url {
            config.base_url = normalize_base_url(base_url)?;
        }
        if let Some(model) = &patch.model {
            config.model = model.trim().to_string();
        }
        if let Some(enabled) = patch.enabled {
            config.enabled = enabled;
        } else if patch.api_key.is_some() {
            config.enabled = key_updated;
        }
        if !dry_run && config != original {
            self.save(&config, false)?;
        }
        self.status_for(&config)
    }

    pub fn set_permissions(
        &self,
        request: &SetAiPermissionsRequest,
        resolver: &dyn DirectoryGrantResolver,
    ) -> Result<AiStatus, AppError> {
        let mut config = self.load()?;
        let existing = &config.permissions.allowed_read_roots;
        for removed in &request.removed_read_roots {
            if !is_canonical_absolute(removed) || !existing.iter().any(|root| root == removed) {
                return Err(blocked(
                    "removed read root must exactly match an existing canonical root",
                ));
            }
        }
        let mut added = Vec::new();
        for token in &request.added_read_roots {
            let resolved = resolver.resolve_directory(token)?;
            let canonical = validate_allowed_root(&resolved)?;
            if request
                .removed_read_roots
                .iter()
                .any(|removed| removed == &canonical)
            {
                return Err(invalid_argument(
                    "a read root cannot be added and removed in the same request",
                ));
            }
            added.push(canonical);
        }
        let mut roots: Vec<String> = existing
            .iter()
            .filter(|root| !request.removed_read_roots.contains(root))
            .cloned()
            .collect();
        roots.extend(added);
        roots.sort();
        roots.dedup();
        config.permissions = AiPermissionPolicy {
            allow_local_reads: request.allow_local_reads,
            allow_modifications: request.allow_modifications,
            allow_network_tools: request.allow_network_tools,
            allowed_read_roots: roots,
        };
        if !request.dry_run {
            self.save(&config, false)?;
        }
        self.status_for(&config)
    }

    pub fn status(&self) -> Result<AiStatus, AppError> {
        let config = self.load()?;
        self.status_for(&config)
    }

    pub fn status_for(&self, config: &AiConfig) -> Result<AiStatus, AppError> {
        let path = self.config_path();
        let metadata = fs::symlink_metadata(&path).ok();
        let permissions_ok = metadata.as_ref().map(|metadata| {
            if is_link_like(metadata) {
                false
            } else {
                mode_matches(&path, 0o600).unwrap_or(false)
            }
        });
        let updated_at = metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| {
                DateTime::<Utc>::from_timestamp(duration.as_secs() as i64, duration.subsec_nanos())
            });
        let configured = !config.api_key.is_empty();
        let api_key = ApiKeyMetadata {
            backend: "file".to_string(),
            configured,
            exists: configured,
            permissions_ok,
            resolution_state: if configured { "configured" } else { "missing" }.to_string(),
            source: "ai_config.json".to_string(),
            updated_at,
        };
        let active_model_spec = if config.model.is_empty() {
            None
        } else {
            Some(ModelSpecCatalog::new(self.paths.clone()).discover_local(
                &config.base_url,
                &config.model,
                config.context_window,
                config.max_output_tokens,
            ))
        };
        Ok(AiStatus {
            active_model_spec,
            api_key,
            base_url_host: config.base_url_host(),
            configured,
            enabled: config.enabled,
            last_checked_at: None,
            model: if config.model.is_empty() {
                None
            } else {
                Some(config.model.clone())
            },
            permissions: config.permissions.clone(),
        })
    }
}

pub trait DirectoryGrantResolver: Send + Sync {
    fn resolve_directory(&self, token: &PathGrantToken) -> Result<PathBuf, AppError>;
}

impl<F> DirectoryGrantResolver for F
where
    F: Fn(&PathGrantToken) -> Result<PathBuf, AppError> + Send + Sync,
{
    fn resolve_directory(&self, token: &PathGrantToken) -> Result<PathBuf, AppError> {
        self(token)
    }
}

fn is_canonical_absolute(value: &str) -> bool {
    let path = Path::new(value);
    value == value.trim()
        && !value.is_empty()
        && path.is_absolute()
        && !path.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
        && value == path.to_string_lossy()
}

fn validate_allowed_root(path: &Path) -> Result<String, AppError> {
    if !path.is_absolute() {
        return Err(invalid_argument("allowed read root must be absolute"));
    }
    if !path.exists() {
        return Err(invalid_argument("allowed read root does not exist"));
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect allowed read root: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(blocked(
            "allowed read root must be a real directory without symlink",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot canonicalize allowed read root: {error}"),
        )
    })?;
    if is_sensitive_root(&canonical) {
        return Err(blocked(
            "credential directories cannot be granted for AI reads",
        ));
    }
    let text = canonical.to_string_lossy().into_owned();
    if !is_canonical_absolute(&text) {
        return Err(blocked("allowed read root is not a canonical path"));
    }
    Ok(text)
}

fn is_sensitive_root(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let components: Vec<&str> = lower
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    const DENIED: &[&str] = &[".ssh", ".aws", ".gnupg", ".codex", ".kube", "keychains"];
    components
        .iter()
        .any(|component| DENIED.contains(component))
        || lower.ends_with("/library/keychains")
}
