//! Read-only external tool discovery and version reporting.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use sms_contracts::{
    AppError, DiagnosticProbe, DiagnosticProbeResult, ErrorCode, ExternalToolState,
    ExternalToolStatus, ExternalToolsStatus, ProbeDescriptor, ProbeStatus,
};
use sms_foundation::paths::AppPaths;
use sms_foundation::{
    parse_version, resolve_executable, CancellationToken, Clock, EnvPolicy, ProcessRunner,
    ProcessSpec, SystemClock,
};

use crate::version;

const TOOL_VERSIONS_JSON: &str = include_str!("../../../parity/tool_versions.json");
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const EXTERNAL_MINIMUM_GIT: &str = "2.30.0";
const EXTERNAL_MINIMUM_NPX: &str = "9.0.0";
const EXTERNAL_MINIMUM_PNPM: &str = "8.0.0";
const NODE_MINIMUM: &str = "20.0.0";
const SKILLS_SPEC: &str = "skills@1.12.1";

#[derive(Debug, Clone, Default)]
pub struct ExternalToolInputs {
    pub git: Option<PathBuf>,
    pub internal_cli: Option<PathBuf>,
    pub node: Option<PathBuf>,
    pub npx: Option<PathBuf>,
    pub pnpm: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct ToolCandidate {
    id: &'static str,
    label: &'static str,
    feature: &'static str,
    minimum_version: Option<String>,
    expected_package: Option<&'static str>,
    path: Option<PathBuf>,
    program: Option<String>,
    arg: &'static str,
}

fn executable_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn locate_in_path(program: &str) -> Option<PathBuf> {
    resolve_executable(program, &EnvPolicy::minimal(), None, &[]).ok()
}

/// Resolve candidate tool locations without running a process, writing cache
/// files, or performing network access.
pub fn discover_external_tool_inputs(paths: &AppPaths) -> ExternalToolInputs {
    let cli_name = executable_name("skill-mcp-studio-cli");
    let candidates = [
        paths.resource_dir().join("binaries").join(&cli_name),
        paths.resource_dir().join(&cli_name),
    ];
    let internal_cli = candidates.into_iter().find(|path| path.is_file());
    ExternalToolInputs {
        git: locate_in_path("git"),
        internal_cli,
        node: locate_in_path("node"),
        npx: locate_in_path("npx"),
        pnpm: locate_in_path("pnpm"),
    }
}

fn localized<'a>(language: &str, zh: &'a str, en: &'a str) -> &'a str {
    if sms_config::is_english(language) {
        en
    } else {
        zh
    }
}

fn candidates(inputs: &ExternalToolInputs, language: &str) -> Vec<ToolCandidate> {
    let current = version::current();
    let minimum_cli = current.version;
    let internal_program = inputs
        .internal_cli
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    vec![
        ToolCandidate {
            id: "internal_cli",
            label: localized(language, "内置 CLI", "Bundled CLI"),
            feature: "core.cli",
            minimum_version: Some(minimum_cli),
            expected_package: Some("skill-mcp-studio-cli"),
            path: inputs.internal_cli.clone(),
            program: internal_program,
            arg: "--version",
        },
        ToolCandidate {
            id: "git",
            label: "Git",
            feature: "skills.git",
            minimum_version: Some(EXTERNAL_MINIMUM_GIT.to_string()),
            expected_package: None,
            path: inputs.git.clone(),
            program: inputs
                .git
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            arg: "--version",
        },
        ToolCandidate {
            id: "node",
            label: "Node.js",
            feature: "skills.market",
            minimum_version: Some(NODE_MINIMUM.to_string()),
            expected_package: None,
            path: inputs.node.clone(),
            program: inputs
                .node
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            arg: "--version",
        },
        ToolCandidate {
            id: "npx",
            label: "npx",
            feature: "skills.market",
            minimum_version: Some(EXTERNAL_MINIMUM_NPX.to_string()),
            expected_package: Some(SKILLS_SPEC),
            path: inputs.npx.clone(),
            program: inputs
                .npx
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            arg: "--version",
        },
        ToolCandidate {
            id: "pnpm",
            label: "pnpm",
            feature: "dsh.plugins",
            minimum_version: Some(EXTERNAL_MINIMUM_PNPM.to_string()),
            expected_package: None,
            path: inputs.pnpm.clone(),
            program: inputs
                .pnpm
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            arg: "--version",
        },
    ]
}

fn output_version(stdout: &[u8], stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim()) {
        if let Some(version) = value.get("version").and_then(|v| v.as_str()) {
            return Some(version.to_string());
        }
    }
    parse_version(&text)
        .or_else(|| parse_version(&String::from_utf8_lossy(stderr)))
        .map(|(major, minor, patch)| format!("{major}.{minor}.{patch}"))
}

fn version_tuple(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts
        .next()
        .unwrap_or("0")
        .split(['-', '+'])
        .next()
        .unwrap_or("0")
        .parse()
        .ok()?;
    Some((major, minor, patch))
}

async fn probe_candidate(
    runner: &dyn ProcessRunner,
    candidate: &ToolCandidate,
    cancel: CancellationToken,
    language: &str,
) -> ExternalToolStatus {
    let label = candidate.label.to_string();
    let Some(program) = candidate.program.clone() else {
        return ExternalToolStatus {
            expected_package: candidate.expected_package.map(str::to_string),
            feature: candidate.feature.to_string(),
            id: candidate.id.to_string(),
            label,
            message: Some(
                localized(language, "未找到可执行文件", "Executable not found").to_string(),
            ),
            minimum_version: candidate.minimum_version.clone(),
            path: None,
            state: ExternalToolState::Missing,
            version: None,
        };
    };
    let mut spec = ProcessSpec::new(program);
    spec.args.push(candidate.arg.to_string());
    spec.timeout = VERSION_PROBE_TIMEOUT;
    spec.max_stdout = 64 * 1024;
    spec.max_stderr = 32 * 1024;
    match runner.run(spec, cancel.child_token()).await {
        Ok(output) => {
            let version_text = output_version(&output.stdout, &output.stderr);
            let path = candidate
                .path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned());
            if output.status != Some(0) {
                return ExternalToolStatus {
                    expected_package: candidate.expected_package.map(str::to_string),
                    feature: candidate.feature.to_string(),
                    id: candidate.id.to_string(),
                    label: label.clone(),
                    message: Some(
                        localized(
                            language,
                            "版本探测退出码非零",
                            "Version probe exited with a non-zero status",
                        )
                        .to_string(),
                    ),
                    minimum_version: candidate.minimum_version.clone(),
                    path,
                    state: ExternalToolState::Unverified,
                    version: version_text,
                };
            }
            let Some(actual_text) = version_text else {
                return ExternalToolStatus {
                    expected_package: candidate.expected_package.map(str::to_string),
                    feature: candidate.feature.to_string(),
                    id: candidate.id.to_string(),
                    label: label.clone(),
                    message: Some(
                        localized(
                            language,
                            "无法解析工具版本",
                            "Could not parse the tool version",
                        )
                        .to_string(),
                    ),
                    minimum_version: candidate.minimum_version.clone(),
                    path,
                    state: ExternalToolState::Unverified,
                    version: None,
                };
            };
            let (state, message) = match (
                version_tuple(&actual_text),
                candidate
                    .minimum_version
                    .as_deref()
                    .and_then(|minimum| version_tuple(minimum).map(|min| (minimum, min))),
            ) {
                (Some(actual), Some((minimum_text, minimum))) if actual < minimum => (
                    ExternalToolState::TooOld,
                    Some(if sms_config::is_english(language) {
                        format!("Requires {label} {minimum_text} or newer (current {actual_text})")
                    } else {
                        format!("需要 {label} {minimum_text} 或更高版本（当前 {actual_text}）")
                    }),
                ),
                (Some(_), _) => (ExternalToolState::Available, None),
                (None, _) => (
                    ExternalToolState::Unverified,
                    Some(if sms_config::is_english(language) {
                        format!("Could not compare version {actual_text}")
                    } else {
                        format!("无法比较版本 {actual_text}")
                    }),
                ),
            };
            ExternalToolStatus {
                expected_package: candidate.expected_package.map(str::to_string),
                feature: candidate.feature.to_string(),
                id: candidate.id.to_string(),
                label,
                message,
                minimum_version: candidate.minimum_version.clone(),
                path,
                state,
                version: Some(actual_text),
            }
        }
        Err(error) if error.message.contains("executable not found") => ExternalToolStatus {
            expected_package: candidate.expected_package.map(str::to_string),
            feature: candidate.feature.to_string(),
            id: candidate.id.to_string(),
            label,
            message: Some(error.message),
            minimum_version: candidate.minimum_version.clone(),
            path: candidate
                .path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            state: ExternalToolState::Missing,
            version: None,
        },
        Err(error) => ExternalToolStatus {
            expected_package: candidate.expected_package.map(str::to_string),
            feature: candidate.feature.to_string(),
            id: candidate.id.to_string(),
            label,
            message: Some(error.message),
            minimum_version: candidate.minimum_version.clone(),
            path: candidate
                .path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            state: ExternalToolState::Unverified,
            version: None,
        },
    }
}

/// Probe all external runtime dependencies without network or filesystem
/// writes. Missing or outdated tools are reported as status, never as startup
/// blockers.
pub async fn collect_external_tool_status(
    runner: &dyn ProcessRunner,
    inputs: &ExternalToolInputs,
    cancel: CancellationToken,
) -> ExternalToolsStatus {
    collect_external_tool_status_for_language(runner, inputs, cancel, "zh").await
}

/// Language-aware variant used by the desktop settings surface.
pub async fn collect_external_tool_status_for_language(
    runner: &dyn ProcessRunner,
    inputs: &ExternalToolInputs,
    cancel: CancellationToken,
    language: &str,
) -> ExternalToolsStatus {
    let mut tools = Vec::new();
    for candidate in candidates(inputs, language) {
        if cancel.is_cancelled() {
            tools.push(ExternalToolStatus {
                expected_package: candidate.expected_package.map(str::to_string),
                feature: candidate.feature.to_string(),
                id: candidate.id.to_string(),
                label: candidate.label.to_string(),
                message: Some(localized(language, "已取消", "Cancelled").to_string()),
                minimum_version: candidate.minimum_version.clone(),
                path: candidate
                    .path
                    .as_ref()
                    .map(|path| path.to_string_lossy().into_owned()),
                state: ExternalToolState::Unverified,
                version: None,
            });
            continue;
        }
        tools.push(probe_candidate(runner, &candidate, cancel.clone(), language).await);
    }
    ExternalToolsStatus {
        generated_at: Utc::now(),
        tools,
    }
}

/// Compatibility wrapper for callers that already resolved the UI language.
pub async fn collect_external_tool_status_with_language(
    runner: &dyn ProcessRunner,
    inputs: &ExternalToolInputs,
    cancel: CancellationToken,
    english: bool,
) -> ExternalToolsStatus {
    collect_external_tool_status_for_language(
        runner,
        inputs,
        cancel,
        if english { "en" } else { "zh" },
    )
    .await
}

/// Validate the compiled policy constants against `parity/tool_versions.json`.
pub fn verify_embedded_tool_policy() -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(TOOL_VERSIONS_JSON).map_err(|error| error.to_string())?;
    if value["external_runtime"]["git"]["minimum_version"].as_str() != Some(EXTERNAL_MINIMUM_GIT) {
        return Err("git minimum version drifted from parity/tool_versions.json".to_string());
    }
    if value["external_runtime"]["pnpm"]["minimum_version"].as_str() != Some(EXTERNAL_MINIMUM_PNPM)
    {
        return Err("pnpm minimum version drifted from parity/tool_versions.json".to_string());
    }
    if value["external_runtime"]["npx"]["minimum_version"].as_str() != Some(EXTERNAL_MINIMUM_NPX) {
        return Err("npx minimum version drifted from parity/tool_versions.json".to_string());
    }
    if value["npm"]["skills"]["spec"].as_str() != Some(SKILLS_SPEC) {
        return Err("skills package spec drifted from parity/tool_versions.json".to_string());
    }
    Ok(())
}

pub fn internal_cli_candidate(paths: &AppPaths) -> Vec<PathBuf> {
    let cli = executable_name("skill-mcp-studio-cli");
    vec![
        paths.resource_dir().join("binaries").join(&cli),
        paths.resource_dir().join(&cli),
    ]
}

/// Read-only runtime probes supplied by `sms-engine` to `sms-audit`.
///
/// These probes never write caches or probe files and never perform network
/// access. They expose the application startup recovery state and the embedded
/// external-tool policy for the diagnostics aggregation layer.
pub struct ServiceDiagnosticProbe {
    paths: AppPaths,
    recovery_error: Option<AppError>,
    clock: Arc<dyn Clock>,
    language: String,
}

impl ServiceDiagnosticProbe {
    pub fn new(paths: AppPaths, recovery_error: Option<AppError>, clock: Arc<dyn Clock>) -> Self {
        Self {
            paths,
            recovery_error,
            clock,
            language: "zh".to_string(),
        }
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    pub fn with_system_clock(paths: AppPaths, recovery_error: Option<AppError>) -> Self {
        Self::new(paths, recovery_error, Arc::new(SystemClock))
    }

    fn result(
        &self,
        id: &str,
        status: ProbeStatus,
        summary: impl Into<String>,
        details: Vec<String>,
    ) -> DiagnosticProbeResult {
        DiagnosticProbeResult {
            id: id.to_string(),
            status,
            summary: summary.into(),
            details,
            duration_ms: 0,
            checked_at: self.clock.now(),
        }
    }

    fn english(&self) -> bool {
        sms_config::is_english(&self.language)
    }

    fn pick(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.english() {
            en
        } else {
            zh
        }
    }
}

impl DiagnosticProbe for ServiceDiagnosticProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        vec![
            ProbeDescriptor {
                id: "engine.transaction_recovery".to_string(),
                label: self
                    .pick("事务恢复状态", "Transaction recovery state")
                    .to_string(),
                layer: "L2 资源".to_string(),
                requires_network: false,
                read_only: true,
                timeout_ms: 1_000,
            },
            ProbeDescriptor {
                id: "engine.storage_layout".to_string(),
                label: self
                    .pick("数据目录布局", "Data directory layout")
                    .to_string(),
                layer: "L2 资源".to_string(),
                requires_network: false,
                read_only: true,
                timeout_ms: 1_000,
            },
            ProbeDescriptor {
                id: "engine.tool_policy".to_string(),
                label: self
                    .pick("外部工具策略", "External tool policy")
                    .to_string(),
                layer: "L1 环境".to_string(),
                requires_network: false,
                read_only: true,
                timeout_ms: 1_000,
            },
        ]
    }

    fn run_probe(&self, id: &str) -> Result<DiagnosticProbeResult, AppError> {
        match id {
            "engine.transaction_recovery" => match &self.recovery_error {
                None => Ok(self.result(
                    id,
                    ProbeStatus::Ok,
                    self.pick(
                        "待恢复事务已检查：无阻塞",
                        "Pending recovery checked: no blockers",
                    ),
                    vec!["FileTransaction::recover_pending succeeded".to_string()],
                )),
                Some(error) => Ok(self.result(
                    id,
                    ProbeStatus::Failed,
                    self.pick("待恢复事务阻断写入", "Pending recovery blocks writes"),
                    vec![
                        format!("code={}", error.code),
                        format!("message={}", error.message),
                    ],
                )),
            },
            "engine.storage_layout" => {
                let data_root = self.paths.data_root();
                let status = if data_root.is_dir() {
                    ProbeStatus::Ok
                } else {
                    ProbeStatus::Warning
                };
                let summary = if data_root.is_dir() {
                    self.pick("数据目录已就绪", "Data directory is ready")
                } else {
                    self.pick(
                        "数据目录尚未创建（首次写入时创建）",
                        "Data directory does not exist yet (created on first write)",
                    )
                };
                Ok(self.result(
                    id,
                    status,
                    summary,
                    vec![format!("data_root={}", data_root.display())],
                ))
            }
            "engine.tool_policy" => match verify_embedded_tool_policy() {
                Ok(()) => Ok(self.result(
                    id,
                    ProbeStatus::Ok,
                    self.pick(
                        "编译期工具策略与 parity 基线一致",
                        "Embedded tool policy matches the parity baseline",
                    ),
                    vec![format!("skills spec={SKILLS_SPEC}")],
                )),
                Err(reason) => Ok(self.result(
                    id,
                    ProbeStatus::Failed,
                    self.pick(
                        "编译期工具策略与 parity 基线不一致",
                        "Embedded tool policy differs from the parity baseline",
                    ),
                    vec![reason],
                )),
            },
            other => Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("unknown diagnostic probe: {other}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_policy_matches_tool_versions_json() {
        verify_embedded_tool_policy().unwrap();
    }

    #[test]
    fn version_parser_accepts_json_and_tool_output() {
        assert_eq!(
            output_version(br#"{"version":"1.2.3","build":9}"#, b""),
            Some("1.2.3".to_string())
        );
        assert_eq!(
            output_version(b"git version 2.43.0", b""),
            Some("2.43.0".to_string())
        );
        assert_eq!(
            output_version(b"v20.11.1\n", b""),
            Some("20.11.1".to_string())
        );
    }
}
