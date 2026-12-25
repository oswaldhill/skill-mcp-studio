//! Compatibility boundaries shared by the Tauri shell and its integration
//! tests.
//!
//! The functions in this module are deliberately pure or read-only: they make
//! policy decisions before any process is spawned or any file is touched.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};
use sms_contracts::{CliEnvelope, CliRunOutcome};
use sms_foundation::paths::AppPaths;

const CLI_FLAGS_JSON: &str = include_str!("../../parity/cli_flags.json");

/// Runtime migration state for the legacy `run_cli` compatibility command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunCliBoundary {
    /// Task 19 transition: still allow existing WebView path/URL callers until
    /// the Task 22 typed-command migration is complete.
    Transitional,
    /// Task 22 final state: only fixed, path-free, read-only commands remain.
    Strict,
}

/// One command invocation without invoking a shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: String,
    pub args: Vec<String>,
}

impl CommandLine {
    pub fn new(program: impl Into<String>, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().collect(),
        }
    }
}

fn known_cli_flags() -> &'static BTreeSet<String> {
    static FLAGS: OnceLock<BTreeSet<String>> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let value: Value =
            serde_json::from_str(CLI_FLAGS_JSON).expect("embedded cli_flags.json is valid");
        let mut flags = BTreeSet::new();
        if let Some(items) = value.get("flags").and_then(Value::as_array) {
            for item in items {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    flags.insert(name.to_string());
                }
            }
        }
        for name in [
            "--skill-cleanup-preview",
            "--skill-cleanup-apply",
            "--cleanup-skills",
            "--cleanup-filter",
            "--skill-cleanup-snooze",
        ] {
            flags.insert(name.to_string());
        }
        flags
    })
}

fn bare_flag(token: &str) -> &str {
    token.split('=').next().unwrap_or(token)
}

fn denied_transition_flag(bare: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "--config",
        "--prof",
        "--active-prof",
        "--progress-file",
        "--ai-stream-file",
    ];
    const EXACT: &[&str] = &["--dsh-home", "--git-source-target"];
    PREFIXES.iter().any(|prefix| bare.starts_with(prefix)) || EXACT.contains(&bare)
}

/// Validate every token in a legacy `run_cli` invocation before handing it to
/// `sms_engine::cli::run_args`.
///
/// Transitional mode accepts the existing v0.60 flags (including path/URL
/// parameters still used by the un-migrated WebView) but rejects redirection,
/// sidecar-file overrides and unknown flags at any argv position. Strict mode
/// accepts only complete, fixed read-only argv patterns.
pub fn validate_legacy_cli_args(args: &[String], boundary: RunCliBoundary) -> Result<(), String> {
    match boundary {
        RunCliBoundary::Transitional => validate_transitional_args(args),
        RunCliBoundary::Strict => validate_strict_args(args),
    }
}

fn validate_transitional_args(args: &[String]) -> Result<(), String> {
    let known = known_cli_flags();
    for token in args {
        if token == "-h" {
            continue;
        }
        if token.starts_with("--") {
            let bare = bare_flag(token);
            if denied_transition_flag(bare) {
                return Err(format!("run_cli: 被拒绝的参数 {bare}（安全边界）"));
            }
            if !known.contains(bare) {
                return Err(format!("run_cli: 未知参数 {bare}（安全边界）"));
            }
        } else if token.starts_with('-') && token != "-" {
            return Err(format!("run_cli: 未知参数 {token}（安全边界）"));
        }
    }
    Ok(())
}

fn validate_strict_args(args: &[String]) -> Result<(), String> {
    let fixed_commands: &[&[&str]] = &[
        &["--help"],
        &["-h"],
        &["--version"],
        &["--version", "--format", "json"],
        &["--management"],
        &["--management", "--format", "json"],
        &["--list-endpoints"],
        &["--list-endpoints", "--format", "json"],
        &["--list-mcp-inventory"],
        &["--list-mcp-inventory", "--format", "json"],
        &["--list-profiles"],
        &["--list-profiles", "--format", "json"],
        &["--diagnose"],
        &["--diagnose", "--format", "json"],
    ];
    if fixed_commands
        .iter()
        .any(|pattern| args.iter().map(String::as_str).eq(pattern.iter().copied()))
    {
        return Ok(());
    }
    Err(
        "run_cli: 最终严格白名单仅允许固定只读命令（--version/--management/--list-endpoints/--list-mcp-inventory/--list-profiles/--diagnose）"
            .to_string(),
    )
}

pub fn cli_envelope_json(outcome: &CliRunOutcome) -> Result<String, String> {
    let envelope = CliEnvelope::from(outcome.clone());
    serde_json::to_string(&envelope).map_err(|error| format!("序列化 CLI 回执失败: {error}"))
}

/// Execute the legacy compatibility command in-process through
/// `sms_engine::cli::run_args` and serialize the unchanged
/// `{code,stdout,stderr,cancelled}` envelope.
pub fn run_legacy_cli_in_process(
    args: &[String],
    boundary: RunCliBoundary,
) -> Result<String, String> {
    validate_legacy_cli_args(args, boundary)?;
    let outcome = sms_engine::cli::run_args(args);
    cli_envelope_json(&outcome)
}

pub fn validate_open_url(url: &str) -> Result<String, String> {
    if url.is_empty() || url.len() > 8192 {
        return Err("open_url: URL 为空或过长".to_string());
    }
    if url.chars().any(char::is_control) {
        return Err("open_url: URL 含非法控制字符".to_string());
    }
    if url.chars().any(|c| {
        matches!(
            c,
            '&' | '|'
                | '<'
                | '>'
                | '^'
                | '"'
                | '\''
                | '`'
                | '$'
                | '('
                | ')'
                | ';'
                | '%'
                | '!'
                | '\\'
        ) || c.is_whitespace()
    }) {
        return Err("open_url: URL 含 shell 元字符或空白".to_string());
    }
    let parsed = url::Url::parse(url).map_err(|_| "open_url: URL 无法解析".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("open_url: 仅允许 http(s) 链接".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("open_url: URL 缺少主机名".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("open_url: 不允许在 URL 中嵌入凭据".to_string());
    }
    Ok(url.to_string())
}

/// Produce the exact argv for opening a URL on a target OS. The Windows branch
/// intentionally launches `explorer.exe` directly and never invokes a shell.
pub fn open_url_command_for(target_os: &str, url: &str) -> Result<CommandLine, String> {
    let valid = validate_open_url(url)?;
    let (program, args) = match target_os {
        "windows" => ("explorer.exe", vec![valid]),
        "macos" => ("open", vec![valid]),
        "linux" => ("xdg-open", vec![valid]),
        other => return Err(format!("open_url: 不支持的平台 {other}")),
    };
    Ok(CommandLine::new(program, args))
}

pub fn open_url_command(url: &str) -> Result<CommandLine, String> {
    if cfg!(target_os = "windows") {
        open_url_command_for("windows", url)
    } else if cfg!(target_os = "macos") {
        open_url_command_for("macos", url)
    } else {
        open_url_command_for("linux", url)
    }
}

/// Open an external URL with the platform's native handler.
///
/// The Windows branch intentionally uses `explorer.exe` directly; no shell is
/// ever involved, so shell metacharacters cannot be interpreted as commands.
pub fn open_url(url: &str) -> Result<(), String> {
    let command = open_url_command(url)?;
    #[cfg(target_os = "windows")]
    {
        // Keep the executable literal visible to the repository policy check.
        let program = if command.program == "explorer.exe" {
            "explorer.exe"
        } else {
            command.program.as_str()
        };
        std::process::Command::new(program)
            .args(&command.args)
            .spawn()
            .map_err(|error| format!("打开链接失败: {error}"))?;
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new(&command.program)
            .args(&command.args)
            .spawn()
            .map_err(|error| format!("打开链接失败: {error}"))?;
        Ok(())
    }
}

/// Validate and canonicalize a reveal target under one of the application's
/// known roots. Arbitrary absolute paths are rejected.
pub fn validate_reveal_path(raw: &str, allowed_roots: &[PathBuf]) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 4096 {
        return Err("reveal_path: 路径为空或过长".to_string());
    }
    if raw.chars().any(char::is_control) {
        return Err("reveal_path: 路径含控制字符".to_string());
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("reveal_path: 只接受绝对路径".to_string());
    }
    let real = path
        .canonicalize()
        .map_err(|_| format!("reveal_path: 路径不存在：{raw}"))?;
    let permitted = allowed_roots.iter().any(|root| {
        root.canonicalize()
            .map(|root| real.starts_with(root))
            .unwrap_or(false)
    });
    if !permitted {
        return Err("reveal_path: 路径不在应用允许的目录范围内".to_string());
    }
    Ok(real)
}

pub fn reveal_command_for(target_os: &str, real: &Path) -> Result<CommandLine, String> {
    if !real.is_absolute() {
        return Err("reveal_path: 只接受绝对路径".to_string());
    }
    let (program, args) = match target_os {
        "windows" => ("explorer.exe", vec![real.to_string_lossy().into_owned()]),
        "macos" => (
            "open",
            vec!["-R".to_string(), real.to_string_lossy().into_owned()],
        ),
        "linux" => {
            let parent = real.parent().unwrap_or(real);
            ("xdg-open", vec![parent.to_string_lossy().into_owned()])
        }
        other => return Err(format!("reveal_path: 不支持的平台 {other}")),
    };
    Ok(CommandLine::new(program, args))
}

pub fn reveal_command(real: &Path) -> Result<CommandLine, String> {
    if cfg!(target_os = "windows") {
        reveal_command_for("windows", real)
    } else if cfg!(target_os = "macos") {
        reveal_command_for("macos", real)
    } else {
        reveal_command_for("linux", real)
    }
}

/// Reveal an existing file under one of the application's allowed roots.
pub fn reveal_path(raw: &str, allowed_roots: &[PathBuf]) -> Result<(), String> {
    let real = validate_reveal_path(raw, allowed_roots)?;
    let command = reveal_command(&real)?;
    std::process::Command::new(&command.program)
        .args(&command.args)
        .spawn()
        .map_err(|error| format!("打开路径失败: {error}"))?;
    Ok(())
}

fn executable_name(windows: bool) -> &'static str {
    if windows {
        "skill-mcp-studio-cli.exe"
    } else {
        "skill-mcp-studio-cli"
    }
}

/// Candidate bundled CLI paths under Tauri's `resource_dir()`.
///
/// On Windows `resource_dir()` is the installation directory itself, so the
/// primary path is `<resource_dir>\binaries\skill-mcp-studio-cli.exe`; there is
/// deliberately no extra `resources\` layer.
pub fn resource_cli_candidates_for(resource_dir: &Path, windows: bool) -> Vec<PathBuf> {
    let name = executable_name(windows);
    vec![
        resource_dir.join("binaries").join(name),
        resource_dir.join(name),
    ]
}

pub fn resource_cli_candidates(resource_dir: &Path) -> Vec<PathBuf> {
    resource_cli_candidates_for(resource_dir, cfg!(target_os = "windows"))
}

pub fn resolve_resource_cli_for(resource_dir: &Path, windows: bool) -> Option<PathBuf> {
    resource_cli_candidates_for(resource_dir, windows)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

pub fn resolve_resource_cli(resource_dir: &Path) -> Option<PathBuf> {
    resource_cli_candidates(resource_dir)
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Validate a `show_main_window(page)` request and return the canonical page.
/// `changes` is retained as a compatibility alias for `data`.
pub fn canonical_window_page(page: Option<&str>) -> Result<Option<&'static str>, String> {
    let Some(page) = page else {
        return Ok(None);
    };
    let canonical = match page {
        "overview" => "overview",
        "clients" => "clients",
        "skills" => "skills",
        "mcp" => "mcp",
        "dsh" => "dsh",
        "ai" => "ai",
        "data" | "changes" => "data",
        "settings" => "settings",
        _ => return Err(format!("show_main_window: 非法页面 {page:?}")),
    };
    Ok(Some(canonical))
}

/// Only navigate through the public `switchPage` function. Never invoke
/// `runSnapshot()` or any other mutating function from the native shell.
pub fn navigation_script(page: Option<&str>) -> Result<Option<String>, String> {
    let Some(canonical) = canonical_window_page(page)? else {
        return Ok(None);
    };
    Ok(Some(format!(
        "if (typeof switchPage === 'function') {{ switchPage('{canonical}'); }}"
    )))
}

pub fn window_title_for_language(code: &str) -> &'static str {
    let normalized = code.trim().to_ascii_lowercase().replace('_', "-");
    if normalized == "en" || normalized.starts_with("en-") {
        "Skill MCP Studio · Dashboard"
    } else {
        "Skill MCP Studio · 管理台"
    }
}

fn write_access_without_probe(path: &Path) -> Option<bool> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_dir() {
        return Some(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(metadata.permissions().mode() & 0o222 != 0)
    }
    #[cfg(not(unix))]
    {
        Some(!metadata.permissions().readonly())
    }
}

/// Read-only host diagnostics used by `diagnose_env`.
///
/// Unlike v0.60, this never creates `.diagnose_probe` and never invokes a
/// subprocess. Missing resources or non-writable directories are reported as
/// warnings/failures without blocking application startup.
pub fn diagnose_env_result(paths: &AppPaths) -> Value {
    fn item(id: &str, title: &str, level: &str, detail: &str, fix: &str) -> Value {
        json!({
            "id": id,
            "title": title,
            "level": level,
            "detail": detail,
            "fix": fix,
            "layer": "R 宿主",
        })
    }

    let version = sms_engine::version::current();
    let mut checks = vec![item("host.app", "App 版本", "ok", &version.full, "")];

    let cli = resolve_resource_cli(paths.resource_dir());
    match cli {
        Some(path) => {
            let executable = {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::metadata(&path)
                        .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
                        .unwrap_or(false)
                }
                #[cfg(not(unix))]
                {
                    true
                }
            };
            if executable {
                checks.push(item(
                    "host.bundled_cli",
                    "内置命令行工具",
                    "ok",
                    &path.to_string_lossy(),
                    "",
                ));
            } else {
                checks.push(item(
                    "host.bundled_cli",
                    "内置命令行工具",
                    "fail",
                    &format!("{} 没有执行权限", path.display()),
                    "重新安装 App；或检查资源文件权限",
                ));
            }
        }
        None => checks.push(item(
            "host.bundled_cli",
            "内置命令行工具",
            "warn",
            "未在资源目录找到内置 CLI",
            "重新安装 App 或使用独立安装的 skill-mcp-studio-cli",
        )),
    }

    let data_root = paths.data_root();
    if data_root.exists() {
        checks.push(item(
            "host.data_dir",
            "数据目录",
            "ok",
            &data_root.to_string_lossy(),
            "",
        ));
        match write_access_without_probe(data_root) {
            Some(true) => checks.push(item("host.writable", "数据目录可写", "ok", "", "")),
            Some(false) => checks.push(item(
                "host.writable",
                "数据目录可写",
                "fail",
                "目录权限不允许写入",
                "检查该目录权限，或在系统设置里授予 App 文件访问权限",
            )),
            None => checks.push(item(
                "host.writable",
                "数据目录可写",
                "fail",
                "无法读取目录元数据",
                "确认目录存在且当前用户可访问",
            )),
        }
    } else {
        checks.push(item(
            "host.data_dir",
            "数据目录",
            "warn",
            &data_root.to_string_lossy(),
            "首次运行会自动创建",
        ));
    }

    let failures = checks
        .iter()
        .filter(|check| check["level"] == "fail")
        .count();
    let warnings = checks
        .iter()
        .filter(|check| check["level"] == "warn")
        .count();
    let (verdict, summary) = if failures > 0 {
        (
            "fail",
            format!("发现 {failures} 个严重问题，{warnings} 个提醒"),
        )
    } else if warnings > 0 {
        ("warn", format!("没有严重问题，{warnings} 个提醒"))
    } else {
        ("ok", "宿主环境正常".to_string())
    };
    json!({
        "ok": true,
        "verdict": verdict,
        "summary": summary,
        "checks": checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_and_transitional_cli_boundaries_are_separate() {
        let legacy = vec![
            "--export-config".to_string(),
            "/tmp/export.json".to_string(),
            "--dry-run".to_string(),
        ];
        assert!(validate_legacy_cli_args(&legacy, RunCliBoundary::Transitional).is_ok());
        assert!(validate_legacy_cli_args(&legacy, RunCliBoundary::Strict).is_err());

        let forbidden = vec![
            "--management".to_string(),
            "--progress-file".to_string(),
            "/tmp/p.json".to_string(),
        ];
        assert!(validate_legacy_cli_args(&forbidden, RunCliBoundary::Transitional).is_err());

        let unknown = vec!["--management".to_string(), "--wat".to_string()];
        assert!(validate_legacy_cli_args(&unknown, RunCliBoundary::Transitional).is_err());

        let strict = vec![
            "--management".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ];
        assert!(validate_legacy_cli_args(&strict, RunCliBoundary::Strict).is_ok());
    }

    #[test]
    fn navigation_is_limited_to_known_pages() {
        assert_eq!(
            canonical_window_page(Some("changes")).unwrap(),
            Some("data")
        );
        assert_eq!(
            navigation_script(Some("changes")).unwrap().unwrap(),
            "if (typeof switchPage === 'function') { switchPage('data'); }"
        );
        assert!(!navigation_script(Some("data"))
            .unwrap()
            .unwrap()
            .contains("runSnapshot"));
        assert!(canonical_window_page(Some("settings';alert(1)")).is_err());
    }

    #[test]
    fn native_window_title_follows_the_interface_language() {
        assert_eq!(window_title_for_language("zh"), "Skill MCP Studio · 管理台");
        assert_eq!(
            window_title_for_language("en"),
            "Skill MCP Studio · Dashboard"
        );
        assert_eq!(
            window_title_for_language("en-GB"),
            "Skill MCP Studio · Dashboard"
        );
        assert_eq!(window_title_for_language("ja"), "Skill MCP Studio · 管理台");
    }

    #[test]
    fn url_validation_rejects_shell_and_credentials() {
        assert!(validate_open_url("https://example.com/path?q=1").is_ok());
        for bad in [
            "ftp://example.com",
            "file:///etc/passwd",
            "https://user:pass@example.com/",
            "https://example.com/%PATH%",
            "https://example.com/a&calc",
            "https://example.com/a\ncalc",
        ] {
            assert!(validate_open_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn in_process_legacy_cli_returns_the_shared_envelope() {
        let envelope =
            run_legacy_cli_in_process(&["--version".to_string()], RunCliBoundary::Strict).unwrap();
        let value: Value = serde_json::from_str(&envelope).unwrap();
        assert_eq!(value["code"], 0);
        assert!(value["cancelled"].is_boolean());
        let stdout: Value = serde_json::from_str(value["stdout"].as_str().unwrap()).unwrap();
        for key in ["version", "semver_ok", "build", "build_number", "full"] {
            assert!(stdout.get(key).is_some(), "missing {key}");
        }
    }
}
