//! MCP entry removal orchestration: risk gates, class filtering, dry-run and
//! attachment-declaration synchronization.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sms_contracts::{AppError, BackupRecord, OperationReceipt};
use sms_foundation::paths::AppPaths;

use crate::checker::expand_client_path;
use crate::endpoint_library::{
    effective_tools_with_attach, find_effective_tool, resolve_client_attach, resolved_mcp_config,
    resolved_mcp_config_in,
};
use crate::endpoint_store::{set_client_attach, EndpointWriteContext};
use crate::fixer::{remove_mcp_entries_tool, FixResult};
use crate::inventory::{
    duplicate_endpoint_entries, inventory_client_from_config, DuplicateEndpointGroup, McpEntry,
};
use crate::risk::is_high_risk_entry_with_home;
use crate::validate_write_target_for_dry_run;

pub const REMOVAL_CLASSES: &[&str] = &["attached", "legacy", "unmanaged"];
const EMPTY_DECLARATION_MESSAGE: &str =
    "拒绝：删除后该客户端的挂载声明将变为空，而本项目语义中「空声明」等同于「挂载全部端点」，会回弹成挂载全部。如需彻底断开，请改用端点库 / 客户端管理。";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalRiskItem {
    pub key: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalPlan {
    pub client: String,
    pub path: String,
    pub requested: Vec<String>,
    pub existing: Vec<String>,
    pub missing: Vec<String>,
    pub refused: bool,
    pub empty_declaration: bool,
    pub high_risk: Vec<RemovalRiskItem>,
    pub attach_keys: Vec<String>,
    pub remaining: Vec<String>,
    pub explicit_attach: bool,
    pub duplicate_groups: Vec<DuplicateEndpointGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovalResult {
    pub status: String,
    pub message: String,
    pub client: String,
    pub path: String,
    pub removed: Vec<String>,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub skipped_high_risk: Vec<RemovalRiskItem>,
    #[serde(default)]
    pub high_risk: Vec<RemovalRiskItem>,
    #[serde(default)]
    pub attach_updated: Vec<String>,
    #[serde(default)]
    pub backup: Option<BackupRecord>,
    #[serde(default)]
    pub receipt: Option<OperationReceipt>,
    #[serde(default)]
    pub attach_receipt: Option<OperationReceipt>,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<RemovalPlan>,
    #[serde(default)]
    pub errors: Vec<String>,
}

impl RemovalResult {
    fn empty(
        client: &str,
        path: &str,
        status: &str,
        message: impl Into<String>,
        dry_run: bool,
    ) -> Self {
        Self {
            status: status.to_string(),
            message: message.into(),
            client: client.to_string(),
            path: path.to_string(),
            removed: Vec::new(),
            missing: Vec::new(),
            skipped_high_risk: Vec::new(),
            high_risk: Vec::new(),
            attach_updated: Vec::new(),
            backup: None,
            receipt: None,
            attach_receipt: None,
            dry_run,
            plan: None,
            errors: Vec::new(),
        }
    }
}

fn default_home_root() -> std::path::PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn client_name(tool: &Value) -> String {
    tool.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Unknown")
        .to_string()
}

fn tool_path(tool: &Value) -> String {
    tool.get("config_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn dedupe_keys(keys: &[String]) -> Vec<String> {
    let mut output = Vec::new();
    for key in keys {
        let key = key.trim();
        if !key.is_empty() && !output.iter().any(|existing| existing == key) {
            output.push(key.to_string());
        }
    }
    output
}

fn annotate(entry: &McpEntry, tool: &Value, home_root: &Path) -> Option<RemovalRiskItem> {
    let (high_risk, reason) = is_high_risk_entry_with_home(
        &entry.raw_value(),
        tool,
        entry.classification == "attached",
        home_root,
    );
    high_risk.then(|| RemovalRiskItem {
        key: entry.key.clone(),
        reason,
    })
}

pub fn client_entries(config: &Value, tool: &Value) -> Vec<McpEntry> {
    let home_root = default_home_root();
    inventory_client_from_config(config, tool, &home_root)
}

fn client_entries_with_home(config: &Value, tool: &Value, home_root: &Path) -> Vec<McpEntry> {
    inventory_client_from_config(config, tool, home_root)
}

pub fn plan_removal(
    config: &Value,
    tool: &Value,
    keys: &[String],
    force_high_risk: bool,
) -> Result<RemovalPlan, AppError> {
    let home_root = default_home_root();
    plan_removal_with_home(config, tool, keys, force_high_risk, &home_root)
}

pub fn plan_removal_with_home(
    config: &Value,
    tool: &Value,
    keys: &[String],
    force_high_risk: bool,
    home_root: &Path,
) -> Result<RemovalPlan, AppError> {
    let entries = client_entries_with_home(config, tool, home_root);
    let requested = dedupe_keys(keys);
    let entry_map: std::collections::BTreeMap<&str, &McpEntry> = entries
        .iter()
        .map(|entry| (entry.key.as_str(), entry))
        .collect();

    let existing: Vec<String> = requested
        .iter()
        .filter(|key| entry_map.contains_key(key.as_str()))
        .cloned()
        .collect();
    let missing: Vec<String> = requested
        .iter()
        .filter(|key| !entry_map.contains_key(key.as_str()))
        .cloned()
        .collect();
    let high_risk: Vec<RemovalRiskItem> = existing
        .iter()
        .filter_map(|key| {
            entry_map
                .get(key.as_str())
                .copied()
                .and_then(|entry| annotate(entry, tool, home_root))
        })
        .collect();

    let explicit_attach = tool
        .get("mcp_attach")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    let duplicate_groups = duplicate_endpoint_entries(
        &entries,
        config.get("active_profile").and_then(Value::as_str),
    );

    if !high_risk.is_empty() && !force_high_risk {
        return Ok(RemovalPlan {
            client: client_name(tool),
            path: tool_path(tool),
            requested,
            existing,
            missing,
            refused: true,
            empty_declaration: false,
            high_risk,
            attach_keys: Vec::new(),
            remaining: Vec::new(),
            explicit_attach,
            duplicate_groups,
        });
    }

    let mut attach_keys = Vec::new();
    for key in &existing {
        if let Some(entry) = entry_map.get(key.as_str()) {
            if entry.classification == "attached" {
                if let Some(endpoint_key) =
                    entry.endpoint_key.as_deref().filter(|key| !key.is_empty())
                {
                    if !attach_keys.iter().any(|item| item == endpoint_key) {
                        attach_keys.push(endpoint_key.to_string());
                    }
                }
            }
        }
    }
    let declaration = resolve_client_attach(tool, config)?;
    let remaining: Vec<String> = declaration
        .into_iter()
        .filter(|key| !attach_keys.iter().any(|removed| removed == key))
        .fold(Vec::new(), |mut acc, key| {
            if !acc.iter().any(|existing| existing == &key) {
                acc.push(key);
            }
            acc
        });
    let empty_declaration = !attach_keys.is_empty() && remaining.is_empty();

    Ok(RemovalPlan {
        client: client_name(tool),
        path: tool_path(tool),
        requested,
        existing,
        missing,
        refused: empty_declaration,
        empty_declaration,
        high_risk: Vec::new(),
        attach_keys,
        remaining,
        explicit_attach,
        duplicate_groups,
    })
}

fn removal_result_from_fix(
    client: &str,
    path: &str,
    mut fix: FixResult,
    dry_run: bool,
) -> RemovalResult {
    let mut result = RemovalResult::empty(client, path, &fix.status, fix.message.clone(), dry_run);
    result.backup = fix.backup.take();
    result.receipt = fix.receipt.take();
    result.errors = fix
        .error
        .iter()
        .map(|error| error.message.clone())
        .collect();
    result
}

fn remove_entries_with_plan(
    context: &EndpointWriteContext,
    config: &Value,
    tool: &Value,
    mut plan: RemovalPlan,
    dry_run: bool,
) -> RemovalResult {
    let client = client_name(tool);
    let path = tool
        .get("config_path")
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
        .map(|path| {
            expand_client_path(path, &context.home_root)
                .to_string_lossy()
                .to_string()
        })
        .unwrap_or_default();
    plan.path = path.clone();
    plan.client = client.clone();

    if plan.empty_declaration {
        let mut result = RemovalResult::empty(
            &client,
            &path,
            "refused",
            EMPTY_DECLARATION_MESSAGE,
            dry_run,
        );
        result.plan = Some(plan);
        return result;
    }
    if plan.refused {
        let keys = plan
            .high_risk
            .iter()
            .map(|item| item.key.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let mut result = RemovalResult::empty(
            &client,
            &path,
            "refused",
            format!("拒绝：以下条目疑似客户端自带，需显式确认后才能删除：{keys}"),
            dry_run,
        );
        result.high_risk = plan.high_risk.clone();
        result.plan = Some(plan);
        return result;
    }
    if plan.existing.is_empty() {
        let mut result = RemovalResult::empty(
            &client,
            &path,
            "unchanged",
            "没有匹配到要移除的条目",
            dry_run,
        );
        result.missing = plan.missing.clone();
        result.plan = Some(plan);
        return result;
    }

    if dry_run {
        if !path.is_empty() {
            if let Err(error) = validate_write_target_for_dry_run(&context.policy, Path::new(&path))
            {
                let mut result =
                    RemovalResult::empty(&client, &path, "error", error.message.clone(), true);
                result.errors.push(error.message);
                result.plan = Some(plan);
                return result;
            }
        }
        let fix = remove_mcp_entries_tool(context, tool, &plan.existing, true);
        if fix.status != "dry-run" {
            let mut result = removal_result_from_fix(&client, &path, fix, true);
            result.plan = Some(plan);
            return result;
        }
        if !plan.attach_keys.is_empty() {
            if let Err(error) = set_client_attach(context, config, &client, &plan.remaining, true) {
                let mut result =
                    RemovalResult::empty(&client, &path, "error", error.message.clone(), true);
                result.errors.push(error.message);
                result.plan = Some(plan);
                return result;
            }
        }
        let mut result = RemovalResult::empty(
            &client,
            &path,
            "dry-run",
            format!("将移除：{}", plan.existing.join("、")),
            true,
        );
        result.removed = plan.existing.clone();
        result.missing = plan.missing.clone();
        result.attach_updated = plan.attach_keys.clone();
        result.receipt = fix.receipt;
        result.plan = Some(plan);
        return result;
    }

    let fix = remove_mcp_entries_tool(context, tool, &plan.existing, false);
    if fix.status != "updated" {
        let mut result = removal_result_from_fix(&client, &path, fix, false);
        result.missing = plan.missing.clone();
        result.plan = Some(plan);
        return result;
    }

    let mut result = RemovalResult::empty(&client, &path, "updated", fix.message.clone(), false);
    result.removed = plan.existing.clone();
    result.missing = plan.missing.clone();
    result.backup = fix.backup;
    result.receipt = fix.receipt;
    result.plan = Some(plan.clone());

    if plan.attach_keys.is_empty() {
        return result;
    }

    match set_client_attach(context, config, &client, &plan.remaining, false) {
        Ok(outcome) => {
            result.attach_updated = plan.attach_keys.clone();
            result.attach_receipt = outcome.receipt;
            result.plan = Some(plan);
        }
        Err(error) => {
            result.status = "partial".to_string();
            result.message = format!(
                "配置条目已移除，但挂载声明更新失败（{}）。下次「修复 MCP」可能重新写入该条目；可用「从备份恢复」回滚。",
                error.message
            );
            result.errors.push(error.message);
        }
    }
    result
}

pub fn remove_entries(
    context: &EndpointWriteContext,
    config: &Value,
    tool: &Value,
    keys: &[String],
    force_high_risk: bool,
    dry_run: bool,
) -> RemovalResult {
    let resolved = match resolved_mcp_config_in(&context.base_dir, &context.home_root, config) {
        Ok(resolved) => resolved,
        Err(error) => {
            let client = client_name(tool);
            let mut result = RemovalResult::empty(
                &client,
                &tool_path(tool),
                "error",
                error.message.clone(),
                dry_run,
            );
            result.errors.push(error.message);
            return result;
        }
    };
    let plan =
        match plan_removal_with_home(&resolved, tool, keys, force_high_risk, &context.home_root) {
            Ok(plan) => plan,
            Err(error) => {
                let client = client_name(tool);
                let mut result = RemovalResult::empty(
                    &client,
                    &tool_path(tool),
                    "error",
                    error.message.clone(),
                    dry_run,
                );
                result.errors.push(error.message);
                return result;
            }
        };
    remove_entries_with_plan(context, &resolved, tool, plan, dry_run)
}

pub fn remove_class(
    context: &EndpointWriteContext,
    config: &Value,
    tool: &Value,
    klass: &str,
    include_high_risk: bool,
    dry_run: bool,
) -> RemovalResult {
    let klass = klass.trim().to_ascii_lowercase();
    if !REMOVAL_CLASSES.contains(&klass.as_str()) {
        let client = client_name(tool);
        return RemovalResult::empty(
            &client,
            &tool_path(tool),
            "error",
            format!("未知分类 {klass}；可选：{}", REMOVAL_CLASSES.join("、")),
            dry_run,
        );
    }
    let resolved = match resolved_mcp_config_in(&context.base_dir, &context.home_root, config) {
        Ok(resolved) => resolved,
        Err(error) => {
            let client = client_name(tool);
            let mut result = RemovalResult::empty(
                &client,
                &tool_path(tool),
                "error",
                error.message.clone(),
                dry_run,
            );
            result.errors.push(error.message);
            return result;
        }
    };
    let entries = client_entries_with_home(&resolved, tool, &context.home_root);
    let mut targets = Vec::new();
    let mut skipped_high_risk = Vec::new();
    for entry in &entries {
        if entry.classification != klass {
            continue;
        }
        let risk = annotate(entry, tool, &context.home_root);
        if let Some(risk) = risk {
            if !include_high_risk {
                skipped_high_risk.push(risk);
                continue;
            }
        }
        targets.push(entry.key.clone());
    }
    let mut result = remove_entries(
        context,
        &resolved,
        tool,
        &targets,
        include_high_risk,
        dry_run,
    );
    if !include_high_risk {
        result.skipped_high_risk = skipped_high_risk;
    }
    result
}

fn find_tool(paths: &AppPaths, config: &Value, client: &str) -> Result<Option<Value>, AppError> {
    let tools = effective_tools_with_attach(paths, config)?;
    Ok(find_effective_tool(&tools, client).cloned())
}

pub fn remove_entries_by_client(
    context: &EndpointWriteContext,
    paths: &AppPaths,
    config: &Value,
    client: &str,
    keys: &[String],
    force_high_risk: bool,
    dry_run: bool,
) -> Result<RemovalResult, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let tool = match find_tool(paths, &resolved, client)? {
        Some(tool) => tool,
        None => {
            return Ok(RemovalResult::empty(
                client,
                "",
                "error",
                format!("未找到客户端 {client}"),
                dry_run,
            ));
        }
    };
    Ok(remove_entries(
        context,
        &resolved,
        &tool,
        keys,
        force_high_risk,
        dry_run,
    ))
}

pub fn remove_class_by_client(
    context: &EndpointWriteContext,
    paths: &AppPaths,
    config: &Value,
    client: &str,
    klass: &str,
    include_high_risk: bool,
    dry_run: bool,
) -> Result<RemovalResult, AppError> {
    let resolved = resolved_mcp_config(paths, config)?;
    let tool = match find_tool(paths, &resolved, client)? {
        Some(tool) => tool,
        None => {
            return Ok(RemovalResult::empty(
                client,
                "",
                "error",
                format!("未找到客户端 {client}"),
                dry_run,
            ));
        }
    };
    Ok(remove_class(
        context,
        &resolved,
        &tool,
        klass,
        include_high_risk,
        dry_run,
    ))
}
