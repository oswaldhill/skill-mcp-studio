//! Shared application orchestration for the desktop host and CLI.
//!
//! `AppServices` composes the independent domain crates, owns path grants,
//! operation journaling, backend confirmations and the AI egress gate. Tauri
//! commands and CLI dispatch are expected to call these use cases directly and
//! never implement business rules themselves.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sms_ai::{
    AdvisorContextSource, AdvisorMarketSource, AiClient, AiConfigStore, AiPrefsStore, AiToolHost,
    CallerContext, ConfirmedTool, ModelCommand, ModelSpecCatalog, NetworkGate, ToolRegistry,
};
use sms_audit::{
    DiagnosticsContext, InventorySummary, ModelSpecReport, PriorityCache, SnapshotService,
};
use sms_config::bootstrap::{FilesystemInstallDetector, InstallDetector};
use sms_contracts::*;
use sms_data::{
    BackupCatalog, CloudBackupService, ConfigBackupService, ConfigExportOutcome,
    ConfigImportOutcome, ConfigPorter, DataRestoreExecutor, FileOperationJournal, WebDavService,
};
use sms_dsh::{scan_profiles, DshBackupStore, DshMarketService, DshPaths, DshProfileService};
use sms_foundation::paths::{is_link_like, AppPaths, PathDialog, PathGrantRegistry};
use sms_foundation::permissions::file_mode_bits;
use sms_foundation::{
    sha256_file, AllowedRoots, AtomicFileStore, AtomicWriteOptions, CancellationToken, Clock,
    FaultPlan, FileMode, FileTransaction, HttpClient, KeyringSecretStore, PathPolicy,
    ProcessRunner, ReqwestHttpClient, SecretStore, SymlinkPolicy, SystemClock, SystemProcessRunner,
    TestEnvironment,
};
use sms_mcp::{
    probe_endpoint, probe_endpoint_profile, resolve_auth, AddEndpointOptions,
    EndpointLibraryMarketInstaller, EndpointStore, FixClientsOptions, McpMarket, McpRuntime,
    ProbeContext, ProbeSpec, RemoveEndpointOptions, SetAuthSecretRequest, UpdateEndpointOptions,
    UrlPolicy,
};
use sms_skills::cleanup::{
    compute_clients_revision, compute_usage_revision, ClientStateSource, ConfigSource, UsageSource,
};
use sms_skills::{
    scan_usage, soft_delete_workspace_skill, unified_dir_from_sources, UsagePaths, UsageScanOptions,
};
use url::Url;

use crate::ai_host::AiHost;
use crate::background::{BackgroundPatrol, PatrolRunner};
use crate::cleanup::CleanupService;
use crate::diagnostics::{
    collect_external_tool_status_with_language, discover_external_tool_inputs, ExternalToolInputs,
    ServiceDiagnosticProbe,
};
use crate::jobs::{JobId, JobRegistry, JobStatus};
use crate::restore::{
    external_config_restore, ConfigBackupStore, ICloudBackupStore, SkillBackupStore,
};

const DEFAULT_JOB_LIMIT: usize = 50;
const GRANT_TTL: Duration = Duration::from_secs(300);
const NETWORK_DEADLINE: Duration = Duration::from_secs(15);
const EXTERNAL_TOOL_TIMEOUT_MS: u64 = 3_000;

pub(crate) fn blocked(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, message)
}

pub(crate) fn invalid(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, message)
}

pub(crate) fn execution(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ExecutionError, message)
}

pub(crate) fn verification_for(status: ReceiptStatus) -> VerificationState {
    match status {
        ReceiptStatus::Planned => VerificationState::Planned,
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Partial | ReceiptStatus::Blocked | ReceiptStatus::Failed => {
            VerificationState::Failed
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_receipt(
    action: &str,
    targets: Vec<String>,
    status: ReceiptStatus,
    changed: bool,
    backup: Option<BackupRecord>,
    sensitivity: Sensitivity,
    error: Option<AppError>,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let verification = verification_for(status);
    let normalized_targets = if targets.is_empty() {
        vec![action.to_string()]
    } else {
        targets
    };
    let items = normalized_targets
        .iter()
        .map(|target| OperationTargetReceipt {
            backup: backup.clone(),
            changed,
            error: error.clone(),
            recovery: None,
            status,
            target: target.clone(),
            verification,
        })
        .collect();
    OperationReceipt {
        action: action.to_string(),
        backup: backup.clone(),
        changed: if changed {
            normalized_targets.clone()
        } else {
            Vec::new()
        },
        id: uuid::Uuid::new_v4().to_string(),
        items,
        occurred_at: now,
        recovery: None,
        sensitivity,
        status,
        targets: normalized_targets,
        verification,
    }
}

fn backup_file_record(path: &Path, sensitive: bool) -> Result<BackupRecord, AppError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        AppError::new(
            ErrorCode::InvalidArgument,
            format!("cannot inspect backup source {}: {error}", path.display()),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(blocked("backup source must be a regular non-symlink file"));
    }
    let sha256 = sha256_file(path)?;
    let default_mode = if sensitive { 0o600 } else { 0o644 };
    Ok(BackupRecord {
        bytes: metadata.len(),
        mode: file_mode_bits(&metadata, default_mode),
        path: path_string(path),
        sensitive,
        sha256,
        windows_acl: cfg!(windows).then(|| "protected-current-user-dacl".to_string()),
    })
}

fn backup_any_path_record(path: &Path, sensitive: bool) -> Option<BackupRecord> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if is_link_like(&metadata) {
        return None;
    }
    if metadata.is_file() {
        return backup_file_record(path, sensitive).ok();
    }
    if !metadata.is_dir() {
        return None;
    }
    let mut bytes = 0_u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = fs::read_dir(&current).ok()?;
        for entry in entries.filter_map(Result::ok) {
            let child = entry.path();
            let metadata = fs::symlink_metadata(&child).ok()?;
            if is_link_like(&metadata) {
                return None;
            }
            if metadata.is_dir() {
                stack.push(child);
            } else if metadata.is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
        }
    }
    let sha256 = sms_skills::backup::tree_hash(path).ok()?;
    Some(BackupRecord {
        bytes,
        mode: if sensitive { 0o600 } else { 0o700 },
        path: path_string(path),
        sensitive,
        sha256,
        windows_acl: cfg!(windows).then(|| "protected-current-user-dacl".to_string()),
    })
}

fn backup_record_from_path(backup: Option<&str>, sensitive: bool) -> Option<BackupRecord> {
    backup.and_then(|path| {
        if path.trim().is_empty() {
            None
        } else {
            backup_any_path_record(Path::new(path), sensitive)
        }
    })
}

pub(crate) fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn config_bool(value: Option<&Value>) -> Option<bool> {
    match value {
        Some(Value::Bool(flag)) => Some(*flag),
        Some(Value::Object(object)) => object.get("enabled").and_then(Value::as_bool),
        _ => None,
    }
}

fn parse_tool_paths(value: Option<&Value>) -> BTreeMap<String, BTreeMap<String, String>> {
    let Some(Value::Object(clients)) = value else {
        return BTreeMap::new();
    };
    let mut parsed = BTreeMap::new();
    for (client, fields) in clients {
        let fields = match fields {
            Value::Object(fields) => fields,
            _ => continue,
        };
        let mut row = BTreeMap::new();
        for (field, value) in fields {
            let rendered = match value {
                Value::String(text) => Some(text.clone()),
                Value::Array(items) => {
                    let values: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
                    (!values.is_empty()).then(|| values.join("\n"))
                }
                _ => None,
            };
            if let Some(text) = rendered {
                row.insert(field.clone(), text);
            }
        }
        if !row.is_empty() {
            parsed.insert(client.clone(), row);
        }
    }
    parsed
}

fn validate_setting_key(raw: &str) -> Result<String, AppError> {
    if raw.trim().is_empty() || raw.trim() != raw {
        return Err(invalid("setting key must not be empty or padded"));
    }
    if raw.len() > 80
        || !raw
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
    {
        return Err(invalid("setting key contains unsupported characters"));
    }
    let key = raw.to_ascii_lowercase();
    let sensitive = [
        "token",
        "secret",
        "credential",
        "api_key",
        "apikey",
        "password",
        "passwd",
        "keychain",
        "authorization",
        "auth",
    ]
    .iter()
    .any(|needle| key.contains(needle));
    if sensitive {
        return Err(blocked(
            "credential settings cannot be changed through set_setting",
        ));
    }
    if key.contains("path")
        || key.contains("dir")
        || key.contains("root")
        || key.contains("url")
        || key.contains("profile")
        || key == "tool_paths"
    {
        return Err(blocked(
            "path, profile and location settings require a dedicated command",
        ));
    }
    Ok(key)
}

fn client_candidate_from_value(value: &Value) -> ClientCandidate {
    let object = value.as_object();
    let string = |key: &str| {
        object
            .and_then(|map| map.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let skills_paths = object
        .and_then(|map| map.get("skills_paths"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    ClientCandidate {
        config_path: string("config_path"),
        name: string("name").unwrap_or_else(|| "Unknown".to_string()),
        skills_paths,
        r#type: string("type")
            .or_else(|| string("client_type"))
            .unwrap_or_else(|| "unknown".to_string()),
    }
}

fn bootstrap_receipt_status(
    write: &sms_config::bootstrap::BootstrapWriteResult,
    dry_run: bool,
) -> ReceiptStatus {
    if dry_run || write.dry_run {
        ReceiptStatus::Planned
    } else {
        match write.status.as_str() {
            "ok" => ReceiptStatus::Succeeded,
            "unchanged" | "skip" => ReceiptStatus::Unchanged,
            "blocked" => ReceiptStatus::Blocked,
            _ => ReceiptStatus::Failed,
        }
    }
}

fn yaml_write_receipt(
    action: &str,
    write_action: &str,
    write: &sms_config::YamlWriteResult,
    sensitivity: Sensitivity,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let status = if write.dry_run {
        ReceiptStatus::Planned
    } else if !write.verified {
        ReceiptStatus::Failed
    } else if matches!(write_action, "unchanged" | "skip") {
        ReceiptStatus::Unchanged
    } else {
        ReceiptStatus::Succeeded
    };
    let changed = status == ReceiptStatus::Succeeded;
    let backup = if write.dry_run {
        None
    } else {
        backup_record_from_path(write.backup.as_deref(), sensitivity == Sensitivity::Secret)
    };
    make_receipt(
        action,
        vec![path_string(&write.path)],
        status,
        changed,
        backup,
        sensitivity,
        (status == ReceiptStatus::Failed).then(|| execution("YAML write verification failed")),
        now,
    )
}

fn git_save_receipt(
    action: &str,
    write_action: &str,
    write: &sms_config::YamlWriteResult,
    now: DateTime<Utc>,
) -> OperationReceipt {
    yaml_write_receipt(action, write_action, write, Sensitivity::Internal, now)
}

fn market_outcome_receipt(
    core: &ServiceCore,
    action: &str,
    outcome: sms_skills::market::MarketOperationOutcome,
) -> OperationReceipt {
    let mut targets = outcome.plan.names.clone();
    if targets.is_empty() {
        targets = outcome.plan.skills.clone();
    }
    if targets.is_empty() {
        if let Some(package) = outcome
            .plan
            .package
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            targets.push(package);
        }
    }
    if targets.is_empty() {
        targets = outcome.command.clone();
    }
    if targets.is_empty() {
        targets.push(action.to_string());
    }
    let status = if outcome.dry_run {
        ReceiptStatus::Planned
    } else if !outcome.ok {
        ReceiptStatus::Failed
    } else if outcome.applied || outcome.versions_written > 0 {
        ReceiptStatus::Succeeded
    } else {
        ReceiptStatus::Unchanged
    };
    let changed = status == ReceiptStatus::Succeeded;
    let backup = outcome
        .backups
        .values()
        .find_map(|path| backup_any_path_record(Path::new(path), false));
    let error = (!outcome.ok && !outcome.reason.trim().is_empty())
        .then(|| execution(outcome.reason.clone()));
    make_receipt(
        action,
        targets,
        status,
        changed,
        backup,
        Sensitivity::Internal,
        error,
        core.clock.now(),
    )
}

fn fallback_source_descriptor(
    id: &str,
    paths: &AppPaths,
    icloud: &ICloudBackupStatus,
    _skill_backups: &[BackupSourceEntry],
    _skill_workspace_backups: &[BackupSourceEntry],
    _skill_workspace_trash: &[BackupSourceEntry],
) -> BackupSourceDescriptor {
    if let Some(descriptor) =
        sms_data::backup_catalog::data_owned_sources(paths, Some(Path::new(&icloud.backup_dir)))
            .into_iter()
            .find(|descriptor| descriptor.id == id)
    {
        return descriptor;
    }
    let (label, scope, path, restore_kind, retention, cross_device_restore) = match id {
        "skill_backup" => (
            "技能升级备份",
            "skill_backups",
            path_string(&paths.skill_upgrade_backups_dir()),
            "skill_backup",
            "per-skill keep 1",
            true,
        ),
        "skill_workspace_backup" => (
            "技能工作区备份",
            "skill_workspace_backup",
            "<unified>/_backup".to_string(),
            "skill_workspace",
            "manual",
            false,
        ),
        "skill_workspace_trash" => (
            "技能工作区回收站",
            "skill_workspace_trash",
            "<unified>/_trash".to_string(),
            "skill_workspace",
            "manual",
            false,
        ),
        "dsh_profile" => (
            "DSH profile 备份",
            "dsh_profile",
            path_string(&paths.dsh_profile_backups_dir()),
            "dsh_profile",
            "until_deleted",
            false,
        ),
        _ => (
            "Unknown backup source",
            id,
            String::new(),
            "none",
            "manual",
            false,
        ),
    };
    BackupSourceDescriptor {
        cloud_allowed: false,
        contains_secrets: matches!(id, "dsh_profile"),
        cross_device_restore,
        id: id.to_string(),
        included_in_sync: false,
        key_location: "local_filesystem".to_string(),
        label: label.to_string(),
        path,
        restore_kind: restore_kind.to_string(),
        retention: retention.to_string(),
        scope: scope.to_string(),
        sensitive: matches!(id, "dsh_profile"),
    }
}

fn expand_unified_path(paths: &AppPaths, raw: &str) -> PathBuf {
    sms_config::registry::expand_registry_path(raw.trim(), paths.user_home())
}

pub(crate) fn resolve_unified_dir_from_config(
    paths: &AppPaths,
    config: &Value,
) -> Result<PathBuf, AppError> {
    if let Some(override_dir) = paths.unified_dir_override() {
        return Ok(override_dir.to_path_buf());
    }
    if let Some(raw) = config
        .get("unified_skills_dir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Ok(expand_unified_path(paths, raw));
    }
    let sources = sms_skills::sources::load_git_sources(paths)?;
    Ok(unified_dir_from_sources(paths, &sources))
}

pub(crate) fn resolve_unified_dir(paths: &AppPaths) -> Result<PathBuf, AppError> {
    let config = load_config_with_tool_paths(paths)?;
    resolve_unified_dir_from_config(paths, &config)
}

/// Load the merged configuration and layer the `tool_paths` override section
/// from profile sources / `local_overrides.yaml`.
///
/// `sms-config` applies profile overlays for most top-level keys while the
/// registry reads `tool_paths` from the merged value. Composing that section
/// here keeps engine reads consistent without writing to user configuration.
pub(crate) fn load_config_with_tool_paths(paths: &AppPaths) -> Result<Value, AppError> {
    let mut config = sms_config::load_config_for_paths(paths)?;
    let trunk = sms_config::load_yaml_value(&paths.config_path())?;
    let home = paths.user_home();
    let mut sources =
        sms_config::overlays::resolve_profile_sources(&paths.config_path(), &trunk, home)?;
    let local_overrides = paths.local_overrides_path();
    if local_overrides.is_file() && !sources.iter().any(|path| path == &local_overrides) {
        sources.push(local_overrides);
    }

    let mut merged: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    if let Some(clients) = config.get("tool_paths").and_then(Value::as_object).cloned() {
        for (client, fields) in clients {
            if let Some(fields) = fields.as_object() {
                merged.insert(client, fields.clone());
            }
        }
    }
    for source in sources {
        let data = sms_config::read_yaml_file_or_empty(&source)?;
        let Some(clients) = data.get("tool_paths").and_then(Value::as_object) else {
            continue;
        };
        for (client, fields) in clients {
            if fields.is_null() {
                merged.remove(client);
                continue;
            }
            let Some(fields) = fields.as_object() else {
                continue;
            };
            let entry = merged.entry(client.clone()).or_default();
            for (field, value) in fields {
                if value.is_null() {
                    entry.remove(field);
                } else {
                    entry.insert(field.clone(), value.clone());
                }
            }
        }
    }
    merged.retain(|_, fields| !fields.is_empty());
    if let Some(object) = config.as_object_mut() {
        if merged.is_empty() {
            object.remove("tool_paths");
        } else {
            object.insert(
                "tool_paths".to_string(),
                Value::Object(
                    merged
                        .into_iter()
                        .map(|(client, fields)| (client, Value::Object(fields)))
                        .collect(),
                ),
            );
        }
    }
    Ok(config)
}

fn config_view_from_value(paths: &AppPaths, config: &Value) -> Result<ConfigView, AppError> {
    let active_profile = config
        .get("active_profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("default")
        .to_string();
    let unified = resolve_unified_dir_from_config(paths, config)?;
    let tools = sms_audit::load_effective_tools(paths, config)?;
    let clients = sms_audit::client_candidates(&tools);
    Ok(ConfigView {
        active_profile,
        clients,
        unified_skills_dir: Some(path_string(&unified)),
    })
}

pub(crate) fn load_config_view(paths: &AppPaths) -> Result<(Value, ConfigView), AppError> {
    let config = load_config_with_tool_paths(paths)?;
    let view = config_view_from_value(paths, &config)?;
    Ok((config, view))
}

fn install_detections_for(
    paths: &AppPaths,
    config: &Value,
) -> Result<BTreeMap<String, sms_config::bootstrap::InstallDetection>, AppError> {
    let detector = FilesystemInstallDetector::from_paths(paths);
    let mut detections = BTreeMap::new();
    for tool in sms_audit::load_effective_tools(paths, config)? {
        let mut detection = detector.detect(&tool.to_registry_value());
        let has_skills_dir = tool
            .skills_paths
            .iter()
            .any(|raw| sms_config::registry::expand_registry_path(raw, paths.user_home()).is_dir());
        if detection.install_state == "none" && has_skills_dir {
            detection.installed = true;
            detection.install_state = "installed".to_string();
        }
        detections.insert(sms_config::registry::normalized_name(&tool.name), detection);
    }
    Ok(detections)
}

fn link_state_name(form: SkillLinkForm) -> &'static str {
    match form {
        SkillLinkForm::PerSkill => "per_skill",
        SkillLinkForm::Root => "root",
        SkillLinkForm::Mixed => "mixed",
        SkillLinkForm::Unknown => "unknown",
        SkillLinkForm::NotApplicable => "n/a",
    }
}

fn scan_skills_for(
    paths: &AppPaths,
    config: &Value,
    view: &ConfigView,
) -> Result<ScanResult, AppError> {
    let unified = view
        .unified_skills_dir
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| resolve_unified_dir(paths).unwrap_or_default());
    let _ = config;
    let records = if unified.is_dir() {
        sms_skills::discover_skill_records(&unified)?
    } else {
        Vec::new()
    };
    let mut client_dirs = Vec::new();
    for client in &view.clients {
        let expanded: Vec<PathBuf> = client
            .skills_paths
            .iter()
            .map(|raw| sms_config::registry::expand_registry_path(raw, paths.user_home()))
            .collect();
        let form = sms_skills::links::link_form_for_paths(&expanded, Some(&unified));
        client_dirs.push((client.name.clone(), expanded, form));
    }
    let client_enabled: Vec<(String, BTreeSet<String>, &'static str)> = client_dirs
        .iter()
        .map(|(client_name, expanded, form)| {
            let mut enabled = BTreeSet::new();
            for client_dir in expanded {
                for (skill, state) in
                    sms_skills::links::read_skill_states(client_dir, &unified, &BTreeSet::new())
                {
                    if state == "enabled" {
                        enabled.insert(skill);
                    }
                }
            }
            (client_name.clone(), enabled, link_state_name(*form))
        })
        .collect();
    let mut skills = Vec::with_capacity(records.len());
    for record in records {
        let mut enabled_clients = Vec::new();
        let mut forms: BTreeSet<&'static str> = BTreeSet::new();
        for (client_name, enabled, form_name) in &client_enabled {
            forms.insert(*form_name);
            if enabled.contains(&record.name) {
                enabled_clients.push(client_name.clone());
            }
        }
        enabled_clients.sort();
        enabled_clients.dedup();
        let link_state = if forms.len() == 1 {
            forms.into_iter().next().unwrap_or("unknown").to_string()
        } else if forms.is_empty() {
            "unknown".to_string()
        } else {
            "mixed".to_string()
        };
        skills.push(SkillRow {
            description: (!record.frontmatter.description.trim().is_empty())
                .then(|| record.frontmatter.description.trim().to_string()),
            enabled_clients,
            last_used: None,
            link_state,
            name: record.name,
            path: path_string(&record.path),
        });
    }
    skills.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(ScanResult {
        clients: view.clients.clone(),
        skills,
    })
}

// ---------------------------------------------------------------------------
// Injectable dependencies
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppDependencies {
    pub clock: Arc<dyn Clock>,
    pub http: Arc<dyn HttpClient>,
    pub fetch_http: Arc<dyn HttpClient>,
    pub local_http: Arc<dyn HttpClient>,
    pub process: Arc<dyn ProcessRunner>,
    pub secrets: Arc<dyn SecretStore>,
    pub ai_client: Option<AiClient>,
    pub local_ai_client: Option<AiClient>,
    pub cloud_backup_dir: Option<PathBuf>,
    pub cloud_platform_supported: Option<bool>,
    pub config_porter_platform_supported: Option<bool>,
    pub restore_faults: FaultPlan,
    pub webdav_faults: FaultPlan,
    pub external_tools: Option<ExternalToolInputs>,
    pub grant_ttl: Option<Duration>,
    pub mcp_market_base: Option<Url>,
}

impl AppDependencies {
    pub fn system() -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let http: Arc<dyn HttpClient> = Arc::new(ReqwestHttpClient::trusted());
        let fetch_http: Arc<dyn HttpClient> = Arc::new(ReqwestHttpClient::fetch_url());
        let local_http: Arc<dyn HttpClient> = Arc::new(ReqwestHttpClient::local_model());
        let process: Arc<dyn ProcessRunner> = Arc::new(SystemProcessRunner::new());
        let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::new());
        let ai_client = AiClient::new(http.clone(), clock.clone());
        let local_ai_client = AiClient::local(local_http.clone(), clock.clone());
        Self {
            clock,
            http,
            fetch_http,
            local_http,
            process,
            secrets,
            ai_client: Some(ai_client),
            local_ai_client: Some(local_ai_client),
            cloud_backup_dir: None,
            cloud_platform_supported: None,
            config_porter_platform_supported: None,
            restore_faults: FaultPlan::default(),
            webdav_faults: FaultPlan::default(),
            external_tools: None,
            grant_ttl: None,
            mcp_market_base: None,
        }
    }

    pub fn from_test_environment(env: &TestEnvironment) -> Self {
        let ai_client = AiClient::new(env.http.clone(), env.clock.clone());
        let local_ai_client = AiClient::local(env.http.clone(), env.clock.clone());
        Self {
            clock: env.clock.clone(),
            http: env.http.clone(),
            fetch_http: env.http.clone(),
            local_http: env.http.clone(),
            process: env.process.clone(),
            secrets: env.secrets.clone(),
            ai_client: Some(ai_client),
            local_ai_client: Some(local_ai_client),
            cloud_backup_dir: Some(env.root_path().join("icloud-backups")),
            cloud_platform_supported: Some(true),
            config_porter_platform_supported: Some(cfg!(target_os = "macos")),
            restore_faults: FaultPlan::default(),
            webdav_faults: FaultPlan::default(),
            external_tools: None,
            grant_ttl: Some(GRANT_TTL),
            mcp_market_base: None,
        }
    }

    pub fn with_http(mut self, http: Arc<dyn HttpClient>) -> Self {
        self.http = http;
        self
    }

    pub fn with_fetch_http(mut self, http: Arc<dyn HttpClient>) -> Self {
        self.fetch_http = http;
        self
    }

    pub fn with_local_http(mut self, http: Arc<dyn HttpClient>) -> Self {
        self.local_http = http;
        self
    }

    pub fn with_process(mut self, process: Arc<dyn ProcessRunner>) -> Self {
        self.process = process;
        self
    }

    pub fn with_secrets(mut self, secrets: Arc<dyn SecretStore>) -> Self {
        self.secrets = secrets;
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_ai_clients(mut self, remote: AiClient, local: AiClient) -> Self {
        self.ai_client = Some(remote);
        self.local_ai_client = Some(local);
        self
    }

    pub fn with_cloud_backup(
        mut self,
        directory: Option<PathBuf>,
        platform_supported: bool,
    ) -> Self {
        self.cloud_backup_dir = directory;
        self.cloud_platform_supported = Some(platform_supported);
        self
    }

    pub fn with_config_porter_platform(mut self, platform_supported: bool) -> Self {
        self.config_porter_platform_supported = Some(platform_supported);
        self
    }

    pub fn with_restore_faults(mut self, faults: FaultPlan) -> Self {
        self.restore_faults = faults;
        self
    }

    pub fn with_webdav_faults(mut self, faults: FaultPlan) -> Self {
        self.webdav_faults = faults;
        self
    }

    pub fn with_external_tools(mut self, inputs: ExternalToolInputs) -> Self {
        self.external_tools = Some(inputs);
        self
    }

    pub fn with_grant_ttl(mut self, ttl: Duration) -> Self {
        self.grant_ttl = Some(ttl);
        self
    }

    /// Override the MCP registry endpoint for local wiremock or controlled
    /// mirror tests. Production construction keeps the fixed upstream base.
    pub fn with_mcp_market_base(mut self, base: Url) -> Self {
        self.mcp_market_base = Some(base);
        self
    }
}

// ---------------------------------------------------------------------------
// Real usage/client/config adapters for cleanup
// ---------------------------------------------------------------------------

struct AppUsageSource {
    paths: AppPaths,
}

impl UsageSource for AppUsageSource {
    fn scan_full(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(UsageReport, StateRevision), AppError> {
        let usage_paths = UsagePaths::from_app_paths(&self.paths);
        let report = scan_usage(&usage_paths, cancel, Some(&mut |_progress| {}))?;
        let usage_digest = compute_usage_revision(&report);
        Ok((
            report,
            StateRevision {
                usage: usage_digest,
                clients: String::new(),
            },
        ))
    }
}

struct AppClientStateSource {
    paths: AppPaths,
}

impl ClientStateSource for AppClientStateSource {
    fn load_clients(&self) -> Result<(Vec<SkillClientRow>, StateRevision), AppError> {
        let (config, view) = load_config_view(&self.paths)?;
        let scan = scan_skills_for(&self.paths, &config, &view)?;
        let unified = view.unified_skills_dir.as_deref().map(PathBuf::from);
        let install_states = install_detections_for(&self.paths, &config)?
            .into_iter()
            .map(|(name, detection)| (name, detection.install_state))
            .collect();
        let rows = sms_skills::links::build_skill_client_rows_with_states(
            &view,
            &scan,
            unified.as_deref(),
            &install_states,
        );
        let clients_digest = compute_clients_revision(&rows);
        Ok((
            rows,
            StateRevision {
                usage: String::new(),
                clients: clients_digest,
            },
        ))
    }
}

struct AppConfigSource {
    paths: AppPaths,
}

impl ConfigSource for AppConfigSource {
    fn load_config(&self) -> Result<ConfigView, AppError> {
        Ok(load_config_view(&self.paths)?.1)
    }
}

// ---------------------------------------------------------------------------
// Shared service core
// ---------------------------------------------------------------------------

pub(crate) struct ServiceCore {
    pub paths: AppPaths,
    pub clock: Arc<dyn Clock>,
    pub http: Arc<dyn HttpClient>,
    pub fetch_http: Arc<dyn HttpClient>,
    pub process: Arc<dyn ProcessRunner>,
    pub secrets: Arc<dyn SecretStore>,
    pub config_store: sms_config::ConfigStore,
    pub journal: Arc<FileOperationJournal>,
    pub path_policy: PathPolicy,
    pub path_grants: Arc<PathGrantRegistry>,
    pub mcp_runtime: McpRuntime,
    pub mcp_market: McpMarket,
    pub dsh_paths: DshPaths,
    pub dsh_backup: DshBackupStore,
    pub dsh_market: DshMarketService,
    pub dsh_profiles: DshProfileService,
    pub skill_market: sms_skills::SkillMarket,
    pub cloud: CloudBackupService,
    pub config_porter: ConfigPorter,
    pub webdav: WebDavService,
    pub ai_configs: Arc<AiConfigStore>,
    pub ai_prefs: Arc<AiPrefsStore>,
    pub model_specs: Arc<ModelSpecCatalog>,
    pub ai_client: AiClient,
    pub local_ai_client: AiClient,
    pub restore_executor: DataRestoreExecutor,
    pub skill_backup_store: SkillBackupStore,
    pub config_backup_store: ConfigBackupStore,
    pub icloud_backup_store: ICloudBackupStore,
    pub cleanup: Arc<CleanupService>,
    pub external_tools: Option<ExternalToolInputs>,
    pub resource_lock: Arc<tokio::sync::Mutex<()>>,
    pub recovery_error: Option<AppError>,
    pub recovery_outcomes: Vec<sms_foundation::RecoveryOutcome>,
    pub snapshot_service: SnapshotService,
}

impl ServiceCore {
    pub(crate) fn load_config(&self) -> Result<Value, AppError> {
        load_config_with_tool_paths(&self.paths)
    }

    pub(crate) fn build(paths: AppPaths, deps: AppDependencies) -> Result<Arc<Self>, AppError> {
        let ai_client = deps
            .ai_client
            .clone()
            .unwrap_or_else(|| AiClient::new(deps.http.clone(), deps.clock.clone()));
        let local_ai_client = deps
            .local_ai_client
            .clone()
            .unwrap_or_else(|| AiClient::local(deps.local_http.clone(), deps.clock.clone()));
        let transaction = FileTransaction::new(paths.transaction_log_dir());
        let (recovery_outcomes, recovery_error) = match transaction.recover_pending() {
            Ok(outcomes) => (outcomes, None),
            Err(error) => (Vec::new(), Some(error)),
        };

        let journal = Arc::new(FileOperationJournal::from_paths(&paths));
        let mut roots = vec![
            paths.user_home().to_path_buf(),
            paths.data_root().to_path_buf(),
            paths.home_root().to_path_buf(),
        ];
        if let Some(parent) = paths.config_path().parent() {
            roots.push(parent.to_path_buf());
        }
        if let Some(parent) = paths.local_overrides_path().parent() {
            roots.push(parent.to_path_buf());
        }
        let path_policy = PathPolicy::new(AllowedRoots::new(roots), SymlinkPolicy::RejectSymlink);
        let path_grants = Arc::new(PathGrantRegistry::new(
            deps.grant_ttl.unwrap_or(GRANT_TTL),
            deps.clock.clone(),
        ));

        let cloud_supported = deps
            .cloud_platform_supported
            .unwrap_or_else(|| deps.cloud_backup_dir.is_some() || cfg!(target_os = "macos"));
        let cloud = if let Some(directory) = deps.cloud_backup_dir.clone() {
            CloudBackupService::with_backup_dir(
                paths.clone(),
                directory,
                deps.secrets.clone(),
                cloud_supported,
            )
        } else if deps.cloud_platform_supported == Some(false) {
            CloudBackupService::with_backup_dir(
                paths.clone(),
                PathBuf::new(),
                deps.secrets.clone(),
                false,
            )
        } else {
            CloudBackupService::new(paths.clone(), deps.secrets.clone())
        }
        .with_clock(deps.clock.clone())
        .with_app_version(crate::version::current().version);

        let porter_supported = deps
            .config_porter_platform_supported
            .unwrap_or(cfg!(target_os = "macos"));
        let config_porter = ConfigPorter::with_platform(paths.clone(), porter_supported)
            .with_clock(deps.clock.clone())
            .with_app_version(crate::version::current().version);
        let dsh_paths = DshPaths::from_app_paths(&paths);
        let dsh_backup = DshBackupStore::new(&dsh_paths);
        let dsh_market =
            DshMarketService::new(dsh_paths.clone(), deps.http.clone(), deps.clock.clone());
        let dsh_profiles = DshProfileService::new(dsh_paths.clone(), deps.clock.clone());
        let skill_market = sms_skills::SkillMarket::new(
            paths.clone(),
            deps.http.clone(),
            deps.process.clone(),
            deps.clock.clone(),
        );
        let webdav = WebDavService::new(paths.clone(), deps.http.clone())
            .with_clock(deps.clock.clone())
            .with_faults(deps.webdav_faults.clone());
        let mcp_runtime = McpRuntime::new(paths.clone(), path_policy.clone(), deps.secrets.clone())
            .with_journal(journal.clone());
        let mcp_market = match deps.mcp_market_base.clone() {
            Some(base) => {
                McpMarket::with_registry_base(&paths, deps.http.clone(), deps.clock.clone(), base)?
            }
            None => McpMarket::new(&paths, deps.http.clone(), deps.clock.clone())?,
        };
        let ai_configs = Arc::new(AiConfigStore::new(paths.clone()));
        let ai_prefs = Arc::new(AiPrefsStore::new(paths.clone(), deps.clock.clone()));
        let model_specs = Arc::new(ModelSpecCatalog::new(paths.clone()));
        let restore_executor =
            DataRestoreExecutor::with_faults(paths.transaction_log_dir(), deps.restore_faults)
                .with_clock(deps.clock.clone());
        let skill_backup_store = SkillBackupStore::new(paths.clone());
        let config_backup_store = ConfigBackupStore::new(paths.clone());
        let icloud_backup_store = ICloudBackupStore::new(paths.clone(), cloud.clone());
        let cleanup = Arc::new(
            CleanupService::new(
                paths.clone(),
                Arc::new(AppUsageSource {
                    paths: paths.clone(),
                }),
                Arc::new(AppClientStateSource {
                    paths: paths.clone(),
                }),
                Arc::new(AppConfigSource {
                    paths: paths.clone(),
                }),
                Arc::new(
                    sms_skills::cleanup::DefaultCleanupExecutor::new(paths.clone())
                        .with_now(deps.clock.now()),
                ),
            )
            .with_now(deps.clock.now()),
        );
        let config_store = sms_config::ConfigStore::new(paths.clone());
        let snapshot_service = SnapshotService::new(paths.clone());
        Ok(Arc::new(Self {
            paths,
            clock: deps.clock,
            http: deps.http,
            fetch_http: deps.fetch_http,
            process: deps.process,
            secrets: deps.secrets,
            config_store,
            journal,
            path_policy,
            path_grants,
            mcp_runtime,
            mcp_market,
            dsh_paths,
            dsh_backup,
            dsh_market,
            dsh_profiles,
            skill_market,
            cloud,
            config_porter,
            webdav,
            ai_configs,
            ai_prefs,
            model_specs,
            ai_client,
            local_ai_client,
            restore_executor,
            skill_backup_store,
            config_backup_store,
            icloud_backup_store,
            cleanup,
            external_tools: deps.external_tools,
            resource_lock: Arc::new(tokio::sync::Mutex::new(())),
            recovery_error,
            recovery_outcomes,
            snapshot_service,
        }))
    }

    pub fn ensure_writable(&self) -> Result<(), AppError> {
        if let Some(error) = &self.recovery_error {
            return Err(blocked(
                "write operations are blocked because pending transaction recovery failed",
            )
            .with_detail(format!("{}: {}", error.code, error.message)));
        }
        Ok(())
    }

    pub(crate) fn try_lock(&self) -> Result<tokio::sync::OwnedMutexGuard<()>, AppError> {
        self.resource_lock
            .clone()
            .try_lock_owned()
            .map_err(|_| blocked("another write operation is already in progress"))
    }

    pub(crate) async fn lock_async(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.resource_lock.clone().lock_owned().await
    }

    pub(crate) fn record_receipt(&self, receipt: &mut OperationReceipt) -> Result<(), AppError> {
        self.journal.append(receipt)
    }

    fn ensure_file_target(
        &self,
        target: &Path,
        allow_missing: bool,
    ) -> Result<PolicyPath, AppError> {
        let parent = target
            .parent()
            .ok_or_else(|| invalid("target path has no parent directory"))?;
        let policy = PathPolicy::new(
            AllowedRoots::new([parent.to_path_buf()]),
            SymlinkPolicy::RejectSymlink,
        );
        if allow_missing && !target.exists() {
            policy.validate(target)
        } else {
            policy.validate_existing(target)
        }
    }

    pub(crate) fn resolve_granted_path(
        &self,
        token: &PathGrantToken,
        scope: PathScope,
        mode: PathGrantMode,
    ) -> Result<PolicyPath, AppError> {
        let granted = self.path_grants.resolve(token, scope, mode)?;
        match mode {
            PathGrantMode::File => self.ensure_file_target(granted.as_path(), false),
            PathGrantMode::Directory => {
                let root = granted
                    .as_path()
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| granted.as_path().to_path_buf());
                let policy =
                    PathPolicy::new(AllowedRoots::new([root]), SymlinkPolicy::RejectSymlink);
                policy.validate_existing(granted.as_path())
            }
        }
    }

    pub(crate) fn resolve_granted_file_for_write(
        &self,
        token: &PathGrantToken,
        scope: PathScope,
    ) -> Result<PolicyPath, AppError> {
        let granted = self
            .path_grants
            .resolve(token, scope, PathGrantMode::File)?;
        self.ensure_file_target(granted.as_path(), true)
    }

    pub(crate) fn resolve_granted_any_mode(
        &self,
        token: &PathGrantToken,
        scope: PathScope,
    ) -> Result<PolicyPath, AppError> {
        self.path_grants
            .resolve(token, scope, PathGrantMode::File)
            .and_then(|path| self.ensure_file_target(path.as_path(), true))
            .or_else(|_| {
                self.path_grants
                    .resolve(token, scope, PathGrantMode::Directory)
                    .and_then(|path| {
                        let root = path
                            .as_path()
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| path.as_path().to_path_buf());
                        let policy = PathPolicy::new(
                            AllowedRoots::new([root]),
                            SymlinkPolicy::RejectSymlink,
                        );
                        policy.validate_existing(path.as_path())
                    })
            })
    }

    fn build_snapshot_builder(
        &self,
        profile: Option<&str>,
    ) -> Result<sms_audit::ManagementSnapshotBuilder, AppError> {
        let config = self.load_config()?;
        let view = config_view_from_value(&self.paths, &config)?;
        let scan = scan_skills_for(&self.paths, &config, &view)?;
        let registered_clients: BTreeSet<String> = view
            .clients
            .iter()
            .map(|client| sms_config::registry::normalized_name(&client.name))
            .collect();
        let discovered_candidates = scan
            .clients
            .iter()
            .filter(|candidate| {
                !registered_clients
                    .contains(&sms_config::registry::normalized_name(&candidate.name))
            })
            .cloned()
            .collect();
        let unified = view.unified_skills_dir.clone().unwrap_or_default();
        let dsh = scan_profiles(self.dsh_paths.profiles_dir());
        let mcp = sms_mcp::build_mcp_workspace(&self.paths, &config)?;
        let install_detections = install_detections_for(&self.paths, &config)?;
        let mut builder = sms_audit::ManagementSnapshotBuilder::from_scan(config, scan)
            .with_active_profile(view.active_profile)
            .with_unified_dir(unified)
            .with_home_root(self.paths.user_home().to_path_buf())
            .with_install_detections(install_detections)
            .with_app(crate::version::current())
            .with_dsh(dsh)
            .with_mcp_workspace(mcp)
            .with_discovered_candidates(discovered_candidates)
            .with_generated_at(self.clock.now());
        if let Some(profile) = profile.map(str::trim).filter(|value| !value.is_empty()) {
            builder = builder.with_active_profile(profile);
        }
        Ok(builder)
    }

    pub fn get_snapshot(
        &self,
        request: &GetSnapshotRequest,
    ) -> Result<ManagementSnapshot, AppError> {
        let builder = self.build_snapshot_builder(request.profile.as_deref())?;
        self.snapshot_service.get_snapshot(request, builder)
    }

    pub fn get_snapshot_comparison(
        &self,
        request: &GetSnapshotRequest,
    ) -> Result<SnapshotComparison, AppError> {
        let builder = self.build_snapshot_builder(request.profile.as_deref())?;
        self.snapshot_service
            .get_snapshot_comparison(request, builder)
    }

    pub fn generate_snapshot_and_compare(
        &self,
        request: &GenerateSnapshotRequest,
    ) -> Result<SnapshotComparison, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let builder = self.build_snapshot_builder(request.profile.as_deref())?;
        self.snapshot_service
            .generate_snapshot_and_compare(request, builder)
    }

    pub fn get_priority_queue(
        &self,
        request: &GetPriorityQueueRequest,
    ) -> Result<PriorityQueue, AppError> {
        let snapshot_request = GetSnapshotRequest {
            only: Vec::new(),
            profile: request.profile.clone(),
        };
        let snapshot = self.get_snapshot(&snapshot_request)?;
        let diagnostics = self.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
        let cache = PriorityCache {
            audit_findings: Vec::new(),
            diagnostics: diagnostics.checks,
        };
        sms_audit::get_priority_queue(&snapshot, &cache, request)
    }

    pub fn run_diagnostics(&self, request: &DiagnosticsRequest) -> DiagnosticReport {
        let version = crate::version::current();
        let mut inventory = InventorySummary::default();
        let mut language = "zh".to_string();
        if let Ok(snapshot) = self.get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        }) {
            language = snapshot.settings.language.clone();
            inventory.clients_with_skill_dirs = snapshot
                .skills
                .clients_states
                .iter()
                .filter(|client| !client.states.is_empty())
                .count();
            inventory.dsh_plugins = snapshot.dsh.summary.plugins;
            inventory.installed_clients = snapshot
                .agents
                .iter()
                .filter(|agent| agent.installed)
                .count();
            inventory.managed_clients = snapshot.agents.len();
            inventory.mcp_endpoints = snapshot.mcp.endpoints.len();
            inventory.skills = snapshot.skills.skill_count;
        }
        let mut context = DiagnosticsContext::new(self.paths.clone())
            .with_inventory(inventory)
            .with_language(language.clone())
            .with_probe(Arc::new(
                ServiceDiagnosticProbe::new(
                    self.paths.clone(),
                    self.recovery_error.clone(),
                    self.clock.clone(),
                )
                .with_language(language),
            ))
            .with_app_version(version.version.clone(), version.full.clone());
        if let Ok(ai_config) = self.ai_configs.load() {
            if !ai_config.model.trim().is_empty() {
                let spec = self.model_specs.discover_local_detailed(
                    &ai_config.base_url,
                    &ai_config.model,
                    ai_config.context_window,
                    ai_config.max_output_tokens,
                );
                context = context.with_model_spec(ModelSpecReport::from(&spec));
            }
        }
        sms_audit::run_diagnostics(request, &context)
    }

    pub fn run_audit(&self, request: &RunAuditRequest) -> Result<AuditReport, AppError> {
        let snapshot = self.get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: request.profile.clone(),
        })?;
        let mut findings = Vec::new();
        for client in &snapshot.mcp.clients {
            if !client.missing_attach.is_empty() {
                findings.push(AuditFinding {
                    detail: client.missing_attach.join(", "),
                    fixable: true,
                    id: format!("mcp-missing:{}", client.name),
                    layer: "L4 业务".to_string(),
                    severity: "warning".to_string(),
                    title: format!("MCP 挂载缺失：{}", client.name),
                });
            }
            if !client.undeclared_attach.is_empty() {
                findings.push(AuditFinding {
                    detail: client.undeclared_attach.join(", "),
                    fixable: true,
                    id: format!("mcp-undeclared:{}", client.name),
                    layer: "L4 业务".to_string(),
                    severity: "warning".to_string(),
                    title: format!("MCP 未声明挂载：{}", client.name),
                });
            }
        }
        if snapshot.dsh.summary.broken > 0 {
            findings.push(AuditFinding {
                detail: snapshot.dsh.summary.broken.to_string(),
                fixable: true,
                id: "dsh-broken".to_string(),
                layer: "L4 业务".to_string(),
                severity: "error".to_string(),
                title: "DSH 插件存在损坏".to_string(),
            });
        }
        for client in &snapshot.skills.clients_states {
            if matches!(
                client.skill_link_form,
                SkillLinkForm::Mixed | SkillLinkForm::Unknown
            ) {
                findings.push(AuditFinding {
                    detail: format!("{:?}", client.skill_link_form),
                    fixable: true,
                    id: format!("skill-links:{}", client.name),
                    layer: "L4 业务".to_string(),
                    severity: "warning".to_string(),
                    title: format!("技能链接形态异常：{}", client.name),
                });
            }
        }
        let diagnostics = self.run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
        for check in diagnostics.checks {
            match check.level.as_str() {
                "fail" => findings.push(AuditFinding {
                    detail: check.detail,
                    fixable: check.fixable,
                    id: check.id,
                    layer: check.layer,
                    severity: "error".to_string(),
                    title: check.title,
                }),
                "warn" | "unverified" => findings.push(AuditFinding {
                    detail: check.detail,
                    fixable: check.fixable,
                    id: check.id,
                    layer: check.layer,
                    severity: "warning".to_string(),
                    title: check.title,
                }),
                _ => {}
            }
        }
        let error = findings
            .iter()
            .filter(|finding| finding.severity == "error")
            .count();
        let warning = findings
            .iter()
            .filter(|finding| finding.severity == "warning")
            .count();
        let ok = findings.len().saturating_sub(error + warning);
        let verdict = if error > 0 {
            "fail"
        } else if warning > 0 {
            "warn"
        } else {
            "ok"
        };
        Ok(AuditReport {
            findings,
            generated_at: self.clock.now(),
            ok: error == 0,
            summary: AuditSummary {
                error,
                ok,
                total: ok + error + warning,
                warning,
            },
            verdict: verdict.to_string(),
        })
    }

    pub fn skill_state_audit(
        &self,
        profile: Option<&str>,
    ) -> Result<sms_skills::SkillStateAudit, AppError> {
        let snapshot = self.get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: profile.map(str::to_string),
        })?;
        let records: Vec<(String, bool, BTreeMap<String, String>)> = snapshot
            .skills
            .clients_states
            .into_iter()
            .map(|client| {
                let installed = !client.states.is_empty();
                (client.name, installed, client.states)
            })
            .collect();
        Ok(sms_skills::audit_skill_states(&records))
    }

    pub async fn get_external_tool_status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> ExternalToolsStatus {
        let inputs = self
            .external_tools
            .clone()
            .unwrap_or_else(|| discover_external_tool_inputs(&self.paths));
        let english = self
            .load_config()
            .ok()
            .map(|config| sms_config::is_english(sms_config::locale::read_setting(&config)))
            .unwrap_or(false);
        collect_external_tool_status_with_language(self.process.as_ref(), &inputs, cancel, english)
            .await
    }
}

// ---------------------------------------------------------------------------
// Public application service facade
// ---------------------------------------------------------------------------

struct ReadOnlyPatrolRunner {
    core: Arc<ServiceCore>,
    last: Mutex<Option<SnapshotComparison>>,
}

impl PatrolRunner for ReadOnlyPatrolRunner {
    fn run_once(&self, cancel: &CancellationToken) -> Result<(), AppError> {
        if cancel.is_cancelled() {
            return Err(execution("background patrol cancelled"));
        }
        let _guard = match self.core.resource_lock.clone().try_lock_owned() {
            Ok(guard) => guard,
            // A foreground write is active. Skipping this tick prevents any
            // overlap and never blocks the foreground operation.
            Err(_) => return Ok(()),
        };
        let comparison = self.core.get_snapshot_comparison(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })?;
        *self
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(comparison);
        Ok(())
    }
}

#[derive(Clone)]
struct OwnedAiToolRun {
    owner: CallerContext,
    status: AiToolRunStatus,
}

/// Shared use-case facade consumed by the Tauri host and CLI dispatch layers.
///
/// Construction performs pending transaction recovery before any service is
/// exposed. If recovery fails, `writes_blocked()` is true and every write use
/// case returns a diagnosable `BlockedPolicy` error without touching disk.
#[derive(Clone)]
pub struct AppServices {
    core: Arc<ServiceCore>,
    gate: Arc<NetworkGate>,
    host: Arc<AiHost>,
    jobs: JobRegistry,
    ai_runs: Arc<Mutex<BTreeMap<String, OwnedAiToolRun>>>,
    patrol: Arc<BackgroundPatrol>,
    patrol_runner: Arc<ReadOnlyPatrolRunner>,
}

impl AppServices {
    pub fn new(paths: AppPaths) -> Result<Self, AppError> {
        Self::with_dependencies(paths, AppDependencies::system())
    }

    pub fn from_test_environment(env: &TestEnvironment) -> Result<Self, AppError> {
        Self::with_dependencies(
            env.paths.clone(),
            AppDependencies::from_test_environment(env),
        )
    }

    pub fn with_dependencies(
        paths: AppPaths,
        dependencies: AppDependencies,
    ) -> Result<Self, AppError> {
        let core = ServiceCore::build(paths, dependencies)?;
        let gate_base = NetworkGate::new(
            core.ai_configs.clone(),
            core.ai_prefs.clone(),
            core.model_specs.clone(),
            core.ai_client.clone(),
            core.clock.clone(),
        )
        .with_local_client(core.local_ai_client.clone());
        let host = Arc::new(AiHost::new(
            core.clone(),
            gate_base.confirmations().clone(),
            gate_base.pending().clone(),
        ));
        let context_source: Arc<dyn AdvisorContextSource> = host.clone();
        let market_source: Arc<dyn AdvisorMarketSource> = host.clone();
        let tool_host: Arc<dyn AiToolHost> = host.clone();
        let gate = Arc::new(
            gate_base
                .with_context_source(context_source)
                .with_market_source(market_source)
                .with_tool_host(tool_host),
        );
        let patrol_runner = Arc::new(ReadOnlyPatrolRunner {
            core: core.clone(),
            last: Mutex::new(None),
        });
        let patrol = Arc::new(BackgroundPatrol::new(
            Duration::from_secs(15 * 60),
            patrol_runner.clone(),
        ));
        Ok(Self {
            core,
            gate,
            host,
            jobs: JobRegistry::default_capacity(),
            ai_runs: Arc::new(Mutex::new(BTreeMap::new())),
            patrol,
            patrol_runner,
        })
    }

    pub fn paths(&self) -> &AppPaths {
        &self.core.paths
    }

    pub fn writes_blocked(&self) -> bool {
        self.core.recovery_error.is_some()
    }

    pub fn ensure_writable(&self) -> Result<(), AppError> {
        self.core.ensure_writable()
    }

    pub fn recovery_error(&self) -> Option<&AppError> {
        self.core.recovery_error.as_ref()
    }

    pub fn recovery_outcomes(&self) -> &[sms_foundation::RecoveryOutcome] {
        &self.core.recovery_outcomes
    }

    pub fn gate(&self) -> &Arc<NetworkGate> {
        &self.gate
    }

    pub fn network_gate(&self) -> &Arc<NetworkGate> {
        &self.gate
    }

    pub fn ai_host(&self) -> &Arc<AiHost> {
        &self.host
    }

    pub fn jobs(&self) -> &JobRegistry {
        &self.jobs
    }

    pub fn background_patrol(&self) -> Arc<BackgroundPatrol> {
        self.patrol.clone()
    }

    pub fn start_background_patrol(&self) -> Result<bool, AppError> {
        self.patrol.start()
    }

    pub async fn stop_background_patrol(&self) -> bool {
        self.patrol.stop().await
    }

    pub fn run_patrol_once(&self, cancel: &CancellationToken) -> Result<(), AppError> {
        self.patrol_runner.run_once(cancel)
    }

    pub fn last_patrol_comparison(&self) -> Option<SnapshotComparison> {
        self.patrol_runner
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    // -----------------------------------------------------------------------
    // Path grants
    // -----------------------------------------------------------------------

    pub fn select_path(
        &self,
        dialog: &dyn PathDialog,
        request: &SelectPathRequest,
    ) -> Result<SelectPathResponse, AppError> {
        let selected = match dialog.pick(request)? {
            Some(path) => Some(self.core.path_grants.issue(path, request)?),
            None => None,
        };
        Ok(SelectPathResponse { selected })
    }

    /// Issue an in-process short-lived grant for CLI path arguments.
    ///
    /// CLI flags are parsed from trusted argv, so they do not need a native
    /// dialog, but they still flow through the same scope/mode/expiry grant
    /// registry as the Tauri `select_path` command. Callers must not consume
    /// the token during dry-run.
    pub fn issue_cli_grant(
        &self,
        path: &Path,
        scope: PathScope,
        mode: PathGrantMode,
    ) -> Result<PathGrantToken, AppError> {
        let selected = self.core.path_grants.issue(
            path.to_path_buf(),
            &SelectPathRequest {
                mode,
                scope,
                title: Some("cli".to_string()),
            },
        )?;
        Ok(selected.token)
    }

    // -----------------------------------------------------------------------
    // Snapshot, audit and diagnostics
    // -----------------------------------------------------------------------

    pub fn get_snapshot(
        &self,
        request: &GetSnapshotRequest,
    ) -> Result<ManagementSnapshot, AppError> {
        self.core.get_snapshot(request)
    }

    pub fn refresh_snapshot(
        &self,
        request: &GetSnapshotRequest,
    ) -> Result<ManagementSnapshot, AppError> {
        self.core.get_snapshot(request)
    }

    pub fn get_snapshot_comparison(
        &self,
        request: &GetSnapshotRequest,
    ) -> Result<SnapshotComparison, AppError> {
        self.core.get_snapshot_comparison(request)
    }

    pub fn generate_snapshot_and_compare(
        &self,
        request: &GenerateSnapshotRequest,
    ) -> Result<SnapshotComparison, AppError> {
        self.core.generate_snapshot_and_compare(request)
    }

    pub fn get_priority_queue(
        &self,
        request: &GetPriorityQueueRequest,
    ) -> Result<PriorityQueue, AppError> {
        self.core.get_priority_queue(request)
    }

    pub fn run_diagnostics(&self, request: &DiagnosticsRequest) -> DiagnosticReport {
        self.core.run_diagnostics(request)
    }

    pub fn run_audit(&self, request: &RunAuditRequest) -> Result<AuditReport, AppError> {
        self.core.run_audit(request)
    }

    pub fn skill_state_audit(
        &self,
        profile: Option<&str>,
    ) -> Result<sms_skills::SkillStateAudit, AppError> {
        self.core.skill_state_audit(profile)
    }

    pub async fn get_external_tool_status_with_cancel(
        &self,
        cancel: CancellationToken,
    ) -> ExternalToolsStatus {
        self.core.get_external_tool_status_with_cancel(cancel).await
    }

    pub async fn get_external_tool_status(&self) -> Result<ExternalToolsStatus, AppError> {
        Ok(self
            .core
            .get_external_tool_status_with_cancel(CancellationToken::new())
            .await)
    }

    // -----------------------------------------------------------------------
    // Cleanup and skill usage
    // -----------------------------------------------------------------------

    pub fn cleanup_preview(
        &self,
        request: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Result<CleanupPreview, AppError> {
        self.core.cleanup_preview(request, cancel)
    }

    pub fn preview_skill_cleanup(
        &self,
        request: &PreviewRequest,
    ) -> Result<CleanupPreview, AppError> {
        self.core
            .cleanup_preview(request, &CancellationToken::new())
    }

    pub fn cleanup_apply(
        &self,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError> {
        self.core.cleanup_apply(request, cancel)
    }

    pub fn apply_skill_cleanup(
        &self,
        request: &ApplyCleanupRequest,
    ) -> Result<ApplyCleanupResult, AppError> {
        self.core.cleanup_apply(request, &CancellationToken::new())
    }

    pub fn cleanup_set_snooze(
        &self,
        request: &SetSnoozeRequest,
    ) -> Result<CleanupStateReceipt, AppError> {
        self.core.cleanup_set_snooze(request)
    }

    pub fn set_skill_cleanup_snooze(
        &self,
        request: &SetSnoozeRequest,
    ) -> Result<CleanupStateReceipt, AppError> {
        self.core.cleanup_set_snooze(request)
    }

    pub fn scan_skill_usage(
        &self,
        request: &SkillUsageRequest,
        cancel: &CancellationToken,
    ) -> Result<UsageReport, AppError> {
        self.core.scan_skill_usage(request, cancel)
    }

    pub fn get_skill_usage(&self, request: &SkillUsageRequest) -> Result<UsageReport, AppError> {
        self.core
            .scan_skill_usage(request, &CancellationToken::new())
    }

    // -----------------------------------------------------------------------
    // Data, backup and WebDAV
    // -----------------------------------------------------------------------

    pub fn data_recovery_overview(&self) -> Result<DataRecoveryOverview, AppError> {
        self.core.data_recovery_overview()
    }

    pub fn get_data_recovery_overview(&self) -> Result<DataRecoveryOverview, AppError> {
        self.core.data_recovery_overview()
    }

    pub fn restore_backup(
        &self,
        request: &RestoreBackupRequest,
    ) -> Result<RestoreReceipt, AppError> {
        self.core.restore_backup(request)
    }

    pub fn restore_config_backup(
        &self,
        request: &RestoreConfigBackupRequest,
    ) -> Result<RestoreReceipt, AppError> {
        self.core.restore_config_backup(request)
    }

    pub fn list_config_backups(
        &self,
        request: &ListConfigBackupsRequest,
    ) -> Result<ConfigBackupList, AppError> {
        self.core.list_config_backups(request)
    }

    pub fn create_backup(
        &self,
        request: &CreateBackupRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.create_backup(request)
    }

    pub fn list_operations(
        &self,
        request: &ListOperationsRequest,
    ) -> Result<OperationPage, AppError> {
        self.core.list_operations(request)
    }

    pub fn export_config(
        &self,
        request: &ExportConfigRequest,
    ) -> Result<ConfigExportOutcome, AppError> {
        self.core.export_config(request)
    }

    pub fn export_config_bundle(
        &self,
        request: &ExportConfigRequest,
    ) -> Result<ConfigExportOutcome, AppError> {
        self.core.export_config(request)
    }

    pub fn export_config_bundle_with_options(
        &self,
        request: &ExportConfigRequest,
        include_discovered: bool,
    ) -> Result<ConfigExportOutcome, AppError> {
        self.core
            .export_config_with_discovered(request, include_discovered)
    }

    pub fn import_config(
        &self,
        request: &ImportConfigRequest,
    ) -> Result<ConfigImportOutcome, AppError> {
        self.core.import_config(request)
    }

    pub fn import_config_bundle(
        &self,
        request: &ImportConfigRequest,
    ) -> Result<ConfigImportOutcome, AppError> {
        self.core.import_config(request)
    }

    pub fn get_icloud_status(&self) -> ICloudBackupStatus {
        self.core.get_icloud_status()
    }

    pub fn prune_icloud_backups(
        &self,
        request: &PruneICloudBackupsRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.prune_icloud_backups(request)
    }

    pub fn import_legacy_backup_key(
        &self,
        request: &LegacyBackupKeyImportRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.import_legacy_backup_key(request)
    }

    pub fn get_webdav_status(&self) -> Result<WebdavStatus, AppError> {
        self.core.get_webdav_status()
    }

    pub fn set_webdav_url(&self, request: &SetWebdavUrlRequest) -> Result<WebdavStatus, AppError> {
        self.core.set_webdav_url(request)
    }

    pub fn set_webdav_credential(
        &self,
        request: &SetWebdavCredentialRequest,
    ) -> Result<WebdavStatus, AppError> {
        self.core.set_webdav_credential(request)
    }

    pub async fn sync_webdav(
        &self,
        request: &SyncWebdavRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.sync_webdav(request).await
    }

    // -----------------------------------------------------------------------
    // Settings, credentials and clients
    // -----------------------------------------------------------------------

    pub fn get_settings(&self) -> Result<SettingsView, AppError> {
        self.core.get_settings()
    }

    pub fn get_setting(&self, request: &GetSettingRequest) -> Result<SettingValue, AppError> {
        self.core.get_setting(request)
    }

    pub fn set_setting(&self, request: &SetSettingRequest) -> Result<OperationReceipt, AppError> {
        self.core.set_setting(request)
    }

    pub fn set_unified_dir(
        &self,
        request: &SetUnifiedDirRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_unified_dir(request)
    }

    pub fn set_active_profile(
        &self,
        request: &SetActiveProfileRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_active_profile(request)
    }

    pub fn set_auto_discover(
        &self,
        request: &SetAutoDiscoverRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_auto_discover(request)
    }

    pub fn set_skill_usage_auto_refresh(
        &self,
        request: &SetSkillUsageAutoRefreshRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_skill_usage_auto_refresh(request)
    }

    pub fn get_github_token_status(&self) -> CredentialMetadata {
        self.core.get_github_token_status()
    }

    pub fn set_github_token(
        &self,
        request: &SetGithubTokenRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_github_token(request)
    }

    pub fn discover_clients(
        &self,
        request: &DiscoverClientsRequest,
    ) -> Result<DiscoveryResult, AppError> {
        self.core.discover_clients(request)
    }

    pub fn add_client(&self, request: &AddClientRequest) -> Result<OperationReceipt, AppError> {
        self.core.add_client(request)
    }

    pub fn update_client(
        &self,
        request: &UpdateClientRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.update_client(request)
    }

    pub fn remove_client(
        &self,
        request: &RemoveClientRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_client(request)
    }

    // -----------------------------------------------------------------------
    // Rules and locale
    // -----------------------------------------------------------------------

    pub fn list_rules(&self) -> Result<RulesList, AppError> {
        self.core.list_rules()
    }

    pub fn read_rules(&self, request: &ReadRulesRequest) -> Result<RuleDocument, AppError> {
        self.core.read_rules(request)
    }

    pub fn write_rules(&self, request: &WriteRulesRequest) -> Result<OperationReceipt, AppError> {
        self.core.write_rules(request)
    }

    pub fn get_shared_rules(&self) -> Result<SharedRulesView, AppError> {
        self.core.get_shared_rules()
    }

    pub fn set_shared_rules(
        &self,
        request: &SetSharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_shared_rules(request)
    }

    pub fn apply_shared_rules(
        &self,
        request: &ApplySharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.apply_shared_rules(request)
    }

    pub fn toggle_shared_rules(
        &self,
        request: &ToggleSharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.toggle_shared_rules(request)
    }

    pub fn list_languages(&self) -> Result<LanguagesView, AppError> {
        self.core.list_languages()
    }

    pub fn set_language(&self, request: &SetLanguageRequest) -> Result<OperationReceipt, AppError> {
        self.core.set_language(request)
    }

    pub fn get_locale_bundle(
        &self,
        request: &GetLocaleBundleRequest,
    ) -> Result<LocaleBundle, AppError> {
        self.core.get_locale_bundle(request)
    }

    pub fn get_locale_template(
        &self,
        request: &GetLocaleTemplateRequest,
    ) -> Result<LocaleTemplate, AppError> {
        self.core.get_locale_template(request)
    }

    pub fn import_locale(
        &self,
        request: &ImportLocaleRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.import_locale(request)
    }

    // -----------------------------------------------------------------------
    // MCP
    // -----------------------------------------------------------------------

    pub fn get_mcp_workspace(&self, request: &WorkspaceRequest) -> Result<McpWorkspace, AppError> {
        self.core.get_mcp_workspace(request)
    }

    pub fn get_mcp_inventory(&self) -> Result<McpInventory, AppError> {
        self.core.get_mcp_inventory()
    }

    pub fn list_endpoints(&self) -> Result<EndpointList, AppError> {
        self.core.list_endpoints()
    }

    pub fn add_endpoint(
        &self,
        request: &UpsertEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.add_endpoint(request)
    }

    pub fn upsert_endpoint(
        &self,
        request: &UpsertEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.add_endpoint(request)
    }

    pub fn update_endpoint(
        &self,
        request: &UpdateEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.update_endpoint(request)
    }

    pub fn remove_endpoint(
        &self,
        request: &RemoveEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_endpoint(request)
    }

    pub fn attach_endpoints(&self, request: &AttachRequest) -> Result<AttachmentReceipt, AppError> {
        self.core.attach_endpoints(request)
    }

    pub fn fix_mcp(&self, request: &FixRequest) -> Result<OperationReceipt, AppError> {
        self.core.fix_mcp(request)
    }

    pub fn get_auth_secret_status(
        &self,
        request: &AuthStatusRequest,
    ) -> Result<AuthSecretStatus, AppError> {
        self.core.get_auth_secret_status(request)
    }

    pub fn set_endpoint_auth_secret(
        &self,
        request: &SetEndpointSecretRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_endpoint_auth_secret(request)
    }

    pub async fn test_endpoint(
        &self,
        request: &TestEndpointRequest,
        cancel: CancellationToken,
        timeout_ms: Option<u64>,
    ) -> Result<EndpointProbeResult, AppError> {
        self.core.test_endpoint(request, cancel, timeout_ms).await
    }

    pub async fn test_saved_endpoint(
        &self,
        key: &str,
        cancel: CancellationToken,
        timeout_ms: Option<u64>,
    ) -> Result<EndpointProbeResult, AppError> {
        self.core.test_saved_endpoint(key, cancel, timeout_ms).await
    }

    // -----------------------------------------------------------------------
    // DSH
    // -----------------------------------------------------------------------

    pub fn get_dsh_plugins(&self, request: &DshListRequest) -> Result<DshPluginsReport, AppError> {
        self.core.get_dsh_plugins(request)
    }

    pub async fn get_dsh_market(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
    ) -> Result<DshMarketResult, AppError> {
        self.core.get_dsh_market(request, cancel).await
    }

    pub async fn get_dsh_market_with_dry_run(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<DshMarketResult, AppError> {
        self.core
            .get_dsh_market_with_dry_run(request, cancel, dry_run)
            .await
    }

    pub async fn install_dsh_plugin(
        &self,
        request: &InstallDshRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        self.core.install_dsh_plugin(request, cancel).await
    }

    pub async fn uninstall_dsh_plugin(
        &self,
        request: &UninstallDshRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        self.core.uninstall_dsh_plugin(request, cancel).await
    }

    pub fn preview_delete_dsh_profile(
        &self,
        request: &ProfileRequest,
    ) -> Result<ProfileDeletePreview, AppError> {
        self.core.preview_delete_dsh_profile(request)
    }

    pub fn delete_dsh_profile(
        &self,
        request: &DeleteProfileRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.delete_dsh_profile(request)
    }

    // -----------------------------------------------------------------------
    // Skills and market
    // -----------------------------------------------------------------------

    pub fn list_skills(&self, request: &ListSkillsRequest) -> Result<SkillsView, AppError> {
        self.core.list_skills(request)
    }

    pub fn backup_skill(&self, request: &BackupSkillRequest) -> Result<OperationReceipt, AppError> {
        self.core.backup_skill(request)
    }

    pub fn fix_skill_links(
        &self,
        request: &FixSkillLinksRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.fix_skill_links(request)
    }

    pub fn uninstall_skill(
        &self,
        request: &UninstallSkillRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.uninstall_skill(request)
    }

    pub fn get_skill_market_sources(&self) -> Result<MarketSourcesView, AppError> {
        self.core.get_skill_market_sources()
    }

    pub fn get_skill_market_installed(&self) -> Result<SkillMarketInstalledView, AppError> {
        self.core.get_skill_market_installed()
    }

    pub async fn search_skill_market(
        &self,
        request: &SearchSkillMarketRequest,
        cancel: CancellationToken,
    ) -> Result<SkillMarketPage, AppError> {
        self.core.search_skill_market(request, cancel).await
    }

    pub async fn preview_market_install(
        &self,
        request: &PreviewMarketInstallRequest,
        cancel: CancellationToken,
    ) -> Result<SkillMarketPreview, AppError> {
        self.core.preview_market_install(request, cancel).await
    }

    pub async fn preview_market_install_with_dry_run(
        &self,
        request: &PreviewMarketInstallRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<SkillMarketPreview, AppError> {
        self.core
            .preview_market_install_with_dry_run(request, cancel, dry_run)
            .await
    }

    pub async fn check_market_updates(
        &self,
        request: &CheckMarketUpdatesRequest,
        cancel: CancellationToken,
    ) -> Result<SkillUpdateCheck, AppError> {
        self.core.check_market_updates(request, cancel).await
    }

    pub async fn check_market_updates_with_dry_run(
        &self,
        request: &CheckMarketUpdatesRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<SkillUpdateCheck, AppError> {
        self.core
            .check_market_updates_with_dry_run(request, cancel, dry_run)
            .await
    }

    pub async fn install_market_skill(
        &self,
        request: &InstallMarketSkillRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        self.core.install_market_skill(request, cancel).await
    }

    pub async fn upgrade_market_skill(
        &self,
        request: &UpgradeMarketSkillRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        self.core.upgrade_market_skill(request, cancel).await
    }

    pub fn set_market_source(
        &self,
        request: &SetMarketSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_market_source(request)
    }

    pub fn remove_market_source(
        &self,
        request: &RemoveMarketSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_market_source(request)
    }

    // -----------------------------------------------------------------------
    // Git sources
    // -----------------------------------------------------------------------

    pub async fn list_git_sources(&self) -> Result<GitSourcesView, AppError> {
        self.core.list_git_sources().await
    }

    pub async fn add_git_source(
        &self,
        request: &AddGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.add_git_source(request).await
    }

    pub async fn update_git_source(
        &self,
        request: &UpdateGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.update_git_source(request).await
    }

    pub fn remove_git_source(
        &self,
        request: &RemoveGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_git_source(request)
    }

    pub fn set_primary_git_source(
        &self,
        request: &SetPrimaryGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_primary_git_source(request)
    }

    pub async fn adopt_git_source(
        &self,
        request: &AdoptGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.adopt_git_source(request).await
    }

    pub async fn discover_git_source(
        &self,
        request: &DiscoverGitSourceRequest,
    ) -> Result<GitSourceDiscovery, AppError> {
        self.core.discover_git_source(request).await
    }

    pub async fn check_git_sources(
        &self,
        request: &CheckGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        self.core.check_git_sources(request).await
    }

    pub async fn pull_git_sources(
        &self,
        request: &PullGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        self.core.pull_git_sources(request).await
    }

    pub async fn commit_git_sources(
        &self,
        request: &CommitGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        self.core.commit_git_sources(request).await
    }

    pub async fn push_git_sources(
        &self,
        request: &PushGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        self.core.push_git_sources(request).await
    }

    pub async fn clone_git_source(
        &self,
        request: &CloneGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.clone_git_source(request).await
    }

    // -----------------------------------------------------------------------
    // AI configuration, model egress and tool confirmation
    // -----------------------------------------------------------------------

    pub fn get_ai_status(&self) -> Result<AiStatus, AppError> {
        self.core.ai_configs.status()
    }

    pub fn set_ai_config(&self, request: &SetAiConfigRequest) -> Result<AiStatus, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.core.ensure_writable()?;
            Some(self.core.try_lock()?)
        };
        self.core
            .ai_configs
            .apply_patch(&request.patch, request.dry_run)
    }

    pub fn set_ai_permissions(
        &self,
        request: &SetAiPermissionsRequest,
    ) -> Result<AiStatus, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.core.ensure_writable()?;
            Some(self.core.try_lock()?)
        };
        let resolved_tokens = request.added_read_roots.clone();
        let resolver = |token: &PathGrantToken| -> Result<PathBuf, AppError> {
            self.core
                .resolve_granted_path(token, PathScope::UserSelectedRoot, PathGrantMode::Directory)
                .map(|path| path.as_path().to_path_buf())
        };
        let status = self.core.ai_configs.set_permissions(request, &resolver)?;
        if !request.dry_run {
            let mut consumed = BTreeSet::new();
            for token in &resolved_tokens {
                if consumed.insert(token.clone()) {
                    self.core.path_grants.consume(token)?;
                }
            }
        }
        Ok(status)
    }

    pub fn get_ai_prefs(&self) -> Result<AiPrefs, AppError> {
        self.core.ai_prefs.load_view()
    }

    pub fn save_ai_prefs(
        &self,
        request: &SaveAiPrefsRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.core.ensure_writable()?;
            Some(self.core.try_lock()?)
        };
        let mut receipt = self
            .core
            .ai_prefs
            .save(request.prefs.clone(), request.dry_run)?;
        if !request.dry_run {
            self.core.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn reset_ai_prefs(
        &self,
        request: &ResetAiPrefsRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.core.ensure_writable()?;
            Some(self.core.try_lock()?)
        };
        let mut receipt = self.core.ai_prefs.reset(request.dry_run)?;
        if !request.dry_run {
            self.core.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn clear_ai_history(
        &self,
        request: &ClearAiHistoryRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.core.ensure_writable()?;
            Some(self.core.try_lock()?)
        };
        let mut receipt = self.core.ai_prefs.clear_history(request.dry_run)?;
        if !request.dry_run {
            self.core.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn list_ai_images(&self) -> Result<AiImagesView, AppError> {
        self.core.ai_prefs.list_images()
    }

    pub fn get_ai_tools(&self) -> AiToolsView {
        ToolRegistry::tools_view()
    }

    pub async fn get_ai_inventory(&self) -> Result<AdvisorInventory, AppError> {
        self.host.collect_inventory().await
    }

    pub fn prepare_model_command(
        &self,
        command: ModelCommand,
        consent_id: Option<&str>,
    ) -> Result<AiRemoteOutcome, AppError> {
        self.gate.prepare_model_command(command, consent_id)
    }

    pub async fn prepare_model_command_with_context(
        &self,
        command: ModelCommand,
        consent_id: Option<&str>,
    ) -> Result<AiRemoteOutcome, AppError> {
        self.gate
            .prepare_model_command_with_context(command, consent_id)
            .await
    }

    pub async fn send_ai_message(
        &self,
        request: SendAiMessageRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::SendMessage(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn ai_advise(&self, request: AiRunRequest) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::Advise(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn ai_organize(&self, request: AiRunRequest) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::Organize(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn ai_feedback(
        &self,
        request: AiFeedbackRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::Feedback(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn list_ai_models(
        &self,
        request: GetAiModelsRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::ListModels(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn test_ai_connection(
        &self,
        request: AiTestRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::TestConnection(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn probe_ai_model(
        &self,
        request: AiModelProbeRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::ProbeModel(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn get_ai_model_spec(
        &self,
        request: GetAiModelSpecRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        let consent_id = request.consent_id.clone();
        self.prepare_model_command_with_context(
            ModelCommand::ModelSpec(request),
            consent_id.as_deref(),
        )
        .await
    }

    pub async fn confirm_ai_egress(
        &self,
        request: ConfirmAiEgressRequest,
    ) -> Result<AiRemoteOutcome, AppError> {
        if !request.dry_run {
            self.core.ensure_writable()?;
        }
        self.gate.confirm_ai_egress(request).await
    }

    pub async fn confirm_ai_egress_for(
        &self,
        request: ConfirmAiEgressRequest,
        caller: &CallerContext,
    ) -> Result<AiRemoteOutcome, AppError> {
        if !request.dry_run {
            self.core.ensure_writable()?;
        }
        self.gate.confirm_ai_egress_for(request, Some(caller)).await
    }

    pub fn propose_ai_tool(
        &self,
        tool: &str,
        arguments: BTreeMap<String, Value>,
        caller: &CallerContext,
    ) -> Result<AiPendingTool, AppError> {
        let spec = ToolRegistry::get(tool).ok_or_else(|| blocked("unknown AI tool is denied"))?;
        self.gate.propose_tool(
            tool,
            arguments,
            caller,
            None,
            Some(spec.summary.to_string()),
            None,
        )
    }

    pub fn propose_ai_tool_with_options(
        &self,
        tool: &str,
        arguments: BTreeMap<String, Value>,
        caller: &CallerContext,
        options: sms_ai::ToolProposalOptions,
    ) -> Result<AiPendingTool, AppError> {
        self.gate
            .propose_tool_with_options(tool, arguments, caller, options)
    }

    pub fn confirm_ai_tool(
        &self,
        request: ConfirmAiToolRequest,
        caller: &CallerContext,
    ) -> Result<ToolRunAccepted, AppError> {
        if caller.session_id.trim().is_empty() {
            return Err(invalid("AI tool confirmation requires a session id"));
        }
        if !request.dry_run {
            let preview = self
                .gate
                .confirmations()
                .preview(&request.confirmation_id, caller)?;
            if ToolRegistry::get(&preview.tool).is_some_and(|spec| spec.requires_modifications) {
                self.core.ensure_writable()?;
            }
        }
        let confirmed = self.gate.confirm_tool(&request, caller)?;
        if confirmed.dry_run {
            return Ok(ToolRunAccepted {
                dry_run: true,
                job_id: None,
            });
        }
        let job = self.jobs.create(format!("ai_tool:{}", confirmed.tool));
        let job_key = job.as_str().to_string();
        let run = AiToolRun {
            args: confirmed.arguments.clone(),
            at: self.core.clock.now(),
            confirmed: true,
            result: None,
            tool: confirmed.tool.clone(),
        };
        self.ai_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                job_key.clone(),
                OwnedAiToolRun {
                    owner: caller.clone(),
                    status: AiToolRunStatus {
                        job_id: job_key.clone(),
                        run: Some(run),
                        state: AiToolRunState::Queued,
                    },
                },
            );
        self.spawn_ai_tool_job(job, confirmed);
        Ok(ToolRunAccepted {
            dry_run: false,
            job_id: Some(job_key),
        })
    }

    pub fn get_ai_tool_run(
        &self,
        request: &GetAiToolRunRequest,
        caller: &CallerContext,
    ) -> Result<AiToolRunStatus, AppError> {
        let guard = self
            .ai_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(entry) = guard.get(request.job_id.trim()) else {
            return Err(blocked("AI tool run is unavailable"));
        };
        if entry.owner != *caller {
            return Err(blocked("AI tool run is unavailable"));
        }
        Ok(entry.status.clone())
    }

    pub async fn wait_ai_tool_run(
        &self,
        request: &GetAiToolRunRequest,
        caller: &CallerContext,
        timeout: Duration,
    ) -> Result<AiToolRunStatus, AppError> {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.get_ai_tool_run(request, caller)?;
            if is_terminal_ai_tool_state(status.state) || Instant::now() >= deadline {
                return Ok(status);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub fn cancel_job(&self, request: &CancelJobRequest) -> Result<bool, AppError> {
        let job_id = JobId::new(request.job_id.clone());
        let cancelled = self.jobs.cancel(&job_id);
        if cancelled {
            if let Some(entry) = self
                .ai_runs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(&request.job_id)
            {
                if !is_terminal_ai_tool_state(entry.status.state) {
                    entry.status.state = AiToolRunState::Cancelled;
                }
            }
        }
        Ok(cancelled)
    }

    pub fn get_ai_stream(&self, request: &GetAiStreamRequest) -> Result<AiStreamChunk, AppError> {
        self.gate.read_stream(request.offset)
    }

    pub fn read_ai_stream(&self, request: &ReadAiStreamRequest) -> Result<AiStreamChunk, AppError> {
        self.gate.read_stream(request.offset)
    }

    // -----------------------------------------------------------------------
    // Additional typed use cases shared by Tauri and CLI
    // -----------------------------------------------------------------------

    pub fn add_ai_turn_extra(
        &self,
        request: &AiTurnExtraRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.add_ai_turn_extra(request)
    }

    pub fn ai_vote(&self, request: &AiVoteRequest) -> Result<OperationReceipt, AppError> {
        self.core.ai_vote(request)
    }

    pub fn get_ai_images(&self) -> Result<AiImagesView, AppError> {
        self.core.list_ai_images()
    }

    pub fn audit_shared_rules(&self) -> Result<SharedRulesAudit, AppError> {
        self.core.audit_shared_rules()
    }

    pub fn list_tool_paths(&self) -> Result<ToolPathsView, AppError> {
        self.core.list_tool_paths()
    }

    pub fn set_tool_path(
        &self,
        request: &SetToolPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_tool_path(request)
    }

    pub fn reset_tool_path(
        &self,
        request: &ResetToolPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.reset_tool_path(request)
    }

    pub fn set_client_disabled(
        &self,
        request: &SetClientDisabledRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_client_disabled(request)
    }

    pub fn set_client_path(
        &self,
        request: &SetClientPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.set_client_path(request)
    }

    pub fn reset_client_path(
        &self,
        request: &ResetClientPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.reset_client_path(request)
    }

    pub fn list_mcp_inventory(&self) -> Result<McpInventory, AppError> {
        self.core.get_mcp_inventory()
    }

    pub async fn get_mcp_market(
        &self,
        request: &McpMarketRequest,
    ) -> Result<McpMarketPage, AppError> {
        self.core.get_mcp_market(request).await
    }

    pub async fn get_mcp_market_with_dry_run(
        &self,
        request: &McpMarketRequest,
        dry_run: bool,
    ) -> Result<McpMarketPage, AppError> {
        self.core
            .get_mcp_market_with_dry_run(request, dry_run)
            .await
    }

    pub async fn mcp_market_install(
        &self,
        request: &McpMarketInstallRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.mcp_market_install(request).await
    }

    pub fn remove_mcp_entry(
        &self,
        request: &RemoveMcpEntryRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_mcp_entry(request)
    }

    pub fn remove_mcp_class(
        &self,
        request: &RemoveMcpClassRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_mcp_class(request)
    }

    pub fn remove_legacy_mcp(
        &self,
        request: &RemoveLegacyMcpRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.remove_legacy_mcp(request)
    }

    pub fn cleanup_config(
        &self,
        request: &CleanupConfigRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.cleanup_config(request)
    }

    pub async fn probe_endpoints(
        &self,
        request: &ProbeRequest,
    ) -> Result<EndpointProbeSummary, AppError> {
        self.core.probe_endpoints(request).await
    }

    pub fn ignore_change(
        &self,
        request: &IgnoreChangeRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.ignore_change(request)
    }

    pub fn unignore_change(
        &self,
        request: &IgnoreChangeRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.unignore_change(request)
    }

    pub fn list_ignored(&self) -> Result<IgnoredChangesView, AppError> {
        self.core.list_ignored()
    }

    pub fn prune_ignored(
        &self,
        request: &PruneIgnoredRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.prune_ignored(request)
    }

    pub fn record_click_events(
        &self,
        request: &RecordClickEventsRequest,
    ) -> Result<ClickLogReceipt, AppError> {
        self.core.record_click_events(request)
    }

    pub fn get_click_log_summary(&self) -> Result<ClickLogSummary, AppError> {
        self.core.get_click_log_summary()
    }

    pub fn toggle_skill(&self, request: &ToggleSkillRequest) -> Result<OperationReceipt, AppError> {
        self.core.toggle_skill(request)
    }

    pub fn migrate_skill_links(
        &self,
        request: &MigrateSkillLinksRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.migrate_skill_links(request)
    }

    pub fn preview_fix_skill_links(
        &self,
        request: &PreviewFixSkillLinksRequest,
    ) -> Result<SkillFixPreview, AppError> {
        self.core.preview_fix_skill_links(request)
    }

    pub fn export_skill(&self, request: &ExportSkillRequest) -> Result<OperationReceipt, AppError> {
        self.core.export_skill(request)
    }

    pub fn rename_skill(&self, request: &RenameSkillRequest) -> Result<OperationReceipt, AppError> {
        self.core.rename_skill(request)
    }

    pub fn delete_skill(&self, request: &DeleteSkillRequest) -> Result<OperationReceipt, AppError> {
        self.core.delete_skill(request)
    }

    pub fn list_skill_backups(
        &self,
        request: &ListSkillBackupsRequest,
    ) -> Result<SkillBackupList, AppError> {
        self.core.list_skill_backups(request)
    }

    pub fn restore_skill_backup(
        &self,
        request: &RestoreSkillBackupRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.restore_skill_backup(request)
    }

    pub fn rollback_skill(
        &self,
        request: &RollbackSkillRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.core.rollback_skill(request)
    }

    pub fn prune_skill_backups(
        &self,
        request: &PruneSkillBackupsRequest,
    ) -> Result<SkillBackupMaintenance, AppError> {
        self.core.prune_skill_backups(request)
    }

    pub fn get_skill_backup_stats(&self) -> Result<SkillBackupStats, AppError> {
        self.core.get_skill_backup_stats()
    }

    pub fn prune_skill_lock(
        &self,
        request: &PruneSkillLockRequest,
    ) -> Result<SkillLockPruneResult, AppError> {
        self.core.prune_skill_lock(request)
    }

    pub fn merge_skills(&self, request: &MergeSkillsRequest) -> Result<OperationReceipt, AppError> {
        self.core.merge_skills(request)
    }

    pub fn get_merge_advice(&self) -> Result<MergeAdvice, AppError> {
        self.core.get_merge_advice()
    }

    pub fn get_skill_insight(
        &self,
        request: &SkillInsightRequest,
    ) -> Result<SkillInsightReport, AppError> {
        self.core.get_skill_insight(request)
    }

    pub fn get_skill_provenance(&self) -> Result<SkillProvenance, AppError> {
        self.core.get_skill_provenance()
    }

    pub async fn get_market_featured(&self) -> Result<SkillMarketPage, AppError> {
        self.core.get_market_featured().await
    }

    pub async fn get_market_featured_with_dry_run(
        &self,
        dry_run: bool,
    ) -> Result<SkillMarketPage, AppError> {
        self.core.get_market_featured_with_dry_run(dry_run).await
    }

    fn spawn_ai_tool_job(&self, job_id: JobId, confirmed: ConfirmedTool) {
        let services = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                services.run_ai_tool_job(job_id, confirmed).await;
            });
            return;
        }
        std::thread::spawn(move || {
            match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => {
                    runtime.block_on(services.run_ai_tool_job(job_id, confirmed));
                }
                Err(error) => {
                    let message = format!("cannot start AI tool job runtime: {error}");
                    services.complete_ai_tool_run(
                        job_id.as_str(),
                        AiToolRunState::Failed,
                        Some(AiToolRunResult {
                            egress_receipt: None,
                            ok: false,
                            pending: None,
                            preview: Some(false),
                            receipt: None,
                            results: Vec::new(),
                            summary: Some(message.clone()),
                        }),
                    );
                    let _ = services.jobs.append_event(&job_id, "error", message);
                    let _ = services.jobs.finish(&job_id, JobStatus::Failed);
                }
            }
        });
    }

    async fn run_ai_tool_job(&self, job_id: JobId, confirmed: ConfirmedTool) {
        if self.jobs.start(&job_id).is_err() {
            self.complete_ai_tool_run(job_id.as_str(), AiToolRunState::Cancelled, None);
            return;
        }
        self.set_ai_tool_state(job_id.as_str(), AiToolRunState::Running);
        let token = self.jobs.cancel_token(&job_id).unwrap_or_default();
        let _ = self
            .jobs
            .append_event(&job_id, "started", confirmed.tool.clone());
        let outcome = self
            .host
            .execute_confirmed_outcome(confirmed.clone(), token.clone())
            .await;

        let was_cancelled = token.is_cancelled()
            || matches!(
                self.jobs.get(&job_id).map(|record| record.status),
                Some(JobStatus::Cancelled)
            );
        if was_cancelled {
            let result = AiToolRunResult {
                egress_receipt: outcome.egress_receipt,
                ok: false,
                pending: None,
                preview: Some(false),
                receipt: None,
                results: Vec::new(),
                summary: Some("AI tool execution cancelled".to_string()),
            };
            self.complete_ai_tool_run(job_id.as_str(), AiToolRunState::Cancelled, Some(result));
            let _ = self.jobs.append_event(&job_id, "cancelled", confirmed.tool);
            let _ = self.jobs.finish(&job_id, JobStatus::Cancelled);
            return;
        }

        match outcome.result {
            Ok(result) => {
                let state = if result.ok {
                    AiToolRunState::Succeeded
                } else {
                    AiToolRunState::Failed
                };
                let summary = result.error.as_ref().map(|error| error.message.clone());
                let run_result = AiToolRunResult {
                    egress_receipt: outcome.egress_receipt,
                    ok: result.ok,
                    pending: None,
                    preview: Some(false),
                    receipt: result.receipt,
                    results: vec![result.output],
                    summary: summary.clone(),
                };
                self.complete_ai_tool_run(job_id.as_str(), state, Some(run_result));
                let _ = self.jobs.append_event(
                    &job_id,
                    if result.ok { "finished" } else { "failed" },
                    summary.unwrap_or_else(|| confirmed.tool.clone()),
                );
                let _ = self.jobs.finish(
                    &job_id,
                    if result.ok {
                        JobStatus::Succeeded
                    } else {
                        JobStatus::Failed
                    },
                );
            }
            Err(error) => {
                let state = if error.code == ErrorCode::BlockedPolicy {
                    AiToolRunState::Blocked
                } else {
                    AiToolRunState::Failed
                };
                let run_result = AiToolRunResult {
                    egress_receipt: outcome.egress_receipt,
                    ok: false,
                    pending: None,
                    preview: Some(false),
                    receipt: None,
                    results: Vec::new(),
                    summary: Some(error.message.clone()),
                };
                self.complete_ai_tool_run(job_id.as_str(), state, Some(run_result));
                let _ = self.jobs.append_event(&job_id, "failed", error.message);
                let _ = self.jobs.finish(&job_id, JobStatus::Failed);
            }
        }
    }

    fn set_ai_tool_state(&self, job_id: &str, state: AiToolRunState) {
        if let Some(entry) = self
            .ai_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(job_id)
        {
            if entry.status.state != AiToolRunState::Cancelled {
                entry.status.state = state;
            }
        }
    }

    fn complete_ai_tool_run(
        &self,
        job_id: &str,
        state: AiToolRunState,
        result: Option<AiToolRunResult>,
    ) {
        if let Some(entry) = self
            .ai_runs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(job_id)
        {
            if entry.status.state == AiToolRunState::Cancelled && state != AiToolRunState::Cancelled
            {
                return;
            }
            entry.status.state = state;
            if let Some(run) = entry.status.run.as_mut() {
                if result.is_some() {
                    run.result = result;
                }
            }
        }
    }
}

fn is_terminal_ai_tool_state(state: AiToolRunState) -> bool {
    matches!(
        state,
        AiToolRunState::Succeeded
            | AiToolRunState::Failed
            | AiToolRunState::Cancelled
            | AiToolRunState::Expired
            | AiToolRunState::Blocked
    )
}

impl ServiceCore {
    // -----------------------------------------------------------------------
    // Cleanup
    // -----------------------------------------------------------------------

    pub fn cleanup_preview(
        &self,
        request: &PreviewRequest,
        cancel: &CancellationToken,
    ) -> Result<CleanupPreview, AppError> {
        self.cleanup.preview(request, cancel)
    }

    pub fn cleanup_apply(
        &self,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        self.cleanup.apply(request, cancel)
    }

    pub fn cleanup_set_snooze(
        &self,
        request: &SetSnoozeRequest,
    ) -> Result<CleanupStateReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        self.cleanup.set_snooze(request)
    }

    pub fn scan_skill_usage(
        &self,
        request: &SkillUsageRequest,
        cancel: &CancellationToken,
    ) -> Result<UsageReport, AppError> {
        let paths = UsagePaths::from_app_paths(&self.paths);
        let options = UsageScanOptions {
            since: request.since.clone(),
            limit_files: None,
            now: Some(self.clock.now()),
        };
        sms_skills::usage::scan_usage_with_options(&paths, &options, cancel, None)
    }

    // -----------------------------------------------------------------------
    // Data recovery and config portability
    // -----------------------------------------------------------------------

    pub fn data_recovery_overview(&self) -> Result<DataRecoveryOverview, AppError> {
        let icloud = self.cloud.status();
        let mut config_entries = Vec::new();
        for (_, entries) in self.config_backup_store.list_all()? {
            config_entries.extend(entries);
        }
        config_entries.sort_by(|left, right| {
            right
                .mtime
                .cmp(&left.mtime)
                .then_with(|| left.backup_id.cmp(&right.backup_id))
        });
        let config_backups =
            sms_data::backup_catalog::config_backup_source_entries(&config_entries);
        let skill_backups = self.skill_backup_store.upgrade_backup_entries()?;
        let skill_workspace_backups = self.skill_backup_store.workspace_backup_entries()?;
        let skill_workspace_trash = self.skill_backup_store.workspace_trash_entries()?;
        let dsh_backups = self.dsh_backup.list_backups()?;
        let operations = self
            .journal
            .list(None, DEFAULT_JOB_LIMIT)
            .unwrap_or_else(|_| OperationPage {
                has_more: false,
                items: Vec::new(),
                next_cursor: None,
            });

        let icloud_dir = icloud.available.then(|| PathBuf::from(&icloud.backup_dir));
        let mut catalog = BackupCatalog::new(&self.paths, icloud_dir.as_deref());
        let external_sources: Vec<Arc<dyn BackupSource>> = vec![
            Arc::new(self.dsh_backup.clone()),
            Arc::new(self.skill_backup_store.clone()),
        ];
        catalog.merge_sources(&external_sources);
        let mut by_id: BTreeMap<String, BackupSourceDescriptor> = catalog
            .into_sources()
            .into_iter()
            .map(|descriptor| (descriptor.id.clone(), descriptor))
            .collect();
        let mut sources = Vec::with_capacity(sms_data::backup_catalog::ALL_SOURCE_IDS.len());
        for id in sms_data::backup_catalog::ALL_SOURCE_IDS {
            if let Some(descriptor) = by_id.remove(id) {
                sources.push(descriptor);
            } else {
                sources.push(fallback_source_descriptor(
                    id,
                    &self.paths,
                    &icloud,
                    &skill_backups,
                    &skill_workspace_backups,
                    &skill_workspace_trash,
                ));
            }
        }
        Ok(DataRecoveryOverview {
            config_backups,
            dsh_backups,
            generated_at: self.clock.now(),
            icloud,
            operations,
            skill_backups,
            skill_workspace_backups,
            skill_workspace_trash,
            sources,
        })
    }

    fn restorer_for(&self, source_kind: BackupSourceKind) -> &dyn BackupRestorer {
        match source_kind {
            BackupSourceKind::DshProfile => &self.dsh_backup,
            BackupSourceKind::SkillBackup | BackupSourceKind::SkillWorkspace => {
                &self.skill_backup_store
            }
            BackupSourceKind::ConfigBackup => &self.config_backup_store,
            BackupSourceKind::ICloud => &self.icloud_backup_store,
        }
    }

    pub fn restore_backup(
        &self,
        request: &RestoreBackupRequest,
    ) -> Result<RestoreReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let restorer = self.restorer_for(request.source_kind);
        let plan = restorer.plan_restore(request)?;
        let files = restorer.expand_restore(&plan)?;
        restorer.validate_restore(&plan, &files)?;
        let mut receipt = self
            .restore_executor
            .restore(&plan, &files, request.dry_run)?;
        if !request.dry_run {
            self.record_receipt(&mut receipt.receipt)?;
        }
        Ok(receipt)
    }

    pub fn restore_config_backup(
        &self,
        request: &RestoreConfigBackupRequest,
    ) -> Result<RestoreReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let backup =
            self.resolve_granted_path(&request.path, PathScope::BackupDir, PathGrantMode::File)?;
        let backup_id = backup
            .as_path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| invalid("selected configuration backup has no file name"))?
            .to_string();
        let (plan, files) =
            external_config_restore(&self.paths, &request.client, backup.as_path(), &backup_id)?;
        let mut receipt = self
            .restore_executor
            .restore(&plan, &files, request.dry_run)?;
        if !request.dry_run {
            self.record_receipt(&mut receipt.receipt)?;
            self.path_grants.consume(&request.path)?;
        }
        Ok(receipt)
    }

    pub fn list_config_backups(
        &self,
        request: &ListConfigBackupsRequest,
    ) -> Result<ConfigBackupList, AppError> {
        self.config_backup_store.list_for_client(&request.client)
    }

    pub fn get_icloud_status(&self) -> ICloudBackupStatus {
        self.cloud.status()
    }

    pub fn prune_icloud_backups(
        &self,
        request: &PruneICloudBackupsRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let result = self.cloud.prune(request)?;
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if result.removed > 0 {
            ReceiptStatus::Succeeded
        } else {
            ReceiptStatus::Unchanged
        };
        let mut receipt = make_receipt(
            "prune_icloud_backups",
            result.paths.clone(),
            status,
            result.removed > 0,
            None,
            Sensitivity::Secret,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn import_legacy_backup_key(
        &self,
        request: &LegacyBackupKeyImportRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut receipt = self.cloud.import_legacy_backup_key(request)?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn create_backup(
        &self,
        request: &CreateBackupRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        match request.scope {
            BackupScope::ICloud => {
                let result = self.cloud.create_backup(request.dry_run)?;
                let record = if !request.dry_run {
                    backup_file_record(Path::new(&result.path), true).ok()
                } else {
                    None
                };
                let status = if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Succeeded
                };
                let mut receipt = make_receipt(
                    "create_backup",
                    vec![result.path.clone()],
                    status,
                    !request.dry_run,
                    record,
                    Sensitivity::Secret,
                    None,
                    self.clock.now(),
                );
                receipt.items[0].recovery = Some(RecoveryHint {
                    clients: Vec::new(),
                    kind: RecoveryKind::RestoreBackup,
                    message: Some(result.message),
                    path: Some(result.path),
                    skill: None,
                });
                if !request.dry_run {
                    self.record_receipt(&mut receipt)?;
                }
                Ok(receipt)
            }
            BackupScope::ConfigBackups => {
                let targets = self.config_backup_store.client_targets()?;
                if targets.is_empty() {
                    let mut receipt = make_receipt(
                        "create_backup",
                        Vec::new(),
                        if request.dry_run {
                            ReceiptStatus::Planned
                        } else {
                            ReceiptStatus::Unchanged
                        },
                        false,
                        None,
                        Sensitivity::Secret,
                        None,
                        self.clock.now(),
                    );
                    if !request.dry_run {
                        self.record_receipt(&mut receipt)?;
                    }
                    return Ok(receipt);
                }
                let service = ConfigBackupService::new(self.paths.transaction_log_dir());
                let mut items = Vec::new();
                let mut changed = Vec::new();
                for target in &targets {
                    if request.dry_run {
                        items.push(OperationTargetReceipt {
                            backup: None,
                            changed: false,
                            error: None,
                            recovery: None,
                            status: ReceiptStatus::Planned,
                            target: path_string(&target.path),
                            verification: VerificationState::Planned,
                        });
                    } else {
                        let entry = service.create_backup(&target.path, target.format)?;
                        changed.push(entry.path.clone());
                        items.push(OperationTargetReceipt {
                            backup: backup_file_record(Path::new(&entry.path), true).ok(),
                            changed: true,
                            error: None,
                            recovery: Some(RecoveryHint {
                                clients: vec![target.client.clone()],
                                kind: RecoveryKind::RestoreBackup,
                                message: Some("可通过 config_backup 恢复此配置".to_string()),
                                path: Some(entry.path.clone()),
                                skill: None,
                            }),
                            status: ReceiptStatus::Succeeded,
                            target: entry.path,
                            verification: VerificationState::Verified,
                        });
                    }
                }
                let status = if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Succeeded
                };
                let mut receipt = OperationReceipt {
                    action: "create_backup".to_string(),
                    backup: items.first().and_then(|item| item.backup.clone()),
                    changed,
                    id: uuid::Uuid::new_v4().to_string(),
                    items,
                    occurred_at: self.clock.now(),
                    recovery: None,
                    sensitivity: Sensitivity::Secret,
                    status,
                    targets: targets
                        .iter()
                        .map(|target| path_string(&target.path))
                        .collect(),
                    verification: verification_for(status),
                };
                if !request.dry_run {
                    self.record_receipt(&mut receipt)?;
                }
                Ok(receipt)
            }
            BackupScope::SkillBackups | BackupScope::SkillWorkspace | BackupScope::DshProfile => {
                Err(invalid(
                    "use the domain-specific skill or DSH backup action for this scope",
                ))
            }
        }
    }

    pub fn list_operations(
        &self,
        request: &ListOperationsRequest,
    ) -> Result<OperationPage, AppError> {
        let limit = if request.limit == 0 {
            DEFAULT_JOB_LIMIT
        } else {
            request.limit as usize
        };
        self.journal.list(request.cursor.as_deref(), limit)
    }

    pub fn export_config(
        &self,
        request: &ExportConfigRequest,
    ) -> Result<ConfigExportOutcome, AppError> {
        self.export_config_with_discovered(request, true)
    }

    pub fn export_config_with_discovered(
        &self,
        request: &ExportConfigRequest,
        include_discovered: bool,
    ) -> Result<ConfigExportOutcome, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let discovered = if include_discovered {
            Some(sms_config::load_discovered(&self.paths)?)
        } else {
            None
        };
        let resolved = self
            .config_porter
            .resolve_export_target(&request.target, |token| {
                self.resolve_granted_file_for_write(token, PathScope::UserSelectedRoot)
                    .map(|path| path.as_path().to_path_buf())
            })?;
        self.validate_export_destination(&request.target, &resolved)?;
        let outcome = self.config_porter.export_config(
            &request.target,
            &config,
            discovered.as_deref(),
            include_discovered,
            request.dry_run,
            |_| Ok(resolved.clone()),
        )?;
        if !request.dry_run {
            if let ExportConfigTarget::Path(token) = &request.target {
                self.path_grants.consume(token)?;
            }
        }
        Ok(outcome)
    }

    fn validate_export_destination(
        &self,
        target: &ExportConfigTarget,
        path: &Path,
    ) -> Result<(), AppError> {
        let root = match target {
            ExportConfigTarget::Path(_) => path
                .parent()
                .ok_or_else(|| invalid("export target has no parent directory"))?
                .to_path_buf(),
            ExportConfigTarget::ICloud => self.paths.user_home().to_path_buf(),
        };
        let policy = PathPolicy::new(AllowedRoots::new([root]), SymlinkPolicy::RejectSymlink);
        if path.exists() {
            policy.validate_existing(path)?;
        } else {
            policy.validate(path)?;
        }
        Ok(())
    }

    pub fn import_config(
        &self,
        request: &ImportConfigRequest,
    ) -> Result<ConfigImportOutcome, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let resolved = self
            .config_porter
            .resolve_import_source(&request.source, |token| {
                self.resolve_granted_path(token, PathScope::UserSelectedRoot, PathGrantMode::File)
                    .map(|path| path.as_path().to_path_buf())
            })?;
        let root = match &request.source {
            ImportConfigSource::Path(_) => resolved
                .parent()
                .ok_or_else(|| invalid("import source has no parent directory"))?
                .to_path_buf(),
            ImportConfigSource::ICloud => self.paths.user_home().to_path_buf(),
        };
        let policy = PathPolicy::new(AllowedRoots::new([root]), SymlinkPolicy::RejectSymlink);
        policy.validate_existing(&resolved)?;
        let outcome = self
            .config_porter
            .import_config(&request.source, request.dry_run, |_| Ok(resolved.clone()))?;
        // Re-load through sms-config so trunk, overlay and discovered files are
        // proven parseable after the canonical import path.
        let _ = self.config_store.load()?;
        if !request.dry_run {
            if let ImportConfigSource::Path(token) = &request.source {
                self.path_grants.consume(token)?;
            }
        }
        Ok(outcome)
    }

    // -----------------------------------------------------------------------
    // WebDAV
    // -----------------------------------------------------------------------

    pub fn get_webdav_status(&self) -> Result<WebdavStatus, AppError> {
        self.webdav.status()
    }

    pub fn set_webdav_url(&self, request: &SetWebdavUrlRequest) -> Result<WebdavStatus, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let status = self.webdav.set_url(request)?;
        if !request.dry_run {
            let mut receipt = make_receipt(
                "set_webdav_url",
                vec![path_string(&self.paths.webdav_config_path())],
                ReceiptStatus::Succeeded,
                true,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut receipt)?;
        }
        Ok(status)
    }

    pub fn set_webdav_credential(
        &self,
        request: &SetWebdavCredentialRequest,
    ) -> Result<WebdavStatus, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let status = self.webdav.set_credential(request)?;
        if !request.dry_run {
            let mut receipt = make_receipt(
                "set_webdav_credential",
                vec![path_string(&self.paths.webdav_credential_path())],
                ReceiptStatus::Succeeded,
                true,
                None,
                Sensitivity::Secret,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut receipt)?;
        }
        Ok(status)
    }

    pub async fn sync_webdav(
        &self,
        request: &SyncWebdavRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut receipt = self.webdav.sync(request).await?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // Settings, credentials and discovery
    // -----------------------------------------------------------------------

    pub fn get_settings(&self) -> Result<SettingsView, AppError> {
        let config = self.load_config()?;
        let unified = resolve_unified_dir_from_config(&self.paths, &config)?;
        let active_profile = config
            .get("active_profile")
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        let settings = config.get("settings").and_then(Value::as_object);
        let auto_discover = config_bool(config.get("auto_discover")).unwrap_or(false);
        let patrol = config.get("patrol").and_then(Value::as_object);
        let patrol_enabled = settings
            .and_then(|value| value.get("patrol_enabled"))
            .and_then(Value::as_bool)
            .or_else(|| config.get("patrol_enabled").and_then(Value::as_bool))
            .or_else(|| {
                patrol
                    .and_then(|value| value.get("enabled"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let patrol_interval_minutes = settings
            .and_then(|value| value.get("patrol_interval_minutes"))
            .and_then(Value::as_u64)
            .or_else(|| {
                config
                    .get("patrol_interval_minutes")
                    .and_then(Value::as_u64)
            })
            .or_else(|| {
                patrol
                    .and_then(|value| value.get("interval_minutes"))
                    .and_then(Value::as_u64)
            })
            .unwrap_or(15) as u32;
        let skill_usage_auto_refresh = settings
            .and_then(|value| value.get("skill_usage_auto_refresh"))
            .and_then(Value::as_bool)
            .or_else(|| {
                config
                    .get("skill_usage_auto_refresh")
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let tool_paths = parse_tool_paths(
            settings
                .and_then(|value| value.get("tool_paths"))
                .or_else(|| config.get("tool_paths")),
        );
        Ok(SettingsView {
            active_profile,
            auto_discover,
            github_token: self.get_github_token_status(),
            language: sms_config::locale::read_setting(&config).to_string(),
            patrol_enabled,
            patrol_interval_minutes,
            skill_usage_auto_refresh,
            tool_paths,
            unified_skills_dir: path_string(&unified),
        })
    }

    pub fn get_setting(&self, request: &GetSettingRequest) -> Result<SettingValue, AppError> {
        let settings = self.get_settings()?;
        let key = request.key.trim();
        let value = match key {
            "active_profile" => Value::String(settings.active_profile),
            "auto_discover" => Value::Bool(settings.auto_discover),
            "language" => Value::String(settings.language),
            "patrol_enabled" => Value::Bool(settings.patrol_enabled),
            "patrol_interval_minutes" => Value::from(settings.patrol_interval_minutes),
            "skill_usage_auto_refresh" => Value::Bool(settings.skill_usage_auto_refresh),
            "unified_skills_dir" => Value::String(settings.unified_skills_dir),
            _ => {
                let config = self.load_config()?;
                config
                    .get("settings")
                    .and_then(|values| values.get(key))
                    .cloned()
                    .ok_or_else(|| invalid(format!("unknown setting: {key}")))?
            }
        };
        Ok(SettingValue {
            key: key.to_string(),
            value,
        })
    }

    pub fn set_setting(&self, request: &SetSettingRequest) -> Result<OperationReceipt, AppError> {
        validate_setting_key(&request.key)?;
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write = self
            .config_store
            .set_setting(&request.key, &request.value, request.dry_run)?;
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = make_receipt(
            "set_setting",
            vec![path_string(&write.path)],
            status,
            !request.dry_run,
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn set_unified_dir(
        &self,
        request: &SetUnifiedDirRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let directory = self.resolve_granted_path(
            &request.path,
            PathScope::UserSelectedRoot,
            PathGrantMode::Directory,
        )?;
        let write = self
            .config_store
            .set_unified_dir(&path_string(directory.as_path()), request.dry_run)?;
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if write.status == "unchanged" {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = make_receipt(
            "set_unified_dir",
            vec![path_string(&write.path)],
            status,
            matches!(status, ReceiptStatus::Succeeded),
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            self.path_grants.consume(&request.path)?;
        }
        Ok(receipt)
    }

    pub fn set_active_profile(
        &self,
        request: &SetActiveProfileRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write = self
            .config_store
            .set_active_profile(&request.profile, request.dry_run)?;
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if write.status == "unchanged" {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = make_receipt(
            "set_active_profile",
            vec![path_string(&write.path)],
            status,
            matches!(status, ReceiptStatus::Succeeded),
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn set_auto_discover(
        &self,
        request: &SetAutoDiscoverRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.set_root_setting(
            "set_auto_discover",
            "auto_discover",
            Value::Object(
                [("enabled".to_string(), Value::Bool(request.enabled))]
                    .into_iter()
                    .collect(),
            ),
            request.dry_run,
        )
    }

    pub fn set_skill_usage_auto_refresh(
        &self,
        request: &SetSkillUsageAutoRefreshRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write = self.config_store.set_setting(
            "skill_usage_auto_refresh",
            &Value::Bool(request.enabled),
            request.dry_run,
        )?;
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = make_receipt(
            "set_skill_usage_auto_refresh",
            vec![path_string(&write.path)],
            status,
            !request.dry_run,
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    fn set_root_setting(
        &self,
        action: &str,
        key: &str,
        value: Value,
        dry_run: bool,
    ) -> Result<OperationReceipt, AppError> {
        if !dry_run {
            self.ensure_writable()?;
        }
        let _guard = if dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let trunk = sms_config::load_yaml_value(&self.paths.config_path())?;
        let target = sms_config::overlays::overlay_target(
            &self.paths.config_path(),
            &trunk,
            self.paths.user_home(),
            &self.paths.local_overrides_path(),
        )?;
        let rendered = sms_config::overlays::update_yaml_key(&target, key, &value)?;
        let mut backup = None;
        if !dry_run {
            let write = sms_config::atomic_write_yaml(
                &target,
                rendered.as_bytes(),
                sms_config::yaml_file_mode(&target, 0o600),
                true,
            )?;
            backup = backup_record_from_path(write.backup.as_deref(), true);
            if target == self.paths.local_overrides_path() {
                sms_config::register_profile_source(
                    &self.paths.config_path(),
                    self.paths.user_home(),
                    &target,
                    false,
                )?;
            }
        }
        let mut receipt = make_receipt(
            action,
            vec![path_string(&target)],
            if dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn get_github_token_status(&self) -> CredentialMetadata {
        let path = self.paths.github_token_path();
        let metadata = fs::symlink_metadata(&path).ok();
        let exists = metadata
            .as_ref()
            .is_some_and(|meta| !is_link_like(meta) && meta.is_file());
        let configured = exists && metadata.as_ref().is_some_and(|meta| meta.len() > 0);
        let permissions_ok = if exists {
            sms_foundation::permissions::mode_matches(&path, 0o600).ok()
        } else {
            None
        };
        CredentialMetadata {
            backend: "file".to_string(),
            configured,
            exists,
            permissions_ok,
            resolution_state: if configured {
                if permissions_ok == Some(false) {
                    "permissions_invalid".to_string()
                } else {
                    "configured".to_string()
                }
            } else {
                "missing".to_string()
            },
            source: "file".to_string(),
            updated_at: metadata
                .and_then(|meta| meta.modified().ok())
                .map(DateTime::<Utc>::from),
        }
    }

    pub fn set_github_token(
        &self,
        request: &SetGithubTokenRequest,
    ) -> Result<OperationReceipt, AppError> {
        let token = request.token.trim();
        if token.is_empty() {
            return Err(invalid("GitHub token must not be empty"));
        }
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let path = self.paths.github_token_path();
        let mut backup = None;
        if !request.dry_run {
            self.path_policy.validate(&path)?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot create credential directory: {error}"),
                    )
                })?;
            }
            let receipt = AtomicFileStore::always().atomic_write_with_options(
                &path,
                token.as_bytes(),
                FileMode::Exact(0o600),
                AtomicWriteOptions { backup: true },
            )?;
            backup = receipt.backup;
        }
        let mut receipt = make_receipt(
            "set_github_token",
            vec![path_string(&path)],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Secret,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn discover_clients(
        &self,
        request: &DiscoverClientsRequest,
    ) -> Result<DiscoveryResult, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let discovered = sms_config::load_discovered(&self.paths)?;
        let found_values =
            sms_audit::scan_for_new_tools(&config, &discovered, self.paths.user_home());
        let found = found_values
            .iter()
            .map(client_candidate_from_value)
            .collect::<Vec<_>>();
        let mut receipt = None;
        if !request.dry_run && !found_values.is_empty() {
            let mut combined = discovered;
            combined.extend(found_values);
            let write = sms_config::save_discovered(&self.paths, &combined, false, true)?;
            let mut op = make_receipt(
                "discover_clients",
                vec![write.path.clone()],
                ReceiptStatus::Succeeded,
                true,
                backup_record_from_path(write.backup.as_deref(), true),
                Sensitivity::Internal,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut op)?;
            receipt = Some(op);
        }
        Ok(DiscoveryResult { found, receipt })
    }

    pub fn add_client(&self, request: &AddClientRequest) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut tokens = Vec::new();
        let mut app_bundles = Vec::new();
        for token in &request.app_bundles {
            let resolved = self.resolve_granted_any_mode(token, PathScope::UserSelectedRoot)?;
            app_bundles.push(path_string(resolved.as_path()));
            tokens.push(token.clone());
        }
        let mut config_paths = Vec::new();
        for token in &request.config_paths {
            let resolved = self.resolve_granted_file_for_write(token, PathScope::ClientConfig)?;
            config_paths.push(path_string(resolved.as_path()));
            tokens.push(token.clone());
        }
        let config_path = match &request.config_path {
            Some(token) => {
                let resolved =
                    self.resolve_granted_file_for_write(token, PathScope::ClientConfig)?;
                tokens.push(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => config_paths.first().cloned(),
        };
        let skills_path = match &request.skills_path {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::Directory,
                )?;
                tokens.push(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => None,
        };
        let scan_dir = match &request.scan_dir {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::Directory,
                )?;
                tokens.push(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => None,
        };
        let install =
            if app_bundles.is_empty() && config_paths.is_empty() && request.commands.is_empty() {
                None
            } else {
                Some(sms_config::InstallEvidence {
                    app_bundles,
                    commands: request.commands.clone(),
                    config_paths,
                })
            };
        let input = sms_config::DiscoveredClientInput {
            name: request.name.clone(),
            skills_path,
            client_type: request.client_type.clone(),
            config_path,
            mcp_format: request.mcp_format.clone(),
            mcp_key_path: request.mcp_key_path.clone(),
            mcp_attach: request.mcp_attach.clone(),
            install,
            aliases: Vec::new(),
            scan_dir,
        };
        let write = sms_config::add_discovered_client(&self.paths, &input, request.dry_run, true)?;
        let status = bootstrap_receipt_status(&write, request.dry_run);
        let mut receipt = make_receipt(
            "add_client",
            vec![write.path.clone()],
            status,
            matches!(status, ReceiptStatus::Succeeded),
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            for token in &tokens {
                let _ = self.path_grants.consume(token);
            }
        }
        Ok(receipt)
    }

    pub fn update_client(
        &self,
        request: &UpdateClientRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut tokens = Vec::new();
        let app_bundles = match &request.app_bundles {
            Some(items) => {
                let mut paths = Vec::new();
                for token in items {
                    let resolved =
                        self.resolve_granted_any_mode(token, PathScope::UserSelectedRoot)?;
                    paths.push(path_string(resolved.as_path()));
                    tokens.push(token.clone());
                }
                Some(paths)
            }
            None => None,
        };
        let config_paths = match &request.config_paths {
            Some(items) => {
                let mut paths = Vec::new();
                for token in items {
                    let resolved =
                        self.resolve_granted_file_for_write(token, PathScope::ClientConfig)?;
                    paths.push(path_string(resolved.as_path()));
                    tokens.push(token.clone());
                }
                Some(paths)
            }
            None => None,
        };
        let mcp_config_path = match &request.mcp_config_path {
            Some(token) => {
                let resolved =
                    self.resolve_granted_file_for_write(token, PathScope::ClientConfig)?;
                tokens.push(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => None,
        };
        let skills_path = match &request.skills_path {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::Directory,
                )?;
                tokens.push(token.clone());
                Some(vec![path_string(resolved.as_path())])
            }
            None => None,
        };
        let scan_dir = match &request.scan_dir {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::Directory,
                )?;
                tokens.push(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => None,
        };
        let input = sms_config::UpdateDiscoveredClientInput {
            name: request.name.clone(),
            app_bundles,
            commands: request.commands.clone(),
            config_paths,
            skills_paths: skills_path,
            mcp_config_path,
            scan_dir,
        };
        let write = sms_config::update_discovered_client(&self.paths, &input, request.dry_run)?;
        let status = bootstrap_receipt_status(&write, request.dry_run);
        let mut receipt = make_receipt(
            "update_client",
            vec![write.path.clone()],
            status,
            matches!(status, ReceiptStatus::Succeeded),
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            for token in &tokens {
                let _ = self.path_grants.consume(token);
            }
        }
        Ok(receipt)
    }

    pub fn remove_client(
        &self,
        request: &RemoveClientRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write =
            sms_config::remove_discovered_client(&self.paths, &request.name, request.dry_run)?;
        let status = bootstrap_receipt_status(&write, request.dry_run);
        let mut receipt = make_receipt(
            "remove_client",
            vec![write.path.clone()],
            status,
            matches!(status, ReceiptStatus::Succeeded),
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // Rules, shared rules and locale
    // -----------------------------------------------------------------------

    pub fn list_rules(&self) -> Result<RulesList, AppError> {
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        Ok(sms_config::rules_list_dto(
            &registry,
            self.paths.user_home(),
        ))
    }

    pub fn read_rules(&self, request: &ReadRulesRequest) -> Result<RuleDocument, AppError> {
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        let index = request.index.unwrap_or(0) as usize;
        let result =
            sms_config::read_rules(&request.client, index, &registry, self.paths.user_home());
        if !result.ok {
            return Err(invalid(
                result
                    .reason
                    .unwrap_or_else(|| "cannot read client rules".to_string()),
            ));
        }
        Ok(sms_config::rule_document_dto(&result, request.index))
    }

    pub fn write_rules(&self, request: &WriteRulesRequest) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut token_to_consume = None;
        let content = match &request.source {
            RulesSource::Content(content) => content.clone(),
            RulesSource::File(token) => {
                let path = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::File,
                )?;
                let bytes = fs::read(path.as_path()).map_err(|error| {
                    AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot read rules source: {error}"),
                    )
                })?;
                token_to_consume = Some(token.clone());
                String::from_utf8(bytes).map_err(|_| invalid("rules source is not valid UTF-8"))?
            }
        };
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        let index = request.index.unwrap_or(0) as usize;
        let result = sms_config::write_rules(
            &request.client,
            &content,
            index,
            &registry,
            self.paths.user_home(),
            request.dry_run,
        );
        if !result.ok {
            return Err(execution(
                result
                    .reason
                    .unwrap_or_else(|| "cannot write client rules".to_string()),
            ));
        }
        let backup = result
            .backup
            .as_deref()
            .and_then(|path| backup_file_record(Path::new(path), false).ok());
        let mut receipt = make_receipt(
            "write_rules",
            vec![result.path.clone()],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        Ok(receipt)
    }

    pub fn get_shared_rules(&self) -> Result<SharedRulesView, AppError> {
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        let content = sms_config::read_shared_content(&self.paths)?;
        let audit = sms_config::shared_audit(&self.paths, Some(&content), &registry)?;
        let settings = sms_config::load_shared_settings(&self.paths);
        let mut clients: Vec<SharedRulesClientSetting> = settings
            .into_iter()
            .map(|(name, enabled)| SharedRulesClientSetting { enabled, name })
            .collect();
        clients.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(SharedRulesView {
            audit: sms_config::shared_audit_dto(&audit),
            content,
            settings: SharedRulesSettings { clients },
        })
    }

    pub fn set_shared_rules(
        &self,
        request: &SetSharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let backup =
            sms_config::write_shared_content(&self.paths, &request.content, request.dry_run)?;
        let mut receipt = make_receipt(
            "set_shared_rules",
            vec![path_string(&self.paths.shared_rules_path())],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn apply_shared_rules(
        &self,
        request: &ApplySharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        let content = sms_config::read_shared_content(&self.paths)?;
        let clients = match request
            .client
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(client) => vec![client.to_string()],
            None => {
                let view = sms_config::shared_audit(&self.paths, Some(&content), &registry)?;
                view.rows
                    .into_iter()
                    .filter(|row| row.enabled)
                    .map(|row| row.name)
                    .collect()
            }
        };
        let mut items = Vec::new();
        let mut changed = Vec::new();
        let mut first_error = None;
        for client in clients {
            let result = sms_config::apply_shared_rules_for_client(
                &self.paths,
                &client,
                Some(&content),
                &registry,
                request.dry_run,
            )?;
            if !result.ok {
                first_error = result.reason.clone().or(first_error);
            }
            for write in result.results {
                let status = if write.ok && write.changed {
                    if request.dry_run {
                        ReceiptStatus::Planned
                    } else {
                        ReceiptStatus::Succeeded
                    }
                } else if write.ok {
                    ReceiptStatus::Unchanged
                } else {
                    ReceiptStatus::Failed
                };
                if write.changed {
                    changed.push(write.path.clone());
                }
                items.push(OperationTargetReceipt {
                    backup: None,
                    changed: write.changed,
                    error: (!write.ok).then(|| execution(write.reason.clone())),
                    recovery: None,
                    status,
                    target: write.path,
                    verification: verification_for(status),
                });
            }
        }
        let failed = items
            .iter()
            .any(|item| item.status == ReceiptStatus::Failed);
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if failed {
            ReceiptStatus::Partial
        } else if changed.is_empty() {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = OperationReceipt {
            action: "apply_shared_rules".to_string(),
            backup: None,
            changed,
            id: uuid::Uuid::new_v4().to_string(),
            items: items.clone(),
            occurred_at: self.clock.now(),
            recovery: None,
            sensitivity: Sensitivity::Internal,
            status,
            targets: items.into_iter().map(|item| item.target).collect(),
            verification: verification_for(status),
        };
        if !request.dry_run {
            if let Some(error) = first_error.filter(|_| receipt.status == ReceiptStatus::Failed) {
                receipt.recovery = Some(RecoveryHint {
                    clients: Vec::new(),
                    kind: RecoveryKind::Retry,
                    message: Some(error),
                    path: None,
                    skill: None,
                });
            }
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn toggle_shared_rules(
        &self,
        request: &ToggleSharedRulesRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let changed = sms_config::set_shared_client_enabled(
            &self.paths,
            &request.client,
            request.enabled,
            request.dry_run,
        )?;
        let mut receipt = make_receipt(
            "toggle_shared_rules",
            vec![path_string(&self.paths.shared_rules_settings_path())],
            if request.dry_run {
                ReceiptStatus::Planned
            } else if changed {
                ReceiptStatus::Succeeded
            } else {
                ReceiptStatus::Unchanged
            },
            changed,
            None,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn list_languages(&self) -> Result<LanguagesView, AppError> {
        sms_config::list_languages(&self.paths)
    }

    pub fn set_language(&self, request: &SetLanguageRequest) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut config = self.load_config()?;
        let code = sms_config::locale::set_language(&self.paths, &mut config, &request.code)?;
        let write = self.config_store.set_setting(
            "language",
            &Value::String(code.clone()),
            request.dry_run,
        )?;
        let mut receipt = make_receipt(
            "set_language",
            vec![path_string(&write.path)],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup_record_from_path(write.backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn get_locale_bundle(
        &self,
        request: &GetLocaleBundleRequest,
    ) -> Result<LocaleBundle, AppError> {
        let bundle = sms_config::bundle(&self.paths, &request.code)?;
        Ok(sms_config::bundle_dto(&bundle))
    }

    pub fn get_locale_template(
        &self,
        request: &GetLocaleTemplateRequest,
    ) -> Result<LocaleTemplate, AppError> {
        let template = sms_config::template(&self.paths, &request.code)?;
        let target = self
            .paths
            .locales_dir()
            .join(format!("{}.json", template.code));
        Ok(LocaleTemplate {
            code: template.code,
            content: template.content,
            target_path: Some(path_string(&target)),
        })
    }

    pub fn import_locale(
        &self,
        request: &ImportLocaleRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let path = self.resolve_granted_path(
            &request.path,
            PathScope::UserSelectedRoot,
            PathGrantMode::File,
        )?;
        let bytes = fs::read(path.as_path()).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read locale pack: {error}"),
            )
        })?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| invalid(format!("locale pack is not valid JSON: {error}")))?;
        let result = sms_config::import_pack(
            &self.paths,
            &request.code,
            &value,
            request.overwrite,
            request.dry_run,
        )?;
        let mut receipt = make_receipt(
            "import_locale",
            vec![path_string(&result.path)],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            None,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            self.path_grants.consume(&request.path)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // MCP endpoints, workspace, auth metadata and probes
    // -----------------------------------------------------------------------

    pub fn get_mcp_workspace(&self, request: &WorkspaceRequest) -> Result<McpWorkspace, AppError> {
        if request.discover && !self.recovery_error.is_some() {
            let _ = self.discover_clients(&DiscoverClientsRequest { dry_run: false })?;
        }
        let config = self.load_config()?;
        sms_mcp::build_mcp_workspace(&self.paths, &config)
    }

    pub fn get_mcp_inventory(&self) -> Result<McpInventory, AppError> {
        let config = self.load_config()?;
        sms_mcp::inventory_all(&self.paths, &config)
    }

    pub fn list_endpoints(&self) -> Result<EndpointList, AppError> {
        let config = self.load_config()?;
        Ok(EndpointList {
            endpoints: sms_mcp::endpoint_records(&config)?,
        })
    }

    pub fn add_endpoint(
        &self,
        request: &UpsertEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut token_to_consume = None;
        let auth_file = match &request.input.auth_file {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::File,
                )?;
                token_to_consume = Some(token.clone());
                Some(path_string(resolved.as_path()))
            }
            None => None,
        };
        let mut profile = Map::new();
        let name = if request.input.name.trim().is_empty() {
            request.input.key.trim().to_string()
        } else {
            request.input.name.trim().to_string()
        };
        profile.insert("name".to_string(), Value::String(name));
        let transport = if request.input.transport.trim().is_empty() {
            if request.input.url.is_some() {
                "streamable-http".to_string()
            } else {
                "stdio".to_string()
            }
        } else {
            request.input.transport.trim().to_string()
        };
        profile.insert("transport".to_string(), Value::String(transport));
        insert_optional_string(&mut profile, "url", request.input.url.as_deref());
        insert_optional_string(&mut profile, "command", request.input.command.as_deref());
        insert_optional_string(
            &mut profile,
            "required_yaml",
            request.input.required_yaml.as_deref(),
        );
        insert_optional_string(
            &mut profile,
            "auth_mode",
            request.input.auth_mode.as_deref(),
        );
        insert_optional_string(
            &mut profile,
            "auth_token_env",
            request.input.auth_env.as_deref(),
        );
        insert_optional_string(
            &mut profile,
            "auth_keychain",
            request.input.auth_keychain.as_deref(),
        );
        insert_optional_string(
            &mut profile,
            "auth_keychain_account",
            request.input.auth_keychain_account.as_deref(),
        );
        insert_optional_string(&mut profile, "auth_file", auth_file.as_deref());
        if !request.input.args.is_empty() {
            profile.insert("args".to_string(), serde_json::json!(request.input.args));
        }
        if !request.input.legacy_names.is_empty() {
            profile.insert(
                "legacy_names".to_string(),
                serde_json::json!(request.input.legacy_names),
            );
        }
        if !request.input.mcp_attach.is_empty() {
            profile.insert(
                "mcp_attach".to_string(),
                serde_json::json!(request.input.mcp_attach),
            );
        }
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let store = EndpointStore::new(context);
        let outcome = store.add(
            &config,
            &request.input.key,
            &Value::Object(profile),
            &AddEndpointOptions {
                dry_run: request.dry_run,
                active: false,
                auth_token: request.input.auth_token.clone(),
                auth_fields: None,
            },
        )?;
        let mut receipt = outcome.receipt.clone().unwrap_or_else(|| {
            make_receipt(
                "mcp.add_endpoint",
                vec![path_string(&outcome.path)],
                if outcome.dry_run {
                    ReceiptStatus::Planned
                } else if outcome.changed {
                    ReceiptStatus::Succeeded
                } else {
                    ReceiptStatus::Unchanged
                },
                outcome.changed,
                outcome.backup.clone(),
                Sensitivity::Secret,
                None,
                self.clock.now(),
            )
        });
        if !request.dry_run {
            if outcome.receipt.is_none() {
                self.record_receipt(&mut receipt)?;
            }
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        Ok(receipt)
    }

    pub fn update_endpoint(
        &self,
        request: &UpdateEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut token_to_consume = None;
        let mut auth_fields = Map::new();
        insert_optional_string(
            &mut auth_fields,
            "auth_mode",
            request.patch.auth_mode.as_deref(),
        );
        insert_optional_string(
            &mut auth_fields,
            "auth_token_env",
            request.patch.auth_env.as_deref(),
        );
        insert_optional_string(
            &mut auth_fields,
            "auth_keychain",
            request.patch.auth_keychain.as_deref(),
        );
        insert_optional_string(
            &mut auth_fields,
            "auth_keychain_account",
            request.patch.auth_keychain_account.as_deref(),
        );
        if let Some(token) = &request.patch.auth_file {
            let resolved =
                self.resolve_granted_path(token, PathScope::UserSelectedRoot, PathGrantMode::File)?;
            token_to_consume = Some(token.clone());
            auth_fields.insert(
                "auth_file".to_string(),
                Value::String(path_string(resolved.as_path())),
            );
        }
        let auth_fields = (!auth_fields.is_empty()).then_some(Value::Object(auth_fields));
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let store = EndpointStore::new(context);
        let outcome = store.update(
            &config,
            &request.key,
            &UpdateEndpointOptions {
                url: request.patch.url.clone(),
                name: request.patch.name.clone(),
                auth_token: request.patch.auth_token.clone(),
                command: request.patch.command.clone(),
                transport: request.patch.transport.clone(),
                auth_fields,
                dry_run: request.dry_run,
            },
        )?;
        let mut receipt = outcome.receipt.clone().unwrap_or_else(|| {
            make_receipt(
                "mcp.update_endpoint",
                vec![path_string(&outcome.path)],
                if outcome.dry_run {
                    ReceiptStatus::Planned
                } else if outcome.changed {
                    ReceiptStatus::Succeeded
                } else {
                    ReceiptStatus::Unchanged
                },
                outcome.changed,
                outcome.backup.clone(),
                Sensitivity::Secret,
                None,
                self.clock.now(),
            )
        });
        if !request.dry_run {
            if outcome.receipt.is_none() {
                self.record_receipt(&mut receipt)?;
            }
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        Ok(receipt)
    }

    pub fn remove_endpoint(
        &self,
        request: &RemoveEndpointRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let store = EndpointStore::new(context);
        let outcome = store.remove(
            &config,
            &request.key,
            &RemoveEndpointOptions {
                dry_run: request.dry_run,
            },
        )?;
        let mut receipt = outcome.receipt.clone().unwrap_or_else(|| {
            make_receipt(
                "mcp.remove_endpoint",
                vec![path_string(&outcome.path)],
                if outcome.dry_run {
                    ReceiptStatus::Planned
                } else if outcome.changed {
                    ReceiptStatus::Succeeded
                } else {
                    ReceiptStatus::Unchanged
                },
                outcome.changed,
                outcome.backup.clone(),
                Sensitivity::Secret,
                None,
                self.clock.now(),
            )
        });
        if !request.dry_run && outcome.receipt.is_none() {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn attach_endpoints(&self, request: &AttachRequest) -> Result<AttachmentReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let mut receipt = sms_mcp::attach_endpoints(&context, &self.paths, &config, request)?;
        if !request.dry_run && receipt.receipt.items.is_empty() {
            receipt.receipt = make_receipt(
                "mcp.attach_endpoints",
                receipt.receipt.targets.clone(),
                receipt.receipt.status,
                false,
                receipt.receipt.backup.clone(),
                Sensitivity::Secret,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut receipt.receipt)?;
        } else if !request.dry_run && receipt.receipt.status == ReceiptStatus::Unchanged {
            // Domain stores journal individual fixed configs; keep an aggregate
            // receipt when attaching was a no-op.
            self.record_receipt(&mut receipt.receipt)?;
        }
        Ok(receipt)
    }

    pub fn fix_mcp(&self, request: &FixRequest) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let results = sms_mcp::fix_mcp_clients(
            &context,
            &self.paths,
            &config,
            &FixClientsOptions {
                dry_run: request.dry_run,
                client: request.client.clone(),
                ..FixClientsOptions::default()
            },
        )?;
        if results.len() == 1 {
            if let Some(receipt) = results[0].receipt.clone() {
                return Ok(receipt);
            }
        }
        let mut items = Vec::new();
        let mut targets = Vec::new();
        let mut changed = Vec::new();
        let mut backup = None;
        for result in &results {
            let status = match result.status.as_str() {
                "updated" | "created" | "fixed" => ReceiptStatus::Succeeded,
                "dry-run" => ReceiptStatus::Planned,
                "unchanged" | "not-installed" | "skip" => ReceiptStatus::Unchanged,
                "blocked" => ReceiptStatus::Blocked,
                _ => ReceiptStatus::Failed,
            };
            if result.changed {
                changed.push(result.path.clone());
            }
            if backup.is_none() {
                backup = result.backup.clone();
            }
            let target = if result.path.is_empty() {
                result.name.clone()
            } else {
                result.path.clone()
            };
            targets.push(target.clone());
            items.push(OperationTargetReceipt {
                backup: result.backup.clone(),
                changed: result.changed,
                error: result.error.clone(),
                recovery: None,
                status,
                target,
                verification: verification_for(status),
            });
        }
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if items
            .iter()
            .any(|item| item.status == ReceiptStatus::Failed)
        {
            ReceiptStatus::Failed
        } else if items
            .iter()
            .any(|item| item.status == ReceiptStatus::Blocked)
        {
            ReceiptStatus::Partial
        } else if changed.is_empty() {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = OperationReceipt {
            action: "mcp.fix".to_string(),
            backup,
            changed,
            id: uuid::Uuid::new_v4().to_string(),
            items,
            occurred_at: self.clock.now(),
            recovery: None,
            sensitivity: Sensitivity::Secret,
            status,
            targets,
            verification: verification_for(status),
        };
        if !request.dry_run
            && !receipt
                .items
                .iter()
                .all(|item| item.status == ReceiptStatus::Unchanged)
        {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn get_auth_secret_status(
        &self,
        request: &AuthStatusRequest,
    ) -> Result<AuthSecretStatus, AppError> {
        let config = self.load_config()?;
        if let Some(key) = request
            .key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let profile = config
                .get("profiles")
                .and_then(Value::as_object)
                .and_then(|profiles| profiles.get(key))
                .ok_or_else(|| invalid(format!("unknown endpoint key: {key}")))?;
            return Ok(AuthSecretStatus {
                entries: vec![sms_mcp::describe_auth(
                    profile,
                    self.secrets.as_ref(),
                    key,
                    request.check_credential,
                )],
            });
        }
        Ok(sms_mcp::describe_all_auth(
            &config,
            self.secrets.as_ref(),
            request.check_credential,
        ))
    }

    pub fn set_endpoint_auth_secret(
        &self,
        request: &SetEndpointSecretRequest,
    ) -> Result<OperationReceipt, AppError> {
        let mode = request.mode.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "keychain" | "file") {
            return Err(invalid(
                "set_endpoint_auth_secret requires endpoint auth mode 'keychain' or 'file'",
            ));
        }
        if request.token.trim().is_empty() {
            return Err(invalid(
                "set_endpoint_auth_secret requires a non-empty endpoint auth token",
            ));
        }
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut token_to_consume = None;
        let file_path = match &request.auth_file {
            Some(token) => {
                let resolved = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::File,
                )?;
                token_to_consume = Some(token.clone());
                Some(resolved.as_path().to_path_buf())
            }
            None => None,
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let result = sms_mcp::set_auth_secret(
            &context,
            &config,
            &SetAuthSecretRequest {
                endpoint_key: request.key.clone(),
                mode: request.mode.clone(),
                secret: Some(request.token.clone()),
                env_var: None,
                keychain_service: request.keychain_service.clone(),
                keychain_account: request.keychain_account.clone(),
                file_path,
                dry_run: request.dry_run,
            },
        )?;
        let mut receipt = result.receipt.clone().unwrap_or_else(|| {
            make_receipt(
                "set_endpoint_auth_secret",
                vec![format!("endpoint:{}", request.key)],
                if request.dry_run {
                    ReceiptStatus::Planned
                } else if result.deleted || result.stored {
                    ReceiptStatus::Succeeded
                } else {
                    ReceiptStatus::Unchanged
                },
                result.stored || result.deleted,
                backup_record_from_path(result.backup.as_deref(), true),
                Sensitivity::Secret,
                None,
                self.clock.now(),
            )
        });
        if !request.dry_run {
            if result.receipt.is_none() {
                self.record_receipt(&mut receipt)?;
            }
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        Ok(receipt)
    }

    pub async fn test_endpoint(
        &self,
        request: &TestEndpointRequest,
        cancel: CancellationToken,
        timeout_ms: Option<u64>,
    ) -> Result<EndpointProbeResult, AppError> {
        let mut profile = Map::new();
        insert_optional_string(&mut profile, "auth_mode", request.auth_mode.as_deref());
        insert_optional_string(&mut profile, "auth_token_env", request.auth_env.as_deref());
        insert_optional_string(
            &mut profile,
            "auth_keychain",
            request.auth_keychain.as_deref(),
        );
        insert_optional_string(
            &mut profile,
            "auth_keychain_account",
            request.auth_keychain_account.as_deref(),
        );
        insert_optional_string(&mut profile, "auth_token", request.token.as_deref());
        if let Some(token) = &request.auth_file {
            let resolved =
                self.resolve_granted_path(token, PathScope::UserSelectedRoot, PathGrantMode::File)?;
            profile.insert(
                "auth_file".to_string(),
                Value::String(path_string(resolved.as_path())),
            );
        }
        let auth = resolve_auth(&Value::Object(profile), self.secrets.as_ref());
        let token = if auth.ok && !auth.token.is_empty() {
            String::from_utf8(auth.token.expose_secret().to_vec()).ok()
        } else {
            None
        };
        let spec = ProbeSpec {
            transport: request
                .transport
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| {
                    if request.url.is_some() {
                        "streamable-http".to_string()
                    } else {
                        "stdio".to_string()
                    }
                }),
            url: request.url.clone().unwrap_or_default(),
            command: request.command.clone().unwrap_or_default(),
            args: request.args.clone(),
            token,
            token_env: request.auth_env.clone(),
            url_policy: UrlPolicy::Strict,
            ..ProbeSpec::default()
        };
        let timeout = Duration::from_millis(
            timeout_ms
                .unwrap_or(EXTERNAL_TOOL_TIMEOUT_MS)
                .clamp(100, 60_000),
        );
        let result = probe_endpoint(
            &request.key,
            &request.key,
            &spec,
            &ProbeContext::new(self.http.clone(), self.process.clone()),
            cancel,
            Instant::now() + timeout,
        )
        .await;
        Ok(result)
    }

    /// Probe a saved endpoint profile without exposing or re-parsing its
    /// credential values. The profile is resolved through `sms-mcp` and the
    /// probe uses the injected HTTP/process ports.
    pub async fn test_saved_endpoint(
        &self,
        key: &str,
        cancel: CancellationToken,
        timeout_ms: Option<u64>,
    ) -> Result<EndpointProbeResult, AppError> {
        let key = key.trim();
        if key.is_empty() {
            return Err(invalid("endpoint key must not be empty"));
        }
        let config = self.load_config()?;
        let mut profile = config
            .get("profiles")
            .and_then(Value::as_object)
            .and_then(|profiles| profiles.get(key))
            .cloned()
            .ok_or_else(|| invalid(format!("unknown endpoint key: {key}")))?;
        let object = profile
            .as_object_mut()
            .ok_or_else(|| invalid("endpoint profile must be a mapping"))?;
        object
            .entry("key".to_string())
            .or_insert_with(|| Value::String(key.to_string()));
        object
            .entry("name".to_string())
            .or_insert_with(|| Value::String(key.to_string()));
        let timeout = Duration::from_millis(
            timeout_ms
                .unwrap_or(EXTERNAL_TOOL_TIMEOUT_MS)
                .clamp(100, 60_000),
        );
        Ok(probe_endpoint_profile(
            &profile,
            self.secrets.as_ref(),
            &ProbeContext::new(self.http.clone(), self.process.clone()),
            cancel,
            Instant::now() + timeout,
        )
        .await)
    }
}

fn insert_optional_string(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
        map.insert(key.to_string(), Value::String(value.to_string()));
    }
}

impl ServiceCore {
    // -----------------------------------------------------------------------
    // DSH controlled management
    // -----------------------------------------------------------------------

    pub fn get_dsh_plugins(&self, request: &DshListRequest) -> Result<DshPluginsReport, AppError> {
        sms_dsh::scan_with_filter(&self.dsh_paths, request.profile.as_deref())
    }

    pub async fn get_dsh_market(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
    ) -> Result<DshMarketResult, AppError> {
        self.get_dsh_market_with_dry_run(request, cancel, false)
            .await
    }

    pub async fn get_dsh_market_with_dry_run(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<DshMarketResult, AppError> {
        if request.mode.eq_ignore_ascii_case("refresh") {
            self.dsh_market
                .refresh_with_cache(request, cancel, !dry_run)
                .await
        } else {
            self.dsh_market
                .query_with_cache(request, cancel, !dry_run)
                .await
        }
    }

    pub async fn install_dsh_plugin(
        &self,
        request: &InstallDshRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut receipt = sms_dsh::install_dsh_plugin(
            &self.dsh_paths,
            request,
            self.process.as_ref(),
            self.clock.as_ref(),
            cancel,
        )
        .await?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub async fn uninstall_dsh_plugin(
        &self,
        request: &UninstallDshRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut receipt = sms_dsh::uninstall_dsh_plugin(
            &self.dsh_paths,
            request,
            self.process.as_ref(),
            self.clock.as_ref(),
            cancel,
        )
        .await?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn preview_delete_dsh_profile(
        &self,
        request: &ProfileRequest,
    ) -> Result<ProfileDeletePreview, AppError> {
        self.dsh_profiles.preview_delete(&request.name)
    }

    pub fn delete_dsh_profile(
        &self,
        request: &DeleteProfileRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let mut receipt = self.dsh_profiles.delete(request)?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // Skills and market
    // -----------------------------------------------------------------------

    pub fn list_skills(&self, request: &ListSkillsRequest) -> Result<SkillsView, AppError> {
        let (config, mut view) = load_config_view(&self.paths)?;
        if let Some(profile) = request
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if profile != view.active_profile {
                let mut override_config = config.clone();
                if let Some(object) = override_config.as_object_mut() {
                    object.insert(
                        "active_profile".to_string(),
                        Value::String(profile.to_string()),
                    );
                }
                view = config_view_from_value(&self.paths, &override_config)?;
            }
        }
        let scan = scan_skills_for(&self.paths, &config, &view)?;
        let unified = view
            .unified_skills_dir
            .clone()
            .unwrap_or_else(|| path_string(&resolve_unified_dir(&self.paths).unwrap_or_default()));
        let unified_path = PathBuf::from(&unified);
        let install_states = install_detections_for(&self.paths, &config)?
            .into_iter()
            .map(|(name, detection)| (name, detection.install_state))
            .collect();
        let rows = sms_skills::links::build_skill_client_rows_with_states(
            &view,
            &scan,
            Some(unified_path.as_path()),
            &install_states,
        );
        let wanted_client = request
            .client
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let clients = rows
            .iter()
            .filter(|row| wanted_client.is_none_or(|wanted| row.name.eq_ignore_ascii_case(wanted)))
            .map(|row| ClientSkillState {
                name: row.name.clone(),
                skill_link_form: row.skill_link_form,
                states: row.states.clone(),
            })
            .collect::<Vec<_>>();
        let skills = scan
            .skills
            .into_iter()
            .filter(|skill| {
                wanted_client.is_none_or(|wanted| {
                    skill
                        .enabled_clients
                        .iter()
                        .any(|client| client.eq_ignore_ascii_case(wanted))
                })
            })
            .collect::<Vec<_>>();
        let total = skills.len();
        Ok(SkillsView {
            clients,
            skills,
            total,
            unified_dir: unified,
        })
    }

    pub fn backup_skill(&self, request: &BackupSkillRequest) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let result = self
            .skill_backup_store
            .create_workspace_backup(&request.skill, request.dry_run)?;
        if result.status == "error" {
            return Err(execution(result.message));
        }
        let backup = if request.dry_run {
            None
        } else {
            self.skill_backup_store.backup_record_from_result(&result)
        };
        let mut receipt = make_receipt(
            "backup_skill",
            vec![result.path.clone()],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        receipt.recovery = Some(RecoveryHint {
            clients: Vec::new(),
            kind: RecoveryKind::RestoreBackup,
            message: Some(result.message),
            path: (!result.backup.is_empty()).then_some(result.backup),
            skill: Some(request.skill.clone()),
        });
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn fix_skill_links(
        &self,
        request: &FixSkillLinksRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let unified = resolve_unified_dir_from_config(&self.paths, &config)?;
        let tools = sms_audit::load_effective_tools(&self.paths, &config)?;
        let wanted = request
            .client
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let mut results = Vec::new();
        for tool in tools {
            if wanted.is_some_and(|name| !tool.name.eq_ignore_ascii_case(name)) {
                continue;
            }
            let target = sms_skills::SkillClientTarget {
                name: tool.name.clone(),
                skills_paths: tool.skills_paths.clone(),
                fix_supported: tool.fix_supported,
            };
            results.push(sms_skills::migrate::migrate_client_links(
                &target,
                &unified,
                request.dry_run,
            ));
        }
        let mut items = Vec::new();
        let mut changed = Vec::new();
        for row in &results {
            let status = match row.status.as_str() {
                "migrated" => ReceiptStatus::Succeeded,
                "dry-run" => ReceiptStatus::Planned,
                "unchanged" | "skip" | "unsupported" => ReceiptStatus::Unchanged,
                _ => ReceiptStatus::Failed,
            };
            if row.status == "migrated" {
                changed.push(row.path.clone());
            }
            items.push(OperationTargetReceipt {
                backup: None,
                changed: row.status == "migrated",
                error: (status == ReceiptStatus::Failed).then(|| execution(row.message.clone())),
                recovery: None,
                status,
                target: if row.path.is_empty() {
                    row.name.clone()
                } else {
                    row.path.clone()
                },
                verification: verification_for(status),
            });
        }
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if items
            .iter()
            .any(|item| item.status == ReceiptStatus::Failed)
        {
            ReceiptStatus::Partial
        } else if changed.is_empty() {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = OperationReceipt {
            action: "fix_skill_links".to_string(),
            backup: None,
            changed,
            id: uuid::Uuid::new_v4().to_string(),
            items: items.clone(),
            occurred_at: self.clock.now(),
            recovery: None,
            sensitivity: Sensitivity::Internal,
            status,
            targets: items.into_iter().map(|item| item.target).collect(),
            verification: verification_for(status),
        };
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn uninstall_skill(
        &self,
        request: &UninstallSkillRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let unified = resolve_unified_dir(&self.paths)?;
        let result = soft_delete_workspace_skill(&unified, &request.skill, request.dry_run);
        if result.status == "error" {
            return Err(execution(result.message));
        }
        let backup = if request.dry_run {
            None
        } else {
            self.skill_backup_store.backup_record_from_result(&result)
        };
        let mut receipt = make_receipt(
            "uninstall_skill",
            vec![result.path.clone()],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        receipt.recovery = Some(RecoveryHint {
            clients: Vec::new(),
            kind: RecoveryKind::RestoreBackup,
            message: Some(result.message),
            path: (!result.backup.is_empty()).then_some(result.backup),
            skill: Some(request.skill.clone()),
        });
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn get_skill_market_sources(&self) -> Result<MarketSourcesView, AppError> {
        Ok(sms_skills::market::read_sources(&self.paths)?.view)
    }

    pub fn get_skill_market_installed(&self) -> Result<SkillMarketInstalledView, AppError> {
        Ok(sms_skills::market::list_installed(&self.paths)?.to_contract_view())
    }

    pub async fn search_skill_market(
        &self,
        request: &SearchSkillMarketRequest,
        cancel: CancellationToken,
    ) -> Result<SkillMarketPage, AppError> {
        self.skill_market
            .search_page(&request.query, request.owner.as_deref(), &cancel)
            .await
    }

    pub async fn preview_market_install(
        &self,
        request: &PreviewMarketInstallRequest,
        cancel: CancellationToken,
    ) -> Result<SkillMarketPreview, AppError> {
        self.preview_market_install_with_dry_run(request, cancel, false)
            .await
    }

    pub async fn preview_market_install_with_dry_run(
        &self,
        request: &PreviewMarketInstallRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<SkillMarketPreview, AppError> {
        if dry_run {
            return Ok(sms_skills::preview_install_plan(&request.source));
        }
        self.skill_market
            .preview_install(&request.source, &cancel)
            .await
    }

    pub async fn check_market_updates(
        &self,
        request: &CheckMarketUpdatesRequest,
        cancel: CancellationToken,
    ) -> Result<SkillUpdateCheck, AppError> {
        self.check_market_updates_with_dry_run(request, cancel, false)
            .await
    }

    pub async fn check_market_updates_with_dry_run(
        &self,
        request: &CheckMarketUpdatesRequest,
        cancel: CancellationToken,
        dry_run: bool,
    ) -> Result<SkillUpdateCheck, AppError> {
        // `check_updates` may refresh its one-hour cache, so treat every
        // invocation as a potential write even when `force` is false.
        let _guard = if dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.lock_async().await)
        };
        let report = self
            .skill_market
            .check_updates_with_cache(None, request.force, !dry_run, &cancel, !dry_run)
            .await?;
        Ok(report.to_skill_update_check())
    }

    pub async fn install_market_skill(
        &self,
        request: &InstallMarketSkillRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let outcome = self
            .skill_market
            .install_market_skill(
                &request.source,
                &request.skills,
                request.yes,
                request.dry_run,
                &cancel,
            )
            .await?;
        let mut receipt = market_outcome_receipt(self, "install_market_skill", outcome);
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub async fn upgrade_market_skill(
        &self,
        request: &UpgradeMarketSkillRequest,
        cancel: CancellationToken,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let outcome = self
            .skill_market
            .upgrade_market_skill(&request.names, request.yes, request.dry_run, &cancel)
            .await?;
        let mut receipt = market_outcome_receipt(self, "upgrade_market_skill", outcome);
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn set_market_source(
        &self,
        request: &SetMarketSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let (action, write) = sms_config::set_market_source(
            &self.paths,
            sms_config::MarketSource {
                id: request.id.clone(),
                label: request.label.clone(),
                kind: request.kind.clone(),
                url: request.url.clone(),
                enabled: true,
            },
            request.dry_run,
        )?;
        let mut receipt = yaml_write_receipt(
            "set_market_source",
            &action,
            &write,
            Sensitivity::Internal,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn remove_market_source(
        &self,
        request: &RemoveMarketSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write = sms_config::remove_market_source(&self.paths, &request.id, request.dry_run)?;
        let mut receipt = match write {
            Some(write) => yaml_write_receipt(
                "remove_market_source",
                "removed",
                &write,
                Sensitivity::Internal,
                self.clock.now(),
            ),
            None => make_receipt(
                "remove_market_source",
                vec![format!("market_source:{}", request.id)],
                if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Unchanged
                },
                false,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            ),
        };
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // Git sources
    // -----------------------------------------------------------------------

    pub async fn list_git_sources(&self) -> Result<GitSourcesView, AppError> {
        sms_skills::list_git_sources(
            self.process.as_ref(),
            &self.paths,
            true,
            &CancellationToken::new(),
        )
        .await
    }

    pub async fn add_git_source(
        &self,
        request: &AddGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let target = self.resolve_granted_path(
            &request.path,
            PathScope::UserSelectedRoot,
            PathGrantMode::Directory,
        )?;
        let outcome = sms_skills::add_source(
            self.process.as_ref(),
            &self.paths,
            target.as_path(),
            None,
            request.label.as_deref(),
            true,
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        let mut receipt = git_save_receipt(
            "add_git_source",
            &outcome.action,
            &outcome.write,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            self.path_grants.consume(&request.path)?;
        }
        Ok(receipt)
    }

    pub async fn update_git_source(
        &self,
        request: &UpdateGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let resolved = match &request.path {
            Some(token) => Some(self.resolve_granted_path(
                token,
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            )?),
            None => None,
        };
        let outcome = sms_skills::update_source(
            self.process.as_ref(),
            &self.paths,
            &request.id,
            request.label.as_deref(),
            request.enabled,
            resolved.as_ref().map(|path| path.as_path()),
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        let Some(outcome) = outcome else {
            return Err(invalid(format!("unknown git source: {}", request.id)));
        };
        let mut receipt = git_save_receipt(
            "update_git_source",
            &outcome.action,
            &outcome.write,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            if let Some(token) = &request.path {
                self.path_grants.consume(token)?;
            }
        }
        Ok(receipt)
    }

    pub fn remove_git_source(
        &self,
        request: &RemoveGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let write = sms_skills::remove_source(&self.paths, &request.id, request.dry_run)?;
        let mut receipt = match write {
            Some(write) => yaml_write_receipt(
                "remove_git_source",
                "removed",
                &write,
                Sensitivity::Internal,
                self.clock.now(),
            ),
            None => make_receipt(
                "remove_git_source",
                vec![format!("git_source:{}", request.id)],
                if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Unchanged
                },
                false,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            ),
        };
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn set_primary_git_source(
        &self,
        request: &SetPrimaryGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.try_lock()?)
        };
        let outcome = sms_skills::set_primary_source(&self.paths, &request.id, request.dry_run)?
            .ok_or_else(|| invalid(format!("unknown git source: {}", request.id)))?;
        let mut receipt = git_save_receipt(
            "set_primary_git_source",
            &outcome.action,
            &outcome.write,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub async fn adopt_git_source(
        &self,
        request: &AdoptGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let outcome = sms_skills::adopt_unified_dir(
            self.process.as_ref(),
            &self.paths,
            None,
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        let mut receipt = git_save_receipt(
            "adopt_git_source",
            &outcome.action,
            &outcome.write,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub async fn discover_git_source(
        &self,
        request: &DiscoverGitSourceRequest,
    ) -> Result<GitSourceDiscovery, AppError> {
        let path = self.resolve_granted_path(
            &request.path,
            PathScope::UserSelectedRoot,
            PathGrantMode::Directory,
        )?;
        let result = sms_skills::discover_git_source(
            self.process.as_ref(),
            path.as_path(),
            &CancellationToken::new(),
        )
        .await;
        Ok(result)
    }

    pub async fn check_git_sources(
        &self,
        request: &CheckGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        sms_skills::check_git_sources(
            self.process.as_ref(),
            &self.paths,
            request.id.as_deref(),
            false,
            &CancellationToken::new(),
        )
        .await
    }

    pub async fn pull_git_sources(
        &self,
        request: &PullGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut result = sms_skills::pull_git_sources(
            self.process.as_ref(),
            &self.paths,
            request.id.as_deref(),
            request.merge,
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        self.record_git_result(&mut result, "pull_git_sources", request.dry_run)?;
        Ok(result)
    }

    pub async fn commit_git_sources(
        &self,
        request: &CommitGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut result = sms_skills::commit_git_sources(
            self.process.as_ref(),
            &self.paths,
            request.message.as_deref(),
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        self.record_git_result(&mut result, "commit_git_sources", request.dry_run)?;
        Ok(result)
    }

    pub async fn push_git_sources(
        &self,
        request: &PushGitSourcesRequest,
    ) -> Result<GitSourcesResult, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut result = sms_skills::push_git_sources(
            self.process.as_ref(),
            &self.paths,
            request.id.as_deref(),
            request.dry_run,
            &CancellationToken::new(),
        )
        .await?;
        self.record_git_result(&mut result, "push_git_sources", request.dry_run)?;
        Ok(result)
    }

    pub async fn clone_git_source(
        &self,
        request: &CloneGitSourceRequest,
    ) -> Result<OperationReceipt, AppError> {
        if !request.dry_run {
            self.ensure_writable()?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            Some(self.lock_async().await)
        };
        let mut token_to_consume = None;
        let target = match &request.target {
            Some(token) => {
                let path = self.resolve_granted_path(
                    token,
                    PathScope::UserSelectedRoot,
                    PathGrantMode::Directory,
                )?;
                token_to_consume = Some(token.clone());
                path.as_path().to_path_buf()
            }
            None => {
                let raw_id = request
                    .url
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("source")
                    .trim_end_matches(".git");
                let id: String = raw_id
                    .chars()
                    .filter(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
                    })
                    .take(80)
                    .collect();
                let id = id.trim_matches('.');
                let root = self.paths.data_root().join("git_clones");
                let target = root.join(if id.is_empty() { "source" } else { id });
                PathPolicy::new(AllowedRoots::new([root]), SymlinkPolicy::RejectSymlink)
                    .validate(&target)?;
                target
            }
        };
        let result = sms_skills::clone_source(
            self.process.as_ref(),
            &request.url,
            &target,
            None,
            request.branch.as_deref(),
            None,
            request.dry_run,
            &CancellationToken::new(),
        )
        .await;
        let status = if result.ok {
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            }
        } else {
            ReceiptStatus::Failed
        };
        let mut receipt = make_receipt(
            "clone_git_source",
            vec![path_string(&target)],
            status,
            result.ok && !request.dry_run,
            None,
            Sensitivity::Internal,
            (!result.ok).then(|| execution(result.message.clone())),
            self.clock.now(),
        );
        if !request.dry_run && result.ok {
            self.record_receipt(&mut receipt)?;
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        if !result.ok {
            return Err(execution(result.message));
        }
        Ok(receipt)
    }

    fn record_git_result(
        &self,
        result: &mut GitSourcesResult,
        action: &str,
        dry_run: bool,
    ) -> Result<(), AppError> {
        if dry_run || result.receipt.is_some() {
            return Ok(());
        }
        let changed = result
            .results
            .iter()
            .filter(|row| row.ok && matches!(row.state.as_str(), "pulled" | "committed" | "pushed"))
            .count();
        let failed = result.summary.failed;
        let status = if failed > 0 {
            ReceiptStatus::Partial
        } else if changed == 0 {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let targets: Vec<String> = result.results.iter().map(|row| row.id.clone()).collect();
        let mut receipt = make_receipt(
            action,
            targets,
            status,
            changed > 0,
            None,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        self.record_receipt(&mut receipt)?;
        result.receipt = Some(receipt);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Additional AI, rules, tool-path and client-path use cases
    // -----------------------------------------------------------------------

    pub fn add_ai_turn_extra(
        &self,
        request: &AiTurnExtraRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let mut receipt =
            self.ai_prefs
                .attach_extra(&request.key, request.value.clone(), request.dry_run)?;
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn ai_vote(&self, request: &AiVoteRequest) -> Result<OperationReceipt, AppError> {
        let vote = request.vote.trim().to_ascii_lowercase();
        if !matches!(vote.as_str(), "up" | "down") {
            return Err(invalid("AI vote must be 'up' or 'down'"));
        }
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let mut receipt = self.ai_prefs.append_turn(
            AiChatTurn {
                advice: None,
                at: None,
                error: None,
                has_images: None,
                images: Vec::new(),
                organize: None,
                pending: None,
                reasoning: None,
                role: "vote".to_string(),
                text: vote,
                tokens: None,
                tools: None,
            },
            request.dry_run,
        )?;
        receipt.action = "ai_vote".to_string();
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn list_ai_images(&self) -> Result<AiImagesView, AppError> {
        self.ai_prefs.list_images()
    }

    pub fn audit_shared_rules(&self) -> Result<SharedRulesAudit, AppError> {
        let registry = sms_config::builtin_registry(sms_config::RegistryPlatform::current())?;
        let content = sms_config::read_shared_content(&self.paths)?;
        let audit = sms_config::shared_audit(&self.paths, Some(&content), &registry)?;
        Ok(sms_config::shared_audit_dto(&audit))
    }

    pub fn list_tool_paths(&self) -> Result<ToolPathsView, AppError> {
        let config = self.load_config()?;
        let parsed = parse_tool_paths(config.get("tool_paths"));
        Ok(ToolPathsView {
            clients: parsed
                .into_iter()
                .map(|(name, fields)| ToolPathClient { fields, name })
                .collect(),
        })
    }

    pub fn set_tool_path(
        &self,
        request: &SetToolPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.set_tool_path_internal(
            &request.client,
            &request.field,
            &request.values,
            request.dry_run,
            "set_tool_path",
        )
    }

    pub fn reset_tool_path(
        &self,
        request: &ResetToolPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.reset_tool_path_internal(
            &request.client,
            &request.field,
            request.dry_run,
            "reset_tool_path",
            true,
        )
    }

    pub fn set_client_path(
        &self,
        request: &SetClientPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        let field = request.field.trim();
        if field == "commands" {
            return Err(invalid(
                "set_client_path accepts path fields only; use set_tool_path for commands",
            ));
        }
        canonical_tool_path_field(field)?;
        let values: Vec<ToolPathValue> = request
            .values
            .iter()
            .cloned()
            .map(ToolPathValue::Path)
            .collect();
        self.set_tool_path_internal(
            &request.name,
            field,
            &values,
            request.dry_run,
            "set_client_path",
        )
    }

    pub fn reset_client_path(
        &self,
        request: &ResetClientPathRequest,
    ) -> Result<OperationReceipt, AppError> {
        let field = request.field.trim();
        if field == "commands" {
            return Err(invalid(
                "reset_client_path accepts path fields only; use reset_tool_path for commands",
            ));
        }
        self.reset_tool_path_internal(
            &request.name,
            field,
            request.dry_run,
            "reset_client_path",
            false,
        )
    }

    pub fn set_client_disabled(
        &self,
        request: &SetClientDisabledRequest,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(&request.name, "client name")?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let target = self.overlay_target()?;
        let existing = read_yaml_object_or_empty(&target)?;
        let mut disabled = disabled_tools_from_config(&existing)?;
        let wanted = sms_config::normalized_name(&client);
        let prior_len = disabled.len();
        if request.disabled {
            if !disabled
                .iter()
                .any(|item| sms_config::normalized_name(item) == wanted)
            {
                disabled.push(client.clone());
            }
        } else {
            disabled.retain(|item| sms_config::normalized_name(item) != wanted);
        }
        let changed = disabled.len() != prior_len;
        if !changed {
            return Ok(make_receipt(
                "set_client_disabled",
                vec![path_string(&target)],
                if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Unchanged
                },
                false,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            ));
        }
        let value = if disabled.is_empty() {
            None
        } else {
            Some(Value::Array(
                disabled.into_iter().map(Value::String).collect(),
            ))
        };
        let rendered = render_overlay_key_update(&target, "disabled_tools", value.as_ref())?;
        let backup = if request.dry_run {
            None
        } else {
            let write = sms_config::atomic_write_yaml(
                &target,
                rendered.as_bytes(),
                sms_config::yaml_file_mode(&target, 0o600),
                true,
            )?;
            let mut backup = write.backup.clone();
            if target == self.paths.local_overrides_path() {
                if let Some(registration) = sms_config::register_profile_source(
                    &self.paths.config_path(),
                    self.paths.user_home(),
                    &target,
                    false,
                )? {
                    if backup.is_none() {
                        backup = registration.backup;
                    }
                }
            }
            backup
        };
        let mut receipt = make_receipt(
            "set_client_disabled",
            vec![path_string(&target)],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup_record_from_path(backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    fn set_tool_path_internal(
        &self,
        client: &str,
        field: &str,
        values: &[ToolPathValue],
        dry_run: bool,
        action: &str,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(client, "client name")?;
        let canonical_field = canonical_tool_path_field(field)?;
        if values.is_empty() {
            return Err(invalid("tool path values must not be empty"));
        }
        let mut tokens = Vec::new();
        let encoded: Vec<String> = if canonical_field == "commands" {
            let mut commands = Vec::new();
            for value in values {
                let ToolPathValue::Command(command) = value else {
                    return Err(invalid(
                        "field 'commands' accepts only ToolPathValue::Command",
                    ));
                };
                let command = validate_client_command(command)?;
                if !commands.iter().any(|existing| existing == &command) {
                    commands.push(command);
                }
            }
            commands
        } else {
            let directory = matches!(canonical_field, "app_bundles" | "skills_path");
            let mut paths = Vec::new();
            for value in values {
                let ToolPathValue::Path(token) = value else {
                    return Err(invalid(format!(
                        "path field '{canonical_field}' accepts only ToolPathValue::Path"
                    )));
                };
                let resolved = if directory {
                    self.resolve_granted_path(
                        token,
                        PathScope::UserSelectedRoot,
                        PathGrantMode::Directory,
                    )?
                } else {
                    self.resolve_granted_file_for_write(token, PathScope::UserSelectedRoot)?
                };
                let rendered = path_string(resolved.as_path());
                if !paths.iter().any(|existing| existing == &rendered) {
                    paths.push(rendered);
                }
                if !tokens.contains(token) {
                    tokens.push(token.clone());
                }
            }
            paths
        };

        let _guard = if dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let target = self.overlay_target()?;
        let existing = read_yaml_object_or_empty(&target)?;
        let mut tool_paths = Map::new();
        if let Some(Value::Object(clients)) = existing.get("tool_paths") {
            tool_paths = clients.clone();
        }
        let existing_key = tool_paths
            .keys()
            .find(|key| sms_config::normalized_name(key) == sms_config::normalized_name(&client))
            .cloned()
            .unwrap_or_else(|| client.clone());
        let mut fields = match tool_paths.remove(&existing_key) {
            Some(Value::Object(fields)) => fields,
            _ => Map::new(),
        };
        fields.insert(
            canonical_field.to_string(),
            Value::Array(encoded.into_iter().map(Value::String).collect()),
        );
        tool_paths.insert(existing_key, Value::Object(fields));
        let rendered =
            render_overlay_key_update(&target, "tool_paths", Some(&Value::Object(tool_paths)))?;
        let backup = if dry_run {
            None
        } else {
            let write = sms_config::atomic_write_yaml(
                &target,
                rendered.as_bytes(),
                sms_config::yaml_file_mode(&target, 0o600),
                true,
            )?;
            let mut backup = write.backup.clone();
            if target == self.paths.local_overrides_path() {
                if let Some(registration) = sms_config::register_profile_source(
                    &self.paths.config_path(),
                    self.paths.user_home(),
                    &target,
                    false,
                )? {
                    if backup.is_none() {
                        backup = registration.backup;
                    }
                }
            }
            backup
        };
        let mut receipt = make_receipt(
            action,
            vec![path_string(&target)],
            if dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !dry_run,
            backup_record_from_path(backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !dry_run {
            self.record_receipt(&mut receipt)?;
            let mut consumed = BTreeSet::new();
            for token in &tokens {
                if consumed.insert(token.clone()) {
                    self.path_grants.consume(token)?;
                }
            }
        }
        Ok(receipt)
    }

    fn reset_tool_path_internal(
        &self,
        client: &str,
        field: &str,
        dry_run: bool,
        action: &str,
        allow_commands: bool,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(client, "client name")?;
        let field = field.trim();
        let reset_all = field == "all";
        let canonical_field = if reset_all {
            "all"
        } else if field == "commands" {
            if !allow_commands {
                return Err(invalid(
                    "reset_client_path does not manage commands; use reset_tool_path",
                ));
            }
            "commands"
        } else {
            canonical_tool_path_field(field)?
        };
        let _guard = if dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let target = self.overlay_target()?;
        let existing = read_yaml_object_or_empty(&target)?;
        let mut tool_paths = match existing.get("tool_paths") {
            Some(Value::Object(clients)) => clients.clone(),
            _ => Map::new(),
        };
        let existing_key = tool_paths
            .keys()
            .find(|key| sms_config::normalized_name(key) == sms_config::normalized_name(&client))
            .cloned();
        let mut changed = false;
        if let Some(key) = existing_key {
            if reset_all {
                changed = tool_paths.remove(&key).is_some();
            } else if let Some(Value::Object(fields)) = tool_paths.get_mut(&key) {
                changed = fields.remove(canonical_field).is_some();
                if fields.is_empty() {
                    tool_paths.remove(&key);
                }
            }
        }
        if !changed {
            return Ok(make_receipt(
                action,
                vec![path_string(&target)],
                if dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Unchanged
                },
                false,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            ));
        }
        let value = if tool_paths.is_empty() {
            None
        } else {
            Some(Value::Object(tool_paths))
        };
        let rendered = render_overlay_key_update(&target, "tool_paths", value.as_ref())?;
        let backup = if dry_run {
            None
        } else {
            let write = sms_config::atomic_write_yaml(
                &target,
                rendered.as_bytes(),
                sms_config::yaml_file_mode(&target, 0o600),
                true,
            )?;
            write.backup
        };
        let mut receipt = make_receipt(
            action,
            vec![path_string(&target)],
            if dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !dry_run,
            backup_record_from_path(backup.as_deref(), true),
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    fn overlay_target(&self) -> Result<PathBuf, AppError> {
        let trunk = sms_config::load_yaml_value(&self.paths.config_path())?;
        sms_config::overlays::overlay_target(
            &self.paths.config_path(),
            &trunk,
            self.paths.user_home(),
            &self.paths.local_overrides_path(),
        )
    }

    // -----------------------------------------------------------------------
    // Additional MCP inventory, removal, market and probe use cases
    // -----------------------------------------------------------------------

    pub async fn get_mcp_market(
        &self,
        request: &McpMarketRequest,
    ) -> Result<McpMarketPage, AppError> {
        self.get_mcp_market_with_dry_run(request, false).await
    }

    pub async fn get_mcp_market_with_dry_run(
        &self,
        request: &McpMarketRequest,
        dry_run: bool,
    ) -> Result<McpMarketPage, AppError> {
        let mode = request.mode.trim().to_ascii_lowercase();
        let cancel = CancellationToken::new();
        let deadline = Instant::now() + NETWORK_DEADLINE;
        match mode.as_str() {
            "featured" => {
                self.mcp_market
                    .featured_with_cache(60, cancel, deadline, !dry_run)
                    .await
            }
            "search" => {
                let query = request
                    .query
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| invalid("MCP market search requires a query"))?;
                self.mcp_market.search(query, 60, cancel, deadline).await
            }
            _ => Err(invalid("MCP market mode must be 'featured' or 'search'")),
        }
    }

    pub async fn mcp_market_install(
        &self,
        request: &McpMarketInstallRequest,
    ) -> Result<OperationReceipt, AppError> {
        let registry_name = request.registry_name.trim();
        if registry_name.is_empty() {
            return Err(invalid("MCP market registry name must not be empty"));
        }
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.lock_async().await)
        };
        let before_ids = self.receipt_ids();
        let installer = EndpointLibraryMarketInstaller::new(self.mcp_runtime.endpoint_context());
        let outcome = self
            .mcp_market
            .install(
                registry_name,
                request.dry_run,
                Some(&installer),
                CancellationToken::new(),
                Instant::now() + NETWORK_DEADLINE,
            )
            .await?;
        if request.dry_run {
            return Ok(make_receipt(
                "mcp_market_install",
                vec![outcome.plan.key.clone()],
                ReceiptStatus::Planned,
                false,
                None,
                Sensitivity::Secret,
                None,
                self.clock.now(),
            ));
        }
        if outcome.applied {
            if let Some(receipt) = self.newest_receipt_not_in(&before_ids) {
                return Ok(receipt);
            }
        }
        let status = if outcome.applied {
            ReceiptStatus::Succeeded
        } else {
            ReceiptStatus::Unchanged
        };
        let target = outcome
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.key.clone())
            .unwrap_or_else(|| outcome.plan.key.clone());
        let mut receipt = make_receipt(
            "mcp_market_install",
            vec![target],
            status,
            outcome.applied,
            None,
            Sensitivity::Secret,
            None,
            self.clock.now(),
        );
        if outcome.applied {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn remove_mcp_entry(
        &self,
        request: &RemoveMcpEntryRequest,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(&request.client, "client name")?;
        let key = request.key.trim();
        if key.is_empty() {
            return Err(invalid("MCP entry key must not be empty"));
        }
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let result = sms_mcp::remove_entries_by_client(
            &context,
            &self.paths,
            &config,
            &client,
            &[key.to_string()],
            request.force_high_risk,
            request.dry_run,
        )?;
        self.removal_receipt("remove_mcp_entry", result, request.dry_run)
    }

    pub fn remove_mcp_class(
        &self,
        request: &RemoveMcpClassRequest,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(&request.client, "client name")?;
        let class = request.mcp_class.trim().to_ascii_lowercase();
        if !matches!(class.as_str(), "attached" | "legacy" | "unmanaged") {
            return Err(invalid(
                "MCP class must be 'attached', 'legacy' or 'unmanaged'",
            ));
        }
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let result = sms_mcp::remove_class_by_client(
            &context,
            &self.paths,
            &config,
            &client,
            &class,
            request.include_high_risk,
            request.dry_run,
        )?;
        self.removal_receipt("remove_mcp_class", result, request.dry_run)
    }

    pub fn remove_legacy_mcp(
        &self,
        request: &RemoveLegacyMcpRequest,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(&request.client, "client name")?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let context = self.mcp_runtime.endpoint_context();
        let detector = sms_config::bootstrap::FilesystemInstallDetector::from_paths(&self.paths);
        let results = sms_mcp::remove_legacy_mcp_clients(
            &context,
            &self.paths,
            &config,
            &FixClientsOptions {
                dry_run: request.dry_run,
                client: Some(client.clone()),
                detector: Some(Arc::new(detector)),
                ..FixClientsOptions::default()
            },
        )?;
        if results.is_empty() {
            return Err(invalid(format!("unknown client: {client}")));
        }
        let receipt = self.fix_results_receipt("remove_legacy_mcp", results, request.dry_run)?;
        Ok(receipt)
    }

    pub fn cleanup_config(
        &self,
        request: &CleanupConfigRequest,
    ) -> Result<OperationReceipt, AppError> {
        let client = validate_label_name(&request.client, "client name")?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let config = self.load_config()?;
        let detector = sms_config::bootstrap::FilesystemInstallDetector::from_paths(&self.paths);
        let result = sms_config::cleanup_config_only_client(
            &self.paths,
            &config,
            &client,
            &detector,
            request.dry_run,
        )?;
        if result.status == "error" {
            return Err(invalid(result.message));
        }
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else {
            match result.status.as_str() {
                "ok" => ReceiptStatus::Succeeded,
                "skip" | "unchanged" => ReceiptStatus::Unchanged,
                _ => ReceiptStatus::Failed,
            }
        };
        let backup = result
            .backup
            .as_deref()
            .and_then(|paths| paths.split(',').next())
            .and_then(|path| backup_file_record(Path::new(path.trim()), true).ok());
        let target = if result.path.trim().is_empty() {
            client
        } else {
            result.path.clone()
        };
        let mut receipt = make_receipt(
            "cleanup_config",
            vec![target],
            status,
            status == ReceiptStatus::Succeeded,
            backup,
            Sensitivity::Secret,
            None,
            self.clock.now(),
        );
        if status == ReceiptStatus::Succeeded && !request.dry_run {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub async fn probe_endpoints(
        &self,
        request: &ProbeRequest,
    ) -> Result<EndpointProbeSummary, AppError> {
        let config = self.load_config()?;
        let records = sms_mcp::endpoint_records(&config)?;
        let requested: Vec<String> = request
            .endpoint_keys
            .iter()
            .map(|key| key.trim().to_string())
            .filter(|key| !key.is_empty())
            .collect();
        let selected = if requested.is_empty() {
            records
        } else {
            let by_key: BTreeMap<&str, &EndpointRecord> = records
                .iter()
                .map(|record| (record.key.as_str(), record))
                .collect();
            let mut selected = Vec::new();
            for key in requested {
                let record = by_key
                    .get(key.as_str())
                    .ok_or_else(|| invalid(format!("unknown endpoint key: {key}")))?;
                if !selected
                    .iter()
                    .any(|item: &EndpointRecord| item.key == *record.key)
                {
                    selected.push((*record).clone());
                }
            }
            selected
        };
        let timeout_override = request
            .timeout_ms
            .map(|timeout_ms| Duration::from_millis(timeout_ms.clamp(100, 60_000)));
        let context = ProbeContext::new(self.http.clone(), self.process.clone());
        let results = sms_mcp::probe_endpoint_status(
            &selected,
            &config,
            self.secrets.as_ref(),
            &context,
            CancellationToken::new(),
            timeout_override,
        )
        .await;
        let summary = sms_mcp::endpoint_status_summary(&results);
        Ok(EndpointProbeSummary { results, summary })
    }

    fn receipt_ids(&self) -> BTreeSet<String> {
        self.journal
            .list(None, 200)
            .map(|page| page.items.into_iter().map(|receipt| receipt.id).collect())
            .unwrap_or_default()
    }

    fn newest_receipt_not_in(&self, known: &BTreeSet<String>) -> Option<OperationReceipt> {
        let page = self.journal.list(None, 50).ok()?;
        page.items
            .into_iter()
            .find(|receipt| !known.contains(&receipt.id))
    }

    fn removal_receipt(
        &self,
        action: &str,
        result: sms_mcp::RemovalResult,
        dry_run: bool,
    ) -> Result<OperationReceipt, AppError> {
        match result.status.as_str() {
            "error" => Err(execution(result.message)),
            "refused" => Err(blocked(result.message)),
            "dry-run" => Ok(result.receipt.unwrap_or_else(|| {
                make_receipt(
                    action,
                    vec![result.path],
                    ReceiptStatus::Planned,
                    false,
                    result.backup.clone(),
                    Sensitivity::Secret,
                    None,
                    self.clock.now(),
                )
            })),
            "unchanged" => Ok(result.receipt.unwrap_or_else(|| {
                make_receipt(
                    action,
                    vec![result.path],
                    ReceiptStatus::Unchanged,
                    false,
                    None,
                    Sensitivity::Secret,
                    None,
                    self.clock.now(),
                )
            })),
            "partial" => {
                let mut receipt = make_receipt(
                    action,
                    vec![result.path],
                    ReceiptStatus::Partial,
                    !result.removed.is_empty(),
                    result.backup.clone(),
                    Sensitivity::Secret,
                    Some(execution(result.message.clone())),
                    self.clock.now(),
                );
                receipt.recovery = Some(RecoveryHint {
                    clients: vec![result.client],
                    kind: RecoveryKind::RestoreBackup,
                    message: Some(result.message.clone()),
                    path: result.backup.as_ref().map(|backup| backup.path.clone()),
                    skill: None,
                });
                if !dry_run {
                    self.record_receipt(&mut receipt)?;
                }
                Ok(receipt)
            }
            "updated" | "ok" => {
                if let Some(receipt) = result.receipt {
                    return Ok(receipt);
                }
                let mut receipt = make_receipt(
                    action,
                    vec![result.path],
                    if dry_run {
                        ReceiptStatus::Planned
                    } else {
                        ReceiptStatus::Succeeded
                    },
                    !result.removed.is_empty() && !dry_run,
                    result.backup.clone(),
                    Sensitivity::Secret,
                    None,
                    self.clock.now(),
                );
                if !dry_run && !result.removed.is_empty() {
                    self.record_receipt(&mut receipt)?;
                }
                Ok(receipt)
            }
            _ => Err(execution(result.message)),
        }
    }

    fn fix_results_receipt(
        &self,
        action: &str,
        results: Vec<sms_mcp::FixResult>,
        dry_run: bool,
    ) -> Result<OperationReceipt, AppError> {
        if results.len() == 1 {
            if let Some(receipt) = results[0].receipt.clone() {
                return Ok(receipt);
            }
        }
        let mut items = Vec::new();
        let mut targets = Vec::new();
        let mut changed = Vec::new();
        let mut backup = None;
        for result in &results {
            let status = match result.status.as_str() {
                "updated" | "created" | "fixed" => ReceiptStatus::Succeeded,
                "dry-run" => ReceiptStatus::Planned,
                "unchanged" | "not-installed" | "skip" => ReceiptStatus::Unchanged,
                "blocked" => ReceiptStatus::Blocked,
                _ => ReceiptStatus::Failed,
            };
            if result.changed {
                changed.push(result.path.clone());
            }
            if backup.is_none() {
                backup = result.backup.clone();
            }
            let target = if result.path.is_empty() {
                result.name.clone()
            } else {
                result.path.clone()
            };
            targets.push(target.clone());
            items.push(OperationTargetReceipt {
                backup: result.backup.clone(),
                changed: result.changed,
                error: result.error.clone(),
                recovery: None,
                status,
                target,
                verification: verification_for(status),
            });
        }
        let status = if dry_run {
            ReceiptStatus::Planned
        } else if items
            .iter()
            .any(|item| item.status == ReceiptStatus::Failed)
        {
            ReceiptStatus::Failed
        } else if items
            .iter()
            .any(|item| item.status == ReceiptStatus::Blocked)
        {
            ReceiptStatus::Partial
        } else if changed.is_empty() {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let mut receipt = OperationReceipt {
            action: action.to_string(),
            backup,
            changed,
            id: uuid::Uuid::new_v4().to_string(),
            items,
            occurred_at: self.clock.now(),
            recovery: None,
            sensitivity: Sensitivity::Secret,
            status,
            targets,
            verification: verification_for(status),
        };
        if !dry_run && status == ReceiptStatus::Succeeded {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    // -----------------------------------------------------------------------
    // Ignored changes and click log
    // -----------------------------------------------------------------------

    pub fn list_ignored(&self) -> Result<IgnoredChangesView, AppError> {
        Ok(sms_audit::list_ignored(&self.paths))
    }

    pub fn ignore_change(
        &self,
        request: &IgnoreChangeRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.apply_ignore_change("ignore_change", request)
    }

    pub fn unignore_change(
        &self,
        request: &IgnoreChangeRequest,
    ) -> Result<OperationReceipt, AppError> {
        self.apply_ignore_change("unignore_change", request)
    }

    fn apply_ignore_change(
        &self,
        action: &str,
        request: &IgnoreChangeRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let outcome = sms_audit::apply_ignore_change(&self.paths, request)?;
        let backup = outcome.receipt.clone().and_then(|receipt| receipt.backup);
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if outcome.changed {
            ReceiptStatus::Succeeded
        } else {
            ReceiptStatus::Unchanged
        };
        let mut receipt = make_receipt(
            action,
            vec![path_string(&self.paths.ignored_changes_path())],
            status,
            outcome.changed && !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run && outcome.changed {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn prune_ignored(
        &self,
        request: &PruneIgnoredRequest,
    ) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let current = self.get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })?;
        let raw_diff = match sms_audit::inspect_last_snapshot(&self.paths) {
            sms_audit::SnapshotBaselineLoad::Missing => SnapshotDiff {
                agents: Vec::new(),
                mcp: Vec::new(),
                skills: Vec::new(),
            },
            sms_audit::SnapshotBaselineLoad::Corrupt(reason) => {
                return Err(AppError::new(
                    ErrorCode::SnapshotCorrupt,
                    "last snapshot is corrupt; ignored changes cannot be pruned safely",
                )
                .with_detail(reason));
            }
            sms_audit::SnapshotBaselineLoad::Loaded(baseline) => {
                let previous = snapshot_from_baseline(&current, &baseline);
                sms_audit::compare_snapshot(Some(&previous), &current).dimensions
            }
        };
        let outcome = sms_audit::prune_ignored(&self.paths, &raw_diff, request.dry_run)?;
        let backup = outcome.receipt.clone().and_then(|receipt| receipt.backup);
        let status = if request.dry_run {
            ReceiptStatus::Planned
        } else if outcome.changed {
            ReceiptStatus::Succeeded
        } else {
            ReceiptStatus::Unchanged
        };
        let mut receipt = make_receipt(
            "prune_ignored",
            vec![path_string(&self.paths.ignored_changes_path())],
            status,
            outcome.changed && !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run && outcome.changed {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn record_click_events(
        &self,
        request: &RecordClickEventsRequest,
    ) -> Result<ClickLogReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let service =
            sms_data::ClickLogService::from_paths(&self.paths).with_clock(self.clock.clone());
        let mut receipt = service.record_request(request)?;
        if !request.dry_run && receipt.recorded > 0 {
            if let Some(op) = receipt.receipt.as_mut() {
                self.record_receipt(op)?;
            }
        }
        Ok(receipt)
    }

    pub fn get_click_log_summary(&self) -> Result<ClickLogSummary, AppError> {
        sms_data::ClickLogService::from_paths(&self.paths).summary()
    }

    // -----------------------------------------------------------------------
    // Additional skill, backup, merge, insight and provenance use cases
    // -----------------------------------------------------------------------

    pub fn toggle_skill(&self, request: &ToggleSkillRequest) -> Result<OperationReceipt, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        let client = validate_label_name(&request.client, "client name")?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let (config, unified) = self.load_config_and_unified()?;
        let tool = sms_audit::load_effective_tools(&self.paths, &config)?
            .into_iter()
            .find(|tool| {
                sms_config::normalized_name(&tool.name) == sms_config::normalized_name(&client)
            })
            .ok_or_else(|| invalid(format!("unknown client: {client}")))?;
        let target = sms_skills::toggle::SkillClientTarget {
            name: tool.name,
            skills_paths: tool.skills_paths,
            fix_supported: tool.fix_supported,
        };
        let result = if request.enabled {
            sms_skills::toggle::enable_skill(&target, &skill, &unified, request.dry_run)
        } else {
            sms_skills::toggle::disable_skill(&target, &skill, &unified, request.dry_run)
        };
        if result.status == "error" {
            return Err(execution(result.message));
        }
        if result.status == "unsupported" {
            return Err(blocked(result.message));
        }
        let status = match result.status.as_str() {
            "updated" => {
                if request.dry_run {
                    ReceiptStatus::Planned
                } else {
                    ReceiptStatus::Succeeded
                }
            }
            "dry-run" => ReceiptStatus::Planned,
            _ => ReceiptStatus::Unchanged,
        };
        let target_path = if result.path.trim().is_empty() {
            client
        } else {
            result.path.clone()
        };
        let mut receipt = make_receipt(
            "toggle_skill",
            vec![target_path],
            status,
            status == ReceiptStatus::Succeeded,
            None,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if result.status == "skip" {
            receipt.recovery = Some(RecoveryHint {
                clients: vec![target.name.clone()],
                kind: RecoveryKind::Retry,
                message: Some(result.message),
                path: None,
                skill: Some(skill),
            });
        }
        if !request.dry_run && status == ReceiptStatus::Succeeded {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn migrate_skill_links(
        &self,
        request: &MigrateSkillLinksRequest,
    ) -> Result<OperationReceipt, AppError> {
        let mut receipt = self.fix_skill_links(&FixSkillLinksRequest {
            client: request.client.clone(),
            dry_run: request.dry_run,
        })?;
        receipt.action = "migrate_skill_links".to_string();
        Ok(receipt)
    }

    pub fn preview_fix_skill_links(
        &self,
        request: &PreviewFixSkillLinksRequest,
    ) -> Result<SkillFixPreview, AppError> {
        let (config, unified) = self.load_config_and_unified()?;
        let wanted = request
            .client
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let mut matched = 0usize;
        let mut scan = Vec::new();
        for tool in sms_audit::load_effective_tools(&self.paths, &config)? {
            if wanted.is_some_and(|name| {
                sms_config::normalized_name(name) != sms_config::normalized_name(&tool.name)
            }) {
                continue;
            }
            matched += 1;
            let target = sms_skills::toggle::SkillClientTarget {
                name: tool.name.clone(),
                skills_paths: tool.skills_paths.clone(),
                fix_supported: tool.fix_supported,
            };
            let result = sms_skills::migrate::migrate_client_links(&target, &unified, true);
            scan.push(SkillFixItem {
                action: "migrate_skill_links".to_string(),
                error: (result.status == "error").then(|| result.message.clone()),
                path: result.path,
                status: result.status,
                tool: tool.name,
            });
        }
        if wanted.is_some() && matched == 0 {
            return Err(invalid(format!(
                "unknown client: {}",
                wanted.unwrap_or_default()
            )));
        }
        let changed_count = scan.iter().filter(|item| item.status == "dry-run").count();
        Ok(SkillFixPreview {
            changed_count,
            dry_run: request.dry_run,
            scan,
        })
    }

    pub fn export_skill(&self, request: &ExportSkillRequest) -> Result<OperationReceipt, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let (_, unified) = self.load_config_and_unified()?;
        let source = unified.join(&skill);
        let metadata = fs::symlink_metadata(&source)
            .map_err(|_| invalid(format!("unknown skill: {skill}")))?;
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(blocked("skill export source must be a regular directory"));
        }
        let mut token_to_consume = None;
        let destination = match &request.destination {
            Some(token) => {
                let resolved =
                    self.resolve_granted_file_for_write(token, PathScope::UserSelectedRoot)?;
                token_to_consume = Some(token.clone());
                resolved.as_path().to_path_buf()
            }
            None => {
                let stamp = format!(
                    "{}-{}",
                    self.clock.now().format("%Y%m%d-%H%M%S"),
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                );
                unified.join("_backup").join(format!("{skill}-{stamp}.zip"))
            }
        };
        let archive = build_skill_zip(&source, &skill)?;
        let mut backup = None;
        if !request.dry_run {
            let parent = destination
                .parent()
                .ok_or_else(|| invalid("skill export destination has no parent"))?;
            ensure_directory_for_write(parent)?;
            let write = AtomicFileStore::always().atomic_write_with_options(
                &destination,
                &archive,
                FileMode::Exact(0o644),
                AtomicWriteOptions { backup: true },
            )?;
            backup = write.backup;
        }
        let mut receipt = make_receipt(
            "export_skill",
            vec![path_string(&destination)],
            if request.dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Succeeded
            },
            !request.dry_run,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run {
            self.record_receipt(&mut receipt)?;
            if let Some(token) = token_to_consume {
                self.path_grants.consume(&token)?;
            }
        }
        Ok(receipt)
    }

    pub fn rename_skill(&self, request: &RenameSkillRequest) -> Result<OperationReceipt, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        if request.new_name.is_none() && request.new_description.is_none() {
            return Err(invalid("rename_skill requires new_name or new_description"));
        }
        if let Some(new_name) = request.new_name.as_deref() {
            validate_skill_name(new_name)?;
        }
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let (_, unified) = self.load_config_and_unified()?;
        let result = sms_skills::backup::rename_workspace_skill_meta(
            &unified,
            &skill,
            request.new_name.as_deref(),
            request.new_description.as_deref(),
            request.dry_run,
        );
        if result.status == "error" {
            return Err(execution(result.message));
        }
        let status = if request.dry_run || result.status == "dry-run" {
            ReceiptStatus::Planned
        } else if result.status == "unchanged" {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let backup = (!result.backup.trim().is_empty())
            .then(|| backup_file_record(Path::new(&result.backup), false).ok())
            .flatten();
        let mut receipt = make_receipt(
            "rename_skill",
            vec![result.path.clone()],
            status,
            status == ReceiptStatus::Succeeded,
            backup,
            Sensitivity::Internal,
            None,
            self.clock.now(),
        );
        if !request.dry_run && status == ReceiptStatus::Succeeded {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn delete_skill(&self, request: &DeleteSkillRequest) -> Result<OperationReceipt, AppError> {
        let mut receipt = self.uninstall_skill(&UninstallSkillRequest {
            dry_run: request.dry_run,
            skill: request.skill.clone(),
        })?;
        receipt.action = "delete_skill".to_string();
        Ok(receipt)
    }

    pub fn list_skill_backups(
        &self,
        request: &ListSkillBackupsRequest,
    ) -> Result<SkillBackupList, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        let mut entries: Vec<SkillBackupEntry> =
            sms_skills::backup::list_upgrade_backups(&self.paths, &skill)
                .into_iter()
                .map(|entry| {
                    let verified = fs::symlink_metadata(&entry.path)
                        .map(|metadata| !is_link_like(&metadata) && metadata.is_dir())
                        .unwrap_or(false)
                        && sms_skills::backup::tree_hash(Path::new(&entry.path)).is_ok();
                    SkillBackupEntry {
                        backup_id: format!("{skill}/{}", entry.name),
                        bytes: entry.size,
                        created_at: entry.mtime.unwrap_or_else(|| self.clock.now()),
                        current: false,
                        path: entry.path,
                        skills: vec![skill.clone()],
                        verified,
                    }
                })
                .collect();
        entries.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.backup_id.cmp(&left.backup_id))
        });
        for (index, entry) in entries.iter_mut().enumerate() {
            entry.current = index == 0;
        }
        Ok(SkillBackupList {
            backups: entries,
            skill,
        })
    }

    pub fn restore_skill_backup(
        &self,
        request: &RestoreSkillBackupRequest,
    ) -> Result<OperationReceipt, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        let backup_id = request.backup_id.trim();
        if backup_id.is_empty() {
            return Err(invalid("skill backup_id must not be empty"));
        }
        let source_kind = skill_restore_kind(&skill, backup_id)?;
        let restored = self.restore_backup(&RestoreBackupRequest {
            backup_id: backup_id.to_string(),
            dry_run: request.dry_run,
            source_kind,
            target_name: Some(skill),
        })?;
        Ok(restored.receipt)
    }

    pub fn rollback_skill(
        &self,
        request: &RollbackSkillRequest,
    ) -> Result<OperationReceipt, AppError> {
        let skill = validate_skill_name(&request.skill)?;
        let backup_id = match request
            .backup_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(id) => id.to_string(),
            None => {
                let backups = self
                    .list_skill_backups(&ListSkillBackupsRequest {
                        skill: skill.clone(),
                    })?
                    .backups;
                if let Some(first) = backups.first() {
                    first.backup_id.clone()
                } else {
                    let overview = self.data_recovery_overview()?;
                    overview
                        .skill_workspace_backups
                        .iter()
                        .chain(overview.skill_workspace_trash.iter())
                        .find(|entry| {
                            entry
                                .backup_id
                                .split_once('/')
                                .map(|(_, name)| workspace_skill_name(name))
                                .is_some_and(|name| name.eq_ignore_ascii_case(&skill))
                        })
                        .map(|entry| entry.backup_id.clone())
                        .ok_or_else(|| {
                            invalid(format!("no backup is available for skill '{skill}'"))
                        })?
                }
            }
        };
        self.restore_skill_backup(&RestoreSkillBackupRequest {
            backup_id,
            dry_run: request.dry_run,
            skill,
        })
    }

    pub fn prune_skill_backups(
        &self,
        request: &PruneSkillBackupsRequest,
    ) -> Result<SkillBackupMaintenance, AppError> {
        let keep = request
            .keep
            .unwrap_or(sms_skills::backup::DEFAULT_BACKUP_KEEP as u32) as usize;
        if keep == 0 {
            return Err(invalid("backup retention count must be at least 1"));
        }
        let filter = request
            .skill
            .as_deref()
            .map(validate_skill_name)
            .transpose()?;
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let plan = plan_upgrade_backup_prune(&self.paths, keep, filter.as_deref())?;
        if !request.dry_run && !plan.pruned.is_empty() {
            if filter.is_none() {
                let _ = sms_skills::backup::prune_upgrade_backups(&self.paths, keep, false);
            } else {
                for (_, path) in &plan.pruned {
                    remove_upgrade_backup_snapshot(&self.paths, path, filter.as_deref())?;
                }
            }
        }
        let pruned: Vec<String> = plan.pruned.into_iter().map(|(id, _)| id).collect();
        let stats = self.get_skill_backup_stats()?;
        let mut receipt = None;
        if !request.dry_run && !pruned.is_empty() {
            let mut op = make_receipt(
                "prune_skill_backups",
                pruned.clone(),
                ReceiptStatus::Succeeded,
                true,
                None,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut op)?;
            receipt = Some(op);
        }
        Ok(SkillBackupMaintenance {
            dry_run: request.dry_run,
            kept: plan.kept,
            pruned,
            receipt,
            stats,
        })
    }

    pub fn get_skill_backup_stats(&self) -> Result<SkillBackupStats, AppError> {
        let summary = sms_skills::backup::upgrade_backup_stats(
            &self.paths,
            sms_skills::backup::DEFAULT_BACKUP_KEEP,
        );
        let mut latest_at = None;
        let root = self.paths.skill_upgrade_backups_dir();
        if let Ok(entries) = fs::read_dir(&root) {
            let mut skill_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    fs::symlink_metadata(path)
                        .is_ok_and(|metadata| !is_link_like(&metadata) && metadata.is_dir())
                })
                .collect();
            skill_dirs.sort();
            for skill_dir in skill_dirs {
                let Some(skill) = skill_dir.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                for entry in sms_skills::backup::list_upgrade_backups(&self.paths, skill) {
                    if let Some(mtime) = entry.mtime {
                        latest_at = Some(
                            latest_at.map_or(mtime, |current: DateTime<Utc>| current.max(mtime)),
                        );
                    }
                }
            }
        }
        Ok(SkillBackupStats {
            bytes: summary.bytes,
            count: summary.snapshots,
            latest_at,
        })
    }

    pub fn prune_skill_lock(
        &self,
        request: &PruneSkillLockRequest,
    ) -> Result<SkillLockPruneResult, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let result = sms_skills::market::prune_missing_registrations(&self.paths, request.dry_run)?;
        let backup = result
            .backup
            .as_deref()
            .and_then(|path| backup_file_record(Path::new(path), false).ok());
        let mut receipt = None;
        if !request.dry_run && result.removed > 0 {
            let mut op = make_receipt(
                "prune_skill_lock",
                vec![result.lock_path.clone()],
                ReceiptStatus::Succeeded,
                true,
                backup,
                Sensitivity::Internal,
                None,
                self.clock.now(),
            );
            self.record_receipt(&mut op)?;
            receipt = Some(op);
        }
        Ok(SkillLockPruneResult {
            dry_run: request.dry_run,
            receipt,
            removed_entries: result.names,
        })
    }

    pub fn merge_skills(&self, request: &MergeSkillsRequest) -> Result<OperationReceipt, AppError> {
        let _guard = if request.dry_run {
            None
        } else {
            self.ensure_writable()?;
            Some(self.try_lock()?)
        };
        let (_, unified) = self.load_config_and_unified()?;
        let keep: Vec<String> = request
            .keep
            .iter()
            .map(|name| validate_skill_name(name))
            .collect::<Result<_, _>>()?;
        let fold: Vec<String> = request
            .fold
            .iter()
            .map(|name| validate_skill_name(name))
            .collect::<Result<_, _>>()?;
        let result =
            if keep.is_empty() && (fold.is_empty() || (fold.len() == 1 && fold[0] == "all")) {
                sms_skills::merge::merge_all(&unified, request.dry_run, None)
            } else if keep.len() == 1 {
                sms_skills::merge::merge_group(&keep[0], &fold, &unified, request.dry_run, None)
            } else {
                return Err(invalid(
                    "merge_skills requires one keep skill or an 'all' request",
                ));
            };
        let status = if request.dry_run || result.status == "dry-run" {
            ReceiptStatus::Planned
        } else if result.status == "error" {
            ReceiptStatus::Failed
        } else if result.folded.is_empty() {
            ReceiptStatus::Unchanged
        } else {
            ReceiptStatus::Succeeded
        };
        let targets = if result.folded.is_empty() {
            keep
        } else {
            result.folded.clone()
        };
        let mut receipt = make_receipt(
            "merge_skills",
            targets,
            status,
            status == ReceiptStatus::Succeeded,
            None,
            Sensitivity::Internal,
            (status == ReceiptStatus::Failed).then(|| execution(result.message.clone())),
            self.clock.now(),
        );
        receipt.recovery = Some(RecoveryHint {
            clients: Vec::new(),
            kind: RecoveryKind::RestoreBackup,
            message: Some(result.message.clone()),
            path: None,
            skill: result.folded.first().cloned(),
        });
        if !request.dry_run && status == ReceiptStatus::Succeeded {
            self.record_receipt(&mut receipt)?;
        }
        Ok(receipt)
    }

    pub fn get_merge_advice(&self) -> Result<MergeAdvice, AppError> {
        let (_, usage) = self.scan_merge_usage_and_advice(None)?;
        Ok(usage)
    }

    pub fn get_skill_insight(
        &self,
        request: &SkillInsightRequest,
    ) -> Result<SkillInsightReport, AppError> {
        let (usage, advice) = self.scan_merge_usage_and_advice(request.since.clone())?;
        let cleanup_preview = self
            .cleanup
            .preview(
                &PreviewRequest {
                    filter: CleanupFilter::DEFAULT,
                    now: self.clock.now(),
                },
                &CancellationToken::new(),
            )
            .ok();
        Ok(SkillInsightReport {
            cleanup_preview,
            merge_advice: advice,
            usage,
        })
    }

    pub fn get_skill_provenance(&self) -> Result<SkillProvenance, AppError> {
        let lock_path = sms_skills::provenance::default_lock_path(self.paths.user_home());
        let (_, unified) = self.load_config_and_unified()?;
        let installed_total = if unified.is_dir() {
            Some(sms_skills::discover::repo_skill_names(&unified).len())
        } else {
            Some(0)
        };
        let payload = sms_skills::provenance::provenance_payload(&lock_path, installed_total);
        let unrecorded = payload
            .summary
            .unrecorded
            .or_else(|| {
                payload
                    .summary
                    .installed_total
                    .map(|total| total.saturating_sub(payload.summary.recorded))
            })
            .unwrap_or(0);
        Ok(SkillProvenance {
            groups: payload
                .groups
                .into_iter()
                .map(|group| SkillProvenanceGroup {
                    count: group.count,
                    skills: group
                        .skills
                        .into_iter()
                        .map(|record| SkillProvenanceItem {
                            installed_at: Some(record.installed_at),
                            name: record.name,
                        })
                        .collect(),
                    source: group.source,
                })
                .collect(),
            summary: SkillProvenanceSummary {
                installed_total: payload.summary.installed_total,
                recorded: payload.summary.recorded,
                sources: payload.summary.sources,
                unrecorded,
            },
        })
    }

    pub async fn get_market_featured(&self) -> Result<SkillMarketPage, AppError> {
        self.get_market_featured_with_dry_run(false).await
    }

    pub async fn get_market_featured_with_dry_run(
        &self,
        dry_run: bool,
    ) -> Result<SkillMarketPage, AppError> {
        let report = self
            .skill_market
            .featured_with_cache(60, false, &CancellationToken::new(), !dry_run)
            .await?;
        let skills_dir = self
            .load_config_and_unified()
            .map(|(_, unified)| unified)
            .unwrap_or_default();
        let results = report
            .results
            .into_iter()
            .map(|row| market_item_from_result(row, &skills_dir))
            .collect::<Vec<_>>();
        let total = results.len();
        Ok(SkillMarketPage {
            cache_hit: report.cache_hit,
            query: None,
            results,
            source: "skills.sh".to_string(),
            total,
        })
    }

    fn load_config_and_unified(&self) -> Result<(Value, PathBuf), AppError> {
        let config = self.load_config()?;
        let unified = resolve_unified_dir_from_config(&self.paths, &config)?;
        Ok((config, unified))
    }

    fn scan_merge_usage_and_advice(
        &self,
        since: Option<String>,
    ) -> Result<(UsageReport, MergeAdvice), AppError> {
        let cancel = CancellationToken::new();
        let paths = UsagePaths::from_app_paths(&self.paths);
        let options = UsageScanOptions {
            since,
            limit_files: None,
            now: Some(self.clock.now()),
        };
        let usage = sms_skills::usage::scan_usage_with_options(&paths, &options, &cancel, None)?;
        let merge_usage: sms_skills::merge::MergeUsageMap = usage
            .skills
            .iter()
            .map(|(name, row)| {
                (
                    name.clone(),
                    (row.load as u64, row.sessions as u64, row.last_used_utc),
                )
            })
            .collect();
        let installed: sms_skills::merge::MergeInstalledMap =
            sms_skills::market::list_installed(&self.paths)
                .map(|report| {
                    report
                        .installed
                        .into_iter()
                        .map(|row| {
                            (
                                row.name,
                                (
                                    row.registered,
                                    row.source.filter(|source| !source.trim().is_empty()),
                                ),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
        let (_, unified) = self.load_config_and_unified()?;
        let advice = sms_skills::merge::scan_advice(&unified, Some(&merge_usage), Some(&installed));
        Ok((usage, merge_advice_to_contract(advice)))
    }
}

const SAFE_CLIENT_COMMANDS: &[&str] = &[
    "aider",
    "claude",
    "cline",
    "code",
    "codex",
    "cursor",
    "devin",
    "dsh",
    "gemini",
    "goose",
    "kimi",
    "opencode",
    "qwen",
    "reasonix",
    "windsurf",
    "workbuddy",
    "zed",
];

fn validate_label_name(raw: &str, label: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid(format!("{} must not be empty", label)));
    }
    if trimmed != raw {
        return Err(invalid(format!(
            "{label} must not have leading or trailing whitespace"
        )));
    }
    if trimmed.len() > 160
        || trimmed.chars().any(char::is_control)
        || trimmed.contains(['/', '\\', '\0'])
        || matches!(trimmed, "." | "..")
    {
        return Err(invalid(format!("invalid {label}")));
    }
    Ok(trimmed.to_string())
}

fn validate_skill_name(raw: &str) -> Result<String, AppError> {
    validate_label_name(raw, "skill name")
}

fn canonical_tool_path_field(raw: &str) -> Result<&'static str, AppError> {
    match raw.trim() {
        "commands" => Ok("commands"),
        "app_bundles" => Ok("app_bundles"),
        "config_paths" => Ok("config_paths"),
        "skills_path" => Ok("skills_path"),
        "mcp_config_path" => Ok("mcp_config_path"),
        "rules_paths" => Ok("rules_paths"),
        _ => Err(invalid(
            "tool path field must be commands, app_bundles, config_paths, skills_path, mcp_config_path or rules_paths",
        )),
    }
}

fn validate_client_command(raw: &str) -> Result<String, AppError> {
    let command = raw.trim();
    if command.is_empty()
        || command != raw
        || command.len() > 128
        || command.starts_with('-')
        || !command.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        })
    {
        return Err(invalid(
            "client command name contains unsupported characters",
        ));
    }
    let lowered = command.to_ascii_lowercase();
    let known_registry_commands: BTreeSet<String> =
        sms_config::builtin_registry(sms_config::RegistryPlatform::current())
            .unwrap_or_default()
            .into_iter()
            .flat_map(|entry| entry.install.commands)
            .filter_map(|entry| {
                let trimmed = entry.trim();
                if trimmed.is_empty() || trimmed.contains(['/', '\\']) {
                    None
                } else {
                    Some(trimmed.to_ascii_lowercase())
                }
            })
            .collect();
    if !SAFE_CLIENT_COMMANDS.contains(&lowered.as_str())
        && !known_registry_commands.contains(&lowered)
    {
        return Err(blocked(
            "client command name is not in the allowed client command list",
        ));
    }
    Ok(command.to_string())
}

fn read_yaml_object_or_empty(path: &Path) -> Result<Map<String, Value>, AppError> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => {
            return Err(execution(format!(
                "cannot read {}: {error}",
                path.display()
            )));
        }
    };
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    match sms_config::yaml_doc::parse_yaml_tolerant(&raw)? {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(Map::new()),
        _ => Err(AppError::new(
            ErrorCode::ConfigError,
            "overlay root must be a mapping",
        )),
    }
}

fn render_overlay_key_update(
    path: &Path,
    key: &str,
    value: Option<&Value>,
) -> Result<String, AppError> {
    if path.is_file() {
        let raw = fs::read_to_string(path)
            .map_err(|error| execution(format!("cannot read {}: {error}", path.display())))?;
        if raw.trim().is_empty() {
            return match value {
                Some(value) => {
                    let mut object = Map::new();
                    object.insert(key.to_string(), value.clone());
                    sms_config::yaml_doc::emit_yaml_deterministic(&Value::Object(object))
                }
                None => Ok("{}\n".to_string()),
            };
        }
        let document = sms_config::yaml_doc::YamlSpanDocument::new(&raw)?;
        let rendered = match value {
            Some(value) => document.set_value(&[key], value)?,
            None => document.remove_key(&[key])?.unwrap_or(raw),
        };
        if rendered.trim().is_empty() {
            return Ok("{}\n".to_string());
        }
        sms_config::yaml_doc::validate_yaml(&rendered)?;
        return Ok(rendered);
    }
    match value {
        Some(value) => {
            let mut object = Map::new();
            object.insert(key.to_string(), value.clone());
            sms_config::yaml_doc::emit_yaml_deterministic(&Value::Object(object))
        }
        None => Ok("{}\n".to_string()),
    }
}

fn disabled_tools_from_config(config: &Map<String, Value>) -> Result<Vec<String>, AppError> {
    match config.get("disabled_tools") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => Ok(items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect()),
        Some(_) => Err(AppError::new(
            ErrorCode::ConfigError,
            "disabled_tools must be a list",
        )),
    }
}

fn snapshot_from_baseline(
    current: &ManagementSnapshot,
    baseline: &sms_audit::SnapshotBaseline,
) -> ManagementSnapshot {
    let agents = baseline
        .agents
        .iter()
        .map(|agent| AgentSnapshot {
            aliases: Vec::new(),
            app_paths: Vec::new(),
            auto_configurable: false,
            cli_paths: Vec::new(),
            config_paths: Vec::new(),
            expanded_paths: Vec::new(),
            fix_supported: false,
            has_explicit_attach: false,
            install_state: agent.install_state.clone(),
            installed: agent.installed,
            is_agent: true,
            mcp_attach: Vec::new(),
            mcp_config_path: None,
            name: agent.name.clone(),
            skill_link_form: SkillLinkForm::Unknown,
            skills_compliant: false,
            skills_dir_found: false,
            skills_enabled_count: 0,
            skills_paths: Vec::new(),
            skills_total: 0,
            supports_mcp: false,
            r#type: String::new(),
        })
        .collect();
    let mcp_clients = baseline
        .mcp_clients
        .iter()
        .map(|client| McpClientState {
            auto_configurable: false,
            config_path: None,
            expected_attach: Vec::new(),
            format: String::new(),
            missing_attach: Vec::new(),
            name: client.name.clone(),
            observed_attach: client.observed_attach.clone(),
            supports_mcp: false,
            undeclared_attach: Vec::new(),
        })
        .collect();
    let clients_states = baseline
        .clients_states
        .iter()
        .map(|client| ClientSkillState {
            name: client.name.clone(),
            skill_link_form: client.skill_link_form.unwrap_or(SkillLinkForm::Unknown),
            states: client.states.clone(),
        })
        .collect();
    let mut previous = current.clone();
    previous.schema_version = baseline.schema_version;
    if let Some(generated_at) = baseline.generated_at {
        previous.generated_at = generated_at;
    }
    previous.agents = agents;
    previous.mcp.clients = mcp_clients;
    previous.skills = SkillsSnapshot {
        clients_states,
        nested_meta: BTreeMap::new(),
        skill_count: baseline.skills.len(),
        skill_meta: BTreeMap::new(),
        skill_nesting: BTreeMap::new(),
        skills: baseline.skills.clone(),
        unified_dir: current.skills.unified_dir.clone(),
    };
    previous
}

fn ensure_directory_for_write(path: &Path) -> Result<(), AppError> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(blocked("output parent must be a regular directory"));
        }
        return Ok(());
    }
    if let Some(ancestor) = path
        .ancestors()
        .skip(1)
        .find(|ancestor| fs::symlink_metadata(ancestor).is_ok())
    {
        let metadata = fs::symlink_metadata(ancestor)
            .map_err(|error| execution(format!("cannot inspect output parent: {error}")))?;
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(blocked(
                "output parent ancestor must be a regular directory",
            ));
        }
    }
    fs::create_dir_all(path)
        .map_err(|error| execution(format!("cannot create output directory: {error}")))
}

fn build_skill_zip(source: &Path, skill: &str) -> Result<Vec<u8>, AppError> {
    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for entry in walkdir::WalkDir::new(source)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(entry.file_type().is_dir()
                    && entry.file_name().to_string_lossy().starts_with('.'))
        })
    {
        let entry =
            entry.map_err(|error| execution(format!("cannot walk skill directory: {error}")))?;
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(source)
            .map_err(|error| execution(format!("skill export path escaped its root: {error}")))?;
        let archive_name = format!(
            "{}/{}",
            skill,
            relative.to_string_lossy().replace('\\', "/")
        );
        let bytes = fs::read(entry.path())
            .map_err(|error| execution(format!("cannot read skill file for export: {error}")))?;
        writer
            .start_file(archive_name, options)
            .map_err(|error| execution(format!("cannot add skill file to archive: {error}")))?;
        writer
            .write_all(&bytes)
            .map_err(|error| execution(format!("cannot write skill archive: {error}")))?;
    }
    let cursor = writer
        .finish()
        .map_err(|error| execution(format!("cannot finish skill archive: {error}")))?;
    Ok(cursor.into_inner())
}

fn workspace_skill_name(entry_name: &str) -> String {
    let bytes = entry_name.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'-' {
            continue;
        }
        let rest = &entry_name[index + 1..];
        if index > 0
            && rest.len() >= 9
            && rest.as_bytes()[..8].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[8] == b'-'
        {
            return entry_name[..index].to_string();
        }
    }
    for suffix in ["-backup", "-trash"] {
        if let Some(name) = entry_name.strip_suffix(suffix) {
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    entry_name.to_string()
}

fn skill_restore_kind(skill: &str, backup_id: &str) -> Result<BackupSourceKind, AppError> {
    let (prefix, entry) = backup_id
        .split_once('/')
        .ok_or_else(|| invalid("skill backup_id must contain '<scope>/<entry>'"))?;
    if prefix.is_empty() || entry.is_empty() || entry.contains('/') {
        return Err(invalid("skill backup_id is invalid"));
    }
    if matches!(prefix, "backup" | "trash") {
        let derived = workspace_skill_name(entry);
        if !derived.eq_ignore_ascii_case(skill) {
            return Err(invalid("workspace backup does not belong to this skill"));
        }
        return Ok(BackupSourceKind::SkillWorkspace);
    }
    if !prefix.eq_ignore_ascii_case(skill) {
        return Err(invalid("skill backup does not belong to this skill"));
    }
    Ok(BackupSourceKind::SkillBackup)
}

struct UpgradePrunePlan {
    kept: usize,
    pruned: Vec<(String, PathBuf)>,
}

fn plan_upgrade_backup_prune(
    paths: &AppPaths,
    keep: usize,
    filter: Option<&str>,
) -> Result<UpgradePrunePlan, AppError> {
    let root = paths.skill_upgrade_backups_dir();
    if !root.exists() {
        return Ok(UpgradePrunePlan {
            kept: 0,
            pruned: Vec::new(),
        });
    }
    let metadata = fs::symlink_metadata(&root)
        .map_err(|error| execution(format!("cannot inspect skill backup root: {error}")))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(blocked("skill backup root must be a regular directory"));
    }
    let mut skill_dirs: Vec<PathBuf> = fs::read_dir(&root)
        .map_err(|error| execution(format!("cannot list skill backup root: {error}")))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    skill_dirs.sort();
    let mut total_kept = 0usize;
    let mut pruned = Vec::new();
    for skill_dir in skill_dirs {
        let metadata = fs::symlink_metadata(&skill_dir).map_err(|error| {
            execution(format!("cannot inspect skill backup directory: {error}"))
        })?;
        if is_link_like(&metadata) || !metadata.is_dir() {
            continue;
        }
        let Some(skill) = skill_dir.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if filter.is_some_and(|wanted| !skill.eq_ignore_ascii_case(wanted)) {
            continue;
        }
        let mut snapshots: Vec<PathBuf> = fs::read_dir(&skill_dir)
            .map_err(|error| execution(format!("cannot list backups for {skill}: {error}")))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                fs::symlink_metadata(path)
                    .is_ok_and(|metadata| !is_link_like(&metadata) && metadata.is_dir())
            })
            .collect();
        snapshots.sort_by(|left, right| right.file_name().cmp(&left.file_name()));
        let mut seen = BTreeSet::new();
        let mut kept = 0usize;
        for snapshot in snapshots {
            let Some(name) = snapshot.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let hash = sms_skills::backup::tree_hash(&snapshot).map_err(|error| {
                execution(format!("cannot hash skill backup {skill}/{name}: {error}"))
            })?;
            if seen.contains(&hash) || kept >= keep {
                pruned.push((format!("{skill}/{name}"), snapshot));
            } else {
                seen.insert(hash);
                kept += 1;
            }
        }
        total_kept += kept;
    }
    Ok(UpgradePrunePlan {
        kept: total_kept,
        pruned,
    })
}

fn remove_upgrade_backup_snapshot(
    paths: &AppPaths,
    snapshot: &Path,
    filter: Option<&str>,
) -> Result<(), AppError> {
    let root = fs::canonicalize(paths.skill_upgrade_backups_dir())
        .map_err(|error| execution(format!("cannot resolve skill backup root: {error}")))?;
    let metadata = fs::symlink_metadata(snapshot)
        .map_err(|error| execution(format!("cannot inspect skill backup snapshot: {error}")))?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(blocked("skill backup snapshot must be a regular directory"));
    }
    let snapshot = fs::canonicalize(snapshot)
        .map_err(|error| execution(format!("cannot resolve skill backup snapshot: {error}")))?;
    if !snapshot.starts_with(&root) || snapshot == root {
        return Err(blocked("skill backup snapshot escapes managed storage"));
    }
    let skill_root = snapshot
        .parent()
        .ok_or_else(|| invalid("backup has no parent"))?;
    if let Some(wanted) = filter {
        let skill = skill_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !skill.eq_ignore_ascii_case(wanted) || skill_root == root {
            return Err(blocked("skill backup snapshot belongs to another skill"));
        }
    }
    fs::remove_dir_all(&snapshot)
        .map_err(|error| execution(format!("cannot remove pruned skill backup: {error}")))
}

fn merge_advice_to_contract(advice: sms_skills::merge::MergeAdvice) -> MergeAdvice {
    let groups = advice
        .actionable
        .into_iter()
        .map(|group| MergeGroup {
            candidates: group.members,
            name: group.keep,
            reason: if group.evidence.trim().is_empty() {
                group.rule
            } else {
                group.evidence
            },
        })
        .collect::<Vec<_>>();
    MergeAdvice {
        count: groups.len(),
        groups,
    }
}

fn market_item_from_result(
    row: sms_skills::market::MarketSearchResult,
    skills_dir: &Path,
) -> SkillMarketItem {
    let (owner, name) = row
        .package
        .rsplit_once('/')
        .map(|(owner, name)| (Some(owner.to_string()), name.to_string()))
        .unwrap_or((None, row.package.clone()));
    let safe_name = !name.is_empty()
        && !name.contains(['/', '\\', '\0'])
        && !matches!(name.as_str(), "." | "..");
    SkillMarketItem {
        description: None,
        installed: safe_name && skills_dir.join(&name).is_dir(),
        installs: Some(row.installs_count),
        latest_version: None,
        name,
        owner,
        package: row.package,
        source: "skills.sh".to_string(),
        url: row.url,
    }
}
