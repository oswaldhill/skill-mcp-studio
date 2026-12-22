//! Endpoint attachment orchestration, MCP workspace view, probe adapters and
//! the MCP market endpoint installer.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;
use sms_config::normalized_name;
pub use sms_contracts::commands::{AttachRequest, AttachmentReceipt};
use sms_contracts::diagnostics::{EndpointProbeResult, ProbeSummary};
use sms_contracts::receipt::{
    OperationReceipt, OperationTargetReceipt, ReceiptStatus, Sensitivity, VerificationState,
};
use sms_contracts::snapshot::{EndpointRecord, McpClientState, McpWorkspace};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{CancellationToken, SecretStore};
use uuid::Uuid;

use crate::checker::probe_endpoint_records;
use crate::endpoint_library::{
    effective_tools_with_attach, endpoint_records, find_effective_tool, list_profiles,
    profiles_in_order, resolve_client_attach, resolved_mcp_config,
};
use crate::endpoint_store::{
    add_endpoint, endpoint_record_from_profile, set_client_attach, AddEndpointOptions,
    EndpointWriteContext,
};
use crate::fixer::{fix_mcp_tool, FixResult};
use crate::inventory::{
    attachment_consistency, inventory_client_from_config, observed_endpoint_keys,
};
use crate::market::{MarketEndpointInstaller, McpMarketInstallOutcome, McpMarketInstallPlan};
use crate::probe::{not_run_endpoint_result, probe_summary};
use crate::transport::ProbeContext;
use crate::{invalid_argument, sanitize_arguments, sanitize_command, sanitize_url, tool_format};

#[derive(Debug, Clone, Default)]
struct AttachAggregate {
    attached: Vec<String>,
    skipped: Vec<String>,
    changed: Vec<String>,
    targets: Vec<String>,
    items: Vec<OperationTargetReceipt>,
    backup: Option<sms_contracts::BackupRecord>,
    any_change: bool,
    any_error: bool,
}

fn push_unique(targets: &mut Vec<String>, target: &str) {
    if !targets.iter().any(|item| item == target) {
        targets.push(target.to_string());
    }
}

fn merge_fix_result(aggregate: &mut AttachAggregate, key: &str, fix: FixResult) {
    let succeeded = matches!(
        fix.status.as_str(),
        "updated" | "created" | "unchanged" | "dry-run"
    );
    if succeeded {
        aggregate.attached.push(key.to_string());
    } else {
        aggregate.skipped.push(key.to_string());
    }
    if matches!(fix.status.as_str(), "updated" | "created" | "dry-run") {
        aggregate.any_change = true;
        push_unique(&mut aggregate.changed, key);
    }
    if fix.status == "error" {
        aggregate.any_error = true;
    }
    if aggregate.backup.is_none() {
        aggregate.backup = fix.backup.clone();
    }
    if let Some(receipt) = fix.receipt {
        for target in receipt.targets {
            push_unique(&mut aggregate.targets, &target);
        }
        aggregate.items.extend(receipt.items);
    } else if fix.status != "unchanged" {
        let error = fix.error.clone().or_else(|| {
            (fix.status == "error" || fix.status == "unsupported" || fix.status == "missing")
                .then(|| AppError::new(ErrorCode::ExecutionError, fix.message.clone()))
        });
        aggregate.items.push(OperationTargetReceipt {
            backup: fix.backup,
            changed: false,
            error,
            recovery: None,
            status: if fix.status == "unsupported" {
                ReceiptStatus::Blocked
            } else if fix.status == "error" {
                ReceiptStatus::Failed
            } else {
                ReceiptStatus::Unchanged
            },
            target: if fix.path.is_empty() {
                key.to_string()
            } else {
                fix.path
            },
            verification: if fix.status == "error" {
                VerificationState::Failed
            } else {
                VerificationState::Skipped
            },
        });
    }
}

fn finalize_attach_receipt(
    aggregate: &AttachAggregate,
    dry_run: bool,
    overlay_failure: Option<&AppError>,
) -> OperationReceipt {
    let status = if overlay_failure.is_some() {
        ReceiptStatus::Partial
    } else if aggregate.attached.is_empty() && !aggregate.skipped.is_empty() {
        ReceiptStatus::Failed
    } else if !aggregate.skipped.is_empty() || aggregate.any_error {
        if aggregate.attached.is_empty() {
            ReceiptStatus::Failed
        } else {
            ReceiptStatus::Partial
        }
    } else if dry_run && aggregate.any_change {
        ReceiptStatus::Planned
    } else if dry_run {
        ReceiptStatus::Unchanged
    } else if aggregate.any_change {
        ReceiptStatus::Succeeded
    } else {
        ReceiptStatus::Unchanged
    };
    let verification = match status {
        ReceiptStatus::Planned => VerificationState::Planned,
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Partial => VerificationState::Failed,
        ReceiptStatus::Blocked => VerificationState::Failed,
        ReceiptStatus::Failed => VerificationState::Failed,
    };
    let mut items = aggregate.items.clone();
    if let Some(error) = overlay_failure {
        items.push(OperationTargetReceipt {
            backup: None,
            changed: false,
            error: Some(error.clone()),
            recovery: None,
            status: ReceiptStatus::Failed,
            target: "client_mcp_attach".to_string(),
            verification: VerificationState::Failed,
        });
    }
    OperationReceipt {
        action: "mcp.attach_endpoints".to_string(),
        backup: aggregate.backup.clone(),
        changed: aggregate.changed.clone(),
        id: Uuid::new_v4().to_string(),
        items,
        occurred_at: Utc::now(),
        recovery: None,
        sensitivity: Sensitivity::Secret,
        status,
        targets: aggregate.targets.clone(),
        verification,
    }
}

/// Attach a requested endpoint subset to one client.
///
/// The client's MCP configuration is updated through the source-preserving
/// fixer, and `client_mcp_attach` is narrowed to the endpoints that actually
/// attached. Dry-run performs no writes and creates no parent directories or
/// backups.
pub fn attach_endpoints(
    context: &EndpointWriteContext,
    paths: &AppPaths,
    config: &Value,
    request: &AttachRequest,
) -> Result<AttachmentReceipt, AppError> {
    let client = request.client.trim();
    if client.is_empty() {
        return Err(invalid_argument("client name must not be empty"));
    }
    let mut endpoint_keys = Vec::new();
    for key in &request.endpoint_keys {
        let key = key.trim();
        if key.is_empty() {
            return Err(invalid_argument("endpoint key must not be empty"));
        }
        if !endpoint_keys.iter().any(|existing| existing == key) {
            endpoint_keys.push(key.to_string());
        }
    }
    if endpoint_keys.is_empty() {
        return Err(invalid_argument(
            "endpoint_keys must contain at least one endpoint key",
        ));
    }
    let resolved = resolved_mcp_config(paths, config)?;
    let available_profiles: BTreeMap<String, Value> =
        profiles_in_order(&resolved)?.into_iter().collect();
    let available: BTreeSet<String> = available_profiles.keys().cloned().collect();
    for key in &endpoint_keys {
        if !available.contains(key) {
            return Err(invalid_argument(format!(
                "unknown endpoint {key:?}; available: {}",
                available.iter().cloned().collect::<Vec<_>>().join(", ")
            )));
        }
    }
    let tools = effective_tools_with_attach(paths, &resolved)?;
    let tool = find_effective_tool(&tools, client)
        .ok_or_else(|| invalid_argument(format!("client {client:?} not found")))?;
    let canonical_client = tool
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(client)
        .to_string();
    let config_path = tool
        .get("config_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string);
    let active_profile = resolved
        .get("active_profile")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let mut aggregate = AttachAggregate::default();
    if let Some(path) = &config_path {
        push_unique(&mut aggregate.targets, path);
    }

    if tool.get("fix_supported").and_then(Value::as_bool) == Some(false) {
        aggregate.skipped = endpoint_keys.clone();
        let receipt = finalize_attach_receipt(&aggregate, request.dry_run, None);
        return Ok(AttachmentReceipt {
            attached: aggregate.attached,
            client: canonical_client,
            config_path,
            endpoint_keys,
            receipt,
            skipped: aggregate.skipped,
        });
    }

    for key in &endpoint_keys {
        let mut profile = available_profiles
            .get(key)
            .cloned()
            .ok_or_else(|| invalid_argument(format!("endpoint {key:?} not found")))?;
        if let Some(object) = profile.as_object_mut() {
            object
                .entry("key".to_string())
                .or_insert_with(|| Value::String(key.clone()));
            object
                .entry("name".to_string())
                .or_insert_with(|| Value::String(key.clone()));
        }
        let use_unified_name = active_profile == Some(key.as_str());
        let fix = fix_mcp_tool(context, tool, &profile, request.dry_run, use_unified_name);
        merge_fix_result(&mut aggregate, key, fix);
    }

    let mut overlay_failure = None;
    if !aggregate.attached.is_empty() {
        let desired = aggregate.attached.clone();
        match set_client_attach(
            context,
            &resolved,
            &canonical_client,
            &desired,
            request.dry_run,
        ) {
            Ok(store) => {
                if let Some(receipt) = &store.receipt {
                    for target in &receipt.targets {
                        push_unique(&mut aggregate.targets, target);
                    }
                }
                if let Some(backup) = store.backup {
                    if aggregate.backup.is_none() {
                        aggregate.backup = Some(backup);
                    }
                }
                if store.changed {
                    aggregate.any_change = true;
                }
            }
            Err(error) => {
                overlay_failure = Some(error);
            }
        }
    }

    let receipt = finalize_attach_receipt(&aggregate, request.dry_run, overlay_failure.as_ref());
    Ok(AttachmentReceipt {
        attached: aggregate.attached,
        client: canonical_client,
        config_path,
        endpoint_keys,
        receipt,
        skipped: aggregate.skipped,
    })
}

fn unique_client_name(value: &Value) -> Option<String> {
    value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Build the read-only MCP workspace view. Probe results default to `not_run`
/// placeholders; use `build_mcp_workspace_with_status` to attach real results.
pub fn build_mcp_workspace(paths: &AppPaths, config: &Value) -> Result<McpWorkspace, AppError> {
    let records = endpoint_records(config)?;
    let status = records
        .iter()
        .map(|record| not_run_endpoint_result(&record.key, &record.name))
        .collect();
    build_mcp_workspace_with_status(paths, config, status)
}

pub fn build_mcp_workspace_with_status(
    paths: &AppPaths,
    config: &Value,
    endpoint_status: Vec<EndpointProbeResult>,
) -> Result<McpWorkspace, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let endpoints = endpoint_records(&resolved)?;
    let endpoint_keys = list_profiles(&resolved);
    let by_key: BTreeMap<String, EndpointProbeResult> = endpoint_status
        .into_iter()
        .map(|result| (result.key.clone(), result))
        .collect();
    let ordered_status = endpoints
        .iter()
        .map(|record| {
            by_key
                .get(&record.key)
                .cloned()
                .unwrap_or_else(|| not_run_endpoint_result(&record.key, &record.name))
        })
        .collect();

    let tools = effective_tools_with_attach(paths, &resolved)?;
    let mut seen = BTreeSet::new();
    let mut clients = Vec::new();
    for tool in tools {
        let Some(name) = unique_client_name(&tool) else {
            continue;
        };
        if tool.get("non_agent").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if !seen.insert(normalized_name(&name)) {
            continue;
        }
        let config_path = tool
            .get("config_path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(str::to_string);
        let mcp_support = tool.get("mcp_support").and_then(Value::as_bool);
        let supports_mcp = mcp_support.unwrap_or_else(|| {
            config_path.is_some()
                || tool
                    .get("config_candidates")
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty())
        });
        let auto_configurable = config_path.is_some()
            && tool.get("fix_supported").and_then(Value::as_bool) != Some(false);
        let expected_attach = if auto_configurable {
            resolve_client_attach(&tool, &resolved)?
        } else {
            Vec::new()
        };
        let entries = if supports_mcp || config_path.is_some() {
            inventory_client_from_config(&resolved, &tool, paths.user_home())
        } else {
            Vec::new()
        };
        let observed_attach = observed_endpoint_keys(&entries);
        let consistency = attachment_consistency(&entries, &expected_attach);
        clients.push(McpClientState {
            auto_configurable,
            config_path,
            expected_attach,
            format: tool_format(&tool),
            missing_attach: consistency.missing,
            name,
            observed_attach,
            supports_mcp,
            undeclared_attach: consistency.undeclared,
        });
    }

    Ok(McpWorkspace {
        clients,
        endpoint_keys,
        endpoint_status: ordered_status,
        endpoints,
    })
}

pub fn endpoint_status_summary(results: &[EndpointProbeResult]) -> ProbeSummary {
    probe_summary(results)
}

/// Live endpoint-status probe used by the explicit endpoint-status action.
/// This is independent from configuration auditing and must never be folded
/// into `audit_exit_code`.
pub async fn probe_endpoint_status(
    records: &[EndpointRecord],
    config: &Value,
    store: &dyn SecretStore,
    context: &ProbeContext,
    cancel: CancellationToken,
    timeout_override: Option<Duration>,
) -> Vec<EndpointProbeResult> {
    probe_endpoint_records(records, config, store, context, cancel, timeout_override).await
}

fn sanitized_install_plan(plan: &McpMarketInstallPlan) -> McpMarketInstallPlan {
    let mut sanitized = plan.clone();
    sanitized.url = sanitized.url.as_deref().and_then(|raw| {
        let cleaned = sanitize_url(raw);
        (cleaned != "<invalid-url>").then_some(cleaned)
    });
    sanitized.command = sanitized
        .command
        .as_deref()
        .map(sanitize_command)
        .filter(|command| !command.is_empty());
    sanitized.args = sanitize_arguments(&sanitized.args);
    sanitized
}

fn plan_profile(plan: &McpMarketInstallPlan) -> Value {
    let mut profile = serde_json::Map::new();
    profile.insert(
        "name".to_string(),
        Value::String(if plan.name.trim().is_empty() {
            plan.key.clone()
        } else {
            plan.name.clone()
        }),
    );
    profile.insert(
        "transport".to_string(),
        Value::String(if plan.transport.trim().is_empty() {
            if plan.url.is_some() {
                "streamable-http".to_string()
            } else {
                "stdio".to_string()
            }
        } else {
            plan.transport.clone()
        }),
    );
    if let Some(url) = plan
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        profile.insert("url".to_string(), Value::String(url.to_string()));
        profile.insert("auth_mode".to_string(), Value::String("token".to_string()));
    }
    if let Some(command) = plan
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty())
    {
        profile.insert("command".to_string(), Value::String(command.to_string()));
    }
    if !plan.args.is_empty() {
        profile.insert(
            "args".to_string(),
            Value::Array(plan.args.iter().cloned().map(Value::String).collect()),
        );
    }
    Value::Object(profile)
}

fn profile_matches_plan(profile: &Value, plan: &McpMarketInstallPlan) -> bool {
    let url_matches = plan
        .url
        .as_deref()
        .is_none_or(|url| profile.get("url").and_then(Value::as_str) == Some(url));
    let command_matches = plan
        .command
        .as_deref()
        .is_none_or(|command| profile.get("command").and_then(Value::as_str) == Some(command));
    let args_match = plan.args.is_empty()
        || profile
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .is_some_and(|args| args == plan.args);
    url_matches && command_matches && args_match
}

fn choose_market_key(
    config: &Value,
    plan: &McpMarketInstallPlan,
    _profile: &Value,
) -> Result<String, AppError> {
    let existing = crate::endpoint_store::merged_endpoint_profiles(config)?;
    let base = if plan.key.trim().is_empty() {
        "mcp-market-endpoint".to_string()
    } else {
        plan.key.trim().to_string()
    };
    if let Some(existing_profile) = existing.get(&base) {
        if profile_matches_plan(existing_profile, plan) {
            return Ok(base);
        }
        for suffix in 2..1000 {
            let candidate = format!("{base}-{suffix}");
            if !existing.contains_key(&candidate) {
                return Ok(candidate);
            }
        }
        return Err(invalid_argument(
            "could not allocate a unique endpoint key for the market server",
        ));
    }
    Ok(base)
}

#[derive(Clone)]
pub struct EndpointLibraryMarketInstaller {
    context: EndpointWriteContext,
}

impl EndpointLibraryMarketInstaller {
    pub fn new(context: EndpointWriteContext) -> Self {
        Self { context }
    }

    fn load_config(&self) -> Result<Value, AppError> {
        crate::endpoint_library::load_config_compatible(
            &self.context.config_path,
            &self.context.home_root,
        )
    }

    /// Plan or install a market endpoint. Dry-run never writes.
    pub fn install_plan(
        &self,
        plan: &McpMarketInstallPlan,
    ) -> Result<McpMarketInstallOutcome, AppError> {
        let config = self.load_config()?;
        let profile = plan_profile(plan);
        let key = choose_market_key(&config, plan, &profile)?;
        let record = endpoint_record_from_profile(&key, &profile);
        let sanitized = sanitized_install_plan(plan);
        if plan.dry_run {
            return Ok(McpMarketInstallOutcome {
                dry_run: true,
                applied: false,
                plan: sanitized,
                endpoint: None,
                next_step:
                    "dry-run: 端点库未修改；确认后安装，再运行 fix_mcp 或 attach_endpoints 挂载"
                        .to_string(),
            });
        }
        let existing = crate::endpoint_store::merged_endpoint_profiles(&config)?;
        if let Some(existing_profile) = existing.get(&key) {
            if profile_matches_plan(existing_profile, plan) {
                return Ok(McpMarketInstallOutcome {
                    dry_run: false,
                    applied: false,
                    plan: sanitized,
                    endpoint: Some(record),
                    next_step: "端点已存在于端点库；运行 fix_mcp 或 attach_endpoints 挂载到客户端"
                        .to_string(),
                });
            }
        }
        let result = add_endpoint(
            &self.context,
            &config,
            &key,
            &profile,
            &AddEndpointOptions {
                dry_run: false,
                active: false,
                auth_token: None,
                auth_fields: None,
            },
        )?;
        if !matches!(result.status.as_str(), "ok" | "unchanged") {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "market endpoint could not be stored in the endpoint library",
            ));
        }
        Ok(McpMarketInstallOutcome {
            dry_run: false,
            applied: true,
            plan: sanitized,
            endpoint: Some(endpoint_record_from_profile(&key, &profile)),
            next_step: "端点已录入端点库；运行 fix_mcp 或 attach_endpoints 将其挂载到客户端"
                .to_string(),
        })
    }
}

#[async_trait]
impl MarketEndpointInstaller for EndpointLibraryMarketInstaller {
    async fn install_market_endpoint(
        &self,
        plan: &McpMarketInstallPlan,
    ) -> Result<EndpointRecord, AppError> {
        if plan.dry_run {
            let config = self.load_config()?;
            let profile = plan_profile(plan);
            let key = choose_market_key(&config, plan, &profile)?;
            return Ok(endpoint_record_from_profile(&key, &profile));
        }
        self.install_plan(plan)?.endpoint.ok_or_else(|| {
            AppError::new(ErrorCode::ExecutionError, "market endpoint was not stored")
        })
    }
}

pub fn install_market_plan(
    context: &EndpointWriteContext,
    plan: &McpMarketInstallPlan,
) -> Result<McpMarketInstallOutcome, AppError> {
    EndpointLibraryMarketInstaller::new(context.clone()).install_plan(plan)
}
