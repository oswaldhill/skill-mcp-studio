//! Redacted configuration export and channel-routed import.
//!
//! Export payloads never contain credentials. Imports route keys to their
//! canonical channels (overlay, trunk settings, discovered tools), preserve
//! local tokens when the export contains the redaction marker, and back up
//! every modified file before atomic transactional writes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Number, Value};
use sms_contracts::{
    AppError, BackupRecord, ErrorCode, ExportConfigTarget, ImportConfigSource, PathGrantToken,
};
use sms_foundation::paths::{is_link_like, AllowedRoots, AppPaths, PathPolicy, SymlinkPolicy};
use sms_foundation::{
    AtomicFileStore, AtomicWriteOptions, Clock, FileMode, FileTransaction, SystemClock,
    TransactionWrite,
};
use yaml_rust2::{Yaml, YamlLoader};

use crate::config_backups::{validate_config_text, ConfigFormat};
use crate::prepare_sensitive_transaction;

pub const EXPORT_KIND: &str = "skill-mcp-studio-config-export";
pub const EXPORT_SCHEMA_VERSION: u32 = 1;
pub const REDACTED: &str = "<redacted>";
pub const ICLOUD_ALIAS: &str = "icloud";
pub const ICLOUD_EXPORT_REL: &str =
    "Library/Mobile Documents/com~apple~CloudDocs/skill-mcp-studio/config-export.json";
pub const EXPORT_CONFIG_KEYS: [&str; 5] = [
    "active_profile",
    "auto_discover",
    "unified_skills_dir",
    "settings",
    "disabled_tools",
];
pub const IMPORTABLE_SETTINGS_KEYS: [&str; 2] = ["patrol_enabled", "patrol_interval_minutes"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConfigExportPackage {
    pub app_version: String,
    #[serde(default)]
    pub config: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discovered_tools: Option<Vec<Value>>,
    pub exported_at: String,
    pub kind: String,
    #[serde(default)]
    pub profiles: Map<String, Value>,
    pub schema_version: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigExportOutcome {
    pub status: String,
    pub path: String,
    pub backup: Option<BackupRecord>,
    pub bytes: u64,
    pub payload: ConfigExportPackage,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigImportOutcome {
    pub status: String,
    pub changes: Vec<String>,
    pub skipped_tokens: Vec<String>,
    pub backups: BTreeMap<String, BackupRecord>,
    pub dry_run: bool,
    pub message: String,
}

#[derive(Clone)]
pub struct ConfigPorter {
    paths: AppPaths,
    platform_supported: bool,
    app_version: String,
    clock: Arc<dyn Clock>,
}

impl ConfigPorter {
    pub fn new(paths: AppPaths) -> Self {
        Self::with_platform(paths, cfg!(target_os = "macos"))
    }

    pub fn with_platform(paths: AppPaths, platform_supported: bool) -> Self {
        Self {
            paths,
            platform_supported,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            clock: Arc::new(SystemClock),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_app_version(mut self, app_version: impl Into<String>) -> Self {
        self.app_version = app_version.into();
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn resolve_port_path(&self, input: &str) -> Result<PathBuf, AppError> {
        resolve_port_path(input, self.paths.user_home(), self.platform_supported)
    }

    pub fn resolve_export_target<F>(
        &self,
        target: &ExportConfigTarget,
        resolve_token: F,
    ) -> Result<PathBuf, AppError>
    where
        F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
    {
        resolve_export_target(
            target,
            self.paths.user_home(),
            self.platform_supported,
            resolve_token,
        )
    }

    pub fn resolve_import_source<F>(
        &self,
        source: &ImportConfigSource,
        resolve_token: F,
    ) -> Result<PathBuf, AppError>
    where
        F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
    {
        resolve_import_source(
            source,
            self.paths.user_home(),
            self.platform_supported,
            resolve_token,
        )
    }

    pub fn export_config<F>(
        &self,
        target: &ExportConfigTarget,
        config: &Value,
        discovered_tools: Option<&[Value]>,
        include_discovered: bool,
        dry_run: bool,
        resolve_token: F,
    ) -> Result<ConfigExportOutcome, AppError>
    where
        F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
    {
        export_config(
            self,
            target,
            config,
            discovered_tools,
            include_discovered,
            dry_run,
            resolve_token,
        )
    }

    pub fn export_config_file<F>(
        &self,
        target: &ExportConfigTarget,
        config_path: &Path,
        discovered_path: Option<&Path>,
        include_discovered: bool,
        dry_run: bool,
        resolve_token: F,
    ) -> Result<ConfigExportOutcome, AppError>
    where
        F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
    {
        let mut config = read_config_value(config_path)?;
        let (_, overlay) = read_optional_yaml_object(&self.paths.local_overrides_path())?;
        if let Some(config_object) = config.as_object_mut() {
            for (key, value) in overlay {
                if key == "profiles" {
                    if let Some(incoming) = value.as_object() {
                        if !config_object.get("profiles").is_some_and(Value::is_object) {
                            config_object.insert("profiles".to_string(), Value::Object(Map::new()));
                        }
                        if let Some(existing) = config_object
                            .get_mut("profiles")
                            .and_then(Value::as_object_mut)
                        {
                            for (name, profile) in incoming {
                                if profile.is_null() {
                                    existing.remove(name);
                                } else {
                                    existing.insert(name.clone(), profile.clone());
                                }
                            }
                            continue;
                        }
                    }
                }
                if key == "auto_discover" {
                    if let Value::Object(incoming) = &value {
                        if let Some(Value::Object(existing)) =
                            config_object.get_mut("auto_discover")
                        {
                            for (subkey, subvalue) in incoming {
                                existing.insert(subkey.clone(), subvalue.clone());
                            }
                            continue;
                        }
                    }
                }
                config_object.insert(key, value);
            }
        }
        let discovered = if include_discovered {
            let default_path = self.paths.discovered_tools_path();
            let path = discovered_path.unwrap_or(&default_path);
            if path.is_file() {
                Some(read_discovered_values(path)?)
            } else {
                Some(Vec::new())
            }
        } else {
            None
        };
        self.export_config(
            target,
            &config,
            discovered.as_deref(),
            include_discovered,
            dry_run,
            resolve_token,
        )
    }

    pub fn import_config<F>(
        &self,
        source: &ImportConfigSource,
        dry_run: bool,
        resolve_token: F,
    ) -> Result<ConfigImportOutcome, AppError>
    where
        F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
    {
        import_config(self, source, dry_run, resolve_token)
    }

    pub fn import_config_file(
        &self,
        source_path: &Path,
        dry_run: bool,
    ) -> Result<ConfigImportOutcome, AppError> {
        let package = read_export_file(source_path)?;
        self.import_package(&package, dry_run)
    }

    pub fn import_package(
        &self,
        package: &ConfigExportPackage,
        dry_run: bool,
    ) -> Result<ConfigImportOutcome, AppError> {
        let trunk_path = self.paths.config_path();
        let overlay_path = self.paths.local_overrides_path();
        let discovered_path = self.paths.discovered_tools_path();

        let (trunk_raw, trunk_value) = read_optional_yaml_object(&trunk_path)?;
        let (_, mut overlay) = read_optional_yaml_object(&overlay_path)?;
        let discovered = read_optional_yaml_array(&discovered_path)?;

        let mut changes = Vec::new();
        let mut skipped_tokens = Vec::new();
        let mut overlay_dirty = false;

        for key in [
            "active_profile",
            "auto_discover",
            "unified_skills_dir",
            "disabled_tools",
        ] {
            if let Some(imported) = package.config.get(key) {
                if imported.is_null() {
                    continue;
                }
                let local = overlay.get(key);
                let merged = merge_shallow(local, imported);
                if local != Some(&merged) {
                    overlay.insert(key.to_string(), merged);
                    changes.push(format!("overlay.{key}"));
                    overlay_dirty = true;
                }
            }
        }

        if !package.profiles.is_empty() {
            let local_profiles = overlay
                .get("profiles")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut merged_profiles = local_profiles.clone();
            for (name, profile) in &package.profiles {
                if let Some(profile_object) = profile.as_object() {
                    let mut cleaned = profile_object.clone();
                    if cleaned.get("auth_token").and_then(Value::as_str) == Some(REDACTED) {
                        cleaned.remove("auth_token");
                        let local_token = local_profiles
                            .get(name)
                            .and_then(Value::as_object)
                            .and_then(|profile| profile.get("auth_token"))
                            .and_then(Value::as_str)
                            .filter(|token| !token.is_empty());
                        if let Some(token) = local_token {
                            cleaned
                                .insert("auth_token".to_string(), Value::String(token.to_string()));
                        } else {
                            skipped_tokens.push(name.clone());
                        }
                    }
                    merged_profiles.insert(name.clone(), Value::Object(cleaned));
                } else {
                    merged_profiles.insert(name.clone(), profile.clone());
                }
            }
            if merged_profiles != local_profiles {
                overlay.insert("profiles".to_string(), Value::Object(merged_profiles));
                changes.push("overlay.profiles".to_string());
                overlay_dirty = true;
            }
        }

        let mut settings_updates = BTreeMap::new();
        if let Some(imported_settings) = package.config.get("settings").and_then(Value::as_object) {
            let existing_settings = trunk_value.get("settings").and_then(Value::as_object);
            for key in IMPORTABLE_SETTINGS_KEYS {
                if let Some(imported) = imported_settings.get(key) {
                    let existing = existing_settings.and_then(|settings| settings.get(key));
                    if imported.is_null() && existing.is_none() {
                        continue;
                    }
                    if existing != Some(imported) {
                        if imported.is_array() || imported.is_object() {
                            return Err(AppError::new(
                                ErrorCode::InvalidArgument,
                                format!("settings.{key} must be a scalar value"),
                            ));
                        }
                        settings_updates.insert(key.to_string(), imported.clone());
                        changes.push(format!("settings.{key}"));
                    }
                }
            }
        }
        let trunk_dirty = !settings_updates.is_empty();
        let existing_settings = trunk_value
            .get("settings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let new_trunk = if trunk_dirty {
            let rewritten =
                rewrite_settings_yaml(&trunk_raw, &existing_settings, &settings_updates)?;
            validate_config_text(ConfigFormat::Yaml, &rewritten)?;
            rewritten
        } else {
            trunk_raw.clone()
        };

        let mut discovered_dirty = false;
        let mut merged_discovered = discovered.clone();
        if let Some(imported_discovered) = &package.discovered_tools {
            if !imported_discovered.is_empty() {
                let mut seen: BTreeSet<String> =
                    merged_discovered.iter().map(discovered_key).collect();
                for item in imported_discovered {
                    let key = discovered_key(item);
                    if seen.insert(key) {
                        merged_discovered.push(item.clone());
                        discovered_dirty = true;
                    }
                }
                if discovered_dirty {
                    changes.push("discovered_tools".to_string());
                }
            }
        }

        if dry_run {
            let plan = changes.clone();
            return Ok(ConfigImportOutcome {
                status: "dry-run".to_string(),
                message: format!(
                    "[dry-run] 将导入：{}",
                    if plan.is_empty() {
                        "（无变更）".to_string()
                    } else {
                        plan.join("；")
                    }
                ),
                changes,
                skipped_tokens,
                backups: BTreeMap::new(),
                dry_run: true,
            });
        }

        let mut writes: Vec<(String, PathBuf, Vec<u8>)> = Vec::new();
        if overlay_dirty {
            writes.push((
                "overlay".to_string(),
                overlay_path.clone(),
                render_yaml(&Value::Object(overlay))?.into_bytes(),
            ));
        }
        if trunk_dirty {
            writes.push((
                "config".to_string(),
                trunk_path.clone(),
                new_trunk.into_bytes(),
            ));
        }
        if discovered_dirty {
            writes.push((
                "discovered".to_string(),
                discovered_path.clone(),
                render_yaml(&Value::Array(merged_discovered))?.into_bytes(),
            ));
        }

        if writes.is_empty() {
            return Ok(ConfigImportOutcome {
                status: "ok".to_string(),
                changes,
                skipped_tokens,
                backups: BTreeMap::new(),
                dry_run: false,
                message: "已导入：（无变更）".to_string(),
            });
        }

        let targets: Vec<PathBuf> = writes.iter().map(|(_, path, _)| path.clone()).collect();
        for path in &targets {
            if let Some(parent) = path.parent() {
                if !parent.exists() {
                    fs::create_dir_all(parent).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot create import directory: {error}"),
                        )
                    })?;
                }
            }
        }
        let policy = import_policy(&self.paths, &targets);
        for path in &targets {
            policy.validate(path)?;
        }

        let writes_transaction: Vec<TransactionWrite> = writes
            .iter()
            .map(|(_, path, bytes)| TransactionWrite {
                target: path.clone(),
                bytes: bytes.clone(),
                mode: FileMode::Preserve,
            })
            .collect();
        let transaction = FileTransaction::new(self.paths.transaction_log_dir());
        let prepared = prepare_sensitive_transaction(&transaction, &writes_transaction)?;
        let receipts = prepared.commit(&transaction)?;

        let mut backups = BTreeMap::new();
        for ((label, path, bytes), receipt) in writes.iter().zip(receipts.iter()) {
            let actual = fs::read(path).map_err(|error| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!("cannot verify imported file: {error}"),
                )
            })?;
            if actual != *bytes {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    format!(
                        "imported file does not match intended bytes: {}",
                        path.display()
                    ),
                ));
            }
            if let Some(mut record) = receipt.backup.clone() {
                record.sensitive = true;
                record.mode = 0o600;
                record.windows_acl =
                    cfg!(windows).then(|| "protected-current-user-dacl".to_string());
                if let Ok(metadata) = fs::metadata(&record.path) {
                    record.bytes = metadata.len();
                }
                backups.insert(label.clone(), record);
            }
        }

        Ok(ConfigImportOutcome {
            status: "ok".to_string(),
            message: format!(
                "已导入：{}",
                if changes.is_empty() {
                    "（无变更）".to_string()
                } else {
                    changes.join("；")
                }
            ),
            changes,
            skipped_tokens,
            backups,
            dry_run: false,
        })
    }
}

fn merge_shallow(local: Option<&Value>, imported: &Value) -> Value {
    if imported.is_null() {
        return local.cloned().unwrap_or(Value::Null);
    }
    match (local, imported) {
        (Some(Value::Object(local_map)), Value::Object(imported_map)) => {
            let mut merged = local_map.clone();
            for (key, value) in imported_map {
                merged.insert(key.clone(), value.clone());
            }
            Value::Object(merged)
        }
        _ => imported.clone(),
    }
}

fn discovered_key(value: &Value) -> String {
    value
        .as_object()
        .and_then(|object| object.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| value.as_str().unwrap_or_default())
        .to_string()
}

pub fn redact_profiles(profiles: &Map<String, Value>) -> Map<String, Value> {
    profiles
        .iter()
        .map(|(name, value)| {
            if let Some(profile_object) = value.as_object() {
                let mut profile = profile_object.clone();
                if profile
                    .get("auth_token")
                    .and_then(Value::as_str)
                    .is_some_and(|token| !token.is_empty())
                {
                    profile.insert(
                        "auth_token".to_string(),
                        Value::String(REDACTED.to_string()),
                    );
                }
                (name.clone(), Value::Object(profile))
            } else {
                (name.clone(), value.clone())
            }
        })
        .collect()
}

pub fn build_export_payload(
    config: &Value,
    discovered_tools: Option<&[Value]>,
    include_discovered: bool,
    app_version: &str,
    exported_at: DateTime<Utc>,
) -> Result<ConfigExportPackage, AppError> {
    let config_object = config.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "configuration root must be an object",
        )
    })?;
    let mut exported_config = Map::new();
    for key in EXPORT_CONFIG_KEYS {
        if let Some(value) = config_object.get(key) {
            if !value.is_null() {
                exported_config.insert(key.to_string(), value.clone());
            }
        }
    }
    let profiles = config_object
        .get("profiles")
        .and_then(Value::as_object)
        .map(redact_profiles)
        .unwrap_or_default();
    Ok(ConfigExportPackage {
        app_version: app_version.to_string(),
        config: exported_config,
        discovered_tools: include_discovered.then(|| discovered_tools.unwrap_or(&[]).to_vec()),
        exported_at: exported_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        kind: EXPORT_KIND.to_string(),
        profiles,
        schema_version: EXPORT_SCHEMA_VERSION,
    })
}

pub fn resolve_icloud_export_path(
    user_home: &Path,
    platform_supported: bool,
) -> Result<PathBuf, AppError> {
    if !platform_supported {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "「icloud」别名仅在 macOS 可用；其他平台请传绝对路径",
        ));
    }
    Ok(user_home.join(ICLOUD_EXPORT_REL))
}

pub fn resolve_port_path(
    input: &str,
    user_home: &Path,
    platform_supported: bool,
) -> Result<PathBuf, AppError> {
    let trimmed = input.trim();
    if trimmed.eq_ignore_ascii_case(ICLOUD_ALIAS) {
        return resolve_icloud_export_path(user_home, platform_supported);
    }
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "port path must be non-empty",
        ));
    }
    if trimmed == "~" {
        return Ok(user_home.to_path_buf());
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return Ok(user_home.join(rest));
    }
    Ok(PathBuf::from(trimmed))
}

pub fn resolve_export_target<F>(
    target: &ExportConfigTarget,
    user_home: &Path,
    platform_supported: bool,
    resolve_token: F,
) -> Result<PathBuf, AppError>
where
    F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
{
    match target {
        ExportConfigTarget::Path(token) => resolve_token(token),
        ExportConfigTarget::ICloud => resolve_icloud_export_path(user_home, platform_supported),
    }
}

pub fn resolve_import_source<F>(
    source: &ImportConfigSource,
    user_home: &Path,
    platform_supported: bool,
    resolve_token: F,
) -> Result<PathBuf, AppError>
where
    F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
{
    match source {
        ImportConfigSource::Path(token) => resolve_token(token),
        ImportConfigSource::ICloud => resolve_icloud_export_path(user_home, platform_supported),
    }
}

pub fn read_export_bytes(bytes: &[u8]) -> Result<ConfigExportPackage, AppError> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("导入文件无法解析为 JSON: {error}"),
        )
    })?;
    let object = value.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "configuration export root must be an object",
        )
    })?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "配置导出包缺少 kind"))?;
    if kind != EXPORT_KIND {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("不是 skill-mcp-studio 配置导出包（kind 不符）：{kind}"),
        ));
    }
    let schema_version = object
        .get("schema_version")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                "配置导出包缺少有效 schema_version",
            )
        })?;
    if schema_version != EXPORT_SCHEMA_VERSION {
        return Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            format!("不支持的导出包 schema_version: {schema_version}"),
        ));
    }
    serde_json::from_value(value).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("configuration export is invalid: {error}"),
        )
    })
}

pub fn read_export_file(path: &Path) -> Result<ConfigExportPackage, AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("导入文件不存在: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "configuration export must be a regular file",
        ));
    }
    let bytes = fs::read(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot read configuration export: {error}"),
        )
    })?;
    read_export_bytes(&bytes)
}

pub fn export_config<F>(
    porter: &ConfigPorter,
    target: &ExportConfigTarget,
    config: &Value,
    discovered_tools: Option<&[Value]>,
    include_discovered: bool,
    dry_run: bool,
    resolve_token: F,
) -> Result<ConfigExportOutcome, AppError>
where
    F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
{
    let path = porter.resolve_export_target(target, resolve_token)?;
    let payload = build_export_payload(
        config,
        discovered_tools,
        include_discovered,
        &porter.app_version,
        porter.clock.now(),
    )?;
    let rendered = serde_json::to_string_pretty(&payload).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot serialize configuration export: {error}"),
        )
    })? + "\n";
    let bytes = rendered.len() as u64;
    if dry_run {
        return Ok(ConfigExportOutcome {
            status: "dry-run".to_string(),
            path: path.to_string_lossy().into_owned(),
            backup: None,
            bytes,
            payload,
            message: format!("[dry-run] 将导出到 {}（{} 字节）", path.display(), bytes),
        });
    }
    if let Some(parent) = path.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create export directory: {error}"),
                )
            })?;
        }
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        &path,
        rendered.as_bytes(),
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(ConfigExportOutcome {
        status: "ok".to_string(),
        path: path.to_string_lossy().into_owned(),
        backup: receipt.backup,
        bytes,
        payload,
        message: format!("已导出到 {}（auth_token 已脱敏）", path.display()),
    })
}

pub fn import_config<F>(
    porter: &ConfigPorter,
    source: &ImportConfigSource,
    dry_run: bool,
    resolve_token: F,
) -> Result<ConfigImportOutcome, AppError>
where
    F: FnOnce(&PathGrantToken) -> Result<PathBuf, AppError>,
{
    let path = porter.resolve_import_source(source, resolve_token)?;
    let package = read_export_file(&path)?;
    porter.import_package(&package, dry_run)
}

fn read_config_value(path: &Path) -> Result<Value, AppError> {
    let text = fs::read_to_string(path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read configuration file: {error}"),
        )
    })?;
    if let Ok(value) = serde_json::from_str::<Value>(&text) {
        return Ok(value);
    }
    parse_yaml_document(&text)
}

fn read_discovered_values(path: &Path) -> Result<Vec<Value>, AppError> {
    let text = fs::read_to_string(path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read discovered tools: {error}"),
        )
    })?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value = parse_yaml_document(&text)?;
    match value {
        Value::Array(items) => Ok(items),
        Value::Null => Ok(Vec::new()),
        _ => Err(AppError::new(
            ErrorCode::ConfigError,
            "discovered tools file must contain a YAML list",
        )),
    }
}

fn read_optional_yaml_object(path: &Path) -> Result<(String, Map<String, Value>), AppError> {
    if !path.exists() {
        return Ok((String::new(), Map::new()));
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect configuration file: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "configuration path must be a regular file",
        ));
    }
    let raw = fs::read_to_string(path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read configuration file: {error}"),
        )
    })?;
    if raw.trim().is_empty() {
        return Ok((raw, Map::new()));
    }
    let value = parse_yaml_document(&raw)?;
    let object = value.as_object().cloned().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "configuration root must be a mapping",
        )
    })?;
    Ok((raw, object))
}

fn read_optional_yaml_array(path: &Path) -> Result<Vec<Value>, AppError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot inspect discovered tools file: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "discovered tools path must be a regular file",
        ));
    }
    read_discovered_values(path)
}

fn parse_yaml_document(text: &str) -> Result<Value, AppError> {
    let docs = YamlLoader::load_from_str(text).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("configuration is not valid YAML: {error}"),
        )
    })?;
    let doc = docs.first().ok_or_else(|| {
        AppError::new(ErrorCode::ConfigError, "configuration has no YAML document")
    })?;
    yaml_to_value(doc)
}

fn yaml_to_value(value: &Yaml) -> Result<Value, AppError> {
    match value {
        Yaml::Null => Ok(Value::Null),
        Yaml::Boolean(value) => Ok(Value::Bool(*value)),
        Yaml::Integer(value) => Ok(Value::Number(Number::from(*value))),
        Yaml::Real(value) => {
            let parsed: f64 = value.parse().map_err(|_| {
                AppError::new(
                    ErrorCode::ConfigError,
                    format!("configuration contains invalid real number: {value}"),
                )
            })?;
            Number::from_f64(parsed).map(Value::Number).ok_or_else(|| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "configuration contains a non-finite number",
                )
            })
        }
        Yaml::String(value) => Ok(Value::String(value.clone())),
        Yaml::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(yaml_to_value(item)?);
            }
            Ok(Value::Array(out))
        }
        Yaml::Hash(map) => {
            let mut out = Map::new();
            for (key, value) in map {
                let key = match key {
                    Yaml::String(value) => value.clone(),
                    Yaml::Integer(value) => value.to_string(),
                    Yaml::Boolean(value) => value.to_string(),
                    _ => {
                        return Err(AppError::new(
                            ErrorCode::ConfigError,
                            "configuration mapping keys must be scalar",
                        ));
                    }
                };
                out.insert(key, yaml_to_value(value)?);
            }
            Ok(Value::Object(out))
        }
        Yaml::Alias(_) | Yaml::BadValue => Err(AppError::new(
            ErrorCode::ConfigError,
            "configuration contains an unsupported YAML node",
        )),
    }
}

fn yaml_inline_value(value: &Value) -> Option<String> {
    match value {
        Value::Null => Some("null".to_string()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Number(value) => Some(value.to_string()),
        Value::String(value) => serde_json::to_string(value).ok(),
        Value::Array(items) if items.is_empty() => Some("[]".to_string()),
        Value::Object(map) if map.is_empty() => Some("{}".to_string()),
        _ => None,
    }
}

fn yaml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        key.to_string()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| "\"key\"".to_string())
    }
}

fn write_yaml_value(value: &Value, indent: usize, out: &mut String) {
    let spaces = " ".repeat(indent);
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, item) in map {
                out.push_str(&spaces);
                out.push_str(&yaml_key(key));
                out.push(':');
                if let Some(inline) = yaml_inline_value(item) {
                    out.push(' ');
                    out.push_str(&inline);
                } else {
                    out.push('\n');
                    write_yaml_value(item, indent + 2, out);
                }
                out.push('\n');
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for item in items {
                out.push_str(&spaces);
                out.push('-');
                if let Some(inline) = yaml_inline_value(item) {
                    out.push(' ');
                    out.push_str(&inline);
                    out.push('\n');
                } else {
                    out.push('\n');
                    write_yaml_value(item, indent + 2, out);
                }
            }
        }
        other => {
            out.push_str(&spaces);
            out.push_str(yaml_inline_value(other).as_deref().unwrap_or("null"));
            out.push('\n');
        }
    }
}

fn render_yaml(value: &Value) -> Result<String, AppError> {
    let mut out = String::new();
    write_yaml_value(value, 0, &mut out);
    if out.is_empty() {
        out.push_str("[]\n");
    }
    validate_config_text(ConfigFormat::Yaml, &out)?;
    Ok(out)
}

fn rewrite_settings_yaml(
    raw: &str,
    existing_settings: &Map<String, Value>,
    updates: &BTreeMap<String, Value>,
) -> Result<String, AppError> {
    if updates.is_empty() {
        return Ok(raw.to_string());
    }
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let settings_index = lines.iter().position(|line| {
        let indent = line.len() - line.trim_start().len();
        indent == 0 && line.trim_start().starts_with("settings:")
    });
    let mut remaining: Vec<(String, Value)> = updates
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    if let Some(index) = settings_index {
        let settings_indent = lines[index].len() - lines[index].trim_start().len();
        let mut end = index + 1;
        while end < lines.len() {
            let line = &lines[end];
            let indent = line.len() - line.trim_start().len();
            if !line.trim().is_empty() && indent <= settings_indent {
                break;
            }
            end += 1;
        }
        let inline_value = lines[index]
            .split_once(':')
            .map(|(_, value)| value.trim().to_string())
            .unwrap_or_default();
        if !inline_value.is_empty() && !inline_value.starts_with('#') {
            let mut merged = existing_settings.clone();
            for (key, value) in updates {
                merged.insert(key.clone(), value.clone());
            }
            let rendered = render_yaml(&json!({ "settings": Value::Object(merged) }))?;
            let mut output_lines = lines[..index].to_vec();
            output_lines.extend(rendered.trim_end_matches('\n').lines().map(str::to_string));
            output_lines.extend(lines[end..].iter().cloned());
            let mut output = output_lines.join("\n");
            if raw.ends_with('\n') || output.is_empty() {
                output.push('\n');
            }
            return Ok(output);
        }
        let mut insertion = end;
        while !remaining.is_empty() {
            let (key, value) = remaining.remove(0);
            let wanted = format!("{key}:");
            let found = lines[index + 1..end]
                .iter()
                .position(|line| line.trim_start().starts_with(&wanted));
            let rendered = yaml_inline_value(&value).unwrap_or_else(|| "null".to_string());
            match found {
                Some(relative) => {
                    let line_index = index + 1 + relative;
                    let indent_len = lines[line_index].len() - lines[line_index].trim_start().len();
                    let indent = " ".repeat(indent_len);
                    lines[line_index] = format!("{indent}{key}: {rendered}");
                }
                None => {
                    let child_indent = " ".repeat(settings_indent + 2);
                    lines.insert(insertion, format!("{child_indent}{key}: {rendered}"));
                    insertion += 1;
                }
            }
        }
        let mut output = lines.join("\n");
        if raw.ends_with('\n') || output.is_empty() {
            output.push('\n');
        }
        return Ok(output);
    }

    if raw.trim().is_empty() {
        let mut output = String::from("settings:\n");
        for (key, value) in updates {
            output.push_str(&format!(
                "  {key}: {}\n",
                yaml_inline_value(value).unwrap_or_else(|| "null".to_string())
            ));
        }
        return Ok(output);
    }

    let mut output = raw.trim_end_matches('\n').to_string();
    output.push_str("\nsettings:\n");
    for (key, value) in updates {
        output.push_str(&format!(
            "  {key}: {}\n",
            yaml_inline_value(value).unwrap_or_else(|| "null".to_string())
        ));
    }
    Ok(output)
}

fn import_policy(paths: &AppPaths, targets: &[PathBuf]) -> PathPolicy {
    let mut roots = BTreeSet::new();
    roots.insert(paths.data_root().to_path_buf());
    for target in targets {
        if let Some(parent) = target.parent() {
            roots.insert(parent.to_path_buf());
        }
    }
    PathPolicy::new(AllowedRoots::new(roots), SymlinkPolicy::RejectSymlink)
}
