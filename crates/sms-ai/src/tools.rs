use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use http::header::{ACCEPT, USER_AGENT};
use http::{HeaderValue, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sms_contracts::{AiPermissionPolicy, AiToolInfo, AiToolRisk, AiToolsView, AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{
    validate_http_url, validate_ip, AllowedRoots, HttpClient, HttpRequest, PathPolicy,
    ReqwestHttpClient, SsrfPolicy, SymlinkPolicy,
};
use url::Url;

pub const FETCH_MAX_BYTES: usize = 2 * 1024 * 1024;
pub const FETCH_MAX_CHARS: usize = 8_000;
pub const FETCH_DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
pub const READ_MAX_BYTES: u64 = 200 * 1024;
pub const READ_DEFAULT_BYTES: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolArgKind {
    String,
    Integer,
    StringArray,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolArg {
    pub name: &'static str,
    pub kind: ToolArgKind,
    pub required: bool,
}

const fn string_arg(name: &'static str, required: bool) -> ToolArg {
    ToolArg {
        name,
        kind: ToolArgKind::String,
        required,
    }
}

const fn integer_arg(name: &'static str, required: bool) -> ToolArg {
    ToolArg {
        name,
        kind: ToolArgKind::Integer,
        required,
    }
}

const fn array_arg(name: &'static str, required: bool) -> ToolArg {
    ToolArg {
        name,
        kind: ToolArgKind::StringArray,
        required,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub name: &'static str,
    pub risk: AiToolRisk,
    pub requires_local_reads: bool,
    pub requires_network: bool,
    pub requires_modifications: bool,
    pub requires_confirmation: bool,
    pub requires_high_risk_ack: bool,
    pub summary: &'static str,
    pub args: &'static [ToolArg],
}

const fn read_tool(
    name: &'static str,
    summary: &'static str,
    requires_local_reads: bool,
    requires_network: bool,
    args: &'static [ToolArg],
) -> ToolSpec {
    ToolSpec {
        name,
        risk: AiToolRisk::ReadOnly,
        requires_local_reads,
        requires_network,
        requires_modifications: false,
        requires_confirmation: requires_network,
        requires_high_risk_ack: false,
        summary,
        args,
    }
}

const fn write_tool(
    name: &'static str,
    summary: &'static str,
    requires_network: bool,
    args: &'static [ToolArg],
) -> ToolSpec {
    ToolSpec {
        name,
        risk: AiToolRisk::Write,
        requires_local_reads: false,
        requires_network,
        requires_modifications: true,
        requires_confirmation: true,
        requires_high_risk_ack: false,
        summary,
        args,
    }
}

const fn destructive_tool(
    name: &'static str,
    summary: &'static str,
    args: &'static [ToolArg],
) -> ToolSpec {
    ToolSpec {
        name,
        risk: AiToolRisk::Destructive,
        requires_local_reads: false,
        requires_network: false,
        requires_modifications: true,
        requires_confirmation: true,
        requires_high_risk_ack: true,
        summary,
        args,
    }
}

const NO_ARGS: &[ToolArg] = &[];
const ARGS_LIST_SKILLS: &[ToolArg] = &[string_arg("keyword", false)];
const ARGS_SKILL_DETAIL: &[ToolArg] = &[array_arg("names", false)];
const ARGS_READ_FILE: &[ToolArg] = &[string_arg("path", true), integer_arg("max_bytes", false)];
const ARGS_FETCH_URL: &[ToolArg] = &[string_arg("url", true), integer_arg("offset", false)];
const ARGS_SEARCH_MARKET: &[ToolArg] = &[string_arg("query", true), integer_arg("limit", false)];
const ARGS_TEST_ENDPOINT: &[ToolArg] = &[string_arg("key", true)];
const ARGS_NAMES: &[ToolArg] = &[array_arg("names", true)];
const ARGS_INSTALL_SKILL: &[ToolArg] = &[string_arg("package", true)];
const ARGS_ADD_CLIENT: &[ToolArg] = &[string_arg("name", true)];
const ARGS_ADD_ENDPOINT: &[ToolArg] = &[
    string_arg("key", true),
    string_arg("url", true),
    string_arg("name", false),
];
const ARGS_ATTACH_ENDPOINTS: &[ToolArg] = &[array_arg("keys", true), string_arg("client", false)];
const ARGS_INSTALL_DSH: &[ToolArg] = &[string_arg("name", true), string_arg("profile", false)];
const ARGS_CLONE_GIT: &[ToolArg] = &[string_arg("url", true), string_arg("branch", false)];
const ARGS_NAME: &[ToolArg] = &[string_arg("name", true)];
const ARGS_SET_SETTING: &[ToolArg] = &[string_arg("key", true), string_arg("value", true)];
const ARGS_REMOVE_SKILLS: &[ToolArg] = &[array_arg("names", true), string_arg("reason", false)];
const ARGS_RESTORE_SKILL: &[ToolArg] = &[string_arg("name", true), string_arg("backup_id", false)];
const ARGS_KEY: &[ToolArg] = &[string_arg("key", true)];
const ARGS_UNINSTALL_DSH: &[ToolArg] = &[string_arg("name", true), string_arg("profile", true)];

const TOOLS: &[ToolSpec] = &[
    read_tool(
        "list_skills",
        "列出应用纳管范围内的技能，不接收任意路径",
        false,
        false,
        ARGS_LIST_SKILLS,
    ),
    read_tool(
        "skill_detail",
        "查询纳管技能的元数据与说明",
        false,
        false,
        ARGS_SKILL_DETAIL,
    ),
    read_tool(
        "list_clients",
        "列出客户端注册表与安装状态",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "list_endpoints",
        "列出 MCP 端点库及挂载情况，不返回凭据值",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "list_dsh_plugins",
        "列出 DSH profile 与插件状态",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "list_git_sources",
        "列出 Git 技能源配置，不执行网络",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "list_backups",
        "列出备份目录元数据，不暴露密钥",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "diagnose",
        "本地只读诊断，不联网也不创建探针文件",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "get_settings",
        "读取脱敏设置与 AI 权限开关",
        false,
        false,
        NO_ARGS,
    ),
    read_tool(
        "read_file",
        "读取允许根目录内的文本文件，拒绝凭据与越界符号链接",
        true,
        false,
        ARGS_READ_FILE,
    ),
    read_tool(
        "fetch_url",
        "使用受限客户端抓取公网页面并转为纯文本",
        false,
        true,
        ARGS_FETCH_URL,
    ),
    read_tool(
        "search_market",
        "搜索固定或可配置技能市场源",
        false,
        true,
        ARGS_SEARCH_MARKET,
    ),
    read_tool(
        "check_updates",
        "只读检测技能上游更新，不执行安装",
        false,
        true,
        NO_ARGS,
    ),
    read_tool(
        "test_endpoint",
        "通过受限探测客户端检查 MCP 端点连通性",
        false,
        true,
        ARGS_TEST_ENDPOINT,
    ),
    write_tool(
        "upgrade_skills",
        "升级上游技能，升级前备份并保留回执",
        true,
        ARGS_NAMES,
    ),
    write_tool(
        "install_skill",
        "从固定源或已配置源安装技能",
        true,
        ARGS_INSTALL_SKILL,
    ),
    write_tool("fix_skill_links", "事务性修复技能链接", false, NO_ARGS),
    write_tool(
        "add_client",
        "注册受控客户端并备份现有配置",
        false,
        ARGS_ADD_CLIENT,
    ),
    write_tool(
        "add_endpoint",
        "新增 MCP 端点，凭据经独立密钥存储",
        false,
        ARGS_ADD_ENDPOINT,
    ),
    write_tool(
        "attach_endpoints",
        "将端点挂载到受控客户端配置",
        false,
        ARGS_ATTACH_ENDPOINTS,
    ),
    write_tool("fix_mcp", "修复客户端 MCP 配置并校验", false, NO_ARGS),
    write_tool(
        "install_dsh_plugin",
        "安装 DSH 插件并支持事务回滚",
        true,
        ARGS_INSTALL_DSH,
    ),
    write_tool(
        "clone_git_source",
        "克隆 Git 技能源到受控目录",
        true,
        ARGS_CLONE_GIT,
    ),
    write_tool("pull_git_sources", "拉取纳管 Git 技能源", true, NO_ARGS),
    write_tool("backup_skill", "创建本机技能备份", false, ARGS_NAME),
    write_tool(
        "set_setting",
        "修改白名单设置键值，拒绝凭据键",
        false,
        ARGS_SET_SETTING,
    ),
    destructive_tool(
        "remove_skills",
        "删除技能前真实备份并支持恢复",
        ARGS_REMOVE_SKILLS,
    ),
    destructive_tool(
        "restore_skill",
        "从备份或回收站恢复技能并保留回执",
        ARGS_RESTORE_SKILL,
    ),
    destructive_tool("remove_client", "移除受控客户端条目并先备份配置", ARGS_NAME),
    destructive_tool(
        "remove_endpoint",
        "移除端点并检查挂载引用，清理凭据引用",
        ARGS_KEY,
    ),
    destructive_tool(
        "uninstall_dsh_plugin",
        "必须显式指定 profile，只卸载插件且不删除 profile",
        ARGS_UNINSTALL_DSH,
    ),
];

pub struct ToolRegistry;

impl ToolRegistry {
    pub fn all() -> &'static [ToolSpec] {
        TOOLS
    }

    pub fn get(name: &str) -> Option<&'static ToolSpec> {
        TOOLS.iter().find(|tool| tool.name == name)
    }

    pub fn classify(name: &str) -> Option<AiToolRisk> {
        Self::get(name).map(|tool| tool.risk)
    }

    pub fn is_destructive(name: &str) -> bool {
        Self::classify(name) == Some(AiToolRisk::Destructive)
    }

    pub fn requires_confirmation(spec: &ToolSpec) -> bool {
        spec.requires_confirmation
    }

    pub fn tools_view() -> AiToolsView {
        AiToolsView {
            tools: TOOLS
                .iter()
                .map(|tool| AiToolInfo {
                    name: tool.name.to_string(),
                    requires_local_reads: tool.requires_local_reads,
                    requires_network: tool.requires_network,
                    risk: tool.risk,
                })
                .collect(),
        }
    }

    pub fn openai_tools() -> Vec<Value> {
        TOOLS.iter().map(Self::openai_tool).collect()
    }

    pub fn openai_tools_filtered(policy: &AiPermissionPolicy) -> Vec<Value> {
        TOOLS
            .iter()
            .filter(|tool| Self::permission_flags_allow(tool, policy))
            .map(Self::openai_tool)
            .collect()
    }

    pub fn openai_tool(spec: &ToolSpec) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for arg in spec.args {
            let schema = match arg.kind {
                ToolArgKind::String => json!({"type": "string"}),
                ToolArgKind::Integer => json!({"type": "integer"}),
                ToolArgKind::StringArray => {
                    json!({"type": "array", "items": {"type": "string"}})
                }
            };
            properties.insert(arg.name.to_string(), schema);
            if arg.required {
                required.push(Value::String(arg.name.to_string()));
            }
        }
        json!({
            "type": "function",
            "function": {
                "name": spec.name,
                "description": spec.summary,
                "parameters": {
                    "type": "object",
                    "properties": Value::Object(properties),
                    "required": Value::Array(required),
                }
            }
        })
    }

    pub fn authorize_invocation(
        name: &str,
        arguments: &BTreeMap<String, Value>,
        policy: &AiPermissionPolicy,
        paths: &AppPaths,
    ) -> Result<&'static ToolSpec, AppError> {
        let spec = Self::get(name)
            .ok_or_else(|| AppError::new(ErrorCode::BlockedPolicy, "unknown AI tool is denied"))?;
        Self::check_policy(spec, arguments, policy, paths)?;
        Ok(spec)
    }

    pub fn check_policy(
        spec: &ToolSpec,
        arguments: &BTreeMap<String, Value>,
        policy: &AiPermissionPolicy,
        paths: &AppPaths,
    ) -> Result<(), AppError> {
        if !Self::permission_flags_allow(spec, policy) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("AI permission policy denies tool {}", spec.name),
            ));
        }
        validate_arguments(spec, arguments)?;
        match spec.name {
            "read_file" => {
                if policy.allowed_read_roots.is_empty() {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        "no allowed read roots are configured",
                    ));
                }
                let path = string_argument(arguments, "path")?;
                validate_read_path(path, policy, paths)?;
            }
            "fetch_url" => {
                let url = string_argument(arguments, "url")?;
                validate_fetch_url(url)?;
            }
            "install_dsh_plugin" | "uninstall_dsh_plugin" => {
                let name = string_argument(arguments, "name")?;
                if name.starts_with('-') || name.chars().any(char::is_control) {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "DSH plugin name must be a plain package name",
                    ));
                }
                if let Some(profile) = arguments.get("profile").and_then(Value::as_str) {
                    validate_plain_profile_name(profile)?;
                }
            }
            "clone_git_source" => {
                if let Some(branch) = arguments.get("branch").and_then(Value::as_str) {
                    if branch.starts_with('-') || branch.chars().any(char::is_control) {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            "branch name must not start with '-' or contain control characters",
                        ));
                    }
                }
            }
            "set_setting" => {
                let raw_key = string_argument(arguments, "key")?;
                if !raw_key.chars().all(|character| {
                    character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
                }) {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "setting key contains unsupported characters",
                    ));
                }
                let key = raw_key.to_ascii_lowercase();
                if key.contains("token")
                    || key.contains("secret")
                    || key.contains("credential")
                    || key.contains("api_key")
                    || key.contains("apikey")
                    || key.contains("password")
                {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        "credential settings cannot be changed by the AI tool",
                    ));
                }
                if key.contains("path")
                    || key.contains("dir")
                    || key.contains("root")
                    || key == "active_profile"
                    || key == "tool_paths"
                {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        "path, profile and location settings require a dedicated grant command",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn permission_flags_allow(spec: &ToolSpec, policy: &AiPermissionPolicy) -> bool {
        (!spec.requires_local_reads || policy.allow_local_reads)
            && (!spec.requires_network || policy.allow_network_tools)
            && (!spec.requires_modifications || policy.allow_modifications)
    }
}

fn validate_plain_profile_name(profile: &str) -> Result<(), AppError> {
    if profile.trim().len() != profile.len()
        || profile == "."
        || profile == ".."
        || profile.contains(['/', '\\'])
        || profile.chars().any(char::is_control)
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "profile must be a plain profile name",
        ));
    }
    Ok(())
}

fn validate_arguments(
    spec: &ToolSpec,
    arguments: &BTreeMap<String, Value>,
) -> Result<(), AppError> {
    for key in arguments.keys() {
        if !spec.args.iter().any(|arg| arg.name == key) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("unknown argument '{key}' for tool {}", spec.name),
            ));
        }
    }
    for arg in spec.args {
        let value = arguments.get(arg.name);
        match (arg.required, value) {
            (true, None) => {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("missing required argument '{}'", arg.name),
                ));
            }
            (_, None) | (_, Some(Value::Null)) => continue,
            (_, Some(value)) => match arg.kind {
                ToolArgKind::String => {
                    let Some(text) = value.as_str() else {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' must be a string", arg.name),
                        ));
                    };
                    if text.trim().is_empty() {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' cannot be empty", arg.name),
                        ));
                    }
                }
                ToolArgKind::Integer => {
                    let Some(number) = value.as_u64() else {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' must be a positive integer", arg.name),
                        ));
                    };
                    if number == 0 {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' must be greater than zero", arg.name),
                        ));
                    }
                }
                ToolArgKind::StringArray => {
                    let Some(items) = value.as_array() else {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' must be an array of strings", arg.name),
                        ));
                    };
                    if arg.required && items.is_empty() {
                        return Err(AppError::new(
                            ErrorCode::InvalidArgument,
                            format!("argument '{}' cannot be empty", arg.name),
                        ));
                    }
                    for item in items {
                        if item.as_str().is_none_or(|text| text.trim().is_empty()) {
                            return Err(AppError::new(
                                ErrorCode::InvalidArgument,
                                format!("argument '{}' must contain non-empty strings", arg.name),
                            ));
                        }
                    }
                }
            },
        }
    }
    Ok(())
}

fn string_argument<'a>(
    arguments: &'a BTreeMap<String, Value>,
    name: &str,
) -> Result<&'a str, AppError> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("missing required string argument '{name}'"),
            )
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadResult {
    pub bytes: u64,
    pub path: String,
    pub returned_bytes: u64,
    pub text: String,
    pub truncated: bool,
}

pub fn validate_read_path(
    raw_path: &str,
    policy: &AiPermissionPolicy,
    paths: &AppPaths,
) -> Result<PathBuf, AppError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "path cannot be empty",
        ));
    }
    let expanded = expand_tilde(trimmed, paths.user_home())?;
    if !expanded.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "path must be absolute",
        ));
    }
    let roots_vector = &policy.allowed_read_roots;
    if roots_vector.is_empty() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "no allowed read roots are configured",
        ));
    }
    if roots_vector
        .iter()
        .any(|root| !Path::new(root).is_absolute())
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "allowed read roots must be absolute",
        ));
    }
    let allowed = AllowedRoots::new(roots_vector.iter().map(PathBuf::from));
    let path_policy = PathPolicy::new(allowed.clone(), SymlinkPolicy::RejectSymlink);
    let validated = path_policy.validate_existing(&expanded)?;
    let canonical = fs::canonicalize(validated.as_path())
        .map_err(|_| AppError::new(ErrorCode::BlockedPolicy, "path cannot be resolved safely"))?;
    allowed.ensure_contains(&canonical)?;
    if is_sensitive_path(&canonical, paths) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "reading credential or secret files is denied",
        ));
    }
    let metadata = fs::metadata(&canonical).map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot inspect the requested file",
        )
    })?;
    if !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "requested path is not a regular file",
        ));
    }
    Ok(canonical)
}

fn expand_tilde(raw: &str, home: &Path) -> Result<PathBuf, AppError> {
    if raw == "~" {
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return Ok(home.join(rest));
    }
    if raw.starts_with('~') {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "only the current user's home shortcut is supported",
        ));
    }
    Ok(PathBuf::from(raw))
}

pub fn read_local_file(
    raw_path: &str,
    max_bytes: Option<u64>,
    policy: &AiPermissionPolicy,
    paths: &AppPaths,
) -> Result<FileReadResult, AppError> {
    let path = validate_read_path(raw_path, policy, paths)?;
    let metadata = fs::metadata(&path).map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot inspect the requested file",
        )
    })?;
    let total_bytes = metadata.len();
    let cap = max_bytes
        .unwrap_or(READ_DEFAULT_BYTES)
        .clamp(1_000, READ_MAX_BYTES);
    let mut file = fs::File::open(&path)
        .map_err(|_| AppError::new(ErrorCode::ExecutionError, "cannot open the requested file"))?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| AppError::new(ErrorCode::ExecutionError, "cannot read the requested file"))?;
    let truncated = bytes.len() as u64 > cap;
    if truncated {
        bytes.truncate(cap as usize);
    }
    if bytes.contains(&0) {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "binary files containing NUL bytes are not supported",
        ));
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(FileReadResult {
        bytes: total_bytes,
        path: path.to_string_lossy().into_owned(),
        returned_bytes: bytes.len() as u64,
        text,
        truncated,
    })
}

fn is_sensitive_path(path: &Path, paths: &AppPaths) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let components: Vec<String> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    const DENIED_COMPONENTS: &[&str] = &[
        ".ssh",
        ".aws",
        ".gnupg",
        ".codex",
        ".kube",
        ".docker",
        "keychains",
    ];
    if components
        .iter()
        .any(|component| DENIED_COMPONENTS.contains(&component.as_str()))
    {
        return true;
    }
    let Some(file_name) = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
    else {
        return true;
    };
    const DENIED_NAMES: &[&str] = &[
        "github_token",
        "webdav_credential",
        "ai_config.json",
        "ai_prefs.json",
        "cordis.patch.yml",
        "auth.json",
        ".env",
        ".netrc",
        "id_rsa",
        "id_ed25519",
        "credentials",
        "credentials.json",
        "login.keychain-db",
    ];
    if DENIED_NAMES.contains(&file_name.as_str()) {
        return true;
    }
    if file_name.starts_with(".env.")
        || file_name == "_netrc"
        || file_name.starts_with("github_token.")
        || file_name.starts_with("webdav_credential.")
        || file_name.starts_with("ai_config.")
        || file_name.starts_with("ai_prefs.")
        || file_name.starts_with("cordis.patch.yml.")
        || file_name.starts_with("auth.json.")
    {
        return true;
    }
    if let Some(extension) = path.extension().and_then(|ext| ext.to_str()) {
        let extension = extension.to_ascii_lowercase();
        if matches!(
            extension.as_str(),
            "pem" | "key" | "p12" | "pfx" | "jks" | "kdbx" | "token"
        ) {
            return true;
        }
    }
    if file_name.contains("credential")
        || file_name.contains("secret")
        || file_name.ends_with(".token")
        || file_name.ends_with(".key")
    {
        return true;
    }
    let protected_paths = [
        paths.ai_config_path(),
        paths.github_token_path(),
        paths.webdav_credential_path(),
    ];
    for protected in protected_paths {
        if let Ok(canonical) = fs::canonicalize(&protected) {
            if canonical == path {
                return true;
            }
        }
        if protected == path {
            return true;
        }
    }
    if lower.contains("/keychains/") || lower.ends_with(".keychain-db") {
        return true;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOptions {
    pub offset: usize,
    pub max_chars: usize,
    pub timeout: Duration,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            offset: 0,
            max_chars: FETCH_MAX_CHARS,
            timeout: FETCH_DEFAULT_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchedPage {
    pub bytes: u64,
    pub content_type: String,
    pub next_offset: Option<usize>,
    pub offset: usize,
    pub text: String,
    pub title: String,
    pub total_chars: usize,
    pub truncated: bool,
    pub url: String,
}

pub fn validate_fetch_url(raw: &str) -> Result<Url, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "URL cannot be empty",
        ));
    }
    let candidate = if let Some(scheme) = trimmed
        .split_once("://")
        .and_then(|(scheme, _)| is_url_scheme(scheme).then_some(scheme))
    {
        let scheme = scheme.to_ascii_lowercase();
        if !matches!(scheme.as_str(), "http" | "https") {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "only http and https URLs are allowed",
            ));
        }
        trimmed.to_string()
    } else {
        let head = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
        if head.contains(':') {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "only http and https URLs are allowed",
            ));
        }
        format!("https://{trimmed}")
    };
    let mut url = Url::parse(&candidate)
        .map_err(|_| AppError::new(ErrorCode::InvalidArgument, "URL is invalid"))?;
    validate_http_url(&url, SsrfPolicy::PublicOnly)?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "URLs with credentials are not allowed",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| AppError::new(ErrorCode::BlockedPolicy, "URL has no host"))?;
    let lower_host = host.trim_matches(['[', ']']).to_ascii_lowercase();
    if lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || lower_host.ends_with(".local")
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "local network hosts are not allowed",
        ));
    }
    if let Ok(ip) = lower_host.parse::<std::net::IpAddr>() {
        validate_ip(ip, SsrfPolicy::PublicOnly)?;
    }
    url.set_fragment(None);
    Ok(url)
}

fn is_url_scheme(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

pub fn sanitize_url_target(url: &Url) -> String {
    let host = match url.host() {
        Some(url::Host::Ipv6(address)) => format!("[{address}]"),
        Some(host) => host.to_string(),
        None => "invalid-host".to_string(),
    };
    let mut target = format!("{}://{host}", url.scheme());
    if let Some(port) = url.port() {
        target.push(':');
        target.push_str(&port.to_string());
    }
    target.push_str(url.path());
    target
}

pub async fn fetch_url(
    raw_url: &str,
    options: FetchOptions,
    cancel: sms_foundation::CancellationToken,
) -> Result<FetchedPage, AppError> {
    let client = ReqwestHttpClient::fetch_url();
    fetch_url_with_http(&client, raw_url, options, cancel).await
}

pub async fn fetch_url_with_http<C>(
    client: &C,
    raw_url: &str,
    options: FetchOptions,
    cancel: sms_foundation::CancellationToken,
) -> Result<FetchedPage, AppError>
where
    C: HttpClient + ?Sized,
{
    let url = validate_fetch_url(raw_url)?;
    let mut request = HttpRequest::for_fetch_url(url.clone());
    request.method = Method::GET;
    request.timeout = options.timeout;
    request.max_bytes = FETCH_MAX_BYTES;
    request.headers.insert(
        USER_AGENT,
        HeaderValue::from_static("skill-mcp-studio/1.0 (documentation fetcher)"),
    );
    request.headers.insert(
        ACCEPT,
        HeaderValue::from_static("text/html,text/plain,application/json;q=0.9,*/*;q=0.5"),
    );
    let response = client.send(request, cancel).await?;
    if !(200..300).contains(&response.status) {
        return Err(AppError::new(
            ErrorCode::NetworkError,
            format!("fetch failed with HTTP {}", response.status),
        ));
    }
    if response.body.len() > FETCH_MAX_BYTES {
        return Err(AppError::new(
            ErrorCode::NetworkError,
            "fetch response exceeds the size limit",
        ));
    }
    let content_type = response
        .headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("text/plain")
        .to_ascii_lowercase();
    let lowered = String::from_utf8_lossy(&response.body).to_ascii_lowercase();
    let is_html = content_type.contains("html")
        || lowered.trim_start().starts_with("<!doctype html")
        || lowered.trim_start().starts_with("<html");
    let raw_text = String::from_utf8_lossy(&response.body).into_owned();
    let (title, mut text) = if is_html {
        (extract_title(&raw_text), html_to_text(&raw_text))
    } else {
        (String::new(), raw_text)
    };
    text = collapse_blank_lines(text.trim());
    let total_chars = text.chars().count();
    let offset = options.offset.min(total_chars);
    let max_chars = options.max_chars.max(1);
    let sliced: String = text.chars().skip(offset).take(max_chars).collect();
    let end = offset.saturating_add(sliced.chars().count());
    let next_offset = if end < total_chars { Some(end) } else { None };
    Ok(FetchedPage {
        bytes: response.body.len() as u64,
        content_type,
        next_offset,
        offset,
        text: sliced,
        title,
        total_chars,
        truncated: next_offset.is_some(),
        url: sanitize_url_target(&url),
    })
}

fn extract_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let Some(start) = lower.find("<title") else {
        return String::new();
    };
    let Some(open_end) = lower[start..].find('>').map(|pos| start + pos + 1) else {
        return String::new();
    };
    let Some(close_start) = lower[open_end..].find("</title>").map(|pos| open_end + pos) else {
        return String::new();
    };
    let title = decode_entities(&html[open_end..close_start]);
    let collapsed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(200).collect()
}

pub fn html_to_text(html: &str) -> String {
    let mut text = html.to_string();
    for tag in ["script", "style", "svg", "noscript"] {
        text = strip_tag_block(&text, tag);
    }
    text = strip_comments(&text);
    text = replace_tag_with(&text, "br", "\n", true);
    text = replace_closing_block_tags(&text);
    text = replace_open_list_items(&text);
    text = remove_tags(&text);
    text = decode_entities(&text);
    let mut lines = Vec::new();
    for line in text.lines() {
        let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(normalized);
    }
    collapse_blank_lines(&lines.join("\n"))
}

fn strip_comments(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            output.push(' ');
            rest = &after[end + 3..];
        } else {
            rest = "";
            break;
        }
    }
    output.push_str(rest);
    output
}

fn strip_tag_block(input: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(start) = lower.find(&open) else {
            output.push_str(rest);
            break;
        };
        let after_open_name = &lower[start + open.len()..];
        let boundary_ok = after_open_name.chars().next().is_some_and(|character| {
            character == '>' || character.is_whitespace() || character == '/'
        });
        if !boundary_ok {
            output.push_str(&rest[..start + open.len()]);
            rest = &rest[start + open.len()..];
            continue;
        }
        output.push_str(&rest[..start]);
        let Some(open_end) = lower[start..].find('>').map(|pos| start + pos + 1) else {
            output.push_str(rest);
            break;
        };
        let Some(close_start) = lower[open_end..].find(&close).map(|pos| open_end + pos) else {
            output.push_str(rest);
            break;
        };
        output.push(' ');
        rest = &rest[close_start + close.len()..];
    }
    output
}

fn replace_tag_with(input: &str, tag: &str, replacement: &str, allow_space: bool) -> String {
    let lower = input.to_ascii_lowercase();
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find(&format!("<{tag}")) {
        let start = cursor + relative;
        let after_name = &lower[start + tag.len() + 1..];
        let boundary_ok = after_name.chars().next().is_some_and(|character| {
            character == '>' || character == '/' || (allow_space && character.is_whitespace())
        });
        if !boundary_ok {
            output.push_str(&input[cursor..start + tag.len() + 1]);
            cursor = start + tag.len() + 1;
            continue;
        }
        let Some(end_relative) = lower[start..].find('>') else {
            break;
        };
        let end = start + end_relative + 1;
        output.push_str(&input[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&input[cursor..]);
    output
}

fn replace_closing_block_tags(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let tags = [
        "p",
        "div",
        "li",
        "tr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "section",
        "article",
        "pre",
        "blockquote",
    ];
    while cursor < input.len() {
        if lower[cursor..].starts_with("</") {
            if let Some(close) = lower[cursor..].find('>') {
                let name = lower[cursor + 2..cursor + close].trim();
                if tags.contains(&name) {
                    output.push('\n');
                    cursor += close + 1;
                    continue;
                }
            }
        }
        let next = input[cursor..]
            .char_indices()
            .nth(1)
            .map(|(idx, _)| cursor + idx)
            .unwrap_or(input.len());
        output.push_str(&input[cursor..next]);
        cursor = next;
    }
    output
}

fn replace_open_list_items(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find("<li") {
        let start = cursor + relative;
        let after = &lower[start + 3..];
        let boundary_ok = after
            .chars()
            .next()
            .is_some_and(|character| character == '>' || character.is_whitespace());
        if !boundary_ok {
            output.push_str(&input[cursor..start + 3]);
            cursor = start + 3;
            continue;
        }
        let Some(close) = lower[start..].find('>') else {
            break;
        };
        output.push_str(&input[cursor..start]);
        output.push_str("\n· ");
        cursor = start + close + 1;
    }
    output.push_str(&input[cursor..]);
    output
}

fn remove_tags(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut inside_tag = false;
    for character in input.chars() {
        match character {
            '<' => inside_tag = true,
            '>' if inside_tag => inside_tag = false,
            _ if !inside_tag => output.push(character),
            _ => {}
        }
    }
    output
}

fn decode_entities(input: &str) -> String {
    let mut output = input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    output = decode_numeric_entities(&output);
    output
}

fn decode_numeric_entities(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("&#") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find(';') else {
            output.push_str(&rest[start..]);
            return output;
        };
        let entity = &after[..end];
        let parsed = if let Some(hex) = entity
            .strip_prefix('x')
            .or_else(|| entity.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()
        } else {
            entity.parse::<u32>().ok()
        };
        if let Some(character) = parsed.and_then(char::from_u32) {
            output.push(character);
        } else {
            output.push_str(&rest[start..start + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    output
}

fn collapse_blank_lines(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut blank = false;
    for line in input.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            if !blank && !output.is_empty() {
                output.push('\n');
            }
            blank = true;
            continue;
        }
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(trimmed);
        blank = false;
    }
    output.trim().to_string()
}
