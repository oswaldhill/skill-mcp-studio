use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::GzDecoder;
use http::header::{HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sms_contracts::{
    AppError, BackupRecord, DshMarketItem, DshMarketRequest, DshMarketResult, ErrorCode,
    InstallDshRequest, OperationReceipt, OperationTargetReceipt, ReceiptStatus, RecoveryHint,
    RecoveryKind, Sensitivity, UninstallDshRequest, VerificationState,
};
use sms_foundation::hash::{is_lower_sha256_hex, sha256_bytes, sha256_file};
use sms_foundation::paths::is_link_like;
use sms_foundation::{
    build_pnpm_args, check_tool_version, validate_npm_package_spec, AtomicFileStore,
    AtomicWriteOptions, CancellationToken, Clock, FileLock, FileMode, HttpClient, HttpRequest,
    PnpmAction, ProcessRunner, ProcessSpec, RedirectPolicy, RequiredTool,
};
use url::{Host, Url};
use uuid::Uuid;

use crate::plugins::{scan_profile, DshPaths, BUILTIN_SCOPE};

pub const CATALOG_PACKAGE: &str = "dsh-plugin-shop-catalog";
pub const MARKET_SOURCE_LABEL: &str = "npm:dsh-plugin-shop-catalog";
const NPM_REGISTRY_BASE: &str = "https://registry.npmjs.org";
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_TTL_HOURS: i64 = 24;
const CATALOG_MAX_TGZ_BYTES: usize = 64 * 1024 * 1024;
const CATALOG_MAX_UNCOMPRESSED_BYTES: u64 = 256 * 1024 * 1024;
const CATALOG_MAX_FILES: usize = 10_000;
const MARKET_PAGE_LIMIT: usize = 60;

pub const CATEGORY_LABELS: &[(&str, &str)] = &[
    ("integration", "集成"),
    ("tool", "工具"),
    ("ui", "界面"),
    ("model", "模型"),
    ("workflow", "工作流"),
    ("memory", "记忆"),
    ("search", "搜索"),
    ("data", "数据"),
    ("dev", "开发"),
    ("provider", "模型供应"),
    ("theme", "主题"),
    ("other", "其它"),
];

pub fn category_label(category: &str) -> &str {
    CATEGORY_LABELS
        .iter()
        .find_map(|(key, label)| (*key == category).then_some(*label))
        .unwrap_or(category)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginAction {
    Install,
    Uninstall,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPlan {
    pub action: PluginAction,
    pub profile: String,
    pub profile_dir: PathBuf,
    pub name: String,
    pub already_in_deps: bool,
    pub already_in_bundles: bool,
    pub already_satisfied: bool,
    pub notes: Vec<String>,
}

pub fn validate_dsh_package_name(name: &str) -> Result<(), AppError> {
    validate_npm_package_spec(name).map_err(|_| {
        AppError::new(
            ErrorCode::BlockedPolicy,
            "invalid npm package name for DSH plugin management",
        )
    })?;
    let has_version = if let Some(scoped) = name.strip_prefix('@') {
        scoped
            .split_once('/')
            .is_some_and(|(_, package)| package.contains('@'))
    } else {
        name.contains('@')
    };
    if has_version {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "DSH plugin management requires a package name without a version spec",
        ));
    }
    Ok(())
}

pub fn pnpm_command_args(action: PluginAction, package: &str) -> Result<Vec<String>, AppError> {
    validate_dsh_package_name(package)?;
    let action = match action {
        PluginAction::Install => PnpmAction::Add,
        PluginAction::Uninstall => PnpmAction::Remove,
    };
    build_pnpm_args(action, Some(package))
}

fn profile_directory(paths: &DshPaths, profile: &str) -> Result<PathBuf, AppError> {
    crate::profile::validate_profile_name(profile)?;
    let profiles_dir = paths.profiles_dir();
    let root_metadata = fs::symlink_metadata(profiles_dir).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "DSH profiles directory does not exist",
        )
    })?;
    if is_link_like(&root_metadata) || !root_metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH profiles directory is not a regular directory",
        ));
    }
    let profile_dir = profiles_dir.join(profile);
    let metadata = fs::symlink_metadata(&profile_dir).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "selected DSH profile does not exist",
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "selected DSH profile is not a regular directory",
        ));
    }
    Ok(profile_dir)
}

fn read_manifest(profile_dir: &Path) -> Result<(Vec<u8>, Value), AppError> {
    let manifest_path = profile_dir.join("package.json");
    let metadata = fs::symlink_metadata(&manifest_path).map_err(|_| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile package.json is missing",
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH profile package.json is not a regular file",
        ));
    }
    let bytes = fs::read(&manifest_path).map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot read DSH profile package.json",
        )
    })?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile package.json is not valid JSON",
        )
    })?;
    if !value.is_object() {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "DSH profile package.json must be a JSON object",
        ));
    }
    Ok((bytes, value))
}

fn dependencies(value: &Value) -> Result<Option<&serde_json::Map<String, Value>>, AppError> {
    match value.get("dependencies") {
        None => Ok(None),
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(_) => Err(AppError::new(
            ErrorCode::ConfigError,
            "DSH dependencies must be a JSON object",
        )),
    }
}

fn bundles(value: &Value) -> Result<Vec<String>, AppError> {
    let Some(dsh) = value.get("dsh") else {
        return Ok(Vec::new());
    };
    let dsh = dsh.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile dsh field must be an object",
        )
    })?;
    let Some(profile) = dsh.get("profile") else {
        return Ok(Vec::new());
    };
    let profile = profile.as_object().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile dsh.profile field must be an object",
        )
    })?;
    let Some(bundles) = profile.get("bundles") else {
        return Ok(Vec::new());
    };
    let bundles = bundles.as_array().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile bundles must be an array",
        )
    })?;
    bundles
        .iter()
        .map(|item| {
            item.as_str().map(str::to_string).ok_or_else(|| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "DSH profile bundles must contain only strings",
                )
            })
        })
        .collect()
}

pub fn plan_install(paths: &DshPaths, profile: &str, name: &str) -> Result<PluginPlan, AppError> {
    validate_dsh_package_name(name)?;
    if name.starts_with(BUILTIN_SCOPE) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "built-in DSH bundles are managed by DSH and cannot be installed by this tool",
        ));
    }
    let profile_dir = profile_directory(paths, profile)?;
    let (_, manifest) = read_manifest(&profile_dir)?;
    let deps = dependencies(&manifest)?;
    let bundles = bundles(&manifest)?;
    let already_in_deps = deps.is_some_and(|map| map.contains_key(name));
    let already_in_bundles = bundles.iter().any(|item| item == name);
    let mut notes = Vec::new();
    if let Some(spec) = deps.and_then(|map| map.get(name)).and_then(Value::as_str) {
        if spec.starts_with("link:") {
            notes.push("该依赖当前是本地链接 (link:)，安装会覆盖它".to_string());
        }
    }
    if already_in_bundles {
        notes.push("该插件已在启用清单里，安装只更新版本，不改顺序".to_string());
    }
    Ok(PluginPlan {
        action: PluginAction::Install,
        profile: profile.to_string(),
        profile_dir,
        name: name.to_string(),
        already_in_deps,
        already_in_bundles,
        already_satisfied: already_in_deps && already_in_bundles,
        notes,
    })
}

pub fn plan_uninstall(paths: &DshPaths, profile: &str, name: &str) -> Result<PluginPlan, AppError> {
    validate_dsh_package_name(name)?;
    if name.starts_with(BUILTIN_SCOPE) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "built-in DSH bundles cannot be uninstalled",
        ));
    }
    let profile_dir = profile_directory(paths, profile)?;
    let (_, manifest) = read_manifest(&profile_dir)?;
    let deps = dependencies(&manifest)?;
    let bundles = bundles(&manifest)?;
    let in_deps = deps.is_some_and(|map| map.contains_key(name));
    let in_bundles = bundles.iter().any(|item| item == name);
    if !in_deps && !in_bundles {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "selected plugin is not installed in the chosen DSH profile",
        ));
    }
    let mut notes = Vec::new();
    if let Some(spec) = deps.and_then(|map| map.get(name)).and_then(Value::as_str) {
        if spec.starts_with("link:") {
            notes.push("该依赖是本地链接，卸载只解除链接，不删除本地目录".to_string());
        }
    }
    Ok(PluginPlan {
        action: PluginAction::Uninstall,
        profile: profile.to_string(),
        profile_dir,
        name: name.to_string(),
        already_in_deps: in_deps,
        already_in_bundles: in_bundles,
        already_satisfied: false,
        notes,
    })
}

fn apply_manifest_change(
    value: &mut Value,
    action: PluginAction,
    name: &str,
) -> Result<Vec<String>, AppError> {
    let root = value.as_object_mut().ok_or_else(|| {
        AppError::new(
            ErrorCode::ConfigError,
            "DSH profile package.json must be a JSON object",
        )
    })?;
    let mut changed = Vec::new();
    if !root.contains_key("dependencies") {
        root.insert(
            "dependencies".to_string(),
            Value::Object(Default::default()),
        );
    }
    let dependencies = root
        .get_mut("dependencies")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            AppError::new(ErrorCode::ConfigError, "DSH dependencies must be an object")
        })?;
    match action {
        PluginAction::Install => {
            if !dependencies.contains_key(name) {
                dependencies.insert(name.to_string(), Value::String("latest".to_string()));
                changed.push("dependencies".to_string());
            }
        }
        PluginAction::Uninstall => {
            if dependencies.remove(name).is_some() {
                changed.push("dependencies".to_string());
            }
        }
    }

    if !root.contains_key("dsh") {
        root.insert("dsh".to_string(), Value::Object(Default::default()));
    }
    let dsh = root
        .get_mut("dsh")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "DSH dsh field must be an object"))?;
    if !dsh.contains_key("profile") {
        dsh.insert("profile".to_string(), Value::Object(Default::default()));
    }
    let profile = dsh
        .get_mut("profile")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigError,
                "DSH profile field must be an object",
            )
        })?;
    if !profile.contains_key("bundles") {
        profile.insert("bundles".to_string(), Value::Array(Vec::new()));
    }
    let bundle_values = profile
        .get_mut("bundles")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ConfigError,
                "DSH profile bundles must be an array",
            )
        })?;
    if bundle_values.iter().any(|item| !item.is_string()) {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "DSH profile bundles must contain only strings",
        ));
    }
    match action {
        PluginAction::Install => {
            if !bundle_values.iter().any(|item| item.as_str() == Some(name)) {
                bundle_values.push(Value::String(name.to_string()));
                changed.push("bundles".to_string());
            }
        }
        PluginAction::Uninstall => {
            let before = bundle_values.len();
            bundle_values.retain(|item| item.as_str() != Some(name));
            if bundle_values.len() != before {
                changed.push("bundles".to_string());
            }
        }
    }
    Ok(changed)
}

fn manifest_bytes(value: &Value) -> Result<Vec<u8>, AppError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|_| {
        AppError::new(
            ErrorCode::ConfigError,
            "cannot serialize DSH profile package.json",
        )
    })?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn rollback_manifest(manifest_path: &Path, backup: &BackupRecord) -> Result<(), AppError> {
    let bytes = fs::read(&backup.path).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "cannot read DSH manifest backup for rollback",
        )
    })?;
    if sha256_bytes(&bytes) != backup.sha256 {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH manifest backup hash verification failed",
        ));
    }
    AtomicFileStore::always().atomic_write_with_options(
        manifest_path,
        &bytes,
        FileMode::Preserve,
        AtomicWriteOptions { backup: false },
    )?;
    if sha256_file(manifest_path)? != backup.sha256 {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH manifest rollback verification failed",
        ));
    }
    Ok(())
}

struct PluginReceiptData {
    action: PluginAction,
    profile: String,
    name: String,
    status: ReceiptStatus,
    verification: VerificationState,
    changed: Vec<String>,
    backup: Option<BackupRecord>,
    mutation_error: Option<AppError>,
    occurred_at: DateTime<Utc>,
}

fn plugin_receipt(data: PluginReceiptData) -> OperationReceipt {
    let action_name = match data.action {
        PluginAction::Install => "install_dsh_plugin",
        PluginAction::Uninstall => "uninstall_dsh_plugin",
    };
    let target = format!("dsh_plugin:{}/{}", data.profile, data.name);
    let recovery = data.backup.as_ref().map(|record| RecoveryHint {
        clients: Vec::new(),
        kind: RecoveryKind::RestoreBackup,
        message: Some(
            "restore package.json from the verified sensitive backup; run pnpm install --ignore-scripts if node_modules is partial"
                .to_string(),
        ),
        path: Some(record.path.clone()),
        skill: None,
    });
    let mut items = Vec::new();
    if let Some(record) = data.backup.as_ref() {
        items.push(OperationTargetReceipt {
            backup: Some(record.clone()),
            changed: false,
            error: None,
            recovery: recovery.clone(),
            status: ReceiptStatus::Succeeded,
            target: "dsh_manifest_backup".to_string(),
            verification: VerificationState::Verified,
        });
    }
    items.push(OperationTargetReceipt {
        backup: data.backup.clone(),
        changed: !data.changed.is_empty(),
        error: data.mutation_error,
        recovery,
        status: data.status,
        target: target.clone(),
        verification: data.verification,
    });
    let receipt_recovery = recovery_hint_from_items(&items);
    OperationReceipt {
        action: action_name.to_string(),
        backup: data.backup,
        changed: data.changed,
        id: Uuid::new_v4().to_string(),
        items,
        occurred_at: data.occurred_at,
        recovery: receipt_recovery,
        sensitivity: Sensitivity::Secret,
        status: data.status,
        targets: vec![target],
        verification: data.verification,
    }
}

fn recovery_hint_from_items(items: &[OperationTargetReceipt]) -> Option<RecoveryHint> {
    items
        .iter()
        .find_map(|item| item.backup.as_ref().and_then(|_| item.recovery.clone()))
}

pub async fn apply_plugin_plan(
    paths: &DshPaths,
    plan: &PluginPlan,
    dry_run: bool,
    runner: &dyn ProcessRunner,
    clock: &dyn Clock,
    cancel: CancellationToken,
) -> Result<OperationReceipt, AppError> {
    validate_dsh_package_name(&plan.name)?;
    if plan.name.starts_with(BUILTIN_SCOPE) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "built-in DSH bundles cannot be changed by plugin management",
        ));
    }
    let profile_dir = profile_directory(paths, &plan.profile)?;
    let manifest_path = profile_dir.join("package.json");
    let (_, mut current_manifest) = read_manifest(&profile_dir)?;
    let deps = dependencies(&current_manifest)?;
    let current_bundles = bundles(&current_manifest)?;
    let in_deps = deps.is_some_and(|map| map.contains_key(&plan.name));
    let in_bundles = current_bundles.iter().any(|item| item == &plan.name);
    let already_satisfied = match plan.action {
        PluginAction::Install => in_deps && in_bundles,
        PluginAction::Uninstall => !in_deps && !in_bundles,
    };
    let occurred_at = clock.now();
    if already_satisfied {
        return Ok(plugin_receipt(PluginReceiptData {
            action: plan.action,
            profile: plan.profile.clone(),
            name: plan.name.clone(),
            status: if dry_run {
                ReceiptStatus::Planned
            } else {
                ReceiptStatus::Unchanged
            },
            verification: if dry_run {
                VerificationState::Planned
            } else {
                VerificationState::Verified
            },
            changed: Vec::new(),
            backup: None,
            mutation_error: None,
            occurred_at,
        }));
    }

    let planned_changes = apply_manifest_change(&mut current_manifest, plan.action, &plan.name)?;
    let _planned_bytes = manifest_bytes(&current_manifest)?;
    if dry_run {
        return Ok(plugin_receipt(PluginReceiptData {
            action: plan.action,
            profile: plan.profile.clone(),
            name: plan.name.clone(),
            status: ReceiptStatus::Planned,
            verification: VerificationState::Planned,
            changed: planned_changes,
            backup: None,
            mutation_error: None,
            occurred_at,
        }));
    }

    let _lock = FileLock::acquire(&paths.dsh_home().join(".dsh.lock"))?;
    let mut initial_changes = Vec::new();
    match plan.action {
        PluginAction::Install => {
            if !in_deps {
                initial_changes.push("dependencies".to_string());
            }
            if !in_bundles {
                initial_changes.push("bundles".to_string());
            }
        }
        PluginAction::Uninstall => {
            if in_deps {
                initial_changes.push("dependencies".to_string());
            }
            if in_bundles {
                initial_changes.push("bundles".to_string());
            }
        }
    }
    let needs_pnpm = match plan.action {
        PluginAction::Install => true,
        PluginAction::Uninstall => in_deps,
    };
    if needs_pnpm {
        check_tool_version(runner, RequiredTool::Pnpm, cancel.clone()).await?;
    }
    let original_bytes = fs::read(&manifest_path).map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot read DSH profile package.json before update",
        )
    })?;
    let mut backup = AtomicFileStore::always().backup_sensitive(&manifest_path)?;
    if cfg!(windows) {
        backup.windows_acl = Some("protected-current-user-dacl".to_string());
    }

    let failure_summary = if needs_pnpm {
        let args = pnpm_command_args(plan.action, &plan.name)?;
        let mut spec = ProcessSpec::new("pnpm");
        spec.args = args;
        spec.cwd = Some(profile_dir.clone());
        spec.timeout = Duration::from_secs(300);
        let process_outcome = runner.run(spec, cancel).await;
        match process_outcome {
            Ok(output) if output.status == Some(0) => None,
            Ok(output) => Some(AppError::new(
                ErrorCode::ExecutionError,
                format!(
                    "pnpm {:?} failed with status {}",
                    plan.action,
                    output
                        .status
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "signal".to_string())
                ),
            )),
            Err(error) => Some(AppError::new(
                ErrorCode::ExecutionError,
                format!("pnpm {:?} could not complete: {}", plan.action, error.code),
            )),
        }
    } else {
        None
    };

    if let Some(error) = failure_summary {
        if let Err(rollback_error) = rollback_manifest(&manifest_path, &backup) {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "DSH plugin update failed and manifest rollback also failed",
            )
            .with_detail(rollback_error.message));
        }
        return Ok(plugin_receipt(PluginReceiptData {
            action: plan.action,
            profile: plan.profile.clone(),
            name: plan.name.clone(),
            status: ReceiptStatus::Failed,
            verification: VerificationState::Verified,
            changed: Vec::new(),
            backup: Some(backup),
            mutation_error: Some(error),
            occurred_at,
        }));
    }

    let update_result = (|| -> Result<(Vec<String>, Vec<u8>), AppError> {
        let (_, mut updated_manifest) = read_manifest(&profile_dir)?;
        let changed = apply_manifest_change(&mut updated_manifest, plan.action, &plan.name)?;
        let updated_bytes = manifest_bytes(&updated_manifest)?;
        if updated_bytes != original_bytes {
            AtomicFileStore::always().atomic_write_with_options(
                &manifest_path,
                &updated_bytes,
                FileMode::Preserve,
                AtomicWriteOptions { backup: false },
            )?;
        }
        let (_, verified_manifest) = read_manifest(&profile_dir)?;
        let verified_deps = dependencies(&verified_manifest)?;
        let verified_bundles = bundles(&verified_manifest)?;
        let deps_ok = match plan.action {
            PluginAction::Install => verified_deps.is_some_and(|map| map.contains_key(&plan.name)),
            PluginAction::Uninstall => {
                verified_deps.is_none_or(|map| !map.contains_key(&plan.name))
            }
        };
        let bundles_ok = match plan.action {
            PluginAction::Install => verified_bundles.iter().any(|item| item == &plan.name),
            PluginAction::Uninstall => !verified_bundles.iter().any(|item| item == &plan.name),
        };
        let scan = scan_profile(&profile_dir);
        let scanned_plugin_present = scan
            .plugins
            .iter()
            .any(|plugin| plugin.name == plan.name && plugin.enabled);
        if !deps_ok
            || !bundles_ok
            || (plan.action == PluginAction::Install && !scanned_plugin_present)
        {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH profile verification failed after pnpm update",
            ));
        }
        let mut changed = if changed.is_empty() {
            planned_changes
        } else {
            changed
        };
        for section in &initial_changes {
            if !changed.contains(section) {
                changed.push(section.clone());
            }
        }
        Ok((changed, updated_bytes))
    })();

    match update_result {
        Ok((changed, _)) => Ok(plugin_receipt(PluginReceiptData {
            action: plan.action,
            profile: plan.profile.clone(),
            name: plan.name.clone(),
            status: ReceiptStatus::Succeeded,
            verification: VerificationState::Verified,
            changed,
            backup: Some(backup),
            mutation_error: None,
            occurred_at,
        })),
        Err(error) => {
            if let Err(rollback_error) = rollback_manifest(&manifest_path, &backup) {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    "DSH plugin update failed and manifest rollback also failed",
                )
                .with_detail(rollback_error.message));
            }
            Ok(plugin_receipt(PluginReceiptData {
                action: plan.action,
                profile: plan.profile.clone(),
                name: plan.name.clone(),
                status: ReceiptStatus::Failed,
                verification: VerificationState::Verified,
                changed: Vec::new(),
                backup: Some(backup),
                mutation_error: Some(error),
                occurred_at,
            }))
        }
    }
}

pub async fn install_dsh_plugin(
    paths: &DshPaths,
    request: &InstallDshRequest,
    runner: &dyn ProcessRunner,
    clock: &dyn Clock,
    cancel: CancellationToken,
) -> Result<OperationReceipt, AppError> {
    let plan = plan_install(paths, &request.profile, &request.name)?;
    apply_plugin_plan(paths, &plan, request.dry_run, runner, clock, cancel).await
}

pub async fn uninstall_dsh_plugin(
    paths: &DshPaths,
    request: &UninstallDshRequest,
    runner: &dyn ProcessRunner,
    clock: &dyn Clock,
    cancel: CancellationToken,
) -> Result<OperationReceipt, AppError> {
    let plan = plan_uninstall(paths, &request.profile, &request.name)?;
    apply_plugin_plan(paths, &plan, request.dry_run, runner, clock, cancel).await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogEntry {
    name: String,
    version: String,
    description: String,
    category: String,
    repository: String,
    published_at: String,
    stars: u64,
    official: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CatalogSnapshot {
    schema_version: u32,
    source: String,
    fetched_at: DateTime<Utc>,
    catalog_version: String,
    built_at: String,
    entries: Vec<CatalogEntry>,
}

pub struct DshMarketService {
    paths: DshPaths,
    http: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
}

impl DshMarketService {
    pub fn new(paths: DshPaths, http: Arc<dyn HttpClient>, clock: Arc<dyn Clock>) -> Self {
        Self { paths, http, clock }
    }

    pub async fn query(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
    ) -> Result<DshMarketResult, AppError> {
        self.query_with_cache(request, cancel, true).await
    }

    pub async fn query_with_cache(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
        persist_cache: bool,
    ) -> Result<DshMarketResult, AppError> {
        validate_market_request(request)?;
        let (snapshot, cache_hit) = load_or_fetch_snapshot(
            self.http.as_ref(),
            self.paths.market_cache_path(),
            self.clock.as_ref(),
            false,
            persist_cache,
            cancel,
        )
        .await?;
        market_result(snapshot, cache_hit, request)
    }

    pub async fn refresh(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
    ) -> Result<DshMarketResult, AppError> {
        self.refresh_with_cache(request, cancel, true).await
    }

    pub async fn refresh_with_cache(
        &self,
        request: &DshMarketRequest,
        cancel: CancellationToken,
        persist_cache: bool,
    ) -> Result<DshMarketResult, AppError> {
        validate_market_request(request)?;
        let (snapshot, cache_hit) = load_or_fetch_snapshot(
            self.http.as_ref(),
            self.paths.market_cache_path(),
            self.clock.as_ref(),
            true,
            persist_cache,
            cancel,
        )
        .await?;
        market_result(snapshot, cache_hit, request)
    }
}

pub async fn fetch_catalog(
    http: &dyn HttpClient,
    paths: &DshPaths,
    clock: &dyn Clock,
    request: &DshMarketRequest,
    force: bool,
    cancel: CancellationToken,
) -> Result<DshMarketResult, AppError> {
    validate_market_request(request)?;
    let (snapshot, cache_hit) =
        load_or_fetch_snapshot(http, paths.market_cache_path(), clock, force, true, cancel).await?;
    market_result(snapshot, cache_hit, request)
}

async fn load_or_fetch_snapshot(
    http: &dyn HttpClient,
    cache_path: &Path,
    clock: &dyn Clock,
    force: bool,
    persist_cache: bool,
    cancel: CancellationToken,
) -> Result<(CatalogSnapshot, bool), AppError> {
    if !force {
        if let Some(snapshot) = load_cache(cache_path, clock.now()) {
            return Ok((snapshot, true));
        }
    }
    let snapshot = fetch_remote_snapshot(http, clock, cancel).await?;
    if persist_cache {
        let _ = save_cache(cache_path, &snapshot);
    }
    Ok((snapshot, false))
}

fn load_cache(path: &Path, now: DateTime<Utc>) -> Option<CatalogSnapshot> {
    let bytes = fs::read(path).ok()?;
    let snapshot: CatalogSnapshot = serde_json::from_slice(&bytes).ok()?;
    if snapshot.schema_version != CACHE_SCHEMA_VERSION || snapshot.source != MARKET_SOURCE_LABEL {
        return None;
    }
    let age = now.signed_duration_since(snapshot.fetched_at);
    if age < -ChronoDuration::minutes(5)
        || age > ChronoDuration::hours(CACHE_TTL_HOURS)
        || snapshot.entries.is_empty()
    {
        return None;
    }
    Some(snapshot)
}

fn save_cache(path: &Path, snapshot: &CatalogSnapshot) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot create DSH market cache directory",
            )
        })?;
    }
    let bytes = serde_json::to_vec(snapshot)
        .map_err(|_| AppError::new(ErrorCode::ConfigError, "cannot serialize DSH market cache"))?;
    AtomicFileStore::always().atomic_write_with_options(
        path,
        &bytes,
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: false },
    )?;
    Ok(())
}

async fn fetch_remote_snapshot(
    http: &dyn HttpClient,
    clock: &dyn Clock,
    cancel: CancellationToken,
) -> Result<CatalogSnapshot, AppError> {
    let metadata_url =
        Url::parse(&format!("{NPM_REGISTRY_BASE}/{CATALOG_PACKAGE}")).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigError,
                "fixed DSH market registry URL is invalid",
            )
        })?;
    validate_market_url(&metadata_url, false)?;
    let metadata_bytes = http_get(http, metadata_url, 2 * 1024 * 1024, cancel.clone()).await?;
    let metadata: Value = serde_json::from_slice(&metadata_bytes).map_err(|_| {
        AppError::new(
            ErrorCode::NetworkError,
            "DSH market registry metadata is not valid JSON",
        )
    })?;
    let latest = metadata
        .get("dist-tags")
        .and_then(Value::as_object)
        .and_then(|tags| tags.get("latest"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::NetworkError,
                "DSH market registry metadata is missing latest version",
            )
        })?;
    let tarball_url = metadata
        .get("versions")
        .and_then(Value::as_object)
        .and_then(|versions| versions.get(latest))
        .and_then(|version| version.get("dist"))
        .and_then(|dist| dist.get("tarball"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::NetworkError,
                "DSH market registry metadata is missing tarball URL",
            )
        })?;
    let tarball_url = Url::parse(tarball_url)
        .map_err(|_| AppError::new(ErrorCode::NetworkError, "DSH market tarball URL is invalid"))?;
    validate_market_url(&tarball_url, true)?;
    let tarball_bytes = http_get(http, tarball_url, CATALOG_MAX_TGZ_BYTES, cancel.clone()).await?;
    let index_raw = read_tar_member(&tarball_bytes, "package/v1/index.json", 2 * 1024 * 1024)?
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH market catalog archive is missing v1/index.json",
            )
        })?;
    let index: Value = serde_json::from_slice(&index_raw).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market catalog index is not valid JSON",
        )
    })?;
    let plugins_shard = shard_spec(&index, "plugins")?;
    let stars_shard = shard_spec(&index, "stars")?;
    let plugins_raw = read_tar_member(
        &tarball_bytes,
        &format!("package/v1/{}", plugins_shard.relative_path),
        64 * 1024 * 1024,
    )?
    .ok_or_else(|| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market catalog archive is missing the plugins shard",
        )
    })?;
    if !verify_sha256(&plugins_raw, &plugins_shard.sha256) {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market plugins shard SHA-256 verification failed",
        ));
    }
    let stars_raw = read_tar_member(
        &tarball_bytes,
        &format!("package/v1/{}", stars_shard.relative_path),
        64 * 1024 * 1024,
    )?
    .ok_or_else(|| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market catalog archive is missing the stars shard",
        )
    })?;
    if !verify_sha256(&stars_raw, &stars_shard.sha256) {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market stars shard SHA-256 verification failed",
        ));
    }
    let plugins_doc: Value = serde_json::from_slice(&plugins_raw).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market plugins shard is not valid JSON",
        )
    })?;
    let stars_doc: Value = serde_json::from_slice(&stars_raw).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market stars shard is not valid JSON",
        )
    })?;
    let plugins = plugins_doc
        .get("plugins")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH market plugins shard is missing the plugins array",
            )
        })?;
    let stars = stars_doc
        .get("stars")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    for plugin in plugins {
        let Some(object) = plugin.as_object() else {
            continue;
        };
        let Some(name) = object
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if !seen.insert(name.to_string()) {
            continue;
        }
        let version = object
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let description = summary_from_catalog_plugin(plugin);
        let category = object
            .get("catalog")
            .and_then(Value::as_object)
            .and_then(|catalog| catalog.get("category"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        let repository = object
            .get("repository")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let published_at = object
            .get("publishedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let key = repo_key(&repository);
        let star_count = if key.is_empty() {
            0
        } else {
            stars.get(&key).and_then(Value::as_u64).unwrap_or(0)
        };
        entries.push(CatalogEntry {
            name: name.to_string(),
            version,
            description,
            category,
            repository,
            published_at,
            stars: star_count,
            official: name.starts_with(BUILTIN_SCOPE),
        });
    }
    if entries.is_empty() {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market catalog contains no valid plugin entries",
        ));
    }
    Ok(CatalogSnapshot {
        schema_version: CACHE_SCHEMA_VERSION,
        source: MARKET_SOURCE_LABEL.to_string(),
        fetched_at: clock.now(),
        catalog_version: latest.to_string(),
        built_at: index
            .get("builtAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        entries,
    })
}

struct ShardSpec {
    relative_path: String,
    sha256: String,
}

fn shard_spec(index: &Value, key: &str) -> Result<ShardSpec, AppError> {
    let entry = index.get(key).and_then(Value::as_object).ok_or_else(|| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("DSH market catalog index is missing {key} shard metadata"),
        )
    })?;
    let relative_path = entry
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                format!("DSH market catalog index is missing {key} shard URL"),
            )
        })?
        .to_string();
    if relative_path.is_empty()
        || relative_path.contains('/')
        || relative_path.contains('\\')
        || relative_path.contains("..")
        || relative_path.contains('\0')
        || !relative_path
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH market shard path must be a safe relative filename",
        ));
    }
    let sha256 = entry
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if !is_lower_sha256_hex(&sha256) {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("DSH market {key} shard SHA-256 metadata is missing or invalid"),
        ));
    }
    Ok(ShardSpec {
        relative_path,
        sha256,
    })
}

fn validate_market_url(url: &Url, allow_path: bool) -> Result<(), AppError> {
    if url.scheme() != "https" {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH market upstream must use HTTPS",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH market upstream URL cannot contain credentials or fragments",
        ));
    }
    if !allow_path && (url.path().is_empty() || url.query().is_some()) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH market registry metadata URL is not canonical",
        ));
    }
    match url.host() {
        Some(Host::Domain(domain)) => {
            let lower = domain.to_ascii_lowercase();
            if lower == "localhost"
                || lower.ends_with(".localhost")
                || lower.ends_with(".local")
                || lower.is_empty()
            {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH market upstream cannot target a local host",
                ));
            }
        }
        Some(Host::Ipv4(_) | Host::Ipv6(_)) | None => {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH market upstream must use a named HTTPS host",
            ));
        }
    }
    Ok(())
}

async fn http_get(
    http: &dyn HttpClient,
    url: Url,
    max_bytes: usize,
    cancel: CancellationToken,
) -> Result<Vec<u8>, AppError> {
    let mut request = HttpRequest::get(url);
    request.max_bytes = max_bytes;
    request.timeout = Duration::from_secs(30);
    request.redirect = RedirectPolicy::Limited { max_hops: 3 };
    request
        .headers
        .insert(USER_AGENT, HeaderValue::from_static("skill-mcp-studio"));
    let response = http.send(request, cancel).await?;
    if !(200..300).contains(&response.status) {
        return Err(AppError::new(
            ErrorCode::NetworkError,
            format!("DSH market upstream returned HTTP {}", response.status),
        ));
    }
    Ok(response.body.to_vec())
}

fn read_tar_member(
    tgz: &[u8],
    exact_name: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, AppError> {
    let decoder = GzDecoder::new(Cursor::new(tgz));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH market catalog tarball cannot be read",
        )
    })?;
    let mut total_bytes = 0_u64;
    let mut count = 0_usize;
    for entry in entries {
        count += 1;
        if count > CATALOG_MAX_FILES {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH market catalog tarball contains too many entries",
            ));
        }
        let mut entry = entry.map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH market catalog tarball entry is malformed",
            )
        })?;
        let size = entry.size();
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > CATALOG_MAX_UNCOMPRESSED_BYTES {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH market catalog tarball exceeds the uncompressed size limit",
            ));
        }
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|_| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH market catalog tarball path is invalid",
                )
            })?
            .to_string_lossy()
            .replace('\\', "/");
        if path != exact_name {
            continue;
        }
        if size > max_bytes {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH market catalog shard exceeds the size limit",
            ));
        }
        let mut bytes = Vec::with_capacity(size as usize);
        entry.read_to_end(&mut bytes).map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH market catalog tarball entry cannot be read",
            )
        })?;
        return Ok(Some(bytes));
    }
    Ok(None)
}

fn market_result(
    snapshot: CatalogSnapshot,
    cache_hit: bool,
    request: &DshMarketRequest,
) -> Result<DshMarketResult, AppError> {
    validate_market_request(request)?;
    let mode = request.mode.trim().to_ascii_lowercase();
    let mode = if mode.is_empty() { "featured" } else { &mode };
    let query = request
        .query
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let category_filter = request
        .category
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let categories = snapshot
        .entries
        .iter()
        .map(|entry| entry.category.as_str())
        .filter(|category| !category.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();

    let mut rows = snapshot
        .entries
        .into_iter()
        .filter(|entry| category_filter.is_none_or(|category| entry.category == category))
        .filter(|entry| {
            query.is_none_or(|needle| {
                let needle = needle.to_ascii_lowercase();
                entry.name.to_ascii_lowercase().contains(&needle)
                    || entry.description.to_ascii_lowercase().contains(&needle)
                    || entry.repository.to_ascii_lowercase().contains(&needle)
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| {
        right
            .stars
            .cmp(&left.stars)
            .then_with(|| right.published_at.cmp(&left.published_at))
            .then_with(|| left.name.cmp(&right.name))
    });
    let items = if mode == "categories" {
        Vec::new()
    } else {
        rows.into_iter()
            .take(MARKET_PAGE_LIMIT)
            .map(|entry| DshMarketItem {
                description: entry.description,
                name: entry.name,
                official: entry.official,
                version: entry.version,
            })
            .collect()
    };
    Ok(DshMarketResult {
        cache_hit,
        categories,
        fetched_at: Some(snapshot.fetched_at),
        items,
        source: snapshot.source,
    })
}

fn validate_market_request(request: &DshMarketRequest) -> Result<(), AppError> {
    let mode = request.mode.trim().to_ascii_lowercase();
    let mode = if mode.is_empty() { "featured" } else { &mode };
    if !matches!(mode, "featured" | "rank" | "search" | "categories") {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "unsupported DSH market mode",
        ));
    }
    if mode == "search"
        && !request
            .query
            .as_deref()
            .is_some_and(|query| !query.trim().is_empty())
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "DSH market search requires a non-empty query",
        ));
    }
    Ok(())
}

pub fn verify_sha256(blob: &[u8], expected: &str) -> bool {
    if expected.is_empty() {
        return true;
    }
    is_lower_sha256_hex(expected) && sha256_bytes(blob) == expected
}

pub fn repo_key(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = if let Some(rest) = trimmed.strip_prefix("git+") {
        rest.to_string()
    } else if !trimmed.contains("://") {
        if let Some((left, right)) = trimmed.split_once(':') {
            if left.contains('@') {
                format!("ssh://{left}/{right}")
            } else {
                return String::new();
            }
        } else {
            return String::new();
        }
    } else {
        trimmed.to_string()
    };
    let Ok(parsed) = Url::parse(&normalized) else {
        return String::new();
    };
    if !parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
    {
        return String::new();
    }
    let segments = parsed
        .path_segments()
        .map(|segments| {
            segments
                .filter(|segment| !segment.is_empty())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if segments.len() < 2 {
        return String::new();
    }
    let owner = segments[segments.len() - 2];
    let repo = segments[segments.len() - 1]
        .strip_suffix(".git")
        .unwrap_or(segments[segments.len() - 1]);
    if owner.is_empty() || repo.is_empty() {
        return String::new();
    }
    format!("{owner}/{repo}")
}

pub fn summary_from_catalog_plugin(plugin: &Value) -> String {
    let Some(summary) = plugin
        .get("catalog")
        .and_then(Value::as_object)
        .and_then(|catalog| catalog.get("summary"))
    else {
        return String::new();
    };
    if let Some(text) = summary.as_str() {
        return text.trim().to_string();
    }
    let Some(object) = summary.as_object() else {
        return String::new();
    };
    for key in ["en", "zh", "zh-CN"] {
        if let Some(text) = object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return text.to_string();
        }
    }
    object
        .values()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|text| !text.is_empty())
        .unwrap_or_default()
        .to_string()
}
