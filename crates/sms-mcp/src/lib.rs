//! MCP endpoint management, configuration checking/fixing, credentials,
//! probing, transports and the read-only MCP Registry market for v1.0.

#![forbid(unsafe_code)]

pub mod acp;
pub mod checker;
pub mod credentials;
pub mod endpoint_library;
pub mod endpoint_store;
pub mod fixer;
pub mod inventory;
pub mod market;
pub mod mounts;
pub mod probe;
pub mod removal;
pub mod render;
pub mod risk;
pub mod transport;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use sms_config::validate_config_text;
use sms_contracts::{AppError, BackupRecord, ErrorCode, OperationJournal};
use sms_foundation::paths::{AllowedRoots, AppPaths, PathPolicy, SymlinkPolicy};
use sms_foundation::{
    AtomicFileStore, AtomicWriteOptions, FileMode, FnVerifyPolicy, PolicyPath, SecretStore,
};

pub use acp::{
    acp_primary_target, acp_read_only_candidates, dsh_tool_descriptor,
    dsh_tool_descriptor_for_home, write_acp_endpoint, write_acp_profile_endpoint, AcpCandidate,
    AcpView, AcpWriteResult, DshAcpWorkspace, ACP_PRIMARY_DISPLAY, ACP_PRIMARY_RELATIVE,
};
pub use checker::{
    audit_exit_code, check_mcp_configuration, inspect_mcp_configuration, is_valid_mcp_url,
    load_mcp_servers, load_tool_servers, prefer_url_entry, probe_endpoint_profile,
    probe_endpoint_records, summarize_records, InspectMcpConfiguration, McpCheckSummary,
};
pub use credentials::{
    auth_configured, auth_mode, describe_all_auth, describe_auth, describe_auth_with_env,
    env_var_for, injection_hint, mask_token, normalize_auth_mode, redact_profile, resolve_auth,
    resolve_auth_fields, resolve_auth_with_env, resolve_for_fix, scrub_current_env, scrub_env,
    set_auth_secret, AuthFields, AuthMode, AuthResolution, ResolvedAuth, SetAuthSecretRequest,
    SetAuthSecretResult, DEFAULT_ENV_VAR, REDACTED,
};
pub use endpoint_library::{
    attach_map, attachment_expected_keys, clients_attached_to, endpoint_entries, endpoint_records,
    has_explicit_attach, list_endpoints, list_profiles, resolve_client_attach, validate_attachment,
    EndpointLibrary,
};
pub use endpoint_store::{
    add_endpoint, remove_endpoint, set_client_attach, update_endpoint, AddEndpointOptions,
    EndpointStore, EndpointWriteContext, RemoveEndpointOptions, StoreResult, UpdateEndpointOptions,
};
pub use fixer::{
    fix_mcp_clients, fix_mcp_tool, fix_result_exit_code, remove_legacy_mcp_clients,
    remove_legacy_mcp_tool, remove_mcp_entries_tool, sync_client_attach, AttachSync,
    FixClientsOptions, FixResult, RemovalMessages,
};
pub use inventory::{
    attachment_consistency, classify_entries, duplicate_endpoint_entries, duplicate_url_groups,
    inventory_all, inventory_client, list_client_mcp_entries, list_client_mcp_entries_with_home,
    observed_endpoint_keys, AttachmentConsistency, DuplicateEndpointGroup, DuplicateUrlGroup,
    McpEntry,
};
pub use market::{
    is_retryable_mcp_market_error, MarketEndpointInstaller, MarketEnvironmentVariable,
    MarketServer, McpMarket, McpMarketError, McpMarketInstallOutcome, McpMarketInstallPlan,
};
pub use mounts::{
    attach_endpoints, build_mcp_workspace, build_mcp_workspace_with_status,
    endpoint_status_summary, install_market_plan, probe_endpoint_status, AttachRequest,
    AttachmentReceipt, EndpointLibraryMarketInstaller,
};
pub use probe::{
    classify_endpoint_probe, classify_endpoint_result, dispatch_probe, endpoint_exit_code,
    get_transport, not_run_endpoint_result, probe_endpoint, probe_endpoint_record, probe_http,
    probe_mcp, probe_state, probe_summary,
};
pub use removal::{
    client_entries, plan_removal, remove_class, remove_class_by_client, remove_entries,
    remove_entries_by_client, RemovalPlan, RemovalResult, RemovalRiskItem,
};
pub use render::{
    reference_is_evaluated, render_entry_for_tool, render_mcp_entry, render_without_entries,
    semantic_patch_matches, ConfigFormat, EntrySpec, McpEntryConflict, RenderError,
};
pub use risk::{
    check_legacy_channels, format_legacy_report, is_high_risk_entry, LegacyChannelCheck,
    LegacyDetectionBlock, LegacyReport, LegacyServerMatch,
};
pub use transport::{
    expand_env, expand_env_with, probe_stdio, HttpTransport, ProbeContext, ProbeResult, ProbeSpec,
    StdioProbeError, StdioTransport, Transport, UrlPolicy,
};

#[derive(Clone)]
pub struct McpRuntime {
    pub paths: AppPaths,
    pub policy: PathPolicy,
    pub secrets: Arc<dyn SecretStore>,
    pub journal: Option<Arc<dyn OperationJournal>>,
}

impl McpRuntime {
    pub fn new(paths: AppPaths, policy: PathPolicy, secrets: Arc<dyn SecretStore>) -> Self {
        Self {
            paths,
            policy,
            secrets,
            journal: None,
        }
    }

    pub fn with_default_policy(
        paths: AppPaths,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, AppError> {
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
        let policy = PathPolicy::new(AllowedRoots::new(roots), SymlinkPolicy::RejectSymlink);
        Ok(Self::new(paths, policy, secrets))
    }

    pub fn with_journal(mut self, journal: Arc<dyn OperationJournal>) -> Self {
        self.journal = Some(journal);
        self
    }

    pub fn config_path(&self) -> PathBuf {
        self.paths.config_path()
    }

    pub fn load_config(&self) -> Result<Value, AppError> {
        endpoint_library::load_runtime_config(&self.paths)
    }

    pub fn endpoint_context(&self) -> EndpointWriteContext {
        EndpointWriteContext {
            config_path: self.paths.config_path(),
            base_dir: self
                .paths
                .config_path()
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf(),
            home_root: self.paths.user_home().to_path_buf(),
            policy: self.policy.clone(),
            secrets: self.secrets.clone(),
            journal: self.journal.clone(),
        }
    }
}

pub fn sanitize_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "<invalid-url>".to_string(),
    }
}

pub(crate) fn sanitize_reference(raw: &str) -> String {
    if raw.contains("://") {
        sanitize_url(raw)
    } else {
        raw.to_string()
    }
}

pub(crate) fn key_looks_sensitive(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "auth_token"
            | "token"
            | "authorization"
            | "api_key"
            | "apikey"
            | "secret"
            | "password"
            | "credential"
    ) || lower.ends_with("_token")
        || lower.ends_with("-token")
        || lower.ends_with("authorization")
        || lower.contains("api_key")
        || lower.contains("apikey")
        || lower.ends_with("_secret")
        || lower.ends_with("-secret")
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || lower.ends_with("_password")
        || lower.ends_with("-password")
}

fn strip_outer_quotes(raw: &str) -> Option<(char, &str)> {
    let trimmed = raw.trim();
    if trimmed.len() < 2 {
        return None;
    }
    let quote = trimmed.chars().next()?;
    if !matches!(quote, '"' | '\'') || !trimmed.ends_with(quote) {
        return None;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return None;
        }
    }
    Some((quote, inner))
}

pub(crate) fn is_credential_flag(raw: &str) -> bool {
    let trimmed = raw.trim();
    let trimmed = strip_outer_quotes(trimmed)
        .map(|(_, inner)| inner.trim())
        .unwrap_or(trimmed);
    if !trimmed.starts_with('-') || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let flag = trimmed
        .split('=')
        .next()
        .unwrap_or("")
        .trim_start_matches('-');
    !flag.is_empty() && key_looks_sensitive(flag)
}

fn starts_with_env_reference(raw: &str) -> bool {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            trimmed
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
        })
        .unwrap_or(trimmed);
    unquoted.trim_start().starts_with('$')
}

fn sanitize_embedded_urls(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(relative) = input[cursor..].find("://") {
        let separator = cursor + relative;
        let bytes = input.as_bytes();
        let mut start = separator;
        while start > cursor {
            let byte = bytes[start - 1];
            if byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.') {
                start -= 1;
            } else {
                break;
            }
        }
        if start == separator || !bytes[start].is_ascii_alphabetic() {
            output.push_str(&input[cursor..separator + 3]);
            cursor = separator + 3;
            continue;
        }
        let mut end = separator + 3;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(bytes[end], b'\'' | b'"' | b'<' | b'>' | b')' | b']' | b'}')
        {
            end += 1;
        }
        let candidate = &input[start..end];
        let sanitized = sanitize_url(candidate);
        output.push_str(&input[cursor..start]);
        output.push_str(&sanitized);
        cursor = end;
    }
    output.push_str(&input[cursor..]);
    output
}

fn url_text_has_credentials(candidate: &str) -> bool {
    if let Ok(url) = url::Url::parse(candidate) {
        return !url.username().is_empty() || url.password().is_some() || url.query().is_some();
    }
    let Some((_, remainder)) = candidate.split_once("://") else {
        return false;
    };
    let authority_end = remainder.find(['/', '?', '#']).unwrap_or(remainder.len());
    remainder[..authority_end].contains('@') || remainder.contains('?')
}

fn scanned_url_has_credentials(input: &str) -> bool {
    let mut cursor = 0usize;
    while let Some(relative) = input[cursor..].find("://") {
        let separator = cursor + relative;
        let bytes = input.as_bytes();
        let mut start = separator;
        while start > cursor {
            let byte = bytes[start - 1];
            if byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.') {
                start -= 1;
            } else {
                break;
            }
        }
        if start == separator || !bytes[start].is_ascii_alphabetic() {
            cursor = separator + 3;
            continue;
        }
        let mut end = separator + 3;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(bytes[end], b'\'' | b'"' | b'<' | b'>' | b')' | b']' | b'}')
        {
            end += 1;
        }
        if url_text_has_credentials(&input[start..end]) {
            return true;
        }
        cursor = end.max(separator + 3);
    }
    false
}

pub(crate) fn text_contains_url_credentials(input: &str) -> bool {
    scanned_url_has_credentials(input)
}

pub(crate) fn sanitize_argument(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((quote, inner)) = strip_outer_quotes(trimmed) {
        return format!("{quote}{}{quote}", sanitize_argument(inner));
    }
    if let Some((flag, value)) = trimmed.split_once('=') {
        if is_credential_flag(flag) || key_looks_sensitive(flag) {
            if starts_with_env_reference(value) {
                return trimmed.to_string();
            }
            return format!("{flag}={}", crate::credentials::REDACTED);
        }
        let sanitized_value = sanitize_embedded_urls(value);
        let candidate = format!("{flag}={sanitized_value}");
        let masked = redact_sensitive_command_text(&candidate);
        if masked != trimmed {
            return masked;
        }
    }
    if is_credential_flag(trimmed) {
        return trimmed.to_string();
    }
    if let Some((key, value)) = trimmed.split_once(':') {
        if !trimmed.contains("://") && key_looks_sensitive(key) {
            if starts_with_env_reference(value) {
                return trimmed.to_string();
            }
            let value_trimmed = value.trim_start();
            let value_lower = value_trimmed.to_ascii_lowercase();
            let scheme_rest = if value_lower.starts_with("bearer ") {
                value_trimmed.get(7..)
            } else if value_lower.starts_with("basic ") {
                value_trimmed.get(6..)
            } else {
                None
            };
            if scheme_rest.is_some_and(|rest| starts_with_env_reference(rest.trim_start())) {
                return trimmed.to_string();
            }
            return format!("{}: {}", key.trim(), crate::credentials::REDACTED);
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    for needle in ["bearer ", "basic "] {
        if let Some(index) = lower.find(needle) {
            let scheme = &trimmed[index..index + needle.len() - 1];
            let value = trimmed[index + needle.len()..].trim_start();
            let value = if starts_with_env_reference(value) {
                value
            } else {
                crate::credentials::REDACTED
            };
            return format!("{}{} {}", &trimmed[..index], scheme, value);
        }
    }
    redact_sensitive_command_text(&sanitize_embedded_urls(&sanitize_reference(trimmed)))
}

pub(crate) fn sanitize_arguments(args: &[String]) -> Vec<String> {
    let mut sanitized = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            sanitized.push(if starts_with_env_reference(arg) {
                arg.clone()
            } else {
                crate::credentials::REDACTED.to_string()
            });
            redact_next = false;
            continue;
        }
        if is_credential_flag(arg) && !arg.contains('=') {
            sanitized.push(arg.clone());
            redact_next = true;
            continue;
        }
        sanitized.push(sanitize_argument(arg));
    }
    sanitized
}

fn command_word_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || !(bytes[index - 1].is_ascii_alphanumeric() || bytes[index - 1] == b'_')
}

fn mask_scheme_credentials(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let matched_scheme = if command_word_boundary(bytes, index)
            && input[index..].len() >= 7
            && input.as_bytes()[index..index + 7].eq_ignore_ascii_case(b"bearer ")
        {
            Some(6usize)
        } else if command_word_boundary(bytes, index)
            && input[index..].len() >= 6
            && input.as_bytes()[index..index + 6].eq_ignore_ascii_case(b"basic ")
        {
            Some(5usize)
        } else {
            None
        };
        let Some(scheme_len) = matched_scheme else {
            let ch = input[index..].chars().next().expect("non-empty slice");
            output.push(ch);
            index += ch.len_utf8();
            continue;
        };
        output.push_str(&input[index..index + scheme_len]);
        let mut cursor = index + scheme_len;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            output.push(bytes[cursor] as char);
            cursor += 1;
        }
        let Some(&first) = bytes.get(cursor) else {
            break;
        };
        if matches!(first, b'\'' | b'"') {
            let quote = first;
            let value_start = cursor + 1;
            let Some(relative_end) = input[value_start..].find(quote as char) else {
                output.push(quote as char);
                output.push_str(REDACTED);
                break;
            };
            let value_end = value_start + relative_end;
            output.push(quote as char);
            if input[value_start..value_end].starts_with('$') {
                output.push_str(&input[value_start..value_end]);
            } else {
                output.push_str(crate::credentials::REDACTED);
            }
            output.push(quote as char);
            index = value_end + 1;
        } else {
            let value_end = input[cursor..]
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"' | ',' | ';' | ')'))
                .map_or(bytes.len(), |offset| cursor + offset);
            let value = &input[cursor..value_end];
            if value.starts_with('$') {
                output.push_str(value);
            } else {
                output.push_str(crate::credentials::REDACTED);
            }
            index = value_end;
        }
    }
    output
}

fn mask_named_credentials(input: &str) -> String {
    const KEYS: &[&str] = &[
        "x-api-key",
        "x-auth-token",
        "api-key",
        "api_key",
        "authorization",
        "credential",
        "password",
        "passwd",
        "secret",
        "token",
    ];
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0usize;
    while index < bytes.len() {
        let matched = KEYS.iter().find_map(|key| {
            let boundary_ok = command_word_boundary(bytes, index)
                || (index > 0
                    && matches!(bytes[index - 1], b'_' | b'-')
                    && matches!(*key, "api_key" | "api-key" | "token" | "secret" | "passwd"));
            if !boundary_ok
                || index + key.len() > bytes.len()
                || !bytes[index..index + key.len()].eq_ignore_ascii_case(key.as_bytes())
            {
                return None;
            }
            let mut cursor = index + key.len();
            if bytes
                .get(cursor)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'-'))
            {
                return None;
            }
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            if cursor < bytes.len() && matches!(bytes[cursor], b'"' | b'\'') {
                cursor += 1;
            }
            while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
                cursor += 1;
            }
            (matches!(bytes.get(cursor), Some(b':' | b'='))).then_some((cursor, *key))
        });
        let Some((delimiter, key)) = matched else {
            let ch = input[index..].chars().next().expect("non-empty slice");
            output.push(ch);
            index += ch.len_utf8();
            continue;
        };
        output.push_str(&input[index..=delimiter]);
        let mut cursor = delimiter + 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            output.push(bytes[cursor] as char);
            cursor += 1;
        }
        let Some(&first) = bytes.get(cursor) else {
            break;
        };
        if key.eq_ignore_ascii_case("authorization") {
            let remainder = &input[cursor..];
            let lower_remainder = remainder.to_ascii_lowercase();
            if lower_remainder.starts_with("bearer ") || lower_remainder.starts_with("basic ") {
                let word_end = remainder
                    .find(char::is_whitespace)
                    .unwrap_or(remainder.len());
                output.push_str(&remainder[..word_end]);
                index = cursor + word_end;
                continue;
            }
        }
        if matches!(first, b'\'' | b'"') {
            let quote = first;
            let value_start = cursor + 1;
            let Some(relative_end) = input[value_start..].find(quote as char) else {
                output.push(quote as char);
                output.push_str(crate::credentials::REDACTED);
                break;
            };
            let value_end = value_start + relative_end;
            output.push(quote as char);
            let value = &input[value_start..value_end];
            if starts_with_env_reference(value) {
                output.push_str(value);
            } else {
                output.push_str(crate::credentials::REDACTED);
            }
            output.push(quote as char);
            index = value_end + 1;
        } else {
            let value_end = input[cursor..]
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"' | ',' | ';' | ')'))
                .map_or(bytes.len(), |offset| cursor + offset);
            let value = &input[cursor..value_end];
            if starts_with_env_reference(value) {
                output.push_str(value);
            } else {
                output.push_str(crate::credentials::REDACTED);
            }
            index = value_end;
        }
    }
    output
}

fn redact_sensitive_command_text(input: &str) -> String {
    sanitize_embedded_urls(&mask_named_credentials(&mask_scheme_credentials(input)))
}

fn split_command_arguments(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            current.push(ch);
            if active == '"' && ch == '\\' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                current.push(ch);
            }
            value if value.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub(crate) fn sanitize_command(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let parts = split_command_arguments(trimmed);
    let sanitized = if parts.len() <= 1 {
        sanitize_argument(trimmed)
    } else {
        sanitize_arguments(&parts).join(" ")
    };
    redact_sensitive_command_text(&sanitized)
}

pub fn expand_user_path(raw: &str, home_root: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home_root.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home_root.join(rest.replace('\\', "/"));
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        path
    } else {
        home_root.join(path)
    }
}

pub(crate) fn config_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ConfigError, message.into())
}

pub(crate) fn invalid_argument(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::InvalidArgument, message.into())
}

pub(crate) fn blocked_policy(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::BlockedPolicy, message.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteModePolicy {
    PreserveExistingOrSecretNew,
    AlwaysSecret,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigWriteOutcome {
    pub backup: Option<BackupRecord>,
    pub sha256: String,
}

pub(crate) fn ensure_parent_allowed(policy: &PathPolicy, target: &Path) -> Result<(), AppError> {
    let parent = target.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "write target has no parent directory",
        )
    })?;
    policy.roots().ensure_contains(parent)?;
    if !parent.exists() {
        allow_missing_parent_validation(policy, target, parent)?;
        fs::create_dir_all(parent).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot create configuration directory",
            )
        })?;
    }
    let _validated: PolicyPath = policy.validate(target)?;
    Ok(())
}

fn allow_missing_parent_validation(
    policy: &PathPolicy,
    target: &Path,
    parent: &Path,
) -> Result<(), AppError> {
    if parent.exists() {
        return policy.validate(target).map(|_| ());
    }
    match policy.validate(target) {
        Ok(_) => Ok(()),
        Err(error)
            if error.code == ErrorCode::BlockedPolicy
                && error
                    .message
                    .starts_with("parent directory does not exist:") =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Validate a write target without creating directories or touching the disk.
/// Used by all dry-run paths so a preview can never leave empty parent
/// directories or backup files behind.
pub(crate) fn validate_write_target_for_dry_run(
    policy: &PathPolicy,
    target: &Path,
) -> Result<(), AppError> {
    if !target.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "path must be absolute",
        ));
    }
    if target
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(blocked_policy(
            "path must not contain parent-directory traversal",
        ));
    }
    let parent = target.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "write target has no parent directory",
        )
    })?;
    policy.roots().ensure_contains(parent)?;
    allow_missing_parent_validation(policy, target, parent)?;
    if let Ok(metadata) = fs::symlink_metadata(target) {
        if metadata.file_type().is_symlink() || metadata.file_type().is_dir() {
            return Err(blocked_policy("write target must be a regular file path"));
        }
    }
    if parent.exists() {
        policy.validate(target)?;
    }
    Ok(())
}

pub(crate) fn write_config_text<F>(
    policy: &PathPolicy,
    target: &Path,
    bytes: &[u8],
    mode_policy: WriteModePolicy,
    format: &str,
    semantic_check: F,
) -> Result<ConfigWriteOutcome, AppError>
where
    F: Fn(&str) -> Result<(), AppError> + Send + Sync + 'static,
{
    ensure_parent_allowed(policy, target)?;
    let existing = match fs::symlink_metadata(target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect configuration target: {error}"),
            ));
        }
    };
    let existing_file = existing.is_some();
    let backup = if existing_file {
        Some(AtomicFileStore::always().backup_sensitive(target)?)
    } else {
        None
    };
    let effective_mode = match (existing_file, mode_policy) {
        (false, _) => FileMode::Exact(0o600),
        (true, WriteModePolicy::PreserveExistingOrSecretNew) => FileMode::Preserve,
        (true, WriteModePolicy::AlwaysSecret) => FileMode::Exact(0o600),
    };
    let format = format.to_string();
    let semantic_check = Arc::new(semantic_check);
    let verifier = {
        let format = format.clone();
        let semantic_check = Arc::clone(&semantic_check);
        move |path: &Path, expected: &[u8]| -> Result<(), AppError> {
            let actual = fs::read(path).map_err(|_| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "cannot verify written configuration bytes",
                )
            })?;
            if actual != expected {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "written configuration bytes do not match expected content",
                ));
            }
            let text = std::str::from_utf8(&actual).map_err(|_| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "written configuration is not valid UTF-8",
                )
            })?;
            validate_config_text(&format, text).map_err(|_| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "written configuration failed parser validation",
                )
            })?;
            semantic_check(text)
        }
    };
    let store = AtomicFileStore::new(Arc::new(FnVerifyPolicy(verifier)));
    let receipt = store
        .atomic_write_with_options(
            target,
            bytes,
            effective_mode,
            AtomicWriteOptions { backup: false },
        )
        .map_err(|error| {
            if matches!(
                error.code,
                ErrorCode::BlockedPolicy | ErrorCode::InvalidArgument
            ) {
                error
            } else {
                AppError::new(
                    error.code,
                    "configuration write failed; original content rolled back",
                )
            }
        })?;
    if !receipt.verified {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "configuration write verification was not recorded",
        ));
    }
    Ok(ConfigWriteOutcome {
        backup,
        sha256: receipt.sha256,
    })
}

pub(crate) fn parse_tool_key_path(tool: &Value) -> Vec<String> {
    let items = tool
        .get("mcp_key_path")
        .and_then(Value::as_array)
        .map(|array| {
            array
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if items.is_empty() {
        vec!["mcpServers".to_string()]
    } else {
        items
    }
}

pub(crate) fn tool_format(tool: &Value) -> String {
    tool.get("format")
        .and_then(Value::as_str)
        .unwrap_or("json")
        .trim()
        .to_ascii_lowercase()
}
