//! CLI dispatch from parsed v0.60/v1.0 flags to `AppServices`.
//!
//! The parser is intentionally separate from dispatch: this module owns
//! action priority, format negotiation, dry-run propagation, structured
//! output, sidecar protocols and exit-code normalization.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Map, Value};
use sms_contracts::*;
use sms_foundation::CancellationToken;

use crate::progress::{ProgressTracker, ProgressUpdate};
use crate::services::AppServices;
use crate::stream::{AiStreamFile, StreamLimits};

use super::args::{CliValue, ParsedArgs};
use super::behavior::{dispatch_group, DispatchGroup};
use super::confirm::{decide_ai_cli, render_ai_consent_prompt, AiCliDecision};
use super::exit_code::{ai_confirmation_denied, for_app_error, for_receipt};
use super::output::{
    parse_requested_format, render_json_value, validate_format, FormatFamily, OutputFormat,
    ReportTable,
};
use super::{EXIT_ERROR, EXIT_FINDINGS, EXIT_OK};

const AI_DEFAULT_SESSION: &str = "cli-session";

/// Host interaction seam for CLI confirmation flows. Production uses the
/// process' real TTY streams; tests inject deterministic TTY capabilities and
/// canned answers without touching stdin/stdout.
pub trait CliInteraction: Send + Sync {
    fn stdin_is_tty(&self) -> bool;
    fn stdout_is_tty(&self) -> bool;
    fn prompt(&self, prompt: &str) -> Result<Option<String>, AppError>;
}

#[derive(Debug, Default)]
pub struct SystemCliInteraction;

impl CliInteraction for SystemCliInteraction {
    fn stdin_is_tty(&self) -> bool {
        std::io::stdin().is_terminal()
    }

    fn stdout_is_tty(&self) -> bool {
        std::io::stdout().is_terminal()
    }

    fn prompt(&self, prompt: &str) -> Result<Option<String>, AppError> {
        eprint!("{prompt}");
        std::io::stderr().flush().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot flush AI confirmation prompt: {error}"),
            )
        })?;
        let mut answer = String::new();
        let read = std::io::stdin()
            .lock()
            .read_line(&mut answer)
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read AI confirmation input: {error}"),
                )
            })?;
        if read == 0 {
            Ok(None)
        } else {
            Ok(Some(answer))
        }
    }
}

fn outcome(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> CliRunOutcome {
    CliRunOutcome {
        code,
        stdout: stdout.into(),
        stderr: stderr.into(),
        cancelled: false,
    }
}

fn error_outcome(error: &AppError, ai_denied: bool) -> CliRunOutcome {
    let code = if ai_denied {
        ai_confirmation_denied(error).code()
    } else {
        for_app_error(error).code()
    };
    outcome(code, "", format!("{}\n", error.message))
}

fn message_error(message: impl Into<String>) -> CliRunOutcome {
    outcome(EXIT_ERROR, "", format!("{}\n", message.into()))
}

fn parse_csv(value: Option<&str>) -> Vec<String> {
    value
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_enabled(raw: &str) -> Result<bool, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" | "enabled" => Ok(true),
        "off" | "false" | "0" | "no" | "disabled" => Ok(false),
        other => Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("invalid enabled flag: {other}"),
        )),
    }
}

fn parse_bool_value(raw: Option<&str>, fallback: bool) -> Result<bool, AppError> {
    match raw {
        None => Ok(fallback),
        Some(value) => parse_enabled(value),
    }
}

fn expand_cli_path(raw: &str) -> Result<PathBuf, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "path must not be empty",
        ));
    }
    let path = if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "home directory unavailable"))?;
        home.join(rest)
    } else if trimmed == "~" {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "home directory unavailable"))?
    } else {
        PathBuf::from(trimmed)
    };
    if path.is_absolute() {
        Ok(path)
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot resolve current directory: {error}"),
                )
            })
    }
}

fn value_to_plain_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn scalar_rows(value: &Value) -> Option<ReportTable> {
    match value {
        Value::Array(items) => {
            let objects: Vec<&Map<String, Value>> =
                items.iter().filter_map(Value::as_object).collect();
            if objects.is_empty() {
                return Some(ReportTable::new(
                    ["value"],
                    items
                        .iter()
                        .map(|item| vec![value_to_plain_string(item)])
                        .collect::<Vec<_>>(),
                ));
            }
            let mut headers = BTreeSet::new();
            for object in &objects {
                headers.extend(object.keys().cloned());
            }
            let headers: Vec<String> = headers.into_iter().collect();
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|object| {
                    headers
                        .iter()
                        .map(|header| {
                            object
                                .get(header)
                                .map(value_to_plain_string)
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .collect();
            Some(ReportTable::new(headers, rows))
        }
        Value::Object(object) => {
            if let Some(Value::Array(items)) = object.get("rows") {
                return scalar_rows(&Value::Array(items.clone()));
            }
            let rows: Vec<Vec<String>> = object
                .iter()
                .map(|(key, value)| vec![key.clone(), value_to_plain_string(value)])
                .collect();
            Some(ReportTable::new(["field", "value"], rows))
        }
        _ => None,
    }
}

fn insert_into_object(target: &mut serde_json::Map<String, Value>, key: &str, value: Value) {
    target.insert(key.to_string(), value);
}

struct CliRuntime {
    services: AppServices,
    parsed: ParsedArgs,
    format: OutputFormat,
    dry_run: bool,
    progress: Option<ProgressTracker>,
    stream: Option<AiStreamFile>,
    stream_finished: bool,
    interaction: Arc<dyn CliInteraction>,
}

impl CliRuntime {
    fn new(
        parsed: ParsedArgs,
        services: AppServices,
        interaction: Arc<dyn CliInteraction>,
    ) -> Result<Self, AppError> {
        let format = parse_requested_format(&parsed)?;
        let dry_run = parsed.dry_run();
        let progress = parsed
            .get_string("progress_file")
            .map(|path| ProgressTracker::with_dry_run(PathBuf::from(path), dry_run));
        let mut runtime = Self {
            services,
            parsed,
            format,
            dry_run,
            progress,
            stream: None,
            stream_finished: false,
            interaction,
        };
        runtime.tick("准备", "解析完成")?;
        Ok(runtime)
    }

    fn flag(&self, name: &str) -> bool {
        self.parsed.has_flag(name)
    }

    fn dest_explicit(&self, dest: &str) -> bool {
        self.parsed.is_explicit(dest)
    }

    fn string(&self, dest: &str) -> Option<&str> {
        self.parsed.get_string(dest)
    }

    fn strings(&self, dest: &str) -> Vec<String> {
        match self.parsed.get(dest) {
            Some(CliValue::Strings(values)) => values.clone(),
            Some(CliValue::String(value)) => vec![value.clone()],
            _ => Vec::new(),
        }
    }

    fn tick(&mut self, phase: &str, detail: &str) -> Result<(), AppError> {
        if let Some(tracker) = self.progress.as_mut() {
            tracker.update(ProgressUpdate::new(phase, detail, 0, None))?;
        }
        Ok(())
    }

    fn finish_progress(&mut self, code: i32, detail: &str) {
        if let Some(tracker) = self.progress.as_mut() {
            let status = if code == EXIT_OK { "ok" } else { "error" };
            let _ = tracker.finish(status, detail, 1, Some(1));
        }
    }

    fn emit<T: Serialize>(&mut self, value: &T, family: FormatFamily) -> Result<String, AppError> {
        validate_format(family, self.format)?;
        let json_value = serde_json::to_value(value).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize command result: {error}"),
            )
        })?;
        match self.format {
            OutputFormat::Json => render_json_value(&json_value),
            OutputFormat::Table => {
                if let Some(table) = scalar_rows(&json_value) {
                    table.render(OutputFormat::Table)
                } else {
                    render_json_value(&json_value)
                }
            }
            OutputFormat::Csv | OutputFormat::Markdown => {
                if let Some(table) = scalar_rows(&json_value) {
                    table.render(self.format)
                } else {
                    Err(AppError::new(
                        ErrorCode::UnsupportedFormat,
                        format!("unsupported format {}", self.format.as_str()),
                    ))
                }
            }
        }
    }

    fn success<T: Serialize>(&mut self, value: &T, family: FormatFamily) -> CliRunOutcome {
        match self.emit(value, family) {
            Ok(text) => {
                self.finish_progress(EXIT_OK, "完成");
                outcome(EXIT_OK, text, "")
            }
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn success_with_code<T: Serialize>(
        &mut self,
        value: &T,
        family: FormatFamily,
        code: i32,
    ) -> CliRunOutcome {
        match self.emit(value, family) {
            Ok(text) => {
                self.finish_progress(code, "完成");
                outcome(code, text, "")
            }
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn fail_error(&mut self, error: &AppError, ai_denied: bool) -> CliRunOutcome {
        let result = error_outcome(error, ai_denied);
        self.finish_progress(result.code, &error.message);
        result
    }

    fn fail_message(&mut self, message: impl Into<String>) -> CliRunOutcome {
        let message = message.into();
        self.finish_progress(EXIT_ERROR, &message);
        message_error(message)
    }

    fn receipt_outcome(
        &mut self,
        result: Result<OperationReceipt, AppError>,
        family: FormatFamily,
    ) -> CliRunOutcome {
        match result {
            Ok(receipt) => {
                let code = for_receipt(&receipt).code();
                match self.emit(&receipt, family) {
                    Ok(text) => {
                        self.finish_progress(code, "回执已生成");
                        outcome(code, text, "")
                    }
                    Err(error) => self.fail_error(&error, false),
                }
            }
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn value_outcome<T: Serialize>(
        &mut self,
        result: Result<T, AppError>,
        family: FormatFamily,
    ) -> CliRunOutcome {
        match result {
            Ok(value) => self.success(&value, family),
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn issue_token(
        &self,
        raw_path: &str,
        scope: PathScope,
        mode: PathGrantMode,
    ) -> Result<PathGrantToken, AppError> {
        let path = expand_cli_path(raw_path)?;
        self.services.issue_cli_grant(&path, scope, mode)
    }

    fn client(&self) -> Option<String> {
        self.string("client")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn profile(&self) -> Option<String> {
        self.string("profile")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn snapshot_request(&self) -> GetSnapshotRequest {
        GetSnapshotRequest {
            only: parse_csv(self.string("only")),
            profile: self.profile(),
        }
    }

    fn ai_stream(&mut self) -> Result<Option<&AiStreamFile>, AppError> {
        if self.dry_run {
            return Ok(None);
        }
        if self.stream.is_none() {
            let Some(path) = self.string("ai_stream_file") else {
                return Ok(None);
            };
            let path = PathBuf::from(path);
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot create AI stream directory: {error}"),
                        )
                    })?;
                }
            }
            self.stream = Some(AiStreamFile::create(path, StreamLimits::default())?);
        }
        Ok(self.stream.as_ref())
    }

    fn finish_ai_stream(&mut self, text: &str) -> Result<(), AppError> {
        if self.stream_finished {
            return Ok(());
        }
        let Some(stream) = self.ai_stream()? else {
            return Ok(());
        };
        if !text.is_empty() {
            stream.append("content", text)?;
        }
        stream.append("done", "")?;
        self.stream_finished = true;
        Ok(())
    }

    fn dispatch(&mut self) -> CliRunOutcome {
        if self.flag("--ai-confirm-tool") || self.dest_explicit("ai_confirm_tool") {
            let error = AppError::new(
                ErrorCode::BlockedPolicy,
                "--ai-confirm-tool 不再作为授权凭据；请通过后端签发的 confirmation_id 调用 confirm_ai_tool",
            );
            return self.fail_error(&error, true);
        }
        match dispatch_group(&self.parsed) {
            DispatchGroup::GitSources => self.handle_git_sources(),
            DispatchGroup::EndpointsAuth => self.handle_endpoints(),
            DispatchGroup::RulesToolPaths => self.handle_rules_tool_paths(),
            DispatchGroup::McpInventoryRemoval => self.handle_mcp(),
            DispatchGroup::ManagementEndpointStatus => self.handle_management_endpoint_status(),
            DispatchGroup::Version => self.handle_version(),
            DispatchGroup::ClientsSkills => self.handle_clients_skills(),
            DispatchGroup::MarketLocale => self.handle_market_locale(),
            DispatchGroup::AiDiagnose => self.handle_ai_diagnose(),
            DispatchGroup::DshClickLog => self.handle_dsh_click(),
            DispatchGroup::MarketCommands => self.handle_market_commands(),
            DispatchGroup::SkillRollbackBackups => self.handle_skill_backups(),
            DispatchGroup::WebDav => self.handle_webdav(),
            DispatchGroup::SkillUsageDshMergeAdvice => self.handle_skill_usage_dsh_merge(),
            DispatchGroup::AllProfiles => self.handle_all_profiles(),
            DispatchGroup::FixSkillsPreview => self.handle_fix_skills_preview(),
            DispatchGroup::IgnoredChanges => self.handle_ignored(),
            DispatchGroup::Settings => self.handle_settings(),
            DispatchGroup::ConfigImportExport => self.handle_config_io(),
            DispatchGroup::ICloudBackup => self.handle_icloud(),
            DispatchGroup::MarketSourcesGithubToken => self.handle_market_sources_token(),
            DispatchGroup::Snapshot => self.handle_snapshot(),
            DispatchGroup::GenericFormatSnapshot => self.handle_generic_snapshot(),
            DispatchGroup::SkillTogglesAudits => self.handle_skill_toggles_audits(),
            DispatchGroup::MainPipeline => self.handle_pipeline(),
        }
    }

    fn handle_version(&mut self) -> CliRunOutcome {
        let info = crate::version::current();
        match serde_json::to_string_pretty(&info) {
            Ok(mut text) => {
                text.push('\n');
                outcome(EXIT_OK, text, "")
            }
            Err(error) => self.fail_message(format!("cannot render version JSON: {error}")),
        }
    }

    // The group handlers below are implemented in this module to keep the
    // dispatch order auditable in one place.
    fn handle_git_sources(&mut self) -> CliRunOutcome {
        self.handle_git_sources_impl()
    }

    fn handle_endpoints(&mut self) -> CliRunOutcome {
        self.handle_endpoints_impl()
    }

    fn handle_rules_tool_paths(&mut self) -> CliRunOutcome {
        self.handle_rules_tool_paths_impl()
    }

    fn handle_mcp(&mut self) -> CliRunOutcome {
        self.handle_mcp_impl()
    }

    fn handle_management_endpoint_status(&mut self) -> CliRunOutcome {
        self.handle_management_endpoint_status_impl()
    }

    fn handle_clients_skills(&mut self) -> CliRunOutcome {
        self.handle_clients_skills_impl()
    }

    fn handle_market_locale(&mut self) -> CliRunOutcome {
        self.handle_market_locale_impl()
    }

    fn handle_ai_diagnose(&mut self) -> CliRunOutcome {
        self.handle_ai_diagnose_impl()
    }

    fn handle_dsh_click(&mut self) -> CliRunOutcome {
        self.handle_dsh_click_impl()
    }

    fn handle_market_commands(&mut self) -> CliRunOutcome {
        self.handle_market_commands_impl()
    }

    fn handle_skill_backups(&mut self) -> CliRunOutcome {
        self.handle_skill_backups_impl()
    }

    fn handle_webdav(&mut self) -> CliRunOutcome {
        self.handle_webdav_impl()
    }

    fn handle_skill_usage_dsh_merge(&mut self) -> CliRunOutcome {
        self.handle_skill_usage_dsh_merge_impl()
    }

    fn handle_all_profiles(&mut self) -> CliRunOutcome {
        self.handle_all_profiles_impl()
    }

    fn handle_fix_skills_preview(&mut self) -> CliRunOutcome {
        self.handle_fix_skills_preview_impl()
    }

    fn handle_ignored(&mut self) -> CliRunOutcome {
        self.handle_ignored_impl()
    }

    fn handle_settings(&mut self) -> CliRunOutcome {
        self.handle_settings_impl()
    }

    fn handle_config_io(&mut self) -> CliRunOutcome {
        self.handle_config_io_impl()
    }

    fn handle_icloud(&mut self) -> CliRunOutcome {
        self.handle_icloud_impl()
    }

    fn handle_market_sources_token(&mut self) -> CliRunOutcome {
        self.handle_market_sources_token_impl()
    }

    fn handle_snapshot(&mut self) -> CliRunOutcome {
        self.handle_snapshot_impl()
    }

    fn handle_generic_snapshot(&mut self) -> CliRunOutcome {
        self.handle_generic_snapshot_impl()
    }

    fn handle_skill_toggles_audits(&mut self) -> CliRunOutcome {
        self.handle_skill_toggles_audits_impl()
    }

    fn handle_pipeline(&mut self) -> CliRunOutcome {
        self.handle_pipeline_impl()
    }
}

pub fn run_parsed(parsed: ParsedArgs, services: AppServices) -> CliRunOutcome {
    run_parsed_with_interaction(parsed, services, Arc::new(SystemCliInteraction))
}

pub fn run_parsed_with_interaction(
    parsed: ParsedArgs,
    services: AppServices,
    interaction: Arc<dyn CliInteraction>,
) -> CliRunOutcome {
    let mut runtime = match CliRuntime::new(parsed, services, interaction) {
        Ok(runtime) => runtime,
        Err(error) => return error_outcome(&error, false),
    };
    runtime.dispatch()
}

pub fn run_args_with_services(args: &[String], services: AppServices) -> CliRunOutcome {
    run_args_with_services_and_interaction(args, services, Arc::new(SystemCliInteraction))
}

pub fn run_args_with_services_and_interaction(
    args: &[String],
    services: AppServices,
    interaction: Arc<dyn CliInteraction>,
) -> CliRunOutcome {
    if let Some(result) = super::early_outcome(args) {
        return result;
    }
    let parsed = match super::parse_args(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            return outcome(EXIT_ERROR, "", format!("{}\n", error.message));
        }
    };
    run_parsed_with_interaction(parsed, services, interaction)
}

impl CliRuntime {
    fn required_string(&self, dest: &str, label: &str) -> Result<String, AppError> {
        self.string(dest)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, format!("缺少 {label}")))
    }

    fn optional_path_token(
        &self,
        dest: &str,
        scope: PathScope,
        mode: PathGrantMode,
    ) -> Result<Option<PathGrantToken>, AppError> {
        match self.string(dest) {
            Some(raw) if !raw.trim().is_empty() => Ok(Some(self.issue_token(raw, scope, mode)?)),
            _ => Ok(None),
        }
    }

    fn endpoint_input_from_args(&self, key: &str) -> Result<EndpointInput, AppError> {
        let transport = self
            .string("endpoint_transport")
            .unwrap_or("streamable-http")
            .to_string();
        let name = self
            .string("endpoint_name")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(key)
            .to_string();
        let required_yaml = self
            .string("endpoint_required_yaml")
            .map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Ok(None);
                }
                let parsed: Value = serde_json::from_str(trimmed).map_err(|error| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        format!("--endpoint-required-yaml 解析失败（需 JSON 对象）: {error}"),
                    )
                })?;
                if !parsed.is_object() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "--endpoint-required-yaml 必须是 {group: [tool...]} JSON 对象",
                    ));
                }
                Ok(Some(trimmed.to_string()))
            })
            .transpose()?
            .flatten();
        Ok(EndpointInput {
            args: self.strings("endpoint_arg"),
            auth_env: self.string("endpoint_auth_env").map(str::to_string),
            auth_file: self.optional_path_token(
                "endpoint_auth_file",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            )?,
            auth_keychain: self.string("endpoint_auth_keychain").map(str::to_string),
            auth_keychain_account: self
                .string("endpoint_auth_keychain_account")
                .map(str::to_string),
            auth_mode: self.string("endpoint_auth_mode").map(str::to_string),
            auth_token: self.string("endpoint_auth_token").map(str::to_string),
            command: self.string("endpoint_command").map(str::to_string),
            key: key.to_string(),
            legacy_names: Vec::new(),
            mcp_attach: Vec::new(),
            name,
            required_yaml,
            transport,
            url: self.string("endpoint_url").map(str::to_string),
        })
    }

    fn endpoint_patch_from_args(&self) -> Result<EndpointPatch, AppError> {
        let auth_file = self.optional_path_token(
            "endpoint_auth_file",
            PathScope::UserSelectedRoot,
            PathGrantMode::File,
        )?;
        Ok(EndpointPatch {
            args: self
                .dest_explicit("endpoint_arg")
                .then(|| self.strings("endpoint_arg")),
            auth_env: self
                .dest_explicit("endpoint_auth_env")
                .then(|| self.string("endpoint_auth_env").map(str::to_string))
                .flatten(),
            auth_file,
            auth_keychain: self
                .dest_explicit("endpoint_auth_keychain")
                .then(|| self.string("endpoint_auth_keychain").map(str::to_string))
                .flatten(),
            auth_keychain_account: self
                .dest_explicit("endpoint_auth_keychain_account")
                .then(|| {
                    self.string("endpoint_auth_keychain_account")
                        .map(str::to_string)
                })
                .flatten(),
            auth_mode: self
                .dest_explicit("endpoint_auth_mode")
                .then(|| self.string("endpoint_auth_mode").map(str::to_string))
                .flatten(),
            auth_token: self
                .dest_explicit("endpoint_auth_token")
                .then(|| self.string("endpoint_auth_token").map(str::to_string))
                .flatten(),
            command: self
                .dest_explicit("set_command")
                .then(|| self.string("set_command").map(str::to_string))
                .flatten()
                .or_else(|| {
                    self.dest_explicit("endpoint_command")
                        .then(|| self.string("endpoint_command").map(str::to_string))
                        .flatten()
                }),
            mcp_attach: None,
            name: self
                .dest_explicit("set_name")
                .then(|| self.string("set_name").map(str::to_string))
                .flatten()
                .or_else(|| {
                    self.dest_explicit("endpoint_name")
                        .then(|| self.string("endpoint_name").map(str::to_string))
                        .flatten()
                }),
            required_yaml: self
                .dest_explicit("endpoint_required_yaml")
                .then(|| self.string("endpoint_required_yaml").map(str::to_string))
                .flatten(),
            transport: self
                .dest_explicit("endpoint_transport")
                .then(|| self.string("endpoint_transport").map(str::to_string))
                .flatten(),
            url: self
                .dest_explicit("set_url")
                .then(|| self.string("set_url").map(str::to_string))
                .flatten()
                .or_else(|| {
                    self.dest_explicit("endpoint_url")
                        .then(|| self.string("endpoint_url").map(str::to_string))
                        .flatten()
                }),
        })
    }

    fn handle_git_sources_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-git-sources") {
            let services = self.services.clone();
            return match tauri_block_on(async move { services.list_git_sources().await }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(raw) = self.string("add_git_source").map(str::to_string) {
            let issued =
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::Directory)
                {
                    Ok(token) => token,
                    Err(error) => return self.fail_error(&error, false),
                };
            let request = AddGitSourceRequest {
                dry_run: self.dry_run,
                label: self.string("git_source_label").map(str::to_string),
                path: issued,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.add_git_source(&request).await }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(raw) = self.string("remove_git_source").map(str::to_string) {
            let request = RemoveGitSourceRequest {
                dry_run: self.dry_run,
                id: raw,
            };
            return self.receipt_outcome(
                self.services.remove_git_source(&request),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(raw) = self.string("clone_git_source").map(str::to_string) {
            let target = match self.optional_path_token(
                "git_source_target",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(token) => token,
                Err(error) => return self.fail_error(&error, false),
            };
            let request = CloneGitSourceRequest {
                branch: self.string("git_branch").map(str::to_string),
                dry_run: self.dry_run,
                target,
                url: raw,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.clone_git_source(&request).await }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--check-git-sources") {
            let request = CheckGitSourcesRequest {
                id: self.string("git_source_id").map(str::to_string),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.check_git_sources(&request).await }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--pull-git-sources") {
            let request = PullGitSourcesRequest {
                dry_run: self.dry_run,
                id: self.string("git_source_id").map(str::to_string),
                merge: self.flag("--git-merge"),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.pull_git_sources(&request).await }) {
                Ok(value) => self.success(&value, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--push-git-sources") {
            let request = PushGitSourcesRequest {
                dry_run: self.dry_run,
                id: self.string("git_source_id").map(str::to_string),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.push_git_sources(&request).await }) {
                Ok(value) => self.success(&value, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--git-discover") {
            let raw = match self.required_string("git_discover", "--git-discover 路径") {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let token =
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::Directory)
                {
                    Ok(token) => token,
                    Err(error) => return self.fail_error(&error, false),
                };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .discover_git_source(&DiscoverGitSourceRequest { path: token })
                    .await
            }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(id) = self.string("set_primary_git_source").map(str::to_string) {
            return self.receipt_outcome(
                self.services
                    .set_primary_git_source(&SetPrimaryGitSourceRequest {
                        dry_run: self.dry_run,
                        id,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--commit-git-sources") {
            let request = CommitGitSourcesRequest {
                dry_run: self.dry_run,
                message: self.string("git_commit_message").map(str::to_string),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.commit_git_sources(&request).await })
            {
                Ok(value) => self.success(&value, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--adopt-git-source") {
            let request = AdoptGitSourceRequest {
                dry_run: self.dry_run,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.adopt_git_source(&request).await }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no Git source action selected")
    }

    fn handle_endpoints_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-endpoints") {
            return self
                .value_outcome(self.services.list_endpoints(), FormatFamily::StructuredList);
        }
        if let Some(key) = self.string("add_endpoint").map(str::to_string) {
            let input = match self.endpoint_input_from_args(&key) {
                Ok(input) => input,
                Err(error) => return self.fail_error(&error, false),
            };
            return self.receipt_outcome(
                self.services.upsert_endpoint(&UpsertEndpointRequest {
                    dry_run: self.dry_run,
                    input,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(key) = self.string("remove_endpoint").map(str::to_string) {
            return self.receipt_outcome(
                self.services.remove_endpoint(&RemoveEndpointRequest {
                    dry_run: self.dry_run,
                    key,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(key) = self.string("update_endpoint").map(str::to_string) {
            let patch = match self.endpoint_patch_from_args() {
                Ok(patch) => patch,
                Err(error) => return self.fail_error(&error, false),
            };
            return self.receipt_outcome(
                self.services.update_endpoint(&UpdateEndpointRequest {
                    dry_run: self.dry_run,
                    key,
                    patch,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(key) = self.string("test_endpoint").map(str::to_string) {
            let request = match self.test_endpoint_request(key) {
                Ok(request) => request,
                Err(error) => return self.fail_error(&error, false),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .test_endpoint(&request, CancellationToken::new(), None)
                    .await
            }) {
                Ok(value) => {
                    let code = if value.state == "ok" {
                        EXIT_OK
                    } else {
                        EXIT_FINDINGS
                    };
                    self.success_with_code(&value, FormatFamily::StructuredList, code)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(key) = self.string("auth_secret_status").map(str::to_string) {
            let request = AuthStatusRequest {
                check_credential: self.flag("--check-credential"),
                key: (key != "all" && key != "*").then_some(key),
            };
            return self.value_outcome(
                self.services.get_auth_secret_status(&request),
                FormatFamily::StructuredList,
            );
        }
        if let Some(key) = self.string("set_auth_secret").map(str::to_string) {
            let mode = self
                .string("endpoint_auth_mode")
                .unwrap_or_default()
                .to_string();
            if !matches!(mode.as_str(), "keychain" | "file") {
                return self
                    .fail_message("--set-auth-secret 需要 --endpoint-auth-mode=keychain|file");
            }
            let token = self
                .string("endpoint_auth_token")
                .unwrap_or("")
                .trim()
                .to_string();
            if token.is_empty() {
                return self.fail_message("--set-auth-secret 需要非空的 --endpoint-auth-token");
            }
            let auth_file = match self.optional_path_token(
                "endpoint_auth_file",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            ) {
                Ok(token) => token,
                Err(error) => return self.fail_error(&error, false),
            };
            let request = SetEndpointSecretRequest {
                auth_file,
                dry_run: self.dry_run,
                key,
                keychain_account: self
                    .string("endpoint_auth_keychain_account")
                    .map(str::to_string),
                keychain_service: self.string("endpoint_auth_keychain").map(str::to_string),
                mode,
                token,
            };
            return self.receipt_outcome(
                self.services.set_endpoint_auth_secret(&request),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(raw) = self.string("attach_endpoints").map(str::to_string) {
            let client = match self.client() {
                Some(client) => client,
                None => return self.fail_message("--attach-endpoints 需要 --client"),
            };
            let endpoint_keys = parse_csv(Some(&raw));
            return match self.services.attach_endpoints(&AttachRequest {
                client,
                dry_run: self.dry_run,
                endpoint_keys,
            }) {
                Ok(value) => self.success(&value, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no endpoint action selected")
    }

    fn test_endpoint_request(&self, key: String) -> Result<TestEndpointRequest, AppError> {
        let auth_file = self.optional_path_token(
            "endpoint_auth_file",
            PathScope::UserSelectedRoot,
            PathGrantMode::File,
        )?;
        Ok(TestEndpointRequest {
            args: self.strings("endpoint_arg"),
            auth_env: self.string("endpoint_auth_env").map(str::to_string),
            auth_file,
            auth_keychain: self.string("endpoint_auth_keychain").map(str::to_string),
            auth_keychain_account: self
                .string("endpoint_auth_keychain_account")
                .map(str::to_string),
            auth_mode: self.string("endpoint_auth_mode").map(str::to_string),
            command: self.string("endpoint_command").map(str::to_string),
            key,
            token: self.string("endpoint_auth_token").map(str::to_string),
            transport: self.string("endpoint_transport").map(str::to_string),
            url: self.string("endpoint_url").map(str::to_string),
        })
    }

    fn handle_rules_tool_paths_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-rules") {
            return self.value_outcome(self.services.list_rules(), FormatFamily::StructuredList);
        }
        if let Some(client) = self.string("read_rules").map(str::to_string) {
            let request = ReadRulesRequest {
                client,
                index: self
                    .parsed
                    .get_i64("rules_index")
                    .map(|value| value.max(0) as u32),
            };
            return self.value_outcome(
                self.services.read_rules(&request),
                FormatFamily::StructuredList,
            );
        }
        if let Some(client) = self.string("write_rules").map(str::to_string) {
            let source = if let Some(content) = self.string("rules_content") {
                RulesSource::Content(content.to_string())
            } else if let Some(raw) = self.string("rules_file") {
                match self.issue_token(raw, PathScope::UserSelectedRoot, PathGrantMode::File) {
                    Ok(token) => RulesSource::File(token),
                    Err(error) => return self.fail_error(&error, false),
                }
            } else {
                return self.fail_message("--write-rules 需要 --rules-file 或 --rules-content");
            };
            let request = WriteRulesRequest {
                client,
                dry_run: self.dry_run,
                index: self
                    .parsed
                    .get_i64("rules_index")
                    .map(|value| value.max(0) as u32),
                source,
            };
            return self.receipt_outcome(
                self.services.write_rules(&request),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--shared-rules-audit") {
            return self.value_outcome(
                self.services.audit_shared_rules(),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--shared-rules-get") {
            return self.value_outcome(
                self.services.get_shared_rules(),
                FormatFamily::StructuredList,
            );
        }
        if let Some(raw) = self.string("shared_rules_set").map(str::to_string) {
            let content = if let Some(path) = raw.strip_prefix('@') {
                match std::fs::read_to_string(expand_path_for_read(path)) {
                    Ok(text) => text,
                    Err(error) => return self.fail_message(format!("读取共享约束失败：{error}")),
                }
            } else {
                raw
            };
            return self.receipt_outcome(
                self.services.set_shared_rules(&SetSharedRulesRequest {
                    content,
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.dest_explicit("shared_rules_apply") || self.flag("--shared-rules-apply") {
            let clients = self.strings("shared_rules_apply");
            if clients.is_empty() {
                return self.receipt_outcome(
                    self.services.apply_shared_rules(&ApplySharedRulesRequest {
                        client: None,
                        dry_run: self.dry_run,
                    }),
                    FormatFamily::ActionWrite,
                );
            }
            let mut last = None;
            for client in clients {
                match self.services.apply_shared_rules(&ApplySharedRulesRequest {
                    client: Some(client),
                    dry_run: self.dry_run,
                }) {
                    Ok(receipt) => last = Some(receipt),
                    Err(error) => return self.fail_error(&error, false),
                }
            }
            return self.receipt_outcome(
                last.ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "no shared-rules target selected",
                    )
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(values) = self
            .parsed
            .get_many("shared_rules_toggle")
            .map(|v| v.to_vec())
        {
            if values.len() == 2 {
                let enabled = match parse_enabled(&values[1]) {
                    Ok(enabled) => enabled,
                    Err(error) => return self.fail_error(&error, false),
                };
                return self.receipt_outcome(
                    self.services
                        .toggle_shared_rules(&ToggleSharedRulesRequest {
                            client: values[0].clone(),
                            dry_run: self.dry_run,
                            enabled,
                        }),
                    FormatFamily::ActionWrite,
                );
            }
        }
        if self.flag("--list-tool-paths") {
            return self.value_outcome(
                self.services.list_tool_paths(),
                FormatFamily::StructuredList,
            );
        }
        if let Some(values) = self.parsed.get_many("set_tool_path").map(|v| v.to_vec()) {
            if values.len() == 3 {
                let (tool, field, value) = (&values[0], &values[1], &values[2]);
                let values: Vec<ToolPathValue> = if field == "commands" {
                    vec![ToolPathValue::Command(value.clone())]
                } else {
                    let mode = if matches!(field.as_str(), "app_bundles" | "skills_path") {
                        PathGrantMode::Directory
                    } else {
                        PathGrantMode::File
                    };
                    let mut parsed = Vec::new();
                    for raw in value
                        .split(',')
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                    {
                        match self.issue_token(raw, PathScope::UserSelectedRoot, mode) {
                            Ok(token) => parsed.push(ToolPathValue::Path(token)),
                            Err(error) => return self.fail_error(&error, false),
                        }
                    }
                    parsed
                };
                return self.receipt_outcome(
                    self.services.set_tool_path(&SetToolPathRequest {
                        client: tool.clone(),
                        dry_run: self.dry_run,
                        field: field.clone(),
                        values,
                    }),
                    FormatFamily::ActionWrite,
                );
            }
        }
        if let Some(values) = self.parsed.get_many("reset_tool_path").map(|v| v.to_vec()) {
            if let Some(tool) = values.first() {
                let field = values.get(1).cloned().unwrap_or_else(|| "all".to_string());
                return self.receipt_outcome(
                    self.services.reset_tool_path(&ResetToolPathRequest {
                        client: tool.clone(),
                        dry_run: self.dry_run,
                        field,
                    }),
                    FormatFamily::ActionWrite,
                );
            }
        }
        self.fail_message("no rules or tool-path action selected")
    }

    fn handle_mcp_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-mcp-inventory") {
            return self.value_outcome(
                self.services.get_mcp_inventory(),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--cleanup-config") {
            let client = self.client().unwrap_or_default();
            return self.receipt_outcome(
                self.services.cleanup_config(&CleanupConfigRequest {
                    client,
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(key) = self.string("remove_mcp_entry").map(str::to_string) {
            let client = match self.client() {
                Some(client) => client,
                None => return self.fail_message("--remove-mcp-entry 需要 --client"),
            };
            return self.receipt_outcome(
                self.services.remove_mcp_entry(&RemoveMcpEntryRequest {
                    client,
                    dry_run: self.dry_run,
                    force_high_risk: self.flag("--force-high-risk"),
                    key,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(mcp_class) = self.string("remove_mcp_class").map(str::to_string) {
            let client = match self.client() {
                Some(client) => client,
                None => return self.fail_message("--remove-mcp-class 需要 --client"),
            };
            return self.receipt_outcome(
                self.services.remove_mcp_class(&RemoveMcpClassRequest {
                    client,
                    dry_run: self.dry_run,
                    include_high_risk: self.flag("--include-high-risk"),
                    mcp_class,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--remove-legacy-mcp") {
            let client = match self.client() {
                Some(client) => client,
                None => return self.fail_message("--remove-legacy-mcp 需要 --client"),
            };
            return self.receipt_outcome(
                self.services.remove_legacy_mcp(&RemoveLegacyMcpRequest {
                    client,
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--fix-mcp") || self.flag("--fix-ai-memory") {
            return self.receipt_outcome(
                self.services.fix_mcp(&FixRequest {
                    client: self.client(),
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--mcp") || self.flag("--probe-mcp") || self.flag("--setup-all") {
            if self.flag("--setup-all") && self.dry_run {
                let plan = json!({
                    "action": "setup_all",
                    "dry_run": true,
                    "status": "dry-run",
                    "steps": [
                        "discover_clients",
                        "fix_skill_links",
                        "fix_mcp",
                        "audit",
                        "probe_endpoints"
                    ]
                });
                return self.success(&plan, FormatFamily::ActionWrite);
            }
            if self.flag("--setup-all") && !self.dry_run {
                let _ = self
                    .services
                    .discover_clients(&DiscoverClientsRequest { dry_run: false });
                let _ = self.services.fix_skill_links(&FixSkillLinksRequest {
                    client: self.client(),
                    dry_run: false,
                });
                let _ = self.services.fix_mcp(&FixRequest {
                    client: self.client(),
                    dry_run: false,
                });
            }
            let audit = match self.services.run_audit(&RunAuditRequest {
                profile: self.profile(),
            }) {
                Ok(report) => report,
                Err(error) => return self.fail_error(&error, false),
            };
            let probe = if self.flag("--probe-mcp") || self.flag("--setup-all") {
                let services = self.services.clone();
                match tauri_block_on(async move {
                    services
                        .probe_endpoints(&ProbeRequest {
                            endpoint_keys: Vec::new(),
                            timeout_ms: None,
                        })
                        .await
                }) {
                    Ok(summary) => Some(summary),
                    Err(error) => return self.fail_error(&error, false),
                }
            } else {
                None
            };
            let mut payload = match serde_json::to_value(&audit) {
                Ok(Value::Object(map)) => map,
                Ok(other) => {
                    let mut map = Map::new();
                    insert_into_object(&mut map, "audit", other);
                    map
                }
                Err(error) => return self.fail_message(error.to_string()),
            };
            if let Some(probe) = probe {
                payload.insert(
                    "probe".to_string(),
                    serde_json::to_value(probe).unwrap_or(Value::Null),
                );
            }
            let code = if audit.ok { EXIT_OK } else { EXIT_FINDINGS };
            return self.success_with_code(&Value::Object(payload), FormatFamily::Report, code);
        }
        self.fail_message("no MCP action selected")
    }

    fn handle_management_endpoint_status_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-profiles") {
            let config = match sms_config::load_config_for_paths(self.services.paths()) {
                Ok(config) => config,
                Err(error) => return self.fail_error(&error, false),
            };
            let mut names: Vec<String> = config
                .get("profiles")
                .and_then(Value::as_object)
                .map(|profiles| profiles.keys().cloned().collect())
                .unwrap_or_default();
            names.sort();
            let active = config
                .get("active_profile")
                .and_then(Value::as_str)
                .map(str::to_string);
            let payload = json!({
                "profiles": names,
                "active_profile": active,
                "count": names.len(),
            });
            return self.success(&payload, FormatFamily::StructuredList);
        }
        if self.flag("--management") {
            let request = self.snapshot_request();
            return match self.services.get_snapshot(&request) {
                Ok(snapshot) => {
                    let family = FormatFamily::Report;
                    self.success(&snapshot, family)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--endpoint-status") {
            let endpoint_keys = self.profile().map(|value| vec![value]).unwrap_or_default();
            let request = ProbeRequest {
                endpoint_keys,
                timeout_ms: None,
            };
            if self.dry_run {
                return self.success(
                    &json!({"dry_run": true, "action": "probe_endpoints", "request": request}),
                    FormatFamily::StructuredList,
                );
            }
            let services = self.services.clone();
            return match tauri_block_on(async move { services.probe_endpoints(&request).await }) {
                Ok(summary) => {
                    let code = if summary.summary.failed > 0 {
                        EXIT_FINDINGS
                    } else {
                        EXIT_OK
                    };
                    self.success_with_code(&summary, FormatFamily::StructuredList, code)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.handle_version()
    }

    fn handle_clients_skills_impl(&mut self) -> CliRunOutcome {
        if let Some(name) = self.string("add_client").map(str::to_string) {
            let app_bundles = match self.optional_csv_tokens(
                "client_app_bundle",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(values) => values,
                Err(error) => return self.fail_error(&error, false),
            };
            let config_paths = match self.optional_csv_tokens(
                "client_config_paths",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            ) {
                Ok(values) => values,
                Err(error) => return self.fail_error(&error, false),
            };
            let config_path = match self.optional_path_token(
                "client_config_path",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let skills_path = match self.optional_path_token(
                "client_skills_path",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let scan_dir = match self.optional_path_token(
                "scan_dir",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let commands: Vec<String> = self
                .string("commands")
                .map(|raw| parse_csv(Some(raw)))
                .filter(|items| !items.is_empty())
                .or_else(|| {
                    self.string("client_command")
                        .map(|value| vec![value.to_string()])
                })
                .unwrap_or_default();
            let request = AddClientRequest {
                app_bundles,
                client_type: self.string("client_type").map(str::to_string),
                commands,
                config_path,
                config_paths,
                dry_run: self.dry_run,
                mcp_attach: parse_csv(self.string("client_mcp_attach")),
                mcp_format: self.string("client_mcp_format").map(str::to_string),
                mcp_key_path: parse_csv(self.string("client_mcp_key_path")),
                name,
                scan_dir,
                skills_path,
            };
            return self.receipt_outcome(
                self.services.add_client(&request),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(name) = self.string("update_client").map(str::to_string) {
            let app_bundles = match self.optional_csv_tokens(
                "app_bundles",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(values) => self.dest_explicit("app_bundles").then_some(values),
                Err(error) => return self.fail_error(&error, false),
            };
            let config_paths = match self.optional_csv_tokens(
                "config_paths",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            ) {
                Ok(values) => self.dest_explicit("config_paths").then_some(values),
                Err(error) => return self.fail_error(&error, false),
            };
            let mcp_config_path = match self.optional_path_token(
                "mcp_config_path",
                PathScope::UserSelectedRoot,
                PathGrantMode::File,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let skills_path = match self.optional_path_token(
                "skills_path",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let scan_dir = match self.optional_path_token(
                "scan_dir",
                PathScope::UserSelectedRoot,
                PathGrantMode::Directory,
            ) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            let request = UpdateClientRequest {
                app_bundles,
                commands: self
                    .dest_explicit("commands")
                    .then(|| parse_csv(self.string("commands"))),
                config_paths,
                dry_run: self.dry_run,
                mcp_config_path,
                name,
                scan_dir,
                skills_path,
            };
            return self.receipt_outcome(
                self.services.update_client(&request),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--add-defaults") {
            return match sms_config::bootstrap::seed_default_clients(
                self.services.paths(),
                self.dry_run,
            ) {
                Ok(result) => self.success(&result, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(name) = self.string("remove_client").map(str::to_string) {
            return self.receipt_outcome(
                self.services.remove_client(&RemoveClientRequest {
                    dry_run: self.dry_run,
                    name,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(raw) = self.string("set_unified_dir").map(str::to_string) {
            let token =
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::Directory)
                {
                    Ok(token) => token,
                    Err(error) => return self.fail_error(&error, false),
                };
            return self.receipt_outcome(
                self.services.set_unified_dir(&SetUnifiedDirRequest {
                    dry_run: self.dry_run,
                    path: token,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("backup_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.backup_skill(&BackupSkillRequest {
                    dry_run: self.dry_run,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("export_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.export_skill(&ExportSkillRequest {
                    destination: None,
                    dry_run: self.dry_run,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("rename_skill").map(str::to_string) {
            if self.string("new_name").is_none() && self.string("new_description").is_none() {
                return self.fail_message("--rename-skill 需要 --new-name 或 --new-description");
            }
            return self.receipt_outcome(
                self.services.rename_skill(&RenameSkillRequest {
                    dry_run: self.dry_run,
                    new_description: self.string("new_description").map(str::to_string),
                    new_name: self.string("new_name").map(str::to_string),
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("delete_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.delete_skill(&DeleteSkillRequest {
                    dry_run: self.dry_run,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("uninstall_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.uninstall_skill(&UninstallSkillRequest {
                    dry_run: self.dry_run,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--prune-skill-lock") {
            return match self.services.prune_skill_lock(&PruneSkillLockRequest {
                dry_run: self.dry_run,
            }) {
                Ok(result) => self.success(&result, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--merge-skills") {
            let fold_raw = self
                .string("merge_fold")
                .unwrap_or_default()
                .trim()
                .to_string();
            let fold = if fold_raw == "all" {
                vec!["all".to_string()]
            } else {
                parse_csv(Some(&fold_raw))
            };
            return self.receipt_outcome(
                self.services.merge_skills(&MergeSkillsRequest {
                    dry_run: self.dry_run,
                    fold,
                    keep: parse_csv(self.string("merge_keep")),
                }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no client or skill action selected")
    }

    fn optional_csv_tokens(
        &self,
        dest: &str,
        scope: PathScope,
        mode: PathGrantMode,
    ) -> Result<Vec<PathGrantToken>, AppError> {
        let Some(raw) = self.string(dest) else {
            return Ok(Vec::new());
        };
        let mut tokens = Vec::new();
        for part in parse_csv(Some(raw)) {
            tokens.push(self.issue_token(&part, scope, mode)?);
        }
        Ok(tokens)
    }

    fn handle_market_locale_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-languages") {
            return self
                .value_outcome(self.services.list_languages(), FormatFamily::StructuredList);
        }
        if let Some(code) = self.string("locale_bundle").map(str::to_string) {
            return self.value_outcome(
                self.services
                    .get_locale_bundle(&GetLocaleBundleRequest { code }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(code) = self.string("locale_template").map(str::to_string) {
            return self.value_outcome(
                self.services
                    .get_locale_template(&GetLocaleTemplateRequest { code }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(raw) = self.string("locale_import").map(str::to_string) {
            let Some(code) = self.string("locale_code").map(str::to_string) else {
                return self.fail_message("--locale-import 需要 --locale-code");
            };
            let path =
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::File) {
                    Ok(token) => token,
                    Err(error) => return self.fail_error(&error, false),
                };
            return self.receipt_outcome(
                self.services.import_locale(&ImportLocaleRequest {
                    code,
                    dry_run: self.dry_run,
                    overwrite: self.flag("--overwrite"),
                    path,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(code) = self.string("set_language").map(str::to_string) {
            return self.receipt_outcome(
                self.services.set_language(&SetLanguageRequest {
                    code,
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(mode) = self.string("mcp_market").map(str::to_string) {
            let request = McpMarketRequest {
                mode,
                query: self.string("market_query").map(str::to_string),
            };
            let services = self.services.clone();
            let dry_run = self.dry_run;
            return match tauri_block_on(async move {
                services
                    .get_mcp_market_with_dry_run(&request, dry_run)
                    .await
            }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(registry_name) = self.string("mcp_market_install").map(str::to_string) {
            if !self.dry_run && !self.flag("--yes") {
                return self.fail_message("--mcp-market-install 需要 --yes（或先使用 --dry-run）");
            }
            let request = McpMarketInstallRequest {
                dry_run: self.dry_run,
                registry_name,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.mcp_market_install(&request).await })
            {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(mode) = self.string("dsh_market").map(str::to_string) {
            let request = DshMarketRequest {
                category: self.string("market_agents").map(str::to_string),
                mode,
                query: self.string("market_query").map(str::to_string),
            };
            let services = self.services.clone();
            let dry_run = self.dry_run;
            return match tauri_block_on(async move {
                services
                    .get_dsh_market_with_dry_run(&request, CancellationToken::new(), dry_run)
                    .await
            }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(name) = self.string("dsh_plugin_install").map(str::to_string) {
            let Some(profile) = self.string("dsh_profile").map(str::to_string) else {
                return self.fail_message("--dsh-plugin-install 需要 --dsh-profile");
            };
            let request = InstallDshRequest {
                dry_run: self.dry_run,
                name,
                profile,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .install_dsh_plugin(&request, CancellationToken::new())
                    .await
            }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(name) = self.string("dsh_plugin_uninstall").map(str::to_string) {
            let Some(profile) = self.string("dsh_profile").map(str::to_string) else {
                return self.fail_message("--dsh-plugin-uninstall 需要 --dsh-profile");
            };
            let request = UninstallDshRequest {
                dry_run: self.dry_run,
                name,
                profile,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .uninstall_dsh_plugin(&request, CancellationToken::new())
                    .await
            }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no market or locale action selected")
    }

    fn ai_inventory_from_flag(&self) -> Result<Option<AdvisorInventory>, AppError> {
        let Some(raw) = self.string("ai_inv_json") else {
            return Ok(None);
        };
        serde_json::from_str(raw).map(Some).map_err(|error| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("--ai-inv-json 解析失败：{error}"),
            )
        })
    }

    fn handle_ai_diagnose_impl(&mut self) -> CliRunOutcome {
        if self.flag("--diagnose") {
            let report = self
                .services
                .run_diagnostics(&DiagnosticsRequest { layers: Vec::new() });
            let code = if report.verdict == "fail" {
                EXIT_FINDINGS
            } else {
                EXIT_OK
            };
            return self.success_with_code(&report, FormatFamily::Report, code);
        }
        if self.flag("--ai-status") {
            return self.value_outcome(self.services.get_ai_status(), FormatFamily::StructuredList);
        }
        if self.dest_explicit("ai_set")
            || self.dest_explicit("ai_base_url")
            || self.dest_explicit("ai_api_key")
            || self.dest_explicit("ai_model")
            || self.flag("--ai-enable")
            || self.flag("--ai-disable")
        {
            let mut patch = AiConfigPatch {
                api_key: None,
                base_url: None,
                enabled: None,
                model: None,
            };
            if let Some(raw) = self.string("ai_set") {
                let value: Value = match serde_json::from_str(raw) {
                    Ok(value) => value,
                    Err(error) => {
                        return self.fail_message(format!("--ai-set JSON 解析失败：{error}"))
                    }
                };
                let Some(object) = value.as_object() else {
                    return self.fail_message("--ai-set 必须是 JSON 对象");
                };
                if let Some(value) = object.get("enabled").and_then(Value::as_bool) {
                    patch.enabled = Some(value);
                }
                if let Some(value) = object.get("base_url").and_then(Value::as_str) {
                    patch.base_url = Some(value.to_string());
                }
                if let Some(value) = object.get("api_key").and_then(Value::as_str) {
                    patch.api_key = Some(value.to_string());
                }
                if let Some(value) = object.get("model").and_then(Value::as_str) {
                    patch.model = Some(value.to_string());
                }
            }
            if let Some(value) = self.string("ai_base_url") {
                patch.base_url = Some(value.to_string());
            }
            if let Some(value) = self.string("ai_api_key") {
                patch.api_key = Some(value.to_string());
            }
            if let Some(value) = self.string("ai_model") {
                patch.model = Some(value.to_string());
            }
            if self.flag("--ai-enable") {
                patch.enabled = Some(true);
            }
            if self.flag("--ai-disable") {
                patch.enabled = Some(false);
            }
            return self.value_outcome(
                self.services.set_ai_config(&SetAiConfigRequest {
                    dry_run: self.dry_run,
                    patch,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--ai-tools") && !self.flag("--ai-feedback") {
            return self.success(&self.services.get_ai_tools(), FormatFamily::StructuredList);
        }
        if self.flag("--ai-inventory") {
            let services = self.services.clone();
            return match tauri_block_on(async move { services.get_ai_inventory().await }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--ai-prefs") {
            return self.value_outcome(self.services.get_ai_prefs(), FormatFamily::StructuredList);
        }
        if self.flag("--ai-prefs-reset") {
            return self.receipt_outcome(
                self.services.reset_ai_prefs(&ResetAiPrefsRequest {
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--ai-history-clear") {
            return self.receipt_outcome(
                self.services.clear_ai_history(&ClearAiHistoryRequest {
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--ai-images") && !self.flag("--ai-feedback") {
            return self
                .value_outcome(self.services.list_ai_images(), FormatFamily::StructuredList);
        }
        if let Some(pair) = self.parsed.get_many("ai_turn_extra").map(|v| v.to_vec()) {
            if pair.len() == 2 {
                let value: Value = serde_json::from_str(&pair[1])
                    .unwrap_or_else(|_| Value::String(pair[1].clone()));
                return self.receipt_outcome(
                    self.services.add_ai_turn_extra(&AiTurnExtraRequest {
                        dry_run: self.dry_run,
                        key: pair[0].clone(),
                        value,
                    }),
                    FormatFamily::ActionWrite,
                );
            }
        }
        if let Some(vote) = self.string("ai_vote").map(str::to_string) {
            return self.receipt_outcome(
                self.services.ai_vote(&AiVoteRequest {
                    dry_run: self.dry_run,
                    vote,
                }),
                FormatFamily::ActionWrite,
            );
        }
        let remote_request = match self.build_ai_remote_command() {
            Ok(request) => request,
            Err(error) => return self.fail_error(&error, false),
        };
        if let Some(request) = remote_request {
            return self.execute_ai_remote(request);
        }
        self.fail_message("no AI action selected")
    }

    fn execute_ai_remote(&mut self, request: AiRemoteRequest) -> CliRunOutcome {
        let uses_stream = matches!(
            request,
            AiRemoteRequest::Advise(_)
                | AiRemoteRequest::Organize(_)
                | AiRemoteRequest::Feedback(_)
        );
        let services = self.services.clone();
        let result = tauri_block_on(async move {
            match request {
                AiRemoteRequest::Advise(req) => services.ai_advise(req).await,
                AiRemoteRequest::Organize(req) => services.ai_organize(req).await,
                AiRemoteRequest::Feedback(req) => services.ai_feedback(req).await,
                AiRemoteRequest::ListModels(req) => services.list_ai_models(req).await,
                AiRemoteRequest::Test(req) => services.test_ai_connection(req).await,
                AiRemoteRequest::ProbeModel(req) => services.probe_ai_model(req).await,
                AiRemoteRequest::ModelSpec(req) => services.get_ai_model_spec(req).await,
            }
        });
        let outcome_value = match result {
            Ok(value) => value,
            Err(error) => return self.fail_error(&error, false),
        };
        if self.dry_run {
            return self.success(&outcome_value, FormatFamily::ActionWrite);
        }
        if outcome_value.status == AiRemoteStatus::ConsentRequired {
            let Some(consent) = outcome_value.consent.as_ref() else {
                return self.fail_message("AI 外发确认缺少 consent");
            };
            let stdin_tty = self.interaction.stdin_is_tty();
            let stdout_tty = self.interaction.stdout_is_tty();
            let no_interactive = self.flag("--no-interactive");
            let yes = self.flag("--yes");
            let decision = decide_ai_cli(false, stdin_tty, stdout_tty, no_interactive, yes, None);
            if decision == AiCliDecision::ConsentRequired {
                let rendered = if self.format == OutputFormat::Json {
                    serde_json::to_string_pretty(&outcome_value).unwrap_or_default()
                } else {
                    render_ai_consent_prompt(consent)
                };
                return outcome(
                    EXIT_ERROR,
                    if rendered.ends_with('\n') {
                        rendered
                    } else {
                        rendered + "\n"
                    },
                    "",
                );
            }
            let prompt = render_ai_consent_prompt(consent);
            let response = match self.interaction.prompt(&prompt) {
                Ok(response) => response,
                Err(error) => return self.fail_error(&error, false),
            };
            let decision = decide_ai_cli(
                false,
                stdin_tty,
                stdout_tty,
                no_interactive,
                yes,
                response.as_deref(),
            );
            match decision {
                AiCliDecision::Confirmed => {
                    let confirm = ConfirmAiEgressRequest {
                        consent_id: consent.consent_id.clone(),
                        dry_run: false,
                    };
                    let services = self.services.clone();
                    let outcome =
                        tauri_block_on(async move { services.confirm_ai_egress(confirm).await });
                    return match outcome {
                        Ok(final_outcome) => {
                            if uses_stream {
                                let text = ai_outcome_text(&final_outcome);
                                let _ = self.finish_ai_stream(&text);
                            }
                            self.success(&final_outcome, FormatFamily::ActionWrite)
                        }
                        Err(error) => self.fail_error(&error, true),
                    };
                }
                AiCliDecision::Cancelled | AiCliDecision::ConsentRequired => {
                    let cancelled = json!({
                        "status": "cancelled",
                        "reason": "用户未确认外发",
                    });
                    return self.success_with_code(
                        &cancelled,
                        FormatFamily::ActionWrite,
                        EXIT_ERROR,
                    );
                }
                AiCliDecision::DryRun => {
                    return self.success(&outcome_value, FormatFamily::ActionWrite);
                }
            }
        }
        if uses_stream {
            let text = ai_outcome_text(&outcome_value);
            if let Err(error) = self.finish_ai_stream(&text) {
                return self.fail_error(&error, false);
            }
        }
        let code = match outcome_value.status {
            AiRemoteStatus::Completed | AiRemoteStatus::Running => EXIT_OK,
            AiRemoteStatus::Cancelled | AiRemoteStatus::Expired | AiRemoteStatus::Failed => {
                EXIT_ERROR
            }
            AiRemoteStatus::ConsentRequired => EXIT_ERROR,
        };
        self.success_with_code(&outcome_value, FormatFamily::ActionWrite, code)
    }

    fn build_ai_remote_command(&self) -> Result<Option<AiRemoteRequest>, AppError> {
        let inventory = self.ai_inventory_from_flag()?;
        let session_id = Some(AI_DEFAULT_SESSION.to_string());
        if self.flag("--ai-models") {
            return Ok(Some(AiRemoteRequest::ListModels(GetAiModelsRequest {
                consent_id: None,
                dry_run: self.dry_run,
                refresh: true,
                session_id,
            })));
        }
        if self.flag("--ai-test") {
            return Ok(Some(AiRemoteRequest::Test(AiTestRequest {
                consent_id: None,
                dry_run: self.dry_run,
                session_id,
            })));
        }
        if let Some(message) = self.string("ai_feedback").map(str::to_string) {
            let images = self
                .string("ai_images")
                .map(|raw| {
                    serde_json::from_str::<Vec<String>>(raw)
                        .unwrap_or_else(|_| vec![raw.to_string()])
                })
                .unwrap_or_default();
            return Ok(Some(AiRemoteRequest::Feedback(AiFeedbackRequest {
                allow_tools: self.flag("--ai-tools"),
                consent_id: None,
                dry_run: self.dry_run,
                images,
                inventory,
                message,
                session_id,
            })));
        }
        if self.flag("--ai-advise") {
            return Ok(Some(AiRemoteRequest::Advise(AiRunRequest {
                consent_id: None,
                dry_run: self.dry_run,
                inventory,
                kind: AiRunKind::Advise,
                prompt: None,
                session_id,
                turn_extras: BTreeMap::new(),
            })));
        }
        if self.flag("--ai-organize") {
            return Ok(Some(AiRemoteRequest::Organize(AiRunRequest {
                consent_id: None,
                dry_run: self.dry_run,
                inventory,
                kind: AiRunKind::Organize,
                prompt: None,
                session_id,
                turn_extras: BTreeMap::new(),
            })));
        }
        if self.flag("--ai-model-spec") {
            return Ok(Some(AiRemoteRequest::ModelSpec(GetAiModelSpecRequest {
                consent_id: None,
                dry_run: self.dry_run,
                model: self
                    .string("ai_spec_for")
                    .or_else(|| self.string("ai_model"))
                    .map(str::to_string),
                refresh: true,
                session_id,
            })));
        }
        if self.flag("--ai-probe-model") {
            return Ok(Some(AiRemoteRequest::ProbeModel(AiModelProbeRequest {
                consent_id: None,
                dry_run: self.dry_run,
                model: self
                    .string("ai_spec_for")
                    .or_else(|| self.string("ai_model"))
                    .map(str::to_string),
                session_id,
            })));
        }
        Ok(None)
    }
}

enum AiRemoteRequest {
    Advise(AiRunRequest),
    Organize(AiRunRequest),
    Feedback(AiFeedbackRequest),
    ListModels(GetAiModelsRequest),
    Test(AiTestRequest),
    ProbeModel(AiModelProbeRequest),
    ModelSpec(GetAiModelSpecRequest),
}

fn ai_outcome_text(outcome: &AiRemoteOutcome) -> String {
    match outcome.result.as_ref() {
        Some(AiRemoteResult::Advise(value)) => {
            value.text.clone().unwrap_or_else(|| value.summary.clone())
        }
        Some(AiRemoteResult::Organize(value)) => {
            value.text.clone().unwrap_or_else(|| value.summary.clone())
        }
        Some(AiRemoteResult::Feedback(value)) => value.reply.clone(),
        _ => String::new(),
    }
}

impl CliRuntime {
    fn handle_dsh_click_impl(&mut self) -> CliRunOutcome {
        if let Some(name) = self
            .string("dsh_profile_delete_preview")
            .map(str::to_string)
        {
            return self.value_outcome(
                self.services
                    .preview_delete_dsh_profile(&ProfileRequest { name }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(name) = self.string("dsh_profile_delete").map(str::to_string) {
            let confirm_name = self.string("confirm_name").unwrap_or_default().to_string();
            return self.receipt_outcome(
                self.services.delete_dsh_profile(&DeleteProfileRequest {
                    confirm_name,
                    dry_run: self.dry_run,
                    name,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--click-log-summary") {
            return self.value_outcome(
                self.services.get_click_log_summary(),
                FormatFamily::StructuredList,
            );
        }
        if let Some(raw) = self.string("click_log").map(str::to_string) {
            let events: Vec<ClickEvent> = match serde_json::from_str(&raw) {
                Ok(events) => events,
                Err(error) => {
                    return self.fail_message(format!("--click-log JSON 解析失败：{error}"))
                }
            };
            return self.value_outcome(
                self.services
                    .record_click_events(&RecordClickEventsRequest {
                        dry_run: self.dry_run,
                        events,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no DSH or click-log action selected")
    }

    fn handle_market_commands_impl(&mut self) -> CliRunOutcome {
        if self.flag("--skill-provenance") {
            return self.value_outcome(
                self.services.get_skill_provenance(),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--market-featured") {
            let services = self.services.clone();
            let dry_run = self.dry_run;
            return match tauri_block_on(async move {
                services.get_market_featured_with_dry_run(dry_run).await
            }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(mode) = self.string("market").map(str::to_string) {
            return match mode.as_str() {
                "sources" => self.value_outcome(
                    self.services.get_skill_market_sources(),
                    FormatFamily::StructuredList,
                ),
                "list" => self.value_outcome(
                    self.services.get_skill_market_installed(),
                    FormatFamily::StructuredList,
                ),
                "search" => {
                    let Some(query) = self.string("market_query").map(str::to_string) else {
                        return self.fail_message("--market search 需要 --market-query <词>");
                    };
                    let request = SearchSkillMarketRequest {
                        owner: self.string("market_owner").map(str::to_string),
                        query,
                    };
                    let services = self.services.clone();
                    match tauri_block_on(async move {
                        services
                            .search_skill_market(&request, CancellationToken::new())
                            .await
                    }) {
                        Ok(value) => self.success(&value, FormatFamily::StructuredList),
                        Err(error) => self.fail_error(&error, false),
                    }
                }
                "check" => {
                    let request = CheckMarketUpdatesRequest {
                        force: self.flag("--force"),
                    };
                    let services = self.services.clone();
                    let dry_run = self.dry_run;
                    match tauri_block_on(async move {
                        services
                            .check_market_updates_with_dry_run(
                                &request,
                                CancellationToken::new(),
                                dry_run,
                            )
                            .await
                    }) {
                        Ok(value) => self.success(&value, FormatFamily::StructuredList),
                        Err(error) => self.fail_error(&error, false),
                    }
                }
                other => self.fail_message(format!("未知的 --market 子命令: {other}")),
            };
        }
        if let Some(source) = self.string("market_preview").map(str::to_string) {
            let request = PreviewMarketInstallRequest { source };
            let services = self.services.clone();
            let dry_run = self.dry_run;
            return match tauri_block_on(async move {
                services
                    .preview_market_install_with_dry_run(
                        &request,
                        CancellationToken::new(),
                        dry_run,
                    )
                    .await
            }) {
                Ok(value) => self.success(&value, FormatFamily::StructuredList),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(source) = self.string("market_install").map(str::to_string) {
            if !self.dry_run && !self.flag("--yes") {
                return self.fail_message("--market-install 需要 --yes（或先使用 --dry-run）");
            }
            let skills = parse_csv(self.string("market_skills"));
            let request = InstallMarketSkillRequest {
                dry_run: self.dry_run,
                skills,
                source,
                yes: self.flag("--yes"),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .install_market_skill(&request, CancellationToken::new())
                    .await
            }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(raw) = self.string("market_upgrade").map(str::to_string) {
            if !self.dry_run && !self.flag("--yes") {
                return self.fail_message("--market-upgrade 需要 --yes（或先使用 --dry-run）");
            }
            let names = parse_csv(Some(&raw));
            let request = UpgradeMarketSkillRequest {
                dry_run: self.dry_run,
                names,
                yes: self.flag("--yes"),
            };
            let services = self.services.clone();
            return match tauri_block_on(async move {
                services
                    .upgrade_market_skill(&request, CancellationToken::new())
                    .await
            }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no market action selected")
    }

    fn handle_skill_backups_impl(&mut self) -> CliRunOutcome {
        if let Some(skill) = self.string("list_skill_backups").map(str::to_string) {
            return self.value_outcome(
                self.services
                    .list_skill_backups(&ListSkillBackupsRequest { skill }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(skill) = self.string("skill_rollback").map(str::to_string) {
            if !self.dry_run && !self.flag("--yes") {
                return self.fail_message("--skill-rollback 需要 --yes（或先使用 --dry-run）");
            }
            return self.receipt_outcome(
                self.services.rollback_skill(&RollbackSkillRequest {
                    backup_id: self.string("rollback_to").map(str::to_string),
                    dry_run: self.dry_run,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--prune-skill-backups") {
            let keep = self.parsed.get_i64("keep").map(|value| value.max(0) as u32);
            return match self
                .services
                .prune_skill_backups(&PruneSkillBackupsRequest {
                    dry_run: self.dry_run,
                    keep,
                    skill: None,
                }) {
                Ok(value) => self.success(&value, FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--skill-backup-stats") {
            return self.value_outcome(
                self.services.get_skill_backup_stats(),
                FormatFamily::StructuredList,
            );
        }
        self.fail_message("no skill backup action selected")
    }

    fn handle_webdav_impl(&mut self) -> CliRunOutcome {
        if let Some(url) = self.string("set_webdav_url").map(str::to_string) {
            return self.value_outcome(
                self.services.set_webdav_url(&SetWebdavUrlRequest {
                    dry_run: self.dry_run,
                    url,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(credential) = self.string("set_webdav_credential").map(str::to_string) {
            return self.value_outcome(
                self.services
                    .set_webdav_credential(&SetWebdavCredentialRequest {
                        credential,
                        dry_run: self.dry_run,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--webdav-status") {
            return self.value_outcome(
                self.services.get_webdav_status(),
                FormatFamily::StructuredList,
            );
        }
        let direction = if self.flag("--sync-webdav-push") {
            Some(SyncDirection::Push)
        } else if self.flag("--sync-webdav-pull") {
            Some(SyncDirection::Pull)
        } else {
            None
        };
        if let Some(direction) = direction {
            let request = SyncWebdavRequest {
                direction,
                dry_run: self.dry_run,
            };
            let services = self.services.clone();
            return match tauri_block_on(async move { services.sync_webdav(&request).await }) {
                Ok(receipt) => self.receipt_outcome(Ok(receipt), FormatFamily::ActionWrite),
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no WebDAV action selected")
    }

    fn handle_skill_usage_dsh_merge_impl(&mut self) -> CliRunOutcome {
        if self.flag("--skill-insight") {
            return self.value_outcome(
                self.services.get_skill_insight(&SkillInsightRequest {
                    since: self.string("usage_since").map(str::to_string),
                }),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--dsh-plugins") {
            return self.value_outcome(
                self.services.get_dsh_plugins(&DshListRequest {
                    profile: self.string("dsh_profile").map(str::to_string),
                }),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--skill-usage") {
            return self.value_outcome(
                self.services.get_skill_usage(&SkillUsageRequest {
                    filter: None,
                    since: self.string("usage_since").map(str::to_string),
                }),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--merge-advice") {
            return self.value_outcome(
                self.services.get_merge_advice(),
                FormatFamily::StructuredList,
            );
        }
        self.fail_message("no usage, DSH or merge-advice action selected")
    }

    fn list_profile_names(&self) -> Result<(Value, Vec<String>), AppError> {
        let config = sms_config::load_config_for_paths(self.services.paths())?;
        let mut names: Vec<String> = config
            .get("profiles")
            .and_then(Value::as_object)
            .map(|profiles| profiles.keys().cloned().collect())
            .unwrap_or_default();
        names.sort();
        Ok((config, names))
    }

    fn handle_all_profiles_impl(&mut self) -> CliRunOutcome {
        let (config, names) = match self.list_profile_names() {
            Ok(value) => value,
            Err(error) => return self.fail_error(&error, false),
        };
        let mut results = Vec::new();
        let mut all_ok = true;
        for name in names {
            match self.services.get_snapshot(&GetSnapshotRequest {
                only: parse_csv(self.string("only")),
                profile: Some(name.clone()),
            }) {
                Ok(snapshot) => {
                    results.push(json!({"profile": name, "snapshot": snapshot}));
                }
                Err(error) => {
                    all_ok = false;
                    results.push(json!({"profile": name, "error": error}));
                }
            }
        }
        let payload = json!({
            "active_profile": config.get("active_profile").cloned().unwrap_or(Value::Null),
            "results": results,
            "count": results.len(),
        });
        let code = if all_ok { EXIT_OK } else { EXIT_FINDINGS };
        self.success_with_code(&payload, FormatFamily::Report, code)
    }

    fn handle_fix_skills_preview_impl(&mut self) -> CliRunOutcome {
        self.value_outcome(
            self.services
                .preview_fix_skill_links(&PreviewFixSkillLinksRequest {
                    client: self.client(),
                    dry_run: self.dry_run,
                }),
            FormatFamily::StructuredList,
        )
    }

    fn handle_ignored_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-ignored") {
            return self.value_outcome(self.services.list_ignored(), FormatFamily::StructuredList);
        }
        if let Some(fingerprint) = self.string("ignore_change").map(str::to_string) {
            return self.receipt_outcome(
                self.services.ignore_change(&IgnoreChangeRequest {
                    dry_run: self.dry_run,
                    fingerprint,
                    ignore: true,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(fingerprint) = self.string("unignore_change").map(str::to_string) {
            return self.receipt_outcome(
                self.services.unignore_change(&IgnoreChangeRequest {
                    dry_run: self.dry_run,
                    fingerprint,
                    ignore: false,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--prune-ignored") {
            return self.receipt_outcome(
                self.services.prune_ignored(&PruneIgnoredRequest {
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no ignored-change action selected")
    }

    fn handle_settings_impl(&mut self) -> CliRunOutcome {
        if let Some(key) = self.string("get_setting").map(str::to_string) {
            return self.value_outcome(
                self.services.get_setting(&GetSettingRequest { key }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(raw) = self.string("set_setting").map(str::to_string) {
            let Some((key, value)) = raw.split_once('=') else {
                return self.fail_message("--set-setting 需要 KEY=VALUE");
            };
            let key = key.trim();
            let value = value.trim();
            if key == "language" {
                return self.receipt_outcome(
                    self.services.set_language(&SetLanguageRequest {
                        code: value.to_string(),
                        dry_run: self.dry_run,
                    }),
                    FormatFamily::ActionWrite,
                );
            }
            let parsed_value = match key {
                "patrol_enabled" => Value::Bool(parse_enabled(value).unwrap_or(false)),
                "patrol_interval_minutes" => {
                    let minutes = value.parse::<i64>().map_err(|_| {
                        AppError::new(
                            ErrorCode::InvalidArgument,
                            "patrol_interval_minutes 需要整数",
                        )
                    });
                    match minutes {
                        Ok(minutes) => Value::from(minutes.max(5)),
                        Err(error) => return self.fail_error(&error, false),
                    }
                }
                _ => {
                    serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string()))
                }
            };
            return self.receipt_outcome(
                self.services.set_setting(&SetSettingRequest {
                    dry_run: self.dry_run,
                    key: key.to_string(),
                    value: parsed_value,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(profile) = self.string("set_active_profile").map(str::to_string) {
            return self.receipt_outcome(
                self.services.set_active_profile(&SetActiveProfileRequest {
                    dry_run: self.dry_run,
                    profile,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(raw) = self.string("set_auto_discover").map(str::to_string) {
            let enabled = raw.split_once('=').map(|(_, value)| value).unwrap_or(&raw);
            let enabled = match parse_bool_value(Some(enabled), true) {
                Ok(value) => value,
                Err(error) => return self.fail_error(&error, false),
            };
            return self.receipt_outcome(
                self.services.set_auto_discover(&SetAutoDiscoverRequest {
                    dry_run: self.dry_run,
                    enabled,
                }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no settings action selected")
    }

    fn handle_config_io_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-config-backups") {
            let client = self.client().unwrap_or_default();
            return self.value_outcome(
                self.services
                    .list_config_backups(&ListConfigBackupsRequest { client }),
                FormatFamily::StructuredList,
            );
        }
        if let Some(raw) = self.string("restore_config_backup").map(str::to_string) {
            let client = match self.client() {
                Some(client) => client,
                None => return self.fail_message("--restore-config-backup 需要 --client"),
            };
            let token = match self.issue_token(&raw, PathScope::BackupDir, PathGrantMode::File) {
                Ok(token) => token,
                Err(error) => return self.fail_error(&error, false),
            };
            return self.receipt_outcome(
                self.services
                    .restore_config_backup(&RestoreConfigBackupRequest {
                        client,
                        dry_run: self.dry_run,
                        path: token,
                    })
                    .map(|receipt| receipt.receipt),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(raw) = self.string("export_config").map(str::to_string) {
            let target = if raw.eq_ignore_ascii_case("icloud") {
                ExportConfigTarget::ICloud
            } else {
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::File) {
                    Ok(token) => ExportConfigTarget::Path(token),
                    Err(error) => return self.fail_error(&error, false),
                }
            };
            return match self.services.export_config_bundle_with_options(
                &ExportConfigRequest {
                    dry_run: self.dry_run,
                    target,
                },
                !self.flag("--skip-discovered"),
            ) {
                Ok(value) => {
                    let payload = json!({
                        "action": "export_config",
                        "status": value.status,
                        "path": value.path,
                        "backup": value.backup,
                        "bytes": value.bytes,
                        "message": value.message,
                    });
                    let code = if value.status == "ok" || value.status == "dry-run" {
                        EXIT_OK
                    } else {
                        EXIT_ERROR
                    };
                    self.success_with_code(&payload, FormatFamily::ActionWrite, code)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(raw) = self.string("import_config").map(str::to_string) {
            let source = if raw.eq_ignore_ascii_case("icloud") {
                ImportConfigSource::ICloud
            } else {
                match self.issue_token(&raw, PathScope::UserSelectedRoot, PathGrantMode::File) {
                    Ok(token) => ImportConfigSource::Path(token),
                    Err(error) => return self.fail_error(&error, false),
                }
            };
            return match self.services.import_config_bundle(&ImportConfigRequest {
                dry_run: self.dry_run,
                source,
            }) {
                Ok(value) => {
                    let payload = json!({
                        "action": "import_config",
                        "status": value.status,
                        "changes": value.changes,
                        "skipped_tokens": value.skipped_tokens,
                        "dry_run": value.dry_run,
                        "message": value.message,
                        "backups": value.backups,
                    });
                    let code = if value.status == "ok" || value.status == "dry-run" {
                        EXIT_OK
                    } else {
                        EXIT_ERROR
                    };
                    self.success_with_code(&payload, FormatFamily::ActionWrite, code)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        self.fail_message("no config import/export action selected")
    }

    fn handle_icloud_impl(&mut self) -> CliRunOutcome {
        if self.flag("--icloud-backup-status") {
            return self.success(
                &self.services.get_icloud_status(),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--list-icloud-backups") {
            let status = self.services.get_icloud_status();
            return self.success(&status, FormatFamily::StructuredList);
        }
        if self.flag("--icloud-backup") {
            return self.receipt_outcome(
                self.services.create_backup(&CreateBackupRequest {
                    dry_run: self.dry_run,
                    scope: BackupScope::ICloud,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(backup_id) = self.string("restore_icloud_backup").map(str::to_string) {
            return self.receipt_outcome(
                self.services
                    .restore_backup(&RestoreBackupRequest {
                        backup_id,
                        dry_run: self.dry_run,
                        source_kind: BackupSourceKind::ICloud,
                        target_name: None,
                    })
                    .map(|receipt| receipt.receipt),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--prune-icloud-backups") {
            let keep = self.parsed.get_i64("keep").map(|value| value.max(0) as u32);
            return self.receipt_outcome(
                self.services
                    .prune_icloud_backups(&PruneICloudBackupsRequest {
                        dry_run: self.dry_run,
                        keep,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no iCloud backup action selected")
    }

    fn handle_market_sources_token_impl(&mut self) -> CliRunOutcome {
        if self.flag("--list-market-sources") {
            return self.value_outcome(
                self.services.get_skill_market_sources(),
                FormatFamily::StructuredList,
            );
        }
        if let Some(values) = self
            .parsed
            .get_many("set_market_source")
            .map(|v| v.to_vec())
        {
            if let Some(id) = values.first().cloned() {
                let mut fields = BTreeMap::new();
                for token in &values[1..] {
                    if let Some((key, value)) = token.split_once('=') {
                        fields.insert(key.trim().to_string(), value.trim().to_string());
                    }
                }
                let request = SetMarketSourceRequest {
                    dry_run: self.dry_run,
                    id: id.clone(),
                    kind: fields
                        .get("type")
                        .or_else(|| fields.get("kind"))
                        .cloned()
                        .unwrap_or_else(|| "skills-sh".to_string()),
                    label: fields.get("label").cloned().unwrap_or(id),
                    url: fields.get("url").cloned(),
                };
                return self.receipt_outcome(
                    self.services.set_market_source(&request),
                    FormatFamily::ActionWrite,
                );
            }
        }
        if let Some(id) = self.string("remove_market_source").map(str::to_string) {
            return self.receipt_outcome(
                self.services
                    .remove_market_source(&RemoveMarketSourceRequest {
                        dry_run: self.dry_run,
                        id,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--get-github-token") {
            return self.success(
                &self.services.get_github_token_status(),
                FormatFamily::StructuredList,
            );
        }
        if let Some(token) = self.string("set_github_token").map(str::to_string) {
            return self.receipt_outcome(
                self.services.set_github_token(&SetGithubTokenRequest {
                    dry_run: self.dry_run,
                    token,
                }),
                FormatFamily::ActionWrite,
            );
        }
        self.fail_message("no market-source or GitHub-token action selected")
    }

    fn handle_snapshot_impl(&mut self) -> CliRunOutcome {
        match self
            .services
            .generate_snapshot_and_compare(&GenerateSnapshotRequest {
                dry_run: self.dry_run,
                profile: self.profile(),
            }) {
            Ok(value) => self.success(&value, FormatFamily::Report),
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn handle_generic_snapshot_impl(&mut self) -> CliRunOutcome {
        match self.services.get_snapshot(&self.snapshot_request()) {
            Ok(snapshot) => self.success(&snapshot, FormatFamily::Report),
            Err(error) => self.fail_error(&error, false),
        }
    }

    fn cleanup_filter(&self) -> Result<CleanupFilter, AppError> {
        match self.parsed.get_string("cleanup_filter").unwrap_or("14") {
            "never" => Ok(CleanupFilter::Never),
            "7" => Ok(CleanupFilter::Days7),
            "14" => Ok(CleanupFilter::Days14),
            "30" => Ok(CleanupFilter::Days30),
            "90" => Ok(CleanupFilter::Days90),
            other => Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("unsupported cleanup filter: {other}"),
            )),
        }
    }

    fn handle_skill_toggles_audits_impl(&mut self) -> CliRunOutcome {
        if self.flag("--skill-cleanup-preview") {
            let filter = match self.cleanup_filter() {
                Ok(filter) => filter,
                Err(error) => return self.fail_error(&error, false),
            };
            return self.value_outcome(
                self.services.preview_skill_cleanup(&PreviewRequest {
                    filter,
                    now: chrono::Utc::now(),
                }),
                FormatFamily::Cleanup,
            );
        }
        if self.flag("--skill-cleanup-apply") {
            let filter = match self.cleanup_filter() {
                Ok(filter) => filter,
                Err(error) => return self.fail_error(&error, false),
            };
            let skill_names = parse_csv(self.string("cleanup_skills"));
            return match self.services.apply_skill_cleanup(&ApplyCleanupRequest {
                dry_run: self.dry_run,
                expected_preview_revision: None,
                filter,
                skill_names,
            }) {
                Ok(value) => {
                    let code = if value.ok || value.dry_run {
                        EXIT_OK
                    } else {
                        EXIT_FINDINGS
                    };
                    self.success_with_code(&value, FormatFamily::Cleanup, code)
                }
                Err(error) => self.fail_error(&error, false),
            };
        }
        if let Some(action) = self.string("skill_cleanup_snooze").map(str::to_string) {
            let action = match action.as_str() {
                "dismiss" => SnoozeAction::Dismiss,
                "restore" => SnoozeAction::Restore,
                other => return self.fail_message(format!("未知 snooze 动作: {other}")),
            };
            return self.value_outcome(
                self.services.set_skill_cleanup_snooze(&SetSnoozeRequest {
                    action,
                    dry_run: self.dry_run,
                }),
                FormatFamily::Cleanup,
            );
        }
        if self.flag("--migrate-skill-links") {
            return self.receipt_outcome(
                self.services
                    .migrate_skill_links(&MigrateSkillLinksRequest {
                        client: self.client(),
                        dry_run: self.dry_run,
                    }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("enable_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.toggle_skill(&ToggleSkillRequest {
                    client: self.client().unwrap_or_default(),
                    dry_run: self.dry_run,
                    enabled: true,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if let Some(skill) = self.string("disable_skill").map(str::to_string) {
            return self.receipt_outcome(
                self.services.toggle_skill(&ToggleSkillRequest {
                    client: self.client().unwrap_or_default(),
                    dry_run: self.dry_run,
                    enabled: false,
                    skill,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--audit-skill-states") {
            return match self.run_audit_payload() {
                Ok((payload, code)) => self.success_with_code(&payload, FormatFamily::Report, code),
                Err(error) => self.fail_error(&error, false),
            };
        }
        if self.flag("--list-skill-states") {
            return self.value_outcome(
                self.services.list_skills(&ListSkillsRequest {
                    client: self.client(),
                    profile: self.profile(),
                }),
                FormatFamily::StructuredList,
            );
        }
        if self.flag("--fix-skills") || self.flag("--fix") {
            return self.receipt_outcome(
                self.services.fix_skill_links(&FixSkillLinksRequest {
                    client: self.client(),
                    dry_run: self.dry_run,
                }),
                FormatFamily::ActionWrite,
            );
        }
        if self.flag("--report")
            || self.flag("--full")
            || self.flag("--clean")
            || self.flag("--push")
            || self.flag("--sync")
            || self.flag("--update")
        {
            return self.handle_pipeline_impl();
        }
        self.handle_pipeline_impl()
    }

    fn run_audit_payload(&mut self) -> Result<(Value, i32), AppError> {
        let discovery = if self.flag("--discover") {
            Some(self.services.discover_clients(&DiscoverClientsRequest {
                dry_run: self.dry_run,
            })?)
        } else {
            None
        };
        let strict_audit = if self.flag("--strict-skill-state") {
            let profile = self.profile();
            Some(self.services.skill_state_audit(profile.as_deref())?)
        } else {
            None
        };
        let report = self.services.run_audit(&RunAuditRequest {
            profile: self.profile(),
        })?;
        let report_ok = report.ok;
        let mut payload = match serde_json::to_value(&report) {
            Ok(Value::Object(map)) => map,
            Ok(other) => {
                let mut map = Map::new();
                insert_into_object(&mut map, "audit", other);
                map
            }
            Err(error) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot serialize audit report: {error}"),
                ))
            }
        };
        if let Some(discovery) = discovery {
            payload.insert(
                "discovery".to_string(),
                serde_json::to_value(discovery).unwrap_or(Value::Null),
            );
        }
        if let Some(state_audit) = &strict_audit {
            payload.insert(
                "skill_state_audit".to_string(),
                serde_json::to_value(state_audit).unwrap_or(Value::Null),
            );
        }
        if self.flag("--analyze") && !self.flag("--scan-only") {
            let settings = self.services.get_settings()?;
            let analysis =
                sms_skills::get_skills_summary(&PathBuf::from(settings.unified_skills_dir));
            payload.insert(
                "analysis".to_string(),
                serde_json::to_value(analysis).unwrap_or(Value::Null),
            );
        }
        let strict_ok = strict_audit
            .as_ref()
            .is_none_or(|state| state.skill_state_consistent);
        let code = if self.dry_run || (report_ok && strict_ok) {
            EXIT_OK
        } else {
            EXIT_FINDINGS
        };
        Ok((Value::Object(payload), code))
    }

    fn handle_pipeline_impl(&mut self) -> CliRunOutcome {
        let mut warnings = Vec::new();
        if self.flag("--hermes") || self.flag("--ai-memory") {
            warnings.push("--hermes/--ai-memory 已废弃，已合并到 --mcp 统一检查".to_string());
        }
        if self.flag("--push") && !self.flag("--clean") {
            warnings.push("--push 需要配合 --clean 使用，单独使用无效果".to_string());
        }
        let mut git_results = Vec::new();
        if self.flag("--sync") || self.flag("--update") {
            let services = self.services.clone();
            let list = match tauri_block_on(async move { services.list_git_sources().await }) {
                Ok(list) => list,
                Err(error) => return self.fail_error(&error, false),
            };
            for source in list.sources.iter().filter(|source| source.enabled) {
                let request = PullGitSourcesRequest {
                    dry_run: self.dry_run,
                    id: Some(source.id.clone()),
                    merge: true,
                };
                let services = self.services.clone();
                match tauri_block_on(async move { services.pull_git_sources(&request).await }) {
                    Ok(result) => git_results.push(result),
                    Err(error) => return self.fail_error(&error, false),
                }
            }
        }
        let mut probe = None;
        if self.flag("--full") || self.flag("--probe-mcp") {
            let request = ProbeRequest {
                endpoint_keys: self.profile().map(|value| vec![value]).unwrap_or_default(),
                timeout_ms: None,
            };
            if !self.dry_run {
                let services = self.services.clone();
                match tauri_block_on(async move { services.probe_endpoints(&request).await }) {
                    Ok(summary) => probe = Some(summary),
                    Err(error) => return self.fail_error(&error, false),
                }
            }
        }
        let (audit_value, audit_code) = match self.run_audit_payload() {
            Ok(value) => value,
            Err(error) => return self.fail_error(&error, false),
        };
        let mut payload = match audit_value {
            Value::Object(map) => map,
            other => {
                let mut map = Map::new();
                insert_into_object(&mut map, "audit", other);
                map
            }
        };
        if let Some(probe) = probe {
            payload.insert(
                "probe".to_string(),
                serde_json::to_value(probe).unwrap_or(Value::Null),
            );
        }
        if !git_results.is_empty() {
            payload.insert(
                "git_sources".to_string(),
                serde_json::to_value(git_results).unwrap_or(Value::Null),
            );
        }
        if !warnings.is_empty() {
            payload.insert("warnings".to_string(), json!(warnings));
        }
        if self.flag("--report") || self.flag("--full") {
            let report_path = self.services.paths().report_path();
            let markdown = match scalar_rows(&Value::Object(payload.clone()))
                .and_then(|table| table.render(OutputFormat::Markdown).ok())
            {
                Some(markdown) => markdown,
                None => serde_json::to_string_pretty(&payload).unwrap_or_default(),
            };
            match sms_audit::reports::write_report_file(&report_path, &markdown, self.dry_run) {
                Ok(report_write) => {
                    payload.insert(
                        "report".to_string(),
                        json!({
                            "backup": report_write.backup,
                            "bytes": report_write.bytes,
                            "dry_run": report_write.dry_run,
                            "path": report_write.path.to_string_lossy().into_owned(),
                            "sha256": report_write.sha256,
                            "verified": report_write.verified,
                            "written": report_write.written,
                        }),
                    );
                }
                Err(error) => return self.fail_error(&error, false),
            }
        }
        if self.flag("--clean") || self.flag("--full") {
            let options = sms_skills::workspace_cleaner::WorkspaceCleanOptions {
                allow_commit: !self.dry_run,
                allow_push: !self.dry_run && self.flag("--push"),
                dry_run: self.dry_run,
                commit_message: self.string("git_commit_message").map(str::to_string),
            };
            let workspace = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let result = tauri_block_on(async move {
                let runner = sms_foundation::SystemProcessRunner::new();
                sms_skills::workspace_cleaner::ensure_workspace_clean(&runner, &workspace, &options)
                    .await
            });
            payload.insert(
                "workspace_clean".to_string(),
                serde_json::to_value(result).unwrap_or(Value::Null),
            );
        }
        if self.flag("--scan-only") {
            payload.insert("scan_only".to_string(), Value::Bool(true));
        }
        self.success_with_code(&Value::Object(payload), FormatFamily::Report, audit_code)
    }
}

fn expand_path_for_read(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

fn tauri_block_on<F>(future: F) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        match handle.runtime_flavor() {
            tokio::runtime::RuntimeFlavor::MultiThread => {
                return tokio::task::block_in_place(|| handle.block_on(future));
            }
            _ => {
                return std::thread::spawn(move || {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("CLI async runtime")
                        .block_on(future)
                })
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            }
        }
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("CLI async runtime")
        .block_on(future)
}
