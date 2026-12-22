//! CLI compatibility layer.

pub mod args;
pub mod behavior;
pub mod confirm;
pub mod dispatch;
pub mod exit_code;
pub mod output;

pub use args::{parse_args, CliArgError, CliValue, ParsedArgs};
pub use behavior::{dispatch_group, has_explicit_action, DispatchGroup};
pub use confirm::{decide_ai_cli, render_ai_consent_prompt, AiCliDecision};
pub use exit_code::{CliExit, EXIT_ERROR, EXIT_FINDINGS, EXIT_OK};
pub use output::{OutputFormat, ReportTable};

use sms_contracts::CliRunOutcome;
use sms_foundation::paths::{AppMode, AppPaths};

use crate::services::AppServices;

fn outcome(code: i32, stdout: impl Into<String>, stderr: impl Into<String>) -> CliRunOutcome {
    CliRunOutcome {
        code,
        stdout: stdout.into(),
        stderr: stderr.into(),
        cancelled: false,
    }
}

fn version_output() -> CliRunOutcome {
    let info = crate::version::current();
    match serde_json::to_string_pretty(&info) {
        Ok(mut json) => {
            json.push('\n');
            outcome(EXIT_OK, json, "")
        }
        Err(error) => outcome(
            EXIT_ERROR,
            "",
            format!("cannot render version JSON: {error}\n"),
        ),
    }
}

/// Handle help and version before parsing or initializing `AppPaths`, so these
/// diagnostic commands never create config, logs, state or sidecar files.
pub(crate) fn early_outcome(args: &[String]) -> Option<CliRunOutcome> {
    if args
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        return Some(outcome(EXIT_OK, args::help_text(), ""));
    }
    match args {
        [flag] if flag == "--version" => Some(version_output()),
        [flag, format_flag, value]
            if flag == "--version" && format_flag == "--format" && value == "json" =>
        {
            Some(version_output())
        }
        _ => None,
    }
}

fn cli_override_path(
    parsed: &ParsedArgs,
    paths: &AppPaths,
    dest: &str,
    label: &str,
) -> Result<Option<std::path::PathBuf>, sms_contracts::AppError> {
    if !parsed.is_explicit(dest) {
        return Ok(None);
    }
    let raw = parsed.get_string(dest).unwrap_or("").trim();
    if raw.is_empty() {
        return Err(sms_contracts::AppError::new(
            sms_contracts::ErrorCode::InvalidArgument,
            format!("{} must not be empty", label),
        ));
    }
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        paths.user_home().join(rest)
    } else if raw == "~" {
        paths.user_home().to_path_buf()
    } else {
        std::path::PathBuf::from(raw)
    };
    let absolute = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()
            .map_err(|error| {
                sms_contracts::AppError::new(
                    sms_contracts::ErrorCode::ExecutionError,
                    format!("cannot resolve current directory: {error}"),
                )
            })?
            .join(expanded)
    };
    Ok(Some(absolute))
}

fn apply_cli_overrides(
    paths: AppPaths,
    parsed: &ParsedArgs,
) -> Result<AppPaths, sms_contracts::AppError> {
    let config = cli_override_path(parsed, &paths, "config", "--config")?;
    let unified = cli_override_path(parsed, &paths, "unified_dir", "--unified-dir")?;
    let dsh_home = cli_override_path(parsed, &paths, "dsh_home", "--dsh-home")?;
    let profile = if parsed.is_explicit("profile") {
        let raw = parsed.get_string("profile").unwrap_or("").trim();
        if raw.is_empty() {
            return Err(sms_contracts::AppError::new(
                sms_contracts::ErrorCode::InvalidArgument,
                "--profile must not be empty",
            ));
        }
        Some(raw.to_string())
    } else {
        None
    };
    Ok(paths
        .with_config_override(config)
        .with_unified_dir_override(unified)
        .with_profile_override(profile)
        .with_dsh_home_override(dsh_home))
}

/// Canonical CLI entry point shared by `sms-cli` and the Tauri compatibility
/// wrapper. Help and version never touch user data or initialize AppPaths.
pub fn run_args(args: &[String]) -> CliRunOutcome {
    if let Some(result) = early_outcome(args) {
        return result;
    }
    let parsed = match args::parse_args(args) {
        Ok(parsed) => parsed,
        Err(error) => return outcome(error.exit_code(), "", format!("{}\n", error.message)),
    };
    if parsed.wants_help() {
        return outcome(EXIT_OK, args::help_text(), "");
    }
    if parsed.get_bool("version").unwrap_or(false) {
        return version_output();
    }
    let paths = match apply_cli_overrides(AppPaths::from_env(AppMode::Installed), &parsed) {
        Ok(paths) => paths,
        Err(error) => return outcome(EXIT_ERROR, "", format!("{}\n", error.message)),
    };
    match AppServices::new(paths) {
        Ok(services) => dispatch::run_parsed(parsed, services),
        Err(error) => outcome(EXIT_ERROR, "", format!("{}\n", error.message)),
    }
}

pub fn run_from_env() -> CliRunOutcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    run_args(&args)
}
