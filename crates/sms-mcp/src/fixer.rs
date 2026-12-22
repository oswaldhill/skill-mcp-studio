//! Safe MCP configuration repair, removal and attachment-declaration sync.
//!
//! Every file mutation goes through `write_config_text` (PathPolicy +
//! AtomicFileStore + real sensitive backup + post-write byte/parser/semantic
//! verification). Dry-run never creates directories or backups.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sms_config::bootstrap::{FilesystemInstallDetector, InstallDetector};
use sms_config::codec_jsonc::mask_jsonc_comments;
use sms_config::normalized_name;
use sms_contracts::{
    AppError, BackupRecord, ErrorCode, OperationReceipt, OperationTargetReceipt, ReceiptStatus,
    Sensitivity, VerificationState,
};
use sms_foundation::paths::AppPaths;
use uuid::Uuid;

use crate::checker::expand_client_path;
use crate::credentials::{
    derive_env_name, env_var_for, resolve_auth, resolve_auth_fields, resolve_auth_with_env,
    resolve_for_fix, AuthMode, ResolvedAuth,
};
use crate::endpoint_library::{
    effective_tools_with_attach, profiles_in_order, profiles_with_sources_at, resolved_mcp_config,
};
use crate::endpoint_store::{set_client_attach, EndpointWriteContext};
use crate::render::{
    reference_is_evaluated, render_mcp_entry, render_without_entries, semantic_patch_matches,
    ConfigFormat, EntrySpec, RenderError,
};
use crate::{
    parse_tool_key_path, tool_format, validate_write_target_for_dry_run, write_config_text,
    ConfigWriteOutcome, WriteModePolicy,
};

const DEFAULT_REMOVAL_UPDATED: &str = "条目已移除并校验通过";
const DEFAULT_REMOVAL_UNCHANGED: &str = "没有匹配到要移除的条目";
const DEFAULT_REMOVAL_DRY_RUN: &str = "将移除匹配到的条目";
const LEGACY_REMOVAL_UPDATED: &str = "旧通道条目已移除并校验通过";
const LEGACY_REMOVAL_UNCHANGED: &str = "没有残留的旧通道条目";
const LEGACY_REMOVAL_DRY_RUN: &str = "将移除旧通道条目";

#[derive(Debug, Clone, Default)]
pub struct RemovalMessages {
    pub updated: String,
    pub unchanged: String,
    pub dry_run: String,
}

impl RemovalMessages {
    fn generic() -> Self {
        Self {
            updated: DEFAULT_REMOVAL_UPDATED.to_string(),
            unchanged: DEFAULT_REMOVAL_UNCHANGED.to_string(),
            dry_run: DEFAULT_REMOVAL_DRY_RUN.to_string(),
        }
    }

    fn legacy() -> Self {
        Self {
            updated: LEGACY_REMOVAL_UPDATED.to_string(),
            unchanged: LEGACY_REMOVAL_UNCHANGED.to_string(),
            dry_run: LEGACY_REMOVAL_DRY_RUN.to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FixResult {
    pub name: String,
    #[serde(default)]
    pub endpoint_key: Option<String>,
    pub path: String,
    pub status: String,
    pub message: String,
    pub backup: Option<BackupRecord>,
    pub changed: bool,
    pub dry_run: bool,
    pub receipt: Option<OperationReceipt>,
    #[serde(default)]
    pub error: Option<AppError>,
}

#[derive(Clone, Default)]
pub struct FixClientsOptions {
    pub dry_run: bool,
    pub client: Option<String>,
    pub profile: Option<Value>,
    pub profile_key: Option<String>,
    pub detector: Option<Arc<dyn InstallDetector>>,
    pub env: Option<BTreeMap<String, String>>,
}

impl fmt::Debug for FixClientsOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FixClientsOptions")
            .field("dry_run", &self.dry_run)
            .field("client", &self.client)
            .field(
                "profile",
                &self
                    .profile
                    .as_ref()
                    .map(crate::credentials::redact_profile),
            )
            .field("profile_key", &self.profile_key)
            .field("detector_configured", &self.detector.is_some())
            .field(
                "env_keys",
                &self
                    .env
                    .as_ref()
                    .map(|values| values.keys().cloned().collect::<Vec<_>>()),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachSync {
    pub added: Vec<String>,
    pub attach: Vec<String>,
    pub status: String,
    pub backup: Option<BackupRecord>,
    pub receipt: Option<OperationReceipt>,
}

fn tool_name(tool: &Value) -> String {
    tool.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Unknown")
        .to_string()
}

fn tool_fix_supported(tool: &Value) -> bool {
    tool.get("fix_supported")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn tool_unsupported_reason(tool: &Value) -> String {
    tool.get("fix_unsupported_reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or("repair is not supported for this client")
        .to_string()
}

fn tool_path(tool: &Value, context: &EndpointWriteContext) -> Option<PathBuf> {
    let raw = tool.get("config_path").and_then(Value::as_str)?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(expand_client_path(raw, &context.home_root))
}

fn base_result(
    tool: &Value,
    endpoint_key: Option<String>,
    path: &str,
    status: &str,
    message: impl Into<String>,
    dry_run: bool,
) -> FixResult {
    FixResult {
        name: tool_name(tool),
        endpoint_key,
        path: path.to_string(),
        status: status.to_string(),
        message: message.into(),
        backup: None,
        changed: false,
        dry_run,
        receipt: None,
        error: None,
    }
}

fn error_result(
    tool: &Value,
    endpoint_key: Option<String>,
    path: &str,
    message: impl Into<String>,
    error: AppError,
    dry_run: bool,
) -> FixResult {
    let mut result = base_result(tool, endpoint_key, path, "error", message, dry_run);
    result.error = Some(error);
    result
}

fn build_receipt(
    action: &str,
    target: &str,
    backup: Option<BackupRecord>,
    changed_keys: Vec<String>,
    status: ReceiptStatus,
    verification: VerificationState,
    changed_flag: bool,
) -> OperationReceipt {
    OperationReceipt {
        action: action.to_string(),
        backup: backup.clone(),
        changed: changed_keys,
        id: Uuid::new_v4().to_string(),
        items: vec![OperationTargetReceipt {
            backup,
            changed: changed_flag,
            error: None,
            recovery: None,
            status,
            target: target.to_string(),
            verification,
        }],
        occurred_at: Utc::now(),
        recovery: None,
        sensitivity: Sensitivity::Secret,
        status,
        targets: vec![target.to_string()],
        verification,
    }
}

fn validate_read_target(
    context: &EndpointWriteContext,
    path: &std::path::Path,
) -> Result<(), AppError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect configuration target",
            ));
        }
    };
    if metadata.file_type().is_symlink() || metadata.file_type().is_dir() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "configuration target must be a regular file",
        ));
    }
    context.policy.validate(path)?;
    Ok(())
}

fn root_style(tool: &Value) -> Option<String> {
    tool.get("mcp_root_env_style")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|style| matches!(*style, "env" | "process_envs"))
        .map(str::to_string)
}

fn expected_root_env(spec: &EntrySpec, format: ConfigFormat) -> Option<(String, String)> {
    if !matches!(
        format,
        ConfigFormat::Json | ConfigFormat::Jsonc | ConfigFormat::Yaml
    ) {
        return None;
    }
    let mode = AuthMode::parse_strict(&spec.auth.mode).ok()?;
    if mode == AuthMode::Token {
        return None;
    }
    let style = spec.root_env_style.as_deref()?;
    if !matches!(style, "env" | "process_envs") {
        return None;
    }
    let var = env_var_for(&spec.auth, "");
    if var.is_empty() || spec.auth.evaluated_token.trim().is_empty() {
        return None;
    }
    Some((style.to_string(), var))
}

fn semantic_check_written(
    format: ConfigFormat,
    key_path: &[String],
    spec: &EntrySpec,
    written: &str,
) -> Result<(), AppError> {
    sms_config::validate_config_text(format.as_str(), written)?;
    if !semantic_patch_matches(format, key_path, written, spec)? {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "written MCP configuration did not validate",
        ));
    }
    if let Some((style, var)) = expected_root_env(spec, format) {
        let parsed = match format {
            ConfigFormat::Json | ConfigFormat::Jsonc => {
                let cleaned = if format == ConfigFormat::Jsonc {
                    mask_jsonc_comments(written)
                } else {
                    written.to_string()
                };
                serde_json::from_str::<Value>(&cleaned).map_err(|_| {
                    AppError::new(ErrorCode::ConfigError, "written JSON failed validation")
                })?
            }
            ConfigFormat::Yaml => crate::render::parse_yaml_document(written)?,
            _ => return Ok(()),
        };
        let actual = parsed
            .get(&style)
            .and_then(Value::as_object)
            .and_then(|object| object.get(&var))
            .and_then(Value::as_str);
        if actual != Some(spec.auth.evaluated_token.as_str()) {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "written root env credential block did not validate",
            ));
        }
    }
    Ok(())
}

fn resolve_secret_for_fix(
    expected: &Value,
    context: &EndpointWriteContext,
    env: Option<&BTreeMap<String, String>>,
) -> ResolvedAuth {
    match env {
        Some(env) => resolve_auth_with_env(expected, context.secrets.as_ref(), env),
        None => resolve_auth(expected, context.secrets.as_ref()),
    }
}

fn fix_mcp_tool_inner(
    context: &EndpointWriteContext,
    tool: &Value,
    expected: &Value,
    dry_run: bool,
    use_unified_name: bool,
    env: Option<&BTreeMap<String, String>>,
) -> FixResult {
    let client_name = tool_name(tool);
    let endpoint_key = expected
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.trim().is_empty())
        .map(str::to_string);
    let raw_path = tool
        .get("config_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if raw_path.is_empty() {
        return base_result(
            tool,
            endpoint_key,
            "",
            "missing",
            "configuration path is not configured; no changes made",
            dry_run,
        );
    }
    let path = expand_client_path(raw_path, &context.home_root);
    let path_string = path.to_string_lossy().to_string();
    if !tool_fix_supported(tool) {
        return base_result(
            tool,
            endpoint_key,
            &path_string,
            "unsupported",
            tool_unsupported_reason(tool),
            dry_run,
        );
    }

    if let Err(error) = validate_read_target(context, &path) {
        return error_result(
            tool,
            endpoint_key,
            &path_string,
            error.message.clone(),
            error,
            dry_run,
        );
    }

    let format = match ConfigFormat::parse(&tool_format(tool)) {
        Ok(format) => format,
        Err(error) => {
            return error_result(
                tool,
                endpoint_key,
                &path_string,
                error.message.clone(),
                error,
                dry_run,
            );
        }
    };
    let key_path = parse_tool_key_path(tool);
    let fallback_key = endpoint_key.as_deref().unwrap_or("endpoint");
    let name = if use_unified_name {
        tool.get("unified_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    } else {
        None
    }
    .or_else(|| {
        expected
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    })
    .unwrap_or_else(|| fallback_key.to_string());

    let derived_env = derive_env_name(expected);
    let mut spec = EntrySpec::from_profile(fallback_key, expected);
    spec.name = name.clone();
    spec.key_path = key_path.clone();
    spec.entry_type = tool
        .get("mcp_entry_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|entry_type| !entry_type.is_empty())
        .map(str::to_string);
    spec.root_env_style = root_style(tool);
    spec.derived_env_var = derived_env.clone();
    spec.auth = resolve_auth_fields(expected);
    spec.auth.template_var = derived_env.clone();

    let auth_mode = AuthMode::parse_strict(&spec.auth.mode).unwrap_or(AuthMode::Token);
    if auth_mode != AuthMode::Token && !crate::credentials::auth_configured(expected) {
        let resolution = resolve_for_fix(expected);
        let message = resolution
            .error
            .unwrap_or_else(|| "reference credential source is missing".to_string());
        return base_result(
            tool,
            endpoint_key,
            &path_string,
            "unsupported",
            message,
            dry_run,
        );
    }

    let mut auth_unresolved = None;
    if auth_mode != AuthMode::Token
        && spec.root_env_style.is_some()
        && reference_is_evaluated(
            format.as_str(),
            &spec.auth.mode,
            spec.root_env_style.as_deref().unwrap_or(""),
            Some(&spec.auth),
        )
    {
        let resolved = resolve_secret_for_fix(expected, context, env);
        if resolved.ok {
            let text = std::str::from_utf8(resolved.token.expose_secret())
                .unwrap_or("")
                .to_string();
            spec.auth.evaluated_token = text;
        } else {
            auth_unresolved = Some(
                resolved
                    .error
                    .unwrap_or_else(|| "credential unavailable".to_string()),
            );
        }
    }

    let existed = path.is_file();
    let original = if existed {
        match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => {
                return base_result(
                    tool,
                    endpoint_key,
                    &path_string,
                    "error",
                    "configuration could not be read; no changes made",
                    dry_run,
                );
            }
        }
    } else {
        String::new()
    };

    let rendered = match render_mcp_entry(format, &key_path, &spec, &original) {
        Ok(rendered) => rendered,
        Err(RenderError::Conflict(message)) => {
            return base_result(
                tool,
                endpoint_key,
                &path_string,
                "unsupported",
                message,
                dry_run,
            );
        }
        Err(RenderError::Unsupported(message)) => {
            return base_result(
                tool,
                endpoint_key,
                &path_string,
                "unsupported",
                message,
                dry_run,
            );
        }
        Err(RenderError::Invalid(message)) => {
            return base_result(
                tool,
                endpoint_key,
                &path_string,
                "error",
                format!(
                    "renderer could not produce a valid configuration ({message}); no changes made"
                ),
                dry_run,
            );
        }
        Err(RenderError::App(error)) => {
            let message = format!(
                "renderer could not produce a valid configuration ({}); no changes made",
                error.message
            );
            return error_result(tool, endpoint_key, &path_string, message, error, dry_run);
        }
    };

    if rendered == original {
        return base_result(
            tool,
            endpoint_key,
            &path_string,
            "unchanged",
            format!("endpoint {name:?} is already configured"),
            dry_run,
        );
    }

    if dry_run {
        if let Err(error) = validate_write_target_for_dry_run(&context.policy, &path) {
            return error_result(
                tool,
                endpoint_key,
                &path_string,
                error.message.clone(),
                error,
                true,
            );
        }
        let receipt = build_receipt(
            "mcp.fix_mcp",
            &path_string,
            None,
            vec![name.clone()],
            ReceiptStatus::Planned,
            VerificationState::Planned,
            false,
        );
        let mut result = base_result(
            tool,
            endpoint_key,
            &path_string,
            "dry-run",
            format!("endpoint {name:?} would be updated"),
            true,
        );
        result.changed = true;
        result.receipt = Some(receipt);
        return result;
    }

    let semantic_format = format;
    let semantic_key_path = key_path.clone();
    let semantic_spec = spec.clone();
    let outcome: Result<ConfigWriteOutcome, AppError> = write_config_text(
        &context.policy,
        &path,
        rendered.as_bytes(),
        WriteModePolicy::PreserveExistingOrSecretNew,
        format.as_str(),
        move |written| {
            semantic_check_written(semantic_format, &semantic_key_path, &semantic_spec, written)
        },
    );
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            return error_result(
                tool,
                endpoint_key,
                &path_string,
                error.message.clone(),
                error,
                false,
            );
        }
    };

    let status = if existed { "updated" } else { "created" };
    let action_text = if existed { "updated" } else { "created" };
    let mut receipt = build_receipt(
        "mcp.fix_mcp",
        &path_string,
        outcome.backup.clone(),
        vec![name.clone()],
        ReceiptStatus::Succeeded,
        VerificationState::Verified,
        true,
    );
    let mut journal_error = None;
    if let Some(journal) = &context.journal {
        if let Err(error) = journal.append(&mut receipt) {
            journal_error = Some(error);
        }
    }

    let message = if auth_mode != AuthMode::Token
        && !reference_is_evaluated(
            format.as_str(),
            &spec.auth.mode,
            spec.root_env_style.as_deref().unwrap_or(""),
            Some(&spec.auth),
        ) {
        let var = env_var_for(&spec.auth, &spec.derived_env_var);
        format!(
            "endpoint {name:?} 已写入引用（不落明文）；该客户端不会解析占位符，需把真值注入环境变量 {var} 后生效"
        )
    } else if spec.root_env_style.is_some() && auth_mode != AuthMode::Token {
        let var = env_var_for(&spec.auth, &spec.derived_env_var);
        let style = spec.root_env_style.as_deref().unwrap_or("");
        if let Some(reason) = auth_unresolved {
            format!(
                "endpoint {name:?} 已写入引用（不落明文），但真值未取到（{reason}），客户端 {style} 块暂为空；修复后重跑即可补齐"
            )
        } else {
            format!(
                "endpoint {name:?} 已写入引用（不落明文），真值已注入客户端 {style} 块（{var}）"
            )
        }
    } else {
        format!("endpoint {name:?} {action_text} and verified")
    };

    if let Some(error) = journal_error {
        let mut result = error_result(
            tool,
            endpoint_key,
            &path_string,
            format!(
                "configuration {action_text} but operation receipt could not be recorded: {}",
                error.message
            ),
            error,
            false,
        );
        result.backup = outcome.backup;
        result.changed = true;
        result.receipt = Some(receipt);
        return result;
    }

    FixResult {
        name: client_name,
        endpoint_key,
        path: path_string,
        status: status.to_string(),
        message,
        backup: outcome.backup,
        changed: true,
        dry_run: false,
        receipt: Some(receipt),
        error: None,
    }
}

/// Add or update one canonical MCP entry without removing legacy entries.
pub fn fix_mcp_tool(
    context: &EndpointWriteContext,
    tool: &Value,
    expected: &Value,
    dry_run: bool,
    use_unified_name: bool,
) -> FixResult {
    fix_mcp_tool_inner(context, tool, expected, dry_run, use_unified_name, None)
}

pub fn sync_client_attach(
    context: &EndpointWriteContext,
    config: &Value,
    tool: &Value,
    ready_keys: &[String],
    dry_run: bool,
) -> Result<Option<AttachSync>, AppError> {
    if ready_keys.is_empty() {
        return Ok(None);
    }
    let Some(declared) = tool.get("mcp_attach").and_then(Value::as_array) else {
        return Ok(None);
    };
    if declared.is_empty() {
        return Ok(None);
    }
    let current: Vec<String> = declared
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .collect();
    let mut library_order: Vec<String> =
        profiles_with_sources_at(&context.config_path, &context.home_root, config)?
            .keys()
            .cloned()
            .collect();
    library_order.sort();
    let mut added = Vec::new();
    for key in &library_order {
        if ready_keys.iter().any(|ready| ready == key)
            && !current.iter().any(|existing| existing == key)
            && !added.iter().any(|item| item == key)
        {
            added.push(key.clone());
        }
    }
    for key in ready_keys {
        if !current.iter().any(|existing| existing == key) && !added.iter().any(|item| item == key)
        {
            added.push(key.clone());
        }
    }
    if added.is_empty() {
        return Ok(None);
    }
    let mut attach = current;
    attach.extend(added.iter().cloned());
    if dry_run {
        return Ok(Some(AttachSync {
            added,
            attach,
            status: "dry-run".to_string(),
            backup: None,
            receipt: None,
        }));
    }
    let client_name = tool_name(tool);
    let outcome = set_client_attach(context, config, &client_name, &attach, false)?;
    let status = if outcome.status == "ok" {
        "ok".to_string()
    } else {
        outcome.status
    };
    Ok(Some(AttachSync {
        added,
        attach,
        status,
        backup: outcome.backup,
        receipt: outcome.receipt,
    }))
}

fn default_detector(paths: &AppPaths) -> Arc<dyn InstallDetector> {
    Arc::new(FilesystemInstallDetector::from_paths(paths))
}

fn endpoint_pairs(
    config: &Value,
    options: &FixClientsOptions,
) -> Result<Vec<(String, bool, Value)>, AppError> {
    if let Some(profile) = &options.profile {
        let active = config
            .get("active_profile")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty());
        let key = options
            .profile_key
            .clone()
            .or_else(|| active.map(str::to_string))
            .unwrap_or_else(|| "endpoint".to_string());
        let use_unified_name = options
            .profile_key
            .as_deref()
            .is_none_or(|profile_key| active == Some(profile_key));
        let mut profile = profile.clone();
        if let Some(object) = profile.as_object_mut() {
            object
                .entry("key".to_string())
                .or_insert_with(|| Value::String(key.clone()));
            object
                .entry("name".to_string())
                .or_insert_with(|| Value::String(key.clone()));
        }
        return Ok(vec![(key, use_unified_name, profile)]);
    }
    let active = config
        .get("active_profile")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    Ok(profiles_in_order(config)?
        .into_iter()
        .map(|(key, mut profile)| {
            if let Some(object) = profile.as_object_mut() {
                object
                    .entry("key".to_string())
                    .or_insert_with(|| Value::String(key.clone()));
                object
                    .entry("name".to_string())
                    .or_insert_with(|| Value::String(key.clone()));
            }
            let use_unified_name = active == Some(key.as_str());
            (key, use_unified_name, profile)
        })
        .collect())
}

/// Repair installed registry clients against all managed endpoints, or the
/// single endpoint supplied in `options.profile`.
pub fn fix_mcp_clients(
    context: &EndpointWriteContext,
    paths: &AppPaths,
    config: &Value,
    options: &FixClientsOptions,
) -> Result<Vec<FixResult>, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let pairs = endpoint_pairs(&resolved, options)?;
    let detector = options
        .detector
        .clone()
        .unwrap_or_else(|| default_detector(paths));
    let wanted = options
        .client
        .as_deref()
        .map(normalized_name)
        .filter(|name| !name.is_empty());
    let tools = effective_tools_with_attach(paths, &resolved)?;
    let mut results = Vec::new();

    for mut tool in tools {
        let name = tool_name(&tool);
        if wanted
            .as_deref()
            .is_some_and(|wanted| normalized_name(&name) != wanted)
        {
            continue;
        }
        let Some(raw_path) = tool
            .get("config_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        let path_string = expand_client_path(&raw_path, &context.home_root)
            .to_string_lossy()
            .to_string();
        if !detector.detect(&tool).installed {
            results.push(base_result(
                &tool,
                None,
                &path_string,
                "not-installed",
                "客户端未安装，跳过",
                options.dry_run,
            ));
            continue;
        }

        let mut ready_keys = Vec::new();
        for (pair_key, use_unified_name, expected) in &pairs {
            let result = fix_mcp_tool_inner(
                context,
                &tool,
                expected,
                options.dry_run,
                *use_unified_name,
                options.env.as_ref(),
            );
            let ready = matches!(result.status.as_str(), "updated" | "created" | "unchanged")
                || (options.dry_run && result.status == "dry-run");
            if ready && !ready_keys.iter().any(|item| item == pair_key) {
                ready_keys.push(pair_key.clone());
            }
            results.push(result);
        }

        match sync_client_attach(context, &resolved, &tool, &ready_keys, options.dry_run) {
            Ok(Some(sync)) => {
                if sync.status != "error" {
                    if let Some(object) = tool.as_object_mut() {
                        object.insert(
                            "mcp_attach".to_string(),
                            Value::Array(sync.attach.into_iter().map(Value::String).collect()),
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                results.push(error_result(
                    &tool,
                    None,
                    &path_string,
                    format!("挂载申报同步失败：{}", error.message),
                    error,
                    options.dry_run,
                ));
            }
        }
    }
    Ok(results)
}

pub fn fix_result_exit_code(results: &[FixResult]) -> i32 {
    if results.iter().any(|result| result.status == "error") {
        return 2;
    }
    if results.iter().any(|result| {
        matches!(
            result.status.as_str(),
            "partial" | "unsupported" | "missing"
        )
    }) {
        return 1;
    }
    0
}

fn removal_semantic_matches(
    format: ConfigFormat,
    key_path: &[String],
    targets: &[String],
    written: &str,
) -> Result<(), AppError> {
    sms_config::validate_config_text(format.as_str(), written)?;
    let servers = crate::render::parse_servers_for_semantic(format, key_path, written)?;
    if targets.iter().any(|key| servers.contains_key(key)) {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "removed MCP entry is still present after write",
        ));
    }
    Ok(())
}

fn remove_mcp_entries_tool_with_messages(
    context: &EndpointWriteContext,
    tool: &Value,
    keys: &[String],
    dry_run: bool,
    messages: &RemovalMessages,
) -> FixResult {
    let path = match tool_path(tool, context) {
        Some(path) => path,
        None => {
            return base_result(tool, None, "", "missing", "配置文件缺失，未做改动", dry_run);
        }
    };
    let path_string = path.to_string_lossy().to_string();
    if !path.is_file() {
        return base_result(
            tool,
            None,
            &path_string,
            "missing",
            "配置文件缺失，未做改动",
            dry_run,
        );
    }
    if !tool_fix_supported(tool) {
        return base_result(
            tool,
            None,
            &path_string,
            "unsupported",
            tool_unsupported_reason(tool),
            dry_run,
        );
    }
    if let Err(error) = validate_read_target(context, &path) {
        return error_result(
            tool,
            None,
            &path_string,
            error.message.clone(),
            error,
            dry_run,
        );
    }
    let targets: Vec<String> = keys
        .iter()
        .map(|key| key.trim())
        .filter(|key| !key.is_empty())
        .map(str::to_string)
        .collect();
    if targets.is_empty() {
        return base_result(
            tool,
            None,
            &path_string,
            "unchanged",
            messages.unchanged.clone(),
            dry_run,
        );
    }
    let format = match ConfigFormat::parse(&tool_format(tool)) {
        Ok(format) => format,
        Err(error) => {
            return error_result(
                tool,
                None,
                &path_string,
                "配置读取或解析失败，未做改动",
                error,
                dry_run,
            );
        }
    };
    let key_path = parse_tool_key_path(tool);
    let original = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => {
            return base_result(
                tool,
                None,
                &path_string,
                "error",
                "配置读取或解析失败，未做改动",
                dry_run,
            );
        }
    };
    let rendered = match render_without_entries(format, &key_path, &original, &targets) {
        Ok(rendered) => rendered,
        Err(_) => {
            return base_result(
                tool,
                None,
                &path_string,
                "error",
                "配置读取或解析失败，未做改动",
                dry_run,
            );
        }
    };
    if rendered == original {
        return base_result(
            tool,
            None,
            &path_string,
            "unchanged",
            messages.unchanged.clone(),
            dry_run,
        );
    }
    if dry_run {
        if let Err(error) = validate_write_target_for_dry_run(&context.policy, &path) {
            return error_result(tool, None, &path_string, error.message.clone(), error, true);
        }
        let mut result = base_result(
            tool,
            None,
            &path_string,
            "dry-run",
            messages.dry_run.clone(),
            true,
        );
        result.changed = true;
        result.receipt = Some(build_receipt(
            "mcp.remove_entries",
            &path_string,
            None,
            targets,
            ReceiptStatus::Planned,
            VerificationState::Planned,
            false,
        ));
        return result;
    }
    let semantic_targets = targets.clone();
    let semantic_key_path = key_path.clone();
    let outcome = write_config_text(
        &context.policy,
        &path,
        rendered.as_bytes(),
        WriteModePolicy::PreserveExistingOrSecretNew,
        format.as_str(),
        move |written| {
            removal_semantic_matches(format, &semantic_key_path, &semantic_targets, written)
        },
    );
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            return error_result(
                tool,
                None,
                &path_string,
                error.message.clone(),
                error,
                false,
            );
        }
    };
    let mut receipt = build_receipt(
        "mcp.remove_entries",
        &path_string,
        outcome.backup.clone(),
        targets,
        ReceiptStatus::Succeeded,
        VerificationState::Verified,
        true,
    );
    let mut journal_error = None;
    if let Some(journal) = &context.journal {
        if let Err(error) = journal.append(&mut receipt) {
            journal_error = Some(error);
        }
    }
    if let Some(error) = journal_error {
        let mut result = error_result(
            tool,
            None,
            &path_string,
            format!("条目已移除但操作回执记录失败：{}", error.message),
            error,
            false,
        );
        result.backup = outcome.backup;
        result.changed = true;
        result.receipt = Some(receipt);
        return result;
    }
    FixResult {
        name: tool_name(tool),
        endpoint_key: None,
        path: path_string,
        status: "updated".to_string(),
        message: messages.updated.clone(),
        backup: outcome.backup,
        changed: true,
        dry_run: false,
        receipt: Some(receipt),
        error: None,
    }
}

pub fn remove_mcp_entries_tool(
    context: &EndpointWriteContext,
    tool: &Value,
    keys: &[String],
    dry_run: bool,
) -> FixResult {
    remove_mcp_entries_tool_with_messages(context, tool, keys, dry_run, &RemovalMessages::generic())
}

pub fn remove_legacy_mcp_tool(
    context: &EndpointWriteContext,
    tool: &Value,
    expected: &Value,
    dry_run: bool,
) -> FixResult {
    let mut legacy_names = expected
        .get("legacy_names")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for name in tool
        .get("legacy_names")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !legacy_names.iter().any(|existing| existing == name) {
            legacy_names.push(name.to_string());
        }
    }
    remove_mcp_entries_tool_with_messages(
        context,
        tool,
        &legacy_names,
        dry_run,
        &RemovalMessages::legacy(),
    )
}

pub fn remove_legacy_mcp_clients(
    context: &EndpointWriteContext,
    paths: &AppPaths,
    config: &Value,
    options: &FixClientsOptions,
) -> Result<Vec<FixResult>, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let detector = options
        .detector
        .clone()
        .unwrap_or_else(|| default_detector(paths));
    let wanted = options
        .client
        .as_deref()
        .map(normalized_name)
        .filter(|name| !name.is_empty());
    let expected = if let Some(profile) = &options.profile {
        profile.clone()
    } else {
        let mut legacy_names = BTreeSet::new();
        for (_, profile) in profiles_in_order(&resolved)? {
            for name in profile
                .get("legacy_names")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                legacy_names.insert(name.to_string());
            }
        }
        json!({ "legacy_names": legacy_names.into_iter().collect::<Vec<String>>() })
    };
    let tools = effective_tools_with_attach(paths, &resolved)?;
    let mut results = Vec::new();
    for tool in tools {
        let name = tool_name(&tool);
        if wanted
            .as_deref()
            .is_some_and(|wanted| normalized_name(&name) != wanted)
        {
            continue;
        }
        let path_string = tool_path(&tool, context)
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default();
        if !detector.detect(&tool).installed {
            results.push(base_result(
                &tool,
                None,
                &path_string,
                "not-installed",
                "客户端未安装，跳过",
                options.dry_run,
            ));
            continue;
        }
        results.push(remove_legacy_mcp_tool(
            context,
            &tool,
            &expected,
            options.dry_run,
        ));
    }
    Ok(results)
}

#[doc(hidden)]
pub fn endpoint_profile_or_error(
    config: &Value,
    key: Option<&str>,
) -> Result<(String, Value), AppError> {
    let (profile_key, profile) = crate::endpoint_library::load_profile(config, key)?;
    let mut profile = profile;
    if let Some(object) = profile.as_object_mut() {
        object
            .entry("key".to_string())
            .or_insert_with(|| Value::String(profile_key.clone()));
        object
            .entry("name".to_string())
            .or_insert_with(|| Value::String(profile_key.clone()));
    }
    Ok((profile_key, profile))
}
