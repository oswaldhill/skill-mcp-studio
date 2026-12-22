use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use sms_contracts::snapshot::{
    RuleClient, RuleFileInfo, RulesList, SharedRulesAudit, SharedRulesClientAudit,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{sha256_bytes, AtomicFileStore, AtomicWriteOptions, FileMode};

use crate::config_store::config_error;
use crate::registry::{expand_registry_path, find_tool, normalized_name, ToolRegistryEntry};

pub const MAX_PREVIEW_BYTES: usize = 512 * 1024;

pub const SHARED_BEGIN: &str = "<!-- shared-rules:begin v1 -->";
pub const SHARED_END: &str = "<!-- shared-rules:end -->";
pub const SIMILARITY_THRESHOLD: f64 = 0.45;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePathDetail {
    pub path: String,
    pub resolved: String,
    pub exists: bool,
    pub kind: String,
    pub size: u64,
    pub lines: usize,
    pub files: usize,
    pub mtime: Option<String>,
    pub creatable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleClientDetail {
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: String,
    pub paths: Vec<RulePathDetail>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesSummary {
    pub clients: usize,
    pub declared: usize,
    pub configured: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesDiscovery {
    pub rows: Vec<RuleClientDetail>,
    pub summary: RulesSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleReadResult {
    pub ok: bool,
    pub client: Option<String>,
    pub path: String,
    pub resolved: String,
    pub index: usize,
    pub kind: String,
    pub files: Vec<String>,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleWriteResult {
    pub ok: bool,
    pub path: String,
    pub backup: Option<String>,
    pub bytes: usize,
    pub lines: usize,
    pub dry_run: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedPathState {
    pub path: String,
    pub resolved: String,
    pub state: String,
    pub reason: String,
    pub creatable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedClientAudit {
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: String,
    pub state: String,
    pub enabled: bool,
    pub paths: Vec<SharedPathState>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRulesAuditView {
    pub ok: bool,
    pub content_bytes: usize,
    pub digest: String,
    pub begin: String,
    pub end: String,
    pub rows: Vec<SharedClientAudit>,
    pub summary: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRulePathWrite {
    pub path: String,
    pub state: String,
    pub ok: bool,
    pub changed: bool,
    pub skipped: bool,
    pub dry_run: bool,
    pub created: bool,
    pub backup: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRuleApplyResult {
    pub ok: bool,
    pub client: Option<String>,
    pub changed: usize,
    pub results: Vec<SharedRulePathWrite>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRuleAllocation {
    pub path: String,
    pub roles: Vec<String>,
    pub lines: Vec<String>,
    pub why: String,
}

pub fn discover_rules(registry: &[ToolRegistryEntry], home_root: &Path) -> RulesDiscovery {
    let mut rows = Vec::new();
    let mut declared = 0usize;
    let mut configured = 0usize;
    for tool in registry {
        if tool.rules_paths.is_empty() {
            continue;
        }
        let entries: Vec<RulePathDetail> = tool
            .rules_paths
            .iter()
            .map(|raw| stat_rule_path(raw, home_root))
            .collect();
        declared += entries.len();
        configured += entries.iter().filter(|entry| entry.exists).count();
        rows.push(RuleClientDetail {
            name: tool.name.clone(),
            client_type: tool.client_type.clone(),
            paths: entries,
        });
    }
    RulesDiscovery {
        summary: RulesSummary {
            clients: rows.len(),
            declared,
            configured,
        },
        rows,
    }
}

pub fn rules_list_dto(registry: &[ToolRegistryEntry], home_root: &Path) -> RulesList {
    let discovery = discover_rules(registry, home_root);
    RulesList {
        clients: discovery
            .rows
            .into_iter()
            .map(|row| RuleClient {
                name: row.name,
                files: row
                    .paths
                    .into_iter()
                    .enumerate()
                    .map(|(index, path)| RuleFileInfo {
                        exists: path.exists,
                        index: index as u32,
                        mtime: parse_display_mtime(path.mtime.as_deref()),
                        path: path.path,
                        size: path.size,
                    })
                    .collect(),
            })
            .collect(),
    }
}

fn stat_rule_path(raw: &str, home_root: &Path) -> RulePathDetail {
    let resolved = expand_registry_path(raw, home_root);
    let mut detail = RulePathDetail {
        path: raw.to_string(),
        resolved: resolved.to_string_lossy().into_owned(),
        exists: false,
        kind: String::new(),
        size: 0,
        lines: 0,
        files: 0,
        mtime: None,
        creatable: true,
    };
    let Ok(metadata) = fs::metadata(&resolved) else {
        return detail;
    };
    detail.exists = true;
    detail.creatable = false;
    if metadata.is_dir() {
        detail.kind = "dir".to_string();
        let mut files = 0usize;
        let mut size = 0u64;
        if let Ok(entries) = fs::read_dir(&resolved) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Ok(file_metadata) = fs::metadata(&path) {
                    if file_metadata.is_file() {
                        files += 1;
                        size += file_metadata.len();
                    }
                }
            }
        }
        detail.files = files;
        detail.size = size;
        detail.mtime = metadata.modified().ok().map(format_system_time);
    } else if metadata.is_file() {
        detail.kind = "file".to_string();
        detail.size = metadata.len();
        detail.lines = count_lines(&resolved);
        detail.mtime = metadata.modified().ok().map(format_system_time);
    }
    detail
}

fn format_system_time(time: std::time::SystemTime) -> String {
    let dt: DateTime<Utc> = time.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

pub fn parse_display_mtime(value: Option<&str>) -> Option<DateTime<Utc>> {
    let value = value?;
    chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M")
        .ok()
        .and_then(|naive| Utc.from_local_datetime(&naive).single())
}

fn count_lines(path: &Path) -> usize {
    let Ok(file) = fs::File::open(path) else {
        return 0;
    };
    let mut reader = std::io::BufReader::new(file);
    let mut buffer = [0u8; 8192];
    let mut lines = 0usize;
    let mut saw_any = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                saw_any = true;
                lines += buffer[..read].iter().filter(|byte| **byte == b'\n').count();
            }
            Err(_) => return 0,
        }
    }
    if saw_any {
        let mut one = [0u8; 1];
        if let Ok(mut file) = fs::File::open(path) {
            use std::io::{Seek, SeekFrom};
            if file.seek(SeekFrom::End(-1)).is_ok()
                && file.read(&mut one).is_ok()
                && one[0] != b'\n'
            {
                lines += 1;
            }
        }
    }
    lines
}

pub fn read_rules(
    client: &str,
    index: usize,
    registry: &[ToolRegistryEntry],
    home_root: &Path,
) -> RuleReadResult {
    let fail = |reason: String| RuleReadResult {
        ok: false,
        client: None,
        path: String::new(),
        resolved: String::new(),
        index,
        kind: String::new(),
        files: Vec::new(),
        content: String::new(),
        size: 0,
        truncated: false,
        reason: Some(reason),
    };
    let Some(tool) = find_tool(registry, client) else {
        return fail(format!("未知客户端：{client}"));
    };
    if tool.rules_paths.is_empty() {
        return fail(format!("{} 没有声明约束文件", tool.name));
    }
    if index >= tool.rules_paths.len() {
        return fail(format!(
            "{} 只有 {} 个约束路径",
            tool.name,
            tool.rules_paths.len()
        ));
    }
    let raw = &tool.rules_paths[index];
    let resolved = expand_registry_path(raw, home_root);
    let base = |kind: &str, files: Vec<String>, content: String, size: u64, truncated: bool| {
        RuleReadResult {
            ok: true,
            client: Some(tool.name.clone()),
            path: raw.clone(),
            resolved: resolved.to_string_lossy().into_owned(),
            index,
            kind: kind.to_string(),
            files,
            content,
            size,
            truncated,
            reason: None,
        }
    };
    if resolved.is_dir() {
        let mut files = Vec::new();
        collect_relative_files(&resolved, &resolved, &mut files);
        files.sort();
        return base("dir", files, String::new(), 0, false);
    }
    if !resolved.is_file() {
        let mut result = base("missing", Vec::new(), String::new(), 0, false);
        result.reason = Some("文件不存在（可新建）".to_string());
        return result;
    }
    let size = fs::metadata(&resolved).map(|meta| meta.len()).unwrap_or(0);
    match fs::File::open(&resolved) {
        Ok(file) => {
            let mut bytes = Vec::new();
            if let Err(error) = file.take(MAX_PREVIEW_BYTES as u64).read_to_end(&mut bytes) {
                return fail(format!("读取失败：{error}"));
            }
            let content = String::from_utf8_lossy(&bytes).into_owned();
            base(
                "file",
                Vec::new(),
                content,
                size,
                size > MAX_PREVIEW_BYTES as u64,
            )
        }
        Err(error) => fail(format!("读取失败：{error}")),
    }
}

pub fn rule_document_dto(
    read: &RuleReadResult,
    index: Option<u32>,
) -> sms_contracts::snapshot::RuleDocument {
    sms_contracts::snapshot::RuleDocument {
        client: read.client.clone().unwrap_or_default(),
        content: read.content.clone(),
        exists: read.kind == "file" || read.kind == "dir",
        index,
        path: read.path.clone(),
        truncated: read.truncated,
    }
}

fn collect_relative_files(root: &Path, current: &Path, output: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_relative_files(root, &path, output);
        } else if path.is_file() {
            if let Ok(relative) = path.strip_prefix(root) {
                output.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

pub fn write_rules(
    client: &str,
    content: &str,
    index: usize,
    registry: &[ToolRegistryEntry],
    home_root: &Path,
    dry_run: bool,
) -> RuleWriteResult {
    let fail = |reason: String, backup: Option<String>| RuleWriteResult {
        ok: false,
        path: String::new(),
        backup,
        bytes: 0,
        lines: 0,
        dry_run,
        reason: Some(reason),
    };
    let Some(tool) = find_tool(registry, client) else {
        return fail(format!("未知客户端：{client}"), None);
    };
    let Some(raw) = tool.rules_paths.get(index) else {
        return fail(
            format!("{} 没有第 {} 个约束路径", tool.name, index + 1),
            None,
        );
    };
    let resolved = expand_registry_path(raw, home_root);
    if resolved.is_dir() {
        return fail(
            "目标是规则目录，不支持整体写入（请在目录内逐文件编辑）".to_string(),
            None,
        );
    }
    let lines =
        content.lines().count() + usize::from(!content.is_empty() && !content.ends_with('\n'));
    if dry_run {
        return RuleWriteResult {
            ok: true,
            path: resolved.to_string_lossy().into_owned(),
            backup: None,
            bytes: content.len(),
            lines,
            dry_run: true,
            reason: None,
        };
    }
    if let Some(parent) = resolved.parent() {
        if let Err(error) = fs::create_dir_all(parent) {
            return fail(format!("写入失败：{error}"), None);
        }
    }
    let mode = FileMode::Preserve;
    match AtomicFileStore::always().atomic_write_with_options(
        &resolved,
        content.as_bytes(),
        mode,
        AtomicWriteOptions { backup: true },
    ) {
        Ok(receipt) => RuleWriteResult {
            ok: true,
            path: resolved.to_string_lossy().into_owned(),
            backup: receipt.backup.map(|record| record.path),
            bytes: content.len(),
            lines,
            dry_run: false,
            reason: None,
        },
        Err(error) => fail(format!("写入失败：{}", error.message), None),
    }
}

pub fn shared_block_for(content: &str) -> String {
    let body = content.trim_end_matches('\n');
    format!("{SHARED_BEGIN}\n{body}\n{SHARED_END}\n")
}

pub fn shared_extract(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let start = text.find(SHARED_BEGIN)?;
    let inner_start = start + SHARED_BEGIN.len();
    let end = text[inner_start..].find(SHARED_END)? + inner_start;
    Some(text[inner_start..end].trim_matches('\n').to_string())
}

fn shared_digest(text: &str) -> String {
    sha256_bytes(text.as_bytes())[..12].to_string()
}

pub fn shared_path_state(raw: &str, content: &str, home_root: &Path) -> SharedPathState {
    let resolved = expand_registry_path(raw, home_root);
    let base = |state: &str, reason: &str, creatable: bool| SharedPathState {
        path: raw.to_string(),
        resolved: resolved.to_string_lossy().into_owned(),
        state: state.to_string(),
        reason: reason.to_string(),
        creatable,
    };
    if resolved.is_dir() {
        return base("dir", "规则目录，不参与共享块同步", false);
    }
    let Ok(text) = fs::read_to_string(&resolved) else {
        return base(
            "missing",
            "约束文件还不存在；修复时会新建并写入共享块",
            true,
        );
    };
    let current = shared_extract(&text);
    let expected = content.trim_end_matches('\n');
    if current.as_deref() == Some(expected) {
        return base("current", "已是最新", false);
    }
    if current.is_none()
        && shared_covered(
            &text.lines().map(str::to_string).collect::<Vec<_>>(),
            content,
        )
    {
        return base("covered", "内容已以其他措辞存在（语义一致）", false);
    }
    if current.is_none() {
        return base("absent", "文件里没有共享块，且缺少部分约束", false);
    }
    base("stale", "共享块内容与当前配置不一致", false)
}

pub fn shared_audit(
    paths: &AppPaths,
    content: Option<&str>,
    registry: &[ToolRegistryEntry],
) -> Result<SharedRulesAuditView, AppError> {
    let body = match content {
        Some(content) => content.to_string(),
        None => read_shared_content(paths)?,
    };
    let settings = load_shared_settings(paths);
    let mut rows = Vec::new();
    let mut summary = BTreeMap::new();
    for key in [
        "current", "covered", "stale", "absent", "missing", "dir", "clients",
    ] {
        summary.insert(key.to_string(), 0usize);
    }
    for tool in registry {
        if tool.rules_paths.is_empty() {
            continue;
        }
        let states: Vec<SharedPathState> = tool
            .rules_paths
            .iter()
            .map(|raw| shared_path_state(raw, &body, paths.user_home()))
            .collect();
        let worst = worst_shared_state(&states);
        for state in &states {
            *summary.entry(state.state.clone()).or_default() += 1;
        }
        *summary.entry("clients".to_string()).or_default() += 1;
        rows.push(SharedClientAudit {
            name: tool.name.clone(),
            client_type: tool.client_type.clone(),
            state: worst.to_string(),
            enabled: settings.get(&tool.name).copied().unwrap_or(true),
            paths: states,
        });
    }
    Ok(SharedRulesAuditView {
        ok: true,
        content_bytes: body.len(),
        digest: shared_digest(&body),
        begin: SHARED_BEGIN.to_string(),
        end: SHARED_END.to_string(),
        rows,
        summary,
    })
}

fn worst_shared_state(states: &[SharedPathState]) -> &'static str {
    let order = ["missing", "absent", "stale", "dir", "covered", "current"];
    order
        .iter()
        .find(|candidate| states.iter().any(|state| state.state == **candidate))
        .copied()
        .unwrap_or("current")
}

pub fn shared_audit_dto(view: &SharedRulesAuditView) -> SharedRulesAudit {
    SharedRulesAudit {
        ok: view.ok,
        clients: view
            .rows
            .iter()
            .map(|row| {
                let target = row
                    .paths
                    .first()
                    .map(|path| path.path.clone())
                    .unwrap_or_default();
                let diff = row
                    .paths
                    .iter()
                    .filter(|path| path.state != "current" && path.state != "covered")
                    .map(|path| format!("{}: {} ({})", path.path, path.state, path.reason))
                    .collect::<Vec<_>>()
                    .join("\n");
                SharedRulesClientAudit {
                    diff,
                    name: row.name.clone(),
                    status: row.state.clone(),
                    target,
                }
            })
            .collect(),
    }
}

pub fn read_shared_content(paths: &AppPaths) -> Result<String, AppError> {
    match fs::read_to_string(paths.shared_rules_path()) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(config_error(format!("cannot read shared rules: {error}"))),
    }
}

pub fn write_shared_content(
    paths: &AppPaths,
    content: &str,
    dry_run: bool,
) -> Result<Option<sms_foundation::BackupRecord>, AppError> {
    let path = paths.shared_rules_path();
    if dry_run {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| config_error(format!("cannot create data directory: {error}")))?;
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        &path,
        content.as_bytes(),
        FileMode::Preserve,
        AtomicWriteOptions { backup: true },
    )?;
    Ok(receipt.backup)
}

pub fn load_shared_settings(paths: &AppPaths) -> BTreeMap<String, bool> {
    let Ok(text) = fs::read_to_string(paths.shared_rules_settings_path()) else {
        return BTreeMap::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return BTreeMap::new();
    };
    let Some(clients) = value.get("clients").and_then(serde_json::Value::as_object) else {
        return BTreeMap::new();
    };
    clients
        .iter()
        .map(|(name, enabled)| {
            (
                name.clone(),
                enabled.as_bool().unwrap_or_else(|| {
                    enabled
                        .as_str()
                        .map(|value| !value.is_empty() && value != "false")
                        .unwrap_or(false)
                }),
            )
        })
        .collect()
}

pub fn set_shared_client_enabled(
    paths: &AppPaths,
    client: &str,
    enabled: bool,
    dry_run: bool,
) -> Result<bool, AppError> {
    let client = client.trim();
    if client.is_empty() {
        return Err(AppError::new(ErrorCode::InvalidArgument, "客户端名为空"));
    }
    if dry_run {
        return Ok(false);
    }
    let mut clients = load_shared_settings(paths);
    clients.insert(client.to_string(), enabled);
    let rendered =
        serde_json::to_string_pretty(&serde_json::json!({ "clients": clients })).map_err(
            |error| config_error(format!("cannot serialize shared rules settings: {error}")),
        )? + "\n";
    let path = paths.shared_rules_settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| config_error(format!("cannot create data directory: {error}")))?;
    }
    AtomicFileStore::always().atomic_write_with_options(
        &path,
        rendered.as_bytes(),
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(true)
}

pub fn shared_apply_text(text: &str, block: &str, content: &str) -> String {
    let mut text = text.to_string();
    if !content.is_empty() {
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        let kept = shared_strip_similar(&lines, content);
        if kept.len() != lines.len() {
            let normalized = kept.join("\n");
            text = format!("{}\n", normalized.trim_end_matches('\n'));
        }
    }
    if let Some(start) = text.find(SHARED_BEGIN) {
        let inner_start = start + SHARED_BEGIN.len();
        if let Some(relative_end) = text[inner_start..].find(SHARED_END) {
            let end = inner_start + relative_end + SHARED_END.len();
            let tail = text[end..].trim_start_matches('\n');
            let mut output = String::new();
            output.push_str(&text[..start]);
            output.push_str(block);
            if !tail.is_empty() {
                output.push('\n');
                output.push_str(tail);
            }
            return output;
        }
    }
    let base = text.trim_end_matches('\n');
    if base.is_empty() {
        block.to_string()
    } else {
        format!("{base}\n\n{block}")
    }
}

fn clear_shared_block(text: &str) -> Option<String> {
    let start = text.find(SHARED_BEGIN)?;
    let inner_start = start + SHARED_BEGIN.len();
    let relative_end = text[inner_start..].find(SHARED_END)?;
    let mut end = inner_start + relative_end + SHARED_END.len();
    if text[end..].starts_with("\r\n") {
        end += 2;
    } else if text[end..].starts_with('\n') {
        end += 1;
    }
    let mut output = String::new();
    output.push_str(&text[..start]);
    output.push_str(&text[end..]);
    Some(format!("{}\n", output.trim_end_matches(['\r', '\n'])))
}

pub fn apply_shared_rules_for_client(
    paths: &AppPaths,
    client: &str,
    content: Option<&str>,
    registry: &[ToolRegistryEntry],
    dry_run: bool,
) -> Result<SharedRuleApplyResult, AppError> {
    let body = match content {
        Some(content) => content.to_string(),
        None => read_shared_content(paths)?,
    };
    if body.trim().is_empty() {
        return Ok(SharedRuleApplyResult {
            ok: false,
            client: None,
            changed: 0,
            results: Vec::new(),
            reason: Some("共享内容为空，先写内容再同步".to_string()),
        });
    }
    let Some(tool) = find_tool(registry, client) else {
        return Ok(SharedRuleApplyResult {
            ok: false,
            client: None,
            changed: 0,
            results: Vec::new(),
            reason: Some(format!("未知客户端：{client}")),
        });
    };
    if !load_shared_settings(paths)
        .get(&tool.name)
        .copied()
        .unwrap_or(true)
    {
        return Ok(SharedRuleApplyResult {
            ok: false,
            client: Some(tool.name.clone()),
            changed: 0,
            results: Vec::new(),
            reason: Some(format!("{} 已关闭共享约束同步", tool.name)),
        });
    }
    if tool.rules_paths.is_empty() {
        return Ok(SharedRuleApplyResult {
            ok: false,
            client: Some(tool.name.clone()),
            changed: 0,
            results: Vec::new(),
            reason: Some(format!("{} 没有声明约束文件", tool.name)),
        });
    }
    let routed = (0..tool.rules_paths.len()).any(|index| roles_for(tool, index).is_some());
    let mut results = Vec::new();
    for (idx, raw) in tool.rules_paths.iter().enumerate() {
        let roles = if routed {
            roles_for(tool, idx).unwrap_or_default()
        } else {
            Vec::new()
        };
        let body_for_path = if routed {
            shared_lines_for_roles(&body, &roles)
        } else {
            body.clone()
        };
        let block = if !body_for_path.trim().is_empty() {
            shared_block_for(&body_for_path)
        } else {
            String::new()
        };
        if routed && roles.is_empty() {
            let resolved = expand_registry_path(raw, paths.user_home());
            let existing = fs::read_to_string(&resolved).ok();
            if let Some(existing) = existing.as_deref().and_then(clear_shared_block) {
                if dry_run {
                    results.push(SharedRulePathWrite {
                        path: raw.clone(),
                        state: "cleared".to_string(),
                        ok: true,
                        changed: true,
                        skipped: false,
                        dry_run: true,
                        created: false,
                        backup: None,
                        reason: "该文件职责不接收共享约束，将移除旧块".to_string(),
                    });
                } else {
                    let write = write_rules(
                        &tool.name,
                        &existing,
                        idx,
                        registry,
                        paths.user_home(),
                        false,
                    );
                    results.push(SharedRulePathWrite {
                        path: raw.clone(),
                        state: "cleared".to_string(),
                        ok: write.ok,
                        changed: write.ok,
                        skipped: false,
                        dry_run: false,
                        created: false,
                        backup: write.backup,
                        reason: if write.ok {
                            "该文件职责不接收共享约束，已移除旧块".to_string()
                        } else {
                            write.reason.unwrap_or_default()
                        },
                    });
                }
            } else {
                results.push(SharedRulePathWrite {
                    path: raw.clone(),
                    state: "skip".to_string(),
                    ok: true,
                    changed: false,
                    skipped: true,
                    dry_run,
                    created: false,
                    backup: None,
                    reason: "该文件职责不接收共享约束".to_string(),
                });
            }
            continue;
        }
        let state = shared_path_state(raw, &body_for_path, paths.user_home());
        if state.state == "dir" {
            results.push(SharedRulePathWrite {
                path: raw.clone(),
                state: state.state,
                ok: false,
                changed: false,
                skipped: true,
                dry_run,
                created: false,
                backup: None,
                reason: state.reason,
            });
            continue;
        }
        if routed && block.is_empty() {
            let resolved = expand_registry_path(raw, paths.user_home());
            let existing = fs::read_to_string(&resolved).ok();
            if let Some(existing) = existing.as_deref().and_then(clear_shared_block) {
                if dry_run {
                    results.push(SharedRulePathWrite {
                        path: raw.clone(),
                        state: "cleared".to_string(),
                        ok: true,
                        changed: true,
                        skipped: false,
                        dry_run: true,
                        created: false,
                        backup: None,
                        reason: "该文件职责不接收共享约束，将移除旧块".to_string(),
                    });
                } else {
                    let write = write_rules(
                        &tool.name,
                        &existing,
                        idx,
                        registry,
                        paths.user_home(),
                        false,
                    );
                    results.push(SharedRulePathWrite {
                        path: raw.clone(),
                        state: "cleared".to_string(),
                        ok: write.ok,
                        changed: write.ok,
                        skipped: false,
                        dry_run: false,
                        created: false,
                        backup: write.backup,
                        reason: if write.ok {
                            "该文件职责不接收共享约束，已移除旧块".to_string()
                        } else {
                            write.reason.unwrap_or_default()
                        },
                    });
                }
            } else {
                results.push(SharedRulePathWrite {
                    path: raw.clone(),
                    state: "skip".to_string(),
                    ok: true,
                    changed: false,
                    skipped: true,
                    dry_run,
                    created: false,
                    backup: None,
                    reason: "该文件职责不接收共享约束".to_string(),
                });
            }
            continue;
        }
        if state.state == "current" {
            results.push(SharedRulePathWrite {
                path: raw.clone(),
                state: state.state,
                ok: true,
                changed: false,
                skipped: false,
                dry_run,
                created: false,
                backup: None,
                reason: state.reason,
            });
            continue;
        }
        if dry_run {
            results.push(SharedRulePathWrite {
                path: raw.clone(),
                state: state.state.clone(),
                ok: true,
                changed: true,
                skipped: false,
                dry_run: true,
                created: state.state == "missing",
                backup: None,
                reason: if state.state == "missing" {
                    "将新建该文件并写入共享块".to_string()
                } else {
                    state.reason
                },
            });
            continue;
        }
        let resolved = expand_registry_path(raw, paths.user_home());
        let existing = fs::read_to_string(&resolved).unwrap_or_default();
        let merged = shared_apply_text(&existing, &block, &body_for_path);
        let write = write_rules(&tool.name, &merged, idx, registry, paths.user_home(), false);
        results.push(SharedRulePathWrite {
            path: raw.clone(),
            state: state.state.clone(),
            ok: write.ok,
            changed: write.ok,
            skipped: false,
            dry_run: false,
            created: state.state == "missing",
            backup: write.backup,
            reason: write.reason.unwrap_or_else(|| {
                if state.state == "missing" {
                    "已新建文件并写入共享块".to_string()
                } else {
                    state.reason
                }
            }),
        });
    }
    let changed = results.iter().filter(|result| result.changed).count();
    let failed = results.iter().filter(|result| !result.ok).count();
    Ok(SharedRuleApplyResult {
        ok: failed == 0,
        client: Some(tool.name.clone()),
        changed,
        results,
        reason: if failed == 0 {
            None
        } else {
            Some(format!("{failed} 个路径未完成"))
        },
    })
}

fn shared_content_lines(content: &str) -> Vec<String> {
    content
        .lines()
        .map(|raw| {
            raw.trim()
                .trim_start_matches(['-', '*', '+', ' '])
                .trim()
                .to_string()
        })
        .filter(|line| !shared_norm(line).is_empty())
        .collect()
}

fn shared_norm(text: &str) -> String {
    const NOISE: &str = " \t\u{3000}，。、；：！？,.;:!?（）()【】[]「」“”\"'`#*-—_·\n\r";
    text.chars()
        .filter(|ch| !NOISE.contains(*ch))
        .flat_map(char::to_lowercase)
        .collect()
}

fn shared_lcs(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let mut previous = vec![0usize; b.len() + 1];
    for ca in a {
        let mut current = vec![0usize; b.len() + 1];
        for (index, cb) in b.iter().copied().enumerate() {
            current[index + 1] = if ca == cb {
                previous[index] + 1
            } else {
                previous[index + 1].max(current[index])
            };
        }
        previous = current;
    }
    previous[b.len()]
}

fn shared_similar(a: &str, b: &str) -> f64 {
    let na = shared_norm(a);
    let nb = shared_norm(b);
    if na.is_empty() || nb.is_empty() {
        return 0.0;
    }
    if na == nb {
        return 1.0;
    }
    let lcs = shared_lcs(&na, &nb);
    2.0 * lcs as f64 / (na.chars().count() + nb.chars().count()) as f64
}

fn shared_covered(lines: &[String], content: &str) -> bool {
    let wanted = shared_content_lines(content);
    if wanted.is_empty() {
        return true;
    }
    wanted.iter().all(|wanted_line| {
        lines
            .iter()
            .any(|line| shared_similar(wanted_line, line) >= SIMILARITY_THRESHOLD)
    })
}

fn shared_strip_similar(lines: &[String], content: &str) -> Vec<String> {
    let wanted = shared_content_lines(content);
    lines
        .iter()
        .filter(|line| {
            let bare = line.trim().trim_start_matches(['-', '*', '+', ' ']).trim();
            bare.is_empty()
                || !wanted
                    .iter()
                    .any(|target| shared_similar(bare, target) >= SIMILARITY_THRESHOLD)
        })
        .cloned()
        .collect()
}

pub fn shared_category_of(line: &str) -> Option<&'static str> {
    let low = line.to_lowercase();
    const KEYWORDS: [(&str, &[&str]); 3] = [
        (
            "profile",
            &[
                "我的名字",
                "我叫",
                "my name",
                "调用我",
                "称呼我",
                "我是系统架构",
                "用户偏好",
                "我的技术栈",
                "user-profile",
                "user profile",
            ],
        ),
        (
            "preference",
            &["偏好", "prefer", "习惯", "沟通方式", "communication style"],
        ),
        (
            "behavior",
            &[
                "必须使用中文",
                "包括思考过程",
                "回答",
                "不要",
                "禁止",
                "应该",
                "生成",
                "响应",
                "语言",
                "语气",
                "tone",
                "style",
            ],
        ),
    ];
    for (category, keywords) in KEYWORDS {
        if keywords
            .iter()
            .any(|keyword| low.contains(&keyword.to_lowercase()))
        {
            return Some(category);
        }
    }
    None
}

pub fn roles_for(tool: &ToolRegistryEntry, index: usize) -> Option<Vec<String>> {
    let roles = tool.rules_roles.get(index)?;
    if roles.is_empty() {
        None
    } else {
        Some(roles.clone())
    }
}

pub fn shared_lines_for_roles(content: &str, roles: &[String]) -> String {
    if roles.is_empty() {
        return String::new();
    }
    let kept: Vec<String> = shared_content_lines(content)
        .into_iter()
        .filter(|line| {
            shared_category_of(line)
                .is_some_and(|category| roles.iter().any(|role| role == category))
        })
        .collect();
    if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    }
}

pub fn shared_allocation(tool: &ToolRegistryEntry, content: &str) -> Vec<SharedRuleAllocation> {
    let routed = (0..tool.rules_paths.len()).any(|index| roles_for(tool, index).is_some());
    tool.rules_paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let roles = roles_for(tool, index).unwrap_or_default();
            let (lines, why) = if routed {
                let lines = shared_content_lines(content)
                    .into_iter()
                    .filter(|line| {
                        shared_category_of(line)
                            .is_some_and(|category| roles.iter().any(|role| role == category))
                    })
                    .collect();
                let why = if roles.is_empty() {
                    "该文件不接收共享约束".to_string()
                } else {
                    format!("按职责分流：{}", roles.join("、"))
                };
                (lines, why)
            } else {
                (
                    shared_content_lines(content),
                    "未声明文件职责，全部写入".to_string(),
                )
            };
            SharedRuleAllocation {
                path: path.clone(),
                roles,
                lines,
                why,
            }
        })
        .collect()
}

pub fn normalized_client_key(name: &str) -> String {
    normalized_name(name)
}
