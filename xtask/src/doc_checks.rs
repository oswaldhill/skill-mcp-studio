//! Rust port of the v1.0 contract document checks plus the Windows `open_url`
//! shell-launch policy.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::Value;

const SCHEMA_PATH: &str = "parity/tauri_commands.json";
const ARCH_PATH: &str = "docs/superpowers/specs/2026-12-22-v1.0-rust-architecture-design.md";
const PRODUCT_PATH: &str = "docs/superpowers/specs/2026-12-22-v1.0-overall-product-plan.md";
const PLAN_PATH: &str = "docs/superpowers/plans/2026-12-22-v1.0-rust-implementation.md";

fn commands_of(schema: &Value) -> Vec<&Value> {
    let mut commands: Vec<&Value> = schema
        .get("commands")
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    commands.sort_by_key(|item| item.get("name").and_then(Value::as_str).unwrap_or_default());
    commands
}

fn command_names(schema: &Value) -> BTreeSet<String> {
    commands_of(schema)
        .into_iter()
        .filter_map(|item| item.get("name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

fn struct_fields(
    types: &serde_json::Map<String, Value>,
    name: &str,
    errors: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let Some(spec) = types.get(name) else {
        errors.push(format!("缺少结构体 DTO: {name}"));
        return BTreeMap::new();
    };
    if spec.get("kind").and_then(Value::as_str) != Some("struct") {
        errors.push(format!("缺少结构体 DTO: {name}"));
        return BTreeMap::new();
    }
    let mut fields = BTreeMap::new();
    if let Some(object) = spec.get("fields").and_then(Value::as_object) {
        for (field, field_type) in object {
            if let Some(field_type) = field_type.as_str() {
                fields.insert(field.clone(), field_type.to_string());
            }
        }
    }
    fields
}

fn variants_map(
    types: &serde_json::Map<String, Value>,
    name: &str,
) -> BTreeMap<String, Option<String>> {
    let mut result = BTreeMap::new();
    let Some(variants) = types
        .get(name)
        .and_then(|spec| spec.get("variants"))
        .and_then(Value::as_array)
    else {
        return result;
    };
    for variant in variants {
        let Some(variant_name) = variant.get("name").and_then(Value::as_str) else {
            continue;
        };
        let payload = variant
            .get("payload")
            .and_then(Value::as_str)
            .map(str::to_string);
        result.insert(variant_name.to_string(), payload);
    }
    result
}

pub fn validate_schema(schema: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    if schema.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("tauri_commands.json schema_version 必须为 1".to_string());
    }
    let commands = schema
        .get("commands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let types = schema
        .get("types")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if commands.len() != 167 {
        errors.push(format!("命令数应为 167，实际 {}", commands.len()));
    }
    if types.len() != 342 {
        errors.push(format!("DTO 数应为 342，实际 {}", types.len()));
    }
    let unmapped_ok = schema
        .get("unmapped_ui_flags")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    if !unmapped_ok {
        errors.push("unmapped_ui_flags 必须为空".to_string());
    }

    let by_name: BTreeMap<String, &Value> = commands
        .iter()
        .filter_map(|item| {
            item.get("name")
                .and_then(Value::as_str)
                .map(|name| (name.to_string(), item))
        })
        .collect();
    for required in [
        "get_snapshot_comparison",
        "get_ai_tool_run",
        "select_path",
        "set_ai_permissions",
        "set_tool_path",
        "get_data_recovery_overview",
        "get_icloud_status",
        "get_external_tool_status",
    ] {
        if !by_name.contains_key(required) {
            errors.push(format!("缺少关键命令: {required}"));
        }
    }

    if struct_fields(&types, "AddClientRequest", &mut errors)
        .get("app_bundles")
        .map(String::as_str)
        != Some("Vec<PathGrantToken>")
    {
        errors.push("AddClientRequest.app_bundles 必须为 Vec<PathGrantToken>".to_string());
    }
    if struct_fields(&types, "UpdateClientRequest", &mut errors)
        .get("app_bundles")
        .map(String::as_str)
        != Some("Option<Vec<PathGrantToken>>")
    {
        errors
            .push("UpdateClientRequest.app_bundles 必须为 Option<Vec<PathGrantToken>>".to_string());
    }
    if struct_fields(&types, "SetToolPathRequest", &mut errors)
        .get("values")
        .map(String::as_str)
        != Some("Vec<ToolPathValue>")
    {
        errors.push("SetToolPathRequest.values 必须为 Vec<ToolPathValue>".to_string());
    }
    let expected_tool_path = BTreeMap::from([
        ("path".to_string(), Some("PathGrantToken".to_string())),
        ("command".to_string(), Some("String".to_string())),
    ]);
    if variants_map(&types, "ToolPathValue") != expected_tool_path {
        errors.push("ToolPathValue 必须为 Path(PathGrantToken) | Command(String)".to_string());
    }
    if struct_fields(&types, "SetAiPermissionsRequest", &mut errors)
        .get("removed_read_roots")
        .map(String::as_str)
        != Some("Vec<String>")
    {
        errors.push("SetAiPermissionsRequest.removed_read_roots 必须为 Vec<String>".to_string());
    }
    for type_name in [
        "SetSnoozeRequest",
        "GenerateSnapshotRequest",
        "LegacyBackupKeyImportRequest",
        "ConfirmAiEgressRequest",
        "ConfirmAiToolRequest",
    ] {
        if struct_fields(&types, type_name, &mut errors)
            .get("dry_run")
            .map(String::as_str)
            != Some("bool")
        {
            errors.push(format!("{type_name}.dry_run 必须为 bool"));
        }
    }
    let tool_run_accepted = struct_fields(&types, "ToolRunAccepted", &mut errors);
    if tool_run_accepted
        != BTreeMap::from([
            ("job_id".to_string(), "Option<String>".to_string()),
            ("dry_run".to_string(), "bool".to_string()),
        ])
    {
        errors.push("ToolRunAccepted 必须为 { job_id: Option<String>, dry_run: bool }".to_string());
    }

    let overview = struct_fields(&types, "DataRecoveryOverview", &mut errors);
    if overview.get("sources").map(String::as_str) != Some("Vec<BackupSourceDescriptor>") {
        errors.push("DataRecoveryOverview.sources 必须为 Vec<BackupSourceDescriptor>".to_string());
    }
    for field in ["skill_workspace_backups", "skill_workspace_trash"] {
        if !overview.contains_key(field) {
            errors.push(format!("DataRecoveryOverview 缺少 {field}"));
        }
    }
    if struct_fields(&types, "PreviewRequest", &mut errors)
        != BTreeMap::from([
            ("filter".to_string(), "CleanupFilter".to_string()),
            ("now".to_string(), "DateTime".to_string()),
        ])
    {
        errors.push(
            "PreviewRequest 必须只含 { filter: CleanupFilter, now: DateTime }，不得接收 snoozed"
                .to_string(),
        );
    }
    if struct_fields(&types, "CleanupPreview", &mut errors)
        .get("snoozed")
        .map(String::as_str)
        != Some("bool")
    {
        errors.push("CleanupPreview.snoozed 必须为 bool（由后端从持久化状态回填）".to_string());
    }
    if struct_fields(&types, "BackupSourceDescriptor", &mut errors)
        .get("id")
        .map(String::as_str)
        != Some("String")
    {
        errors.push("BackupSourceDescriptor.id 必须为 String（来源类别标识）".to_string());
    }
    for type_name in [
        "BackupSourceEntry",
        "ConfigBackupEntry",
        "ICloudBackupEntry",
        "SkillBackupEntry",
    ] {
        let fields = struct_fields(&types, type_name, &mut errors);
        if fields.get("backup_id").map(String::as_str) != Some("String") {
            errors.push(format!("{type_name}.backup_id 必须为 String"));
        }
        if fields.contains_key("id") {
            errors.push(format!("{type_name} 不得再使用含义含混的 id 字段"));
        }
    }
    for type_name in ["BackupSourceDescriptor", "BackupSourceEntry"] {
        let fields = struct_fields(&types, type_name, &mut errors);
        for required in [
            "scope",
            "contains_secrets",
            "key_location",
            "cloud_allowed",
            "included_in_sync",
            "cross_device_restore",
            "retention",
            "restore_kind",
        ] {
            if !fields.contains_key(required) {
                errors.push(format!("{type_name} 缺少 {required}"));
            }
        }
    }
    let icloud = struct_fields(&types, "ICloudBackupStatus", &mut errors);
    for required in [
        "key_state",
        "legacy_env_key_present",
        "import_available",
        "cross_device_restore",
    ] {
        if !icloud.contains_key(required) {
            errors.push(format!("ICloudBackupStatus 缺少 {required}"));
        }
    }
    if icloud.get("key_state").map(String::as_str) != Some("SecretState") {
        errors.push("ICloudBackupStatus.key_state 必须为 SecretState".to_string());
    }

    let pending_tool = struct_fields(&types, "AiPendingTool", &mut errors);
    if pending_tool.get("confirmation").map(String::as_str) != Some("ToolConfirmationReceipt") {
        errors.push("AiPendingTool.confirmation 必须为 ToolConfirmationReceipt".to_string());
    }
    if pending_tool.get("egress_consent").map(String::as_str) != Some("Option<AiEgressConsent>") {
        errors.push("AiPendingTool.egress_consent 必须为 Option<AiEgressConsent>".to_string());
    }
    let feedback = struct_fields(&types, "AiFeedbackRequest", &mut errors);
    if feedback.contains_key("confirm_tool") || feedback.contains_key("confirmation_id") {
        errors.push("AiFeedbackRequest 不得接受 confirm_tool 或 confirmation_id".to_string());
    }
    if struct_fields(&types, "AiChatTurn", &mut errors)
        .get("pending")
        .map(String::as_str)
        != Some("Option<AiPendingHistory>")
    {
        errors.push("AiChatTurn.pending 必须为 Option<AiPendingHistory>".to_string());
    }
    let history = struct_fields(&types, "AiPendingHistory", &mut errors);
    if history.contains_key("confirmation_id")
        || history.get("confirmable").map(String::as_str) != Some("bool")
    {
        errors
            .push("AiPendingHistory 不得持久化 confirmation_id，且必须含 confirmable".to_string());
    }
    let receipt = struct_fields(&types, "ToolConfirmationReceipt", &mut errors);
    for required in [
        "confirmation_id",
        "expires_at",
        "requires_high_risk_ack",
        "summary",
    ] {
        if !receipt.contains_key(required) {
            errors.push(format!("ToolConfirmationReceipt 缺少 {required}"));
        }
    }
    let tool_result = struct_fields(&types, "AiToolRunResult", &mut errors);
    if tool_result.get("receipt").map(String::as_str) != Some("Option<OperationReceipt>") {
        errors.push("AiToolRunResult.receipt 必须为 Option<OperationReceipt>".to_string());
    }
    if tool_result.get("egress_receipt").map(String::as_str) != Some("Option<AiEgressReceipt>") {
        errors.push("AiToolRunResult.egress_receipt 必须为 Option<AiEgressReceipt>".to_string());
    }
    if struct_fields(&types, "ConfirmAiToolRequest", &mut errors)
        .get("consent_id")
        .map(String::as_str)
        != Some("Option<String>")
    {
        errors.push("ConfirmAiToolRequest.consent_id 必须为 Option<String>".to_string());
    }
    if struct_fields(&types, "AiToolRequest", &mut errors)
        .get("session_id")
        .map(String::as_str)
        != Some("String")
    {
        errors.push("AiToolRequest.session_id 必须为 String".to_string());
    }
    if struct_fields(&types, "AiEgressConsent", &mut errors)
        .get("request_hash")
        .map(String::as_str)
        != Some("String")
    {
        errors.push("AiEgressConsent.request_hash 必须为 String".to_string());
    }
    if struct_fields(&types, "ConfirmAiEgressRequest", &mut errors)
        != BTreeMap::from([
            ("consent_id".to_string(), "String".to_string()),
            ("dry_run".to_string(), "bool".to_string()),
        ])
    {
        errors.push(
            "ConfirmAiEgressRequest 必须只含 { consent_id: String, dry_run: bool }".to_string(),
        );
    }
    if by_name
        .get("confirm_ai_egress")
        .and_then(|command| command.get("request"))
        .and_then(Value::as_str)
        != Some("ConfirmAiEgressRequest")
        || by_name
            .get("confirm_ai_egress")
            .and_then(|command| command.get("response"))
            .and_then(Value::as_str)
            != Some("AiRemoteOutcome")
    {
        errors.push(
            "confirm_ai_egress 必须消费 ConfirmAiEgressRequest 并返回 AiRemoteOutcome".to_string(),
        );
    }
    for type_name in ["AiRunRequest", "SendAiMessageRequest"] {
        if struct_fields(&types, type_name, &mut errors).contains_key("confirmation_id") {
            errors.push(format!("{type_name} 不得接受客户端 confirmation_id"));
        }
    }
    for (type_name, spec) in &types {
        if spec.get("kind").and_then(Value::as_str) == Some("struct")
            && type_name.ends_with("Request")
            && spec
                .get("fields")
                .and_then(Value::as_object)
                .is_some_and(|fields| fields.contains_key("confirmation_id"))
            && type_name != "ConfirmAiToolRequest"
            && type_name != "AiToolRequest"
        {
            errors.push(format!(
                "只有 ConfirmAiToolRequest/AiToolRequest 可携带 confirmation_id，发现于 {type_name}"
            ));
        }
    }
    if struct_fields(&types, "AiRemoteOutcome", &mut errors)
        .get("status")
        .map(String::as_str)
        != Some("AiRemoteStatus")
    {
        errors.push("AiRemoteOutcome.status 必须为 AiRemoteStatus".to_string());
    }
    if struct_fields(&types, "AiToolRunStatus", &mut errors)
        .get("state")
        .map(String::as_str)
        != Some("AiToolRunState")
    {
        errors.push("AiToolRunStatus.state 必须为 AiToolRunState".to_string());
    }
    if struct_fields(&types, "AiConfirmationSummary", &mut errors)
        .get("state")
        .map(String::as_str)
        != Some("AiConfirmationState")
    {
        errors.push("AiConfirmationSummary.state 必须为 AiConfirmationState".to_string());
    }
    if struct_fields(&types, "ConfigBackupEntry", &mut errors)
        .get("backup_id")
        .map(String::as_str)
        != Some("String")
    {
        errors.push("ConfigBackupEntry.backup_id 必须为 String".to_string());
    }
    let write_rules = struct_fields(&types, "WriteRulesRequest", &mut errors);
    if write_rules.get("source").map(String::as_str) != Some("RulesSource") {
        errors.push("WriteRulesRequest.source 必须为 RulesSource".to_string());
    }
    if write_rules.contains_key("content") {
        errors.push("WriteRulesRequest 不得保留 content 字段".to_string());
    }
    if variants_map(&types, "RulesSource")
        != BTreeMap::from([
            ("content".to_string(), Some("String".to_string())),
            ("file".to_string(), Some("PathGrantToken".to_string())),
        ])
    {
        errors.push("RulesSource 必须为 content(String) | file(PathGrantToken)".to_string());
    }
    if struct_fields(&types, "ExportConfigRequest", &mut errors)
        .get("target")
        .map(String::as_str)
        != Some("ExportConfigTarget")
    {
        errors.push("ExportConfigRequest.target 必须为 ExportConfigTarget".to_string());
    }
    if struct_fields(&types, "ImportConfigRequest", &mut errors)
        .get("source")
        .map(String::as_str)
        != Some("ImportConfigSource")
    {
        errors.push("ImportConfigRequest.source 必须为 ImportConfigSource".to_string());
    }
    let expected_path_variants = BTreeMap::from([
        ("path".to_string(), Some("PathGrantToken".to_string())),
        ("icloud".to_string(), None),
    ]);
    for name in ["ExportConfigTarget", "ImportConfigSource"] {
        if variants_map(&types, name) != expected_path_variants {
            errors.push(format!("{name} 必须为 path(PathGrantToken) | icloud"));
        }
    }
    if struct_fields(&types, "ExternalToolStatus", &mut errors)
        .get("state")
        .map(String::as_str)
        != Some("ExternalToolState")
    {
        errors.push("ExternalToolStatus.state 必须为 ExternalToolState".to_string());
    }
    if types.contains_key("ToolConfirmationRequest") {
        errors.push("未使用的 ToolConfirmationRequest 不应存在于 schema".to_string());
    }
    if struct_fields(&types, "BackupIntegrity", &mut errors)
        .get("alg")
        .map(String::as_str)
        != Some("String")
    {
        errors.push("BackupIntegrity.alg 必须为 String".to_string());
    }
    let usage = struct_fields(&types, "UsageCoverage", &mut errors);
    for field in ["earliest", "latest"] {
        if usage.get(field).map(String::as_str) != Some("Option<DateTime>") {
            errors.push(format!("UsageCoverage.{field} 必须为 Option<DateTime>"));
        }
    }
    errors
}

fn render_dto_line(name: &str, spec: &Value) -> Option<String> {
    match spec.get("kind").and_then(Value::as_str)? {
        "struct" => {
            let fields = spec.get("fields").and_then(Value::as_object)?;
            let mut entries: Vec<(&String, &Value)> = fields.iter().collect();
            entries.sort_by_key(|(field, _)| *field);
            let rendered: Vec<String> = entries
                .into_iter()
                .map(|(field, value)| format!("{field}: {}", value.as_str().unwrap_or_default()))
                .collect();
            Some(format!("- `{name}`：`{{ {} }}`", rendered.join(", ")))
        }
        "enum" => {
            let variants = spec.get("variants").and_then(Value::as_array);
            let body = if let Some(variants) = variants.filter(|items| !items.is_empty()) {
                variants
                    .iter()
                    .filter_map(|variant| {
                        let variant_name = variant.get("name").and_then(Value::as_str)?;
                        let payload = variant.get("payload").and_then(Value::as_str);
                        Some(match payload {
                            Some(payload) if !payload.is_empty() => {
                                format!("`{variant_name}({payload})`")
                            }
                            _ => format!("`{variant_name}`"),
                        })
                    })
                    .collect::<Vec<_>>()
                    .join(" / ")
            } else {
                spec.get("values")
                    .and_then(Value::as_array)?
                    .iter()
                    .filter_map(|item| item.as_str().map(|value| format!("`{value}`")))
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
            Some(format!("- `{name}`（enum）：{body}"))
        }
        "opaque" => Some(format!(
            "- `{name}`（opaque `{}`）：{}",
            spec.get("wire_type").and_then(Value::as_str)?,
            spec.get("description").and_then(Value::as_str)?
        )),
        _ => None,
    }
}

fn parse_c2_row(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    if !line.starts_with('|') || !line.ends_with('|') {
        return None;
    }
    let cells: Vec<&str> = line[1..line.len() - 1].split('|').map(str::trim).collect();
    if cells.len() != 6 {
        return None;
    }
    cells
        .into_iter()
        .map(|cell| {
            cell.strip_prefix('`')
                .and_then(|value| value.strip_suffix('`'))
                .map(str::to_string)
        })
        .collect()
}

fn backtick_tokens(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

fn leading_command_name(token: &str) -> Option<&str> {
    let mut end = 0usize;
    for (index, ch) in token.char_indices() {
        if index == 0 {
            if !ch.is_ascii_lowercase() {
                return None;
            }
            end = ch.len_utf8();
        } else if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    (end > 0).then(|| &token[..end])
}

pub fn validate_architecture(arch: &str, schema: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let commands = commands_of(schema);
    let Some(types) = schema.get("types").and_then(Value::as_object) else {
        return vec!["schema 缺少 types 对象".to_string()];
    };

    let c2_pos = arch.find("### C.2 完整命令注册表");
    let c3_pos = arch.find("### C.3 完整 DTO 字段目录");
    let (Some(c2_pos), Some(c3_pos)) = (c2_pos, c3_pos) else {
        return vec!["架构缺少附录 C.2 或 C.3".to_string()];
    };

    let c2_body = &arch[c2_pos..c3_pos];
    let rows: Vec<Vec<String>> = c2_body.lines().filter_map(parse_c2_row).collect();
    let mut expected_rows = Vec::new();
    for command in &commands {
        let field = |name: &str| {
            command
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        expected_rows.push(vec![
            field("name"),
            field("category"),
            field("request"),
            field("response"),
            field("error"),
            field("permission"),
        ]);
    }
    if rows != expected_rows {
        errors.push("架构附录 C.2 与 schema 不一致".to_string());
    }

    let c3_body = &arch[c3_pos..];
    let actual_dto_lines: Vec<&str> = c3_body
        .lines()
        .filter(|line| line.starts_with("- `"))
        .collect();
    let mut sorted_types: Vec<(&String, &Value)> = types.iter().collect();
    sorted_types.sort_by_key(|(name, _)| *name);
    let expected_dto_lines: Vec<String> = sorted_types
        .into_iter()
        .filter_map(|(name, spec)| render_dto_line(name, spec))
        .collect();
    if actual_dto_lines
        != expected_dto_lines
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
    {
        errors.push("架构附录 C.3 与 schema 不一致".to_string());
    }

    if let Some(sec_pos) = arch.find("### 8.1 命令契约") {
        let rest = &arch[sec_pos..];
        let section = rest.split("### 8.2").next().unwrap_or(rest);
        let command_block = section.split("关键 DTO 均定义在").next().unwrap_or(section);
        let known = command_names(schema);
        let listed: BTreeSet<String> = backtick_tokens(command_block)
            .into_iter()
            .filter_map(leading_command_name)
            .filter(|name| known.contains(*name))
            .map(str::to_string)
            .collect();
        let missing: Vec<&String> = known.difference(&listed).collect();
        if !missing.is_empty() {
            errors.push(format!("架构 §8.1 缺少命令: {missing:?}"));
        }
        if !section.contains(&format!("全部 **{}** 个命令", commands.len())) {
            errors.push(format!("架构 §8.1 未声明 {} 个命令", commands.len()));
        }
    } else {
        errors.push("架构缺少 §8.1".to_string());
    }

    let required_snippets = [
        "get_snapshot_comparison",
        "AiPendingTool.confirmation: ToolConfirmationReceipt",
        "get_ai_tool_run",
        "DataRecoveryOverview.sources",
        "var_os(\"SMS_BACKUP_KEY\").is_some()",
        "Vec<ToolPathValue>",
        "removed_read_roots: Vec<String>",
        "pub trait Clock",
        "pub struct FakeClock",
        "pub struct EnvPolicy",
        "pub enum RedirectPolicy",
        "pub enum DnsPolicy",
        "pub enum SsrfPolicy",
        "pub trait DnsResolver",
        "AiPendingTool",
        "AiPendingHistory",
        "get_external_tool_status",
        "config_export",
        "RulesSource",
        "ExportConfigTarget",
        "ImportConfigSource",
        "ToolRunAccepted",
        "dry_run: bool",
        "request_hash",
        "cleanup_state::load_state",
        "BackupSourceEntry.backup_id",
        "ConfirmAiEgressRequest { consent_id, dry_run }",
        "不删除 profile",
        "不包含视图 `filter`",
        "唯一执行入口",
        "独立的内置 profile 保护",
        "同进程",
        "非 TTY",
        "dry_run=true",
        "dry_run=false",
        "模型命令本身不消费 consent",
        "`--yes` 不绕过",
    ];
    for snippet in required_snippets {
        if !arch.contains(snippet) {
            errors.push(format!("架构缺少关键契约: {snippet}"));
        }
    }
    errors.extend(stale_pattern_errors("架构", arch));
    errors
}

fn stale_pattern_errors(label: &str, text: &str) -> Vec<String> {
    const LITERAL_PATTERNS: &[&str] = &[
        "164 个命令",
        "166 个命令",
        "330 个 DTO",
        "332 个 DTO",
        "339 个 DTO",
        "tauri_commands=164",
        "tauri_commands=166",
        "tauri_types=330",
        "tauri_types=332",
        "tauri_types=339",
        "ToolConfirmationRequest",
        "IntegrityAlg",
        "普通运行时绝不读取",
        "普通运行时永不读取",
        "所有写路径字段均为",
        "PreviewRequest.snoozed",
        "仅 action 的 `SetSnoozeRequest`",
        "filter/snoozed",
        "ConfirmAiEgressRequest { consent_id }",
        "CLII 动作",
        "--yes 可绕过",
        "--yes 可直接确认",
        "模型命令本身会消费",
        "模型命令本身可以消费",
    ];
    LITERAL_PATTERNS
        .iter()
        .filter(|pattern| text.contains(**pattern))
        .map(|pattern| format!("{label} 仍包含过时口径: {pattern}"))
        .collect()
}

pub fn validate_plan_and_product(
    arch: &str,
    plan: &str,
    product: &str,
    schema: &Value,
) -> Vec<String> {
    let mut errors = Vec::new();
    let all_commands = command_names(schema);
    let command_count = schema
        .get("commands")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let dto_count = schema
        .get("types")
        .and_then(Value::as_object)
        .map_or(0, serde_json::Map::len);

    if let Some(task20_pos) = plan.find("## Task 20:") {
        let rest = &plan[task20_pos..];
        let body = rest.split("## Task 21:").next().unwrap_or(rest);
        let expected_decl = format!("**{command_count} 个命令、{dto_count} 个 DTO 类型**");
        if !body.contains(&expected_decl) {
            errors.push(format!("Task 20 未声明 {expected_decl}"));
        }
        let table = body.split_once("| 组 | 命令（完整注册名） |");
        match table {
            Some((_, table_rest)) => {
                let table_body = table_rest.split("\n\n").next().unwrap_or(table_rest);
                let mut planned = BTreeSet::new();
                let mut declared = 0usize;
                for line in table_body.lines() {
                    if !line.starts_with("| ") || line.contains("---") {
                        continue;
                    }
                    let cells: Vec<&str> = line
                        .trim()
                        .trim_matches('|')
                        .split('|')
                        .map(str::trim)
                        .collect();
                    if cells.len() != 2 {
                        continue;
                    }
                    let Some(group_count) = cells[0].match_indices('（').find_map(|(open, _)| {
                        let rest = &cells[0][open + '（'.len_utf8()..];
                        let close = rest.find('）')?;
                        let value = &rest[..close];
                        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                            return None;
                        }
                        value.parse::<usize>().ok()
                    }) else {
                        continue;
                    };
                    let names: Vec<String> = backtick_tokens(cells[1])
                        .into_iter()
                        .filter(|token| {
                            !token.is_empty()
                                && token.len() >= 2
                                && token.bytes().enumerate().all(|(index, byte)| {
                                    if index == 0 {
                                        byte.is_ascii_lowercase()
                                    } else {
                                        byte.is_ascii_lowercase()
                                            || byte.is_ascii_digit()
                                            || byte == b'_'
                                    }
                                })
                        })
                        .map(str::to_string)
                        .collect();
                    if names.len() != group_count {
                        errors.push(format!(
                            "Task 20 分组 {} 声明 {group_count} 项，实际列出 {} 项",
                            cells[0],
                            names.len()
                        ));
                    }
                    declared += group_count;
                    planned.extend(names);
                }
                if declared != command_count {
                    errors.push(format!(
                        "Task 20 分组总计应为 {command_count}，实际 {declared}"
                    ));
                }
                if planned != all_commands {
                    let missing: Vec<&String> = all_commands.difference(&planned).collect();
                    let extra: Vec<&String> = planned.difference(&all_commands).collect();
                    errors.push(format!(
                        "Task 20 分组命令集合与 schema 不一致: 缺 {missing:?}，多 {extra:?}"
                    ));
                }
            }
            None => errors.push("Task 20 缺少命令分组表".to_string()),
        }
    } else {
        errors.push("实施计划缺少 Task 20".to_string());
    }

    let required_plan_snippets = [
        "get_snapshot_comparison",
        "AiPendingTool.confirmation",
        "get_ai_tool_run",
        "Vec<ToolPathValue>",
        "removed_read_roots: Vec<String>",
        "get_data_recovery_overview.sources",
        "var_os(\"SMS_BACKUP_KEY\").is_some()",
        "EnvPolicy::minimal()",
        "DnsResolver",
        "SsrfPolicy::PublicOnly",
        "FakeClock::advance",
        "AiPendingHistory",
        "get_external_tool_status",
        "config_export",
        "RulesSource",
        "ExportConfigTarget",
        "ImportConfigSource",
        "ToolRunAccepted",
        "dry_run: bool",
        "request_hash",
        "cleanup_state::load_state",
        "BackupSourceEntry.backup_id",
        "ConfirmAiEgressRequest { consent_id, dry_run }",
        "不删除 profile",
        "不包含视图 `filter`",
        "唯一执行入口",
        "独立的内置 profile 保护",
        "同进程",
        "非 TTY",
        "dry_run=true",
        "dry_run=false",
        "模型命令本身从不消费 consent",
        "`--yes` 不绕过",
    ];
    for snippet in required_plan_snippets {
        if !plan.contains(snippet) {
            errors.push(format!("实施计划缺少关键契约: {snippet}"));
        }
    }

    let required_product_snippets = [
        "get_snapshot_comparison",
        "AiPendingTool.confirmation",
        "get_ai_tool_run",
        "get_data_recovery_overview.sources",
        "var_os(\"SMS_BACKUP_KEY\").is_some()",
        "get_external_tool_status",
        "AiPendingHistory",
        "模型命令本身不消费 consent",
        "config_export",
        "RulesSource",
        "ExportConfigTarget",
        "ImportConfigSource",
        "request_hash",
        "cleanup_state::load_state",
        "BackupSourceEntry.backup_id",
        "ConfirmAiEgressRequest { consent_id, dry_run }",
        "不删除 profile",
        "不包含视图 `filter`",
        "唯一执行入口",
        "独立的内置 profile 保护",
        "同进程",
        "非 TTY",
        "`--yes`",
        "dry_run=true",
        "dry_run=false",
    ];
    for snippet in required_product_snippets {
        if !product.contains(snippet) {
            errors.push(format!("产品规划缺少关键契约: {snippet}"));
        }
    }

    for (label, text) in [("架构", arch), ("实施计划", plan), ("产品规划", product)] {
        errors.extend(stale_pattern_errors(label, text));
    }
    errors
}

pub fn check_contracts(root: &Path) -> Result<String, Vec<String>> {
    let schema_path = root.join(SCHEMA_PATH);
    let arch_path = root.join(ARCH_PATH);
    let product_path = root.join(PRODUCT_PATH);
    let plan_path = root.join(PLAN_PATH);

    let mut errors = Vec::new();
    let read = |path: &Path, label: &str, errors: &mut Vec<String>| -> Option<String> {
        match fs::read_to_string(path) {
            Ok(text) => Some(text),
            Err(error) => {
                errors.push(format!("无法读取{label} {}：{error}", path.display()));
                None
            }
        }
    };
    let schema_text = read(&schema_path, "命令 schema", &mut errors);
    let arch = read(&arch_path, "架构文档", &mut errors);
    let product = read(&product_path, "产品规划", &mut errors);
    let plan = read(&plan_path, "实施计划", &mut errors);
    let (Some(schema_text), Some(arch), Some(product), Some(plan)) =
        (schema_text, arch, product, plan)
    else {
        return Err(errors);
    };
    let schema: Value = match serde_json::from_str(&schema_text) {
        Ok(schema) => schema,
        Err(error) => {
            errors.push(format!("无法解析 {}：{error}", schema_path.display()));
            return Err(errors);
        }
    };
    errors.extend(validate_schema(&schema));
    errors.extend(validate_architecture(&arch, &schema));
    errors.extend(validate_plan_and_product(&arch, &plan, &product, &schema));
    if errors.is_empty() {
        let command_count = schema
            .get("commands")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let dto_count = schema
            .get("types")
            .and_then(Value::as_object)
            .map_or(0, serde_json::Map::len);
        Ok(format!(
            "v1.0 契约文档校验通过：{command_count} 个命令，{dto_count} 个 DTO"
        ))
    } else {
        Err(errors)
    }
}

fn strip_rust_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    let mut block_depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() {
        if block_depth > 0 {
            if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
                block_depth += 1;
                index += 2;
            } else if index + 1 < bytes.len() && bytes[index] == b'*' && bytes[index + 1] == b'/' {
                block_depth -= 1;
                index += 2;
            } else {
                if bytes[index] == b'\n' {
                    output.push(b'\n');
                }
                index += 1;
            }
            continue;
        }
        if in_string {
            output.push(bytes[index]);
            if escaped {
                escaped = false;
            } else if bytes[index] == b'\\' {
                escaped = true;
            } else if bytes[index] == b'"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'/' {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
        } else if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            block_depth = 1;
            index += 2;
        } else {
            if bytes[index] == b'"' {
                in_string = true;
            }
            output.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn string_literals(source: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '"' {
            continue;
        }
        let mut literal = String::new();
        while let Some(next) = chars.next() {
            match next {
                '"' => break,
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        literal.push(match escaped {
                            'n' => '\n',
                            'r' => '\r',
                            't' => '\t',
                            other => other,
                        });
                    }
                }
                other => literal.push(other),
            }
        }
        literals.push(literal);
    }
    literals
}

fn collect_rust_files(
    directory: &Path,
    output: &mut Vec<std::path::PathBuf>,
) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}：{error}", directory.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            if matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("target" | ".git" | "gen" | "node_modules")
            ) {
                continue;
            }
            collect_rust_files(&path, output)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            output.push(path);
        }
    }
    Ok(())
}

fn skip_normal_string(bytes: &[u8], start: usize) -> usize {
    let mut index = start + 1;
    let mut escaped = false;
    while index < bytes.len() {
        if escaped {
            escaped = false;
        } else if bytes[index] == b'\\' {
            escaped = true;
        } else if bytes[index] == b'"' {
            return index + 1;
        }
        index += 1;
    }
    bytes.len()
}

fn skip_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut cursor = if bytes.get(start) == Some(&b'r') {
        start + 1
    } else if bytes.get(start) == Some(&b'b') && bytes.get(start + 1) == Some(&b'r') {
        start + 2
    } else {
        return None;
    };
    if start > 0 {
        let previous = bytes[start - 1];
        if previous.is_ascii_alphanumeric() || previous == b'_' {
            return None;
        }
    }
    let hashes_start = cursor;
    while bytes.get(cursor) == Some(&b'#') {
        cursor += 1;
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let hashes = cursor - hashes_start;
    cursor += 1;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"'
            && bytes
                .get(cursor + 1..cursor + 1 + hashes)
                .is_some_and(|tail| tail.iter().all(|byte| *byte == b'#'))
        {
            return Some(cursor + 1 + hashes);
        }
        cursor += 1;
    }
    Some(bytes.len())
}

fn skip_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'\'') {
        return None;
    }
    let next = *bytes.get(start + 1)?;
    if next == b'\\' {
        let mut index = start + 2;
        let end_limit = (start + 16).min(bytes.len());
        while index < end_limit {
            if bytes[index] == b'\n' || bytes[index] == b'\r' {
                return None;
            }
            if bytes[index] == b'\'' {
                return Some(index + 1);
            }
            index += 1;
        }
        return None;
    }
    let width = match next {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return None,
    };
    let end = start + 1 + width;
    (bytes.get(end) == Some(&b'\'')).then_some(end + 1)
}

fn extract_brace_body(block: &str) -> Option<String> {
    let bytes = block.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some(end) = skip_raw_string(bytes, index) {
            index = end;
            continue;
        }
        if bytes[index] == b'"' {
            index = skip_normal_string(bytes, index);
            continue;
        }
        if bytes[index] == b'\'' {
            if let Some(end) = skip_char_literal(bytes, index) {
                index = end;
                continue;
            }
        }
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(block[1..index].to_string());
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn function_bodies(source: &str, name: &str) -> Vec<String> {
    let needle = format!("fn {name}");
    let bytes = source.as_bytes();
    let mut bodies = Vec::new();
    let mut search = 0usize;
    while let Some(relative) = source[search..].find(&needle) {
        let start = search + relative;
        let after = start + needle.len();
        if bytes
            .get(after)
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            search = after;
            continue;
        }
        let Some(open_offset) = source[after..].find('{') else {
            break;
        };
        if source[after..after + open_offset].contains(';') {
            search = after;
            continue;
        }
        let open = after + open_offset;
        if let Some(body) = extract_brace_body(&source[open..]) {
            bodies.push(body);
        }
        search = after;
    }
    bodies
}

pub fn open_url_policy_has_no_cmd_start(root: &Path) -> Result<(), Vec<String>> {
    let dir = root.join("src-tauri");
    if !dir.is_dir() {
        return Err(vec![format!(
            "缺少 src-tauri 目录，无法校验 open_url 策略：{}",
            dir.display()
        )]);
    }
    let mut files = Vec::new();
    if let Err(error) = collect_rust_files(&dir, &mut files) {
        return Err(vec![error]);
    }
    if files.is_empty() {
        return Err(vec!["src-tauri 中未找到 Rust 源文件".to_string()]);
    }

    let mut errors = Vec::new();
    let mut function_count = 0usize;
    let mut has_explorer = false;
    for path in files {
        let source = match fs::read_to_string(&path) {
            Ok(source) => source,
            Err(error) => {
                errors.push(format!("无法读取 {}：{error}", path.display()));
                continue;
            }
        };
        let executable = strip_rust_comments(&source);
        let bodies = function_bodies(&executable, "open_url");
        function_count += bodies.len();
        for body in bodies {
            let lower_literals: Vec<String> = string_literals(&body)
                .into_iter()
                .map(|literal| literal.to_ascii_lowercase())
                .collect();
            if lower_literals
                .iter()
                .any(|literal| literal.contains("explorer.exe"))
            {
                has_explorer = true;
            }
            let has_cmd = lower_literals.iter().any(|literal| {
                literal == "cmd"
                    || literal == "cmd.exe"
                    || literal.contains("cmd /c")
                    || literal.contains("cmd.exe /c")
            });
            let has_start = lower_literals.iter().any(|literal| literal == "start");
            let has_switch = lower_literals.iter().any(|literal| literal == "/c");
            let combined = lower_literals.iter().any(|literal| {
                literal.contains("cmd /c start") || literal.contains("cmd.exe /c start")
            });
            if combined || (has_cmd && (has_start || has_switch)) {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                errors.push(format!("{relative} 的 open_url 仍使用 cmd /C start"));
            }
        }
    }
    if function_count == 0 {
        errors.push("src-tauri 中未找到 open_url 函数定义".to_string());
    }
    if !has_explorer {
        errors.push("src-tauri 的 open_url Windows 分支必须直接调用 explorer.exe".to_string());
    }
    errors.sort();
    errors.dedup();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
