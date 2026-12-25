use std::collections::BTreeMap;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use sms_ai::config::AiConfigStore;
use sms_ai::model_specs::{
    builtin_spec, guess_from_name, ModelSpec, UNKNOWN_CONTEXT_WINDOW, UNKNOWN_MAX_OUTPUT,
};
use sms_config::bootstrap::load_discovered;
use sms_config::registry::normalized_name;
use sms_config::yaml_doc::parse_yaml_tolerant;
use sms_contracts::diagnostics::{
    DiagnosticCheck, DiagnosticProbe, DiagnosticProbeResult, DiagnosticReport, DiagnosticsRequest,
    ProbeStatus, UiDiagnosticGroup,
};
use sms_contracts::AppError;
use sms_foundation::paths::{is_link_like, AppMode, AppPaths};

pub const CLI_LAYERS: [&str; 5] = ["L1 环境", "L2 资源", "L3 配置", "L4 业务", "L5 AI"];
pub const GUI_GROUPS: [&str; 3] = ["R 宿主", "P 诊断", "W 界面"];

pub const LEVEL_OK: &str = "ok";
pub const LEVEL_WARN: &str = "warn";
pub const LEVEL_FAIL: &str = "fail";
pub const LEVEL_UNVERIFIED: &str = "unverified";
pub const LEVEL_SKIPPED: &str = "skipped";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Writability {
    Writable,
    ReadOnly,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InventorySummary {
    pub clients_with_skill_dirs: usize,
    pub dsh_plugins: usize,
    pub installed_clients: usize,
    pub managed_clients: usize,
    pub mcp_endpoints: usize,
    pub skills: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelSpecReport {
    pub context_window: u64,
    pub max_output: u64,
    pub model: String,
    pub source: String,
}

impl From<&ModelSpec> for ModelSpecReport {
    fn from(spec: &ModelSpec) -> Self {
        Self {
            context_window: spec.context_window,
            max_output: spec.max_output,
            model: spec.model.clone(),
            source: spec.source.clone(),
        }
    }
}

#[derive(Clone)]
pub struct DiagnosticsContext {
    pub app_full: String,
    pub app_version: String,
    pub inventory: Option<InventorySummary>,
    pub language: String,
    pub model_spec: Option<ModelSpecReport>,
    pub paths: AppPaths,
    pub probes: Vec<Arc<dyn DiagnosticProbe>>,
}

impl DiagnosticsContext {
    pub fn new(paths: AppPaths) -> Self {
        let version = env!("CARGO_PKG_VERSION").to_string();
        Self {
            app_full: version.clone(),
            app_version: version,
            inventory: None,
            language: "zh".to_string(),
            model_spec: None,
            paths,
            probes: Vec::new(),
        }
    }

    pub fn with_inventory(mut self, inventory: InventorySummary) -> Self {
        self.inventory = Some(inventory);
        self
    }

    pub fn with_language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    pub fn with_model_spec(mut self, model_spec: ModelSpecReport) -> Self {
        self.model_spec = Some(model_spec);
        self
    }

    pub fn with_probe(mut self, probe: Arc<dyn DiagnosticProbe>) -> Self {
        self.probes.push(probe);
        self
    }

    pub fn with_app_version(mut self, version: impl Into<String>, full: impl Into<String>) -> Self {
        self.app_version = version.into();
        self.app_full = full.into();
        self
    }
}

pub fn writability_check(path: &Path) -> Writability {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(_) => return Writability::Unverified,
    };
    if is_link_like(&metadata) || !metadata.is_dir() {
        return Writability::Unverified;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = metadata.permissions().mode();
        if metadata.permissions().readonly() || (mode & 0o222) == 0 {
            return Writability::ReadOnly;
        }
        if (mode & 0o200) != 0 {
            return Writability::Writable;
        }
        Writability::Unverified
    }
    #[cfg(windows)]
    {
        if metadata.permissions().readonly() {
            Writability::ReadOnly
        } else {
            Writability::Writable
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = metadata;
        Writability::Unverified
    }
}

pub fn run(context: &DiagnosticsContext) -> DiagnosticReport {
    run_diagnostics(&DiagnosticsRequest { layers: Vec::new() }, context)
}

pub fn run_diagnostics(
    request: &DiagnosticsRequest,
    context: &DiagnosticsContext,
) -> DiagnosticReport {
    let english = sms_config::is_english(&context.language);
    let selected = selected_layers(&request.layers);
    let mut layer_checks: BTreeMap<&'static str, Vec<DiagnosticCheck>> = BTreeMap::new();
    for layer in CLI_LAYERS {
        if !selected.contains(&layer) {
            continue;
        }
        let checks = run_layer_isolated_with(layer, english, || match layer {
            "L1 环境" => env_checks(context),
            "L2 资源" => resource_checks(context),
            "L3 配置" => config_checks(context),
            "L4 业务" => business_checks(context),
            "L5 AI" => ai_checks(context),
            _ => Ok(Vec::new()),
        });
        layer_checks.insert(layer, checks);
    }

    for probe in &context.probes {
        collect_probe_checks(probe.as_ref(), &selected, english, &mut layer_checks);
    }

    let mut checks = Vec::new();
    for layer in CLI_LAYERS {
        if let Some(mut items) = layer_checks.remove(layer) {
            checks.append(&mut items);
        }
    }

    let verdict = if checks.iter().any(|check| check.level == LEVEL_FAIL) {
        LEVEL_FAIL
    } else if checks
        .iter()
        .any(|check| matches!(check.level.as_str(), LEVEL_WARN | LEVEL_UNVERIFIED))
    {
        LEVEL_WARN
    } else {
        LEVEL_OK
    };

    let host_checks: Vec<String> = checks
        .iter()
        .filter(|check| check.layer == "L1 环境")
        .map(|check| check.id.clone())
        .collect();
    let host_ok = checks
        .iter()
        .filter(|check| check.layer == "L1 环境")
        .all(|check| matches!(check.level.as_str(), LEVEL_OK | LEVEL_SKIPPED));
    let all_ids: Vec<String> = checks.iter().map(|check| check.id.clone()).collect();
    let groups = vec![
        UiDiagnosticGroup {
            checks: host_checks.clone(),
            count: host_checks.len(),
            id: display_group(GUI_GROUPS[0], english),
            ok: host_ok,
        },
        UiDiagnosticGroup {
            checks: all_ids.clone(),
            count: all_ids.len(),
            id: display_group(GUI_GROUPS[1], english),
            ok: verdict == LEVEL_OK,
        },
        UiDiagnosticGroup {
            checks: Vec::new(),
            count: 0,
            id: display_group(GUI_GROUPS[2], english),
            ok: true,
        },
    ];
    if english {
        for check in &mut checks {
            check.layer = display_layer(&check.layer, true);
        }
    }

    DiagnosticReport {
        checks,
        generated_at: Utc::now(),
        groups,
        verdict: verdict.to_string(),
    }
}

fn selected_layers(raw: &[String]) -> Vec<&'static str> {
    if raw.is_empty() {
        return CLI_LAYERS.to_vec();
    }
    let mut selected = Vec::new();
    for value in raw {
        for part in value.split(',') {
            if let Some(layer) = normalize_layer(part) {
                if !selected.contains(&layer) {
                    selected.push(layer);
                }
            }
        }
    }
    if selected.is_empty() {
        CLI_LAYERS.to_vec()
    } else {
        selected
    }
}

fn normalize_layer(raw: &str) -> Option<&'static str> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if value == CLI_LAYERS[0]
        || value.starts_with("L1")
        || value == "环境"
        || value.eq_ignore_ascii_case("environment")
    {
        return Some(CLI_LAYERS[0]);
    }
    if value == CLI_LAYERS[1]
        || value.starts_with("L2")
        || value == "资源"
        || value.eq_ignore_ascii_case("resources")
    {
        return Some(CLI_LAYERS[1]);
    }
    if value == CLI_LAYERS[2]
        || value.starts_with("L3")
        || value == "配置"
        || value.eq_ignore_ascii_case("configuration")
    {
        return Some(CLI_LAYERS[2]);
    }
    if value == CLI_LAYERS[3]
        || value.starts_with("L4")
        || value == "业务"
        || value.eq_ignore_ascii_case("business")
    {
        return Some(CLI_LAYERS[3]);
    }
    if value == CLI_LAYERS[4] || value.starts_with("L5") || value.eq_ignore_ascii_case("ai") {
        return Some(CLI_LAYERS[4]);
    }
    None
}

pub fn run_layer_isolated<F>(layer: &'static str, checks: F) -> Vec<DiagnosticCheck>
where
    F: FnOnce() -> Result<Vec<DiagnosticCheck>, AppError>,
{
    run_layer_isolated_with(layer, false, checks)
}

fn run_layer_isolated_with<F>(layer: &'static str, english: bool, checks: F) -> Vec<DiagnosticCheck>
where
    F: FnOnce() -> Result<Vec<DiagnosticCheck>, AppError>,
{
    match catch_unwind(AssertUnwindSafe(checks)) {
        Ok(Ok(items)) => items,
        Ok(Err(error)) => vec![check(
            format!("layer.{}", layer_code(layer)),
            layer,
            layer,
            LEVEL_FAIL,
            if english {
                format!("Layer check failed: {}", error.message)
            } else {
                format!("该层检查失败：{}", error.message)
            },
            false,
        )],
        Err(payload) => {
            let message = panic_message(payload);
            vec![check(
                format!("layer.{}", layer_code(layer)),
                layer,
                layer,
                LEVEL_FAIL,
                if english {
                    format!("Layer check panicked: {message}")
                } else {
                    format!("该层检查异常：{message}")
                },
                false,
            )]
        }
    }
}

fn collect_probe_checks(
    probe: &dyn DiagnosticProbe,
    selected: &[&'static str],
    english: bool,
    layer_checks: &mut BTreeMap<&'static str, Vec<DiagnosticCheck>>,
) {
    let descriptors = match catch_unwind(AssertUnwindSafe(|| probe.probes())) {
        Ok(descriptors) => descriptors,
        Err(payload) => {
            let message = panic_message(payload);
            if selected.contains(&"L4 业务") {
                layer_checks.entry("L4 业务").or_default().push(check(
                    "probe.describe",
                    "L4 业务",
                    if english {
                        "Diagnostic probe"
                    } else {
                        "诊断探针"
                    },
                    LEVEL_FAIL,
                    if english {
                        format!("Probe description panicked: {message}")
                    } else {
                        format!("探针描述异常：{message}")
                    },
                    false,
                ));
            }
            return;
        }
    };
    for descriptor in descriptors {
        let layer = normalize_layer(&descriptor.layer).unwrap_or("L4 业务");
        if !selected.contains(&layer) {
            continue;
        }
        if descriptor.requires_network || !descriptor.read_only {
            layer_checks.entry(layer).or_default().push(check(
                format!("probe.{}", descriptor.id),
                layer,
                &descriptor.label,
                LEVEL_SKIPPED,
                if english {
                    "Read-only diagnostics skipped a network or non-read-only probe"
                } else {
                    "只读诊断跳过联网或非只读探针"
                },
                false,
            ));
            continue;
        }
        let result = catch_unwind(AssertUnwindSafe(|| probe.run_probe(&descriptor.id)));
        let diagnostic = match result {
            Ok(Ok(result)) => probe_result_check(&descriptor.label, layer, result, english),
            Ok(Err(error)) => check(
                format!("probe.{}", descriptor.id),
                layer,
                &descriptor.label,
                LEVEL_FAIL,
                if english {
                    format!("Probe failed: {}", error.message)
                } else {
                    format!("探针执行失败：{}", error.message)
                },
                false,
            ),
            Err(payload) => check(
                format!("probe.{}", descriptor.id),
                layer,
                &descriptor.label,
                LEVEL_FAIL,
                if english {
                    format!("Probe panicked: {}", panic_message(payload))
                } else {
                    format!("探针异常隔离：{}", panic_message(payload))
                },
                false,
            ),
        };
        layer_checks.entry(layer).or_default().push(diagnostic);
    }
}

fn probe_result_check(
    title: &str,
    layer: &'static str,
    result: DiagnosticProbeResult,
    english: bool,
) -> DiagnosticCheck {
    let level = match result.status {
        ProbeStatus::Ok => LEVEL_OK,
        ProbeStatus::Warning => LEVEL_WARN,
        ProbeStatus::Failed => LEVEL_FAIL,
        ProbeStatus::Unverified => LEVEL_UNVERIFIED,
        ProbeStatus::Skipped => LEVEL_SKIPPED,
    };
    let mut detail = result.summary;
    if !result.details.is_empty() {
        if !detail.is_empty() {
            detail.push_str(if english { "; " } else { "；" });
        }
        detail.push_str(&result.details.join(if english { "; " } else { "；" }));
    }
    check(result.id, layer, title, level, detail, false)
}

fn pick<'a>(english: bool, zh: &'a str, en: &'a str) -> &'a str {
    if english {
        en
    } else {
        zh
    }
}

fn display_layer(layer: &str, english: bool) -> String {
    if !english {
        return layer.to_string();
    }
    match layer {
        "L1 环境" => "L1 Environment",
        "L2 资源" => "L2 Resources",
        "L3 配置" => "L3 Configuration",
        "L4 业务" => "L4 Business",
        "L5 AI" => "L5 AI",
        _ => layer,
    }
    .to_string()
}

fn display_group(group: &str, english: bool) -> String {
    if !english {
        return group.to_string();
    }
    match group {
        "R 宿主" => "R Host",
        "P 诊断" => "P Diagnostics",
        "W 界面" => "W UI",
        _ => group,
    }
    .to_string()
}

fn env_checks(context: &DiagnosticsContext) -> Result<Vec<DiagnosticCheck>, AppError> {
    let english = sms_config::is_english(&context.language);
    let mut checks = vec![
        check(
            "env.platform",
            CLI_LAYERS[0],
            pick(english, "操作系统", "Operating system"),
            LEVEL_OK,
            format!("{}  ({})", std::env::consts::OS, std::env::consts::ARCH),
            false,
        ),
        check(
            "env.runtime",
            CLI_LAYERS[0],
            pick(english, "运行形态", "Runtime mode"),
            LEVEL_OK,
            match context.paths.mode() {
                AppMode::Installed => pick(english, "安装态运行", "Installed mode"),
                AppMode::Source => pick(english, "源码运行", "Source mode"),
            },
            false,
        ),
    ];
    if context.paths.mode() == AppMode::Source {
        checks.push(check(
            "env.source_root",
            CLI_LAYERS[0],
            pick(english, "源码模式", "Source mode"),
            LEVEL_OK,
            pick(
                english,
                "使用注入的 AppPaths，不依赖外部脚本",
                "Uses injected AppPaths without external scripts",
            ),
            false,
        ));
    }
    Ok(checks)
}

fn resource_checks(context: &DiagnosticsContext) -> Result<Vec<DiagnosticCheck>, AppError> {
    let english = sms_config::is_english(&context.language);
    let mut checks = Vec::new();
    match find_locale_file(&context.paths) {
        Some(path) => match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(serde_json::Value::Object(object)) => {
                    let keys = object.len();
                    if keys < 100 {
                        checks.push(check(
                            "res.locale",
                            CLI_LAYERS[1],
                            pick(english, "内置语言包", "Built-in locale pack"),
                            LEVEL_WARN,
                            if english {
                                format!(
                                    "Locale pack has only {keys} keys and may be truncated; reinstall or complete it"
                                )
                            } else {
                                format!("语言包只有 {keys} 个键，可能被截断；建议重新安装或补全")
                            },
                            true,
                        ));
                    } else {
                        checks.push(check(
                            "res.locale",
                            CLI_LAYERS[1],
                            pick(english, "内置语言包", "Built-in locale pack"),
                            LEVEL_OK,
                            if english {
                                format!("{keys} keys ({})", path.display())
                            } else {
                                format!("{keys} 个键 ({})", path.display())
                            },
                            false,
                        ));
                    }
                }
                _ => checks.push(check(
                    "res.locale",
                    CLI_LAYERS[1],
                    pick(english, "内置语言包", "Built-in locale pack"),
                    LEVEL_FAIL,
                    if english {
                        format!("Invalid locale pack format: {}; reinstall", path.display())
                    } else {
                        format!("语言包格式无效：{}；请重新安装", path.display())
                    },
                    true,
                )),
            },
            Err(error) => checks.push(check(
                "res.locale",
                CLI_LAYERS[1],
                pick(english, "内置语言包", "Built-in locale pack"),
                LEVEL_FAIL,
                if english {
                    format!("Cannot read locale pack: {error}; reinstall")
                } else {
                    format!("无法读取语言包：{error}；请重新安装")
                },
                true,
            )),
        },
        None => match embedded_locale_keys() {
            Some(keys) if keys >= 100 => checks.push(check(
                "res.locale",
                CLI_LAYERS[1],
                pick(english, "内置语言包", "Built-in locale pack"),
                LEVEL_OK,
                if english {
                    format!("{keys} keys (embedded)")
                } else {
                    format!("{keys} 个键（编译期内嵌）")
                },
                false,
            )),
            Some(keys) => checks.push(check(
                "res.locale",
                CLI_LAYERS[1],
                pick(english, "内置语言包", "Built-in locale pack"),
                LEVEL_WARN,
                if english {
                    format!(
                        "Embedded locale pack has only {keys} keys and may be truncated; reinstall or complete it"
                    )
                } else {
                    format!("编译期内嵌语言包只有 {keys} 个键，可能被截断；建议重新安装或补全")
                },
                true,
            )),
            None => checks.push(check(
                "res.locale",
                CLI_LAYERS[1],
                pick(english, "内置语言包", "Built-in locale pack"),
                LEVEL_FAIL,
                pick(
                    english,
                    "未找到 zh.json，且编译期内嵌语言包不可用；请重新安装或确认资源目录完整",
                    "zh.json not found and the embedded locale pack is unavailable; reinstall or verify the resource directory",
                ),
                true,
            )),
        },
    }
    let version = context.app_version.trim();
    if version.is_empty() || version == "0.0.0" {
        checks.push(check(
            "res.version",
            CLI_LAYERS[1],
            pick(english, "版本号", "Version"),
            LEVEL_WARN,
            pick(
                english,
                "读不到有效版本号；建议重新安装或检查 version.json",
                "No valid version found; reinstall or check version.json",
            ),
            true,
        ));
    } else {
        checks.push(check(
            "res.version",
            CLI_LAYERS[1],
            pick(english, "版本号", "Version"),
            LEVEL_OK,
            if context.app_full.trim().is_empty() {
                version.to_string()
            } else {
                context.app_full.clone()
            },
            false,
        ));
    }
    if context.paths.mode() == AppMode::Installed {
        match std::env::current_exe() {
            Ok(path) if path.is_file() => checks.push(check(
                "res.self",
                CLI_LAYERS[1],
                pick(english, "内置 CLI 自身", "Bundled CLI"),
                LEVEL_OK,
                path.display().to_string(),
                false,
            )),
            Ok(path) => checks.push(check(
                "res.self",
                CLI_LAYERS[1],
                pick(english, "内置 CLI 自身", "Bundled CLI"),
                LEVEL_WARN,
                if english {
                    format!("Current executable is unavailable: {}", path.display())
                } else {
                    format!("当前可执行文件不可用：{}", path.display())
                },
                true,
            )),
            Err(error) => checks.push(check(
                "res.self",
                CLI_LAYERS[1],
                pick(english, "内置 CLI 自身", "Bundled CLI"),
                LEVEL_UNVERIFIED,
                if english {
                    format!("Cannot verify current executable: {error}")
                } else {
                    format!("无法确认当前可执行文件：{error}")
                },
                false,
            )),
        }
    }
    Ok(checks)
}

fn config_checks(context: &DiagnosticsContext) -> Result<Vec<DiagnosticCheck>, AppError> {
    let english = sms_config::is_english(&context.language);
    let paths = &context.paths;
    let mut checks = Vec::new();
    let data_root = paths.data_root();
    match fs::symlink_metadata(data_root) {
        Ok(metadata) if is_link_like(&metadata) || !metadata.is_dir() => checks.push(check(
            "cfg.datadir",
            CLI_LAYERS[2],
            pick(english, "数据目录", "Data directory"),
            LEVEL_FAIL,
            if english {
                format!(
                    "Data directory is not a regular directory: {}; check the path settings",
                    data_root.display()
                )
            } else {
                format!(
                    "数据目录不是普通目录：{}；请检查路径设置",
                    data_root.display()
                )
            },
            true,
        )),
        Ok(_) => checks.push(check(
            "cfg.datadir",
            CLI_LAYERS[2],
            pick(english, "数据目录", "Data directory"),
            LEVEL_OK,
            data_root.display().to_string(),
            false,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => checks.push(check(
            "cfg.datadir",
            CLI_LAYERS[2],
            pick(english, "数据目录", "Data directory"),
            LEVEL_WARN,
            if english {
                format!(
                    "Data directory does not exist yet: {}; it will be created on first write",
                    data_root.display()
                )
            } else {
                format!(
                    "数据目录尚未创建：{}；首次写入时会创建",
                    data_root.display()
                )
            },
            true,
        )),
        Err(error) => checks.push(check(
            "cfg.datadir",
            CLI_LAYERS[2],
            pick(english, "数据目录", "Data directory"),
            LEVEL_FAIL,
            if english {
                format!("Cannot inspect data directory: {error}; check permissions")
            } else {
                format!("无法检查数据目录：{error}；请检查权限")
            },
            true,
        )),
    }
    match writability_check(data_root) {
        Writability::Writable => checks.push(check(
            "cfg.writable",
            CLI_LAYERS[2],
            pick(english, "数据目录可写", "Data directory writable"),
            LEVEL_OK,
            pick(
                english,
                "只读权限/属性检查通过；未创建探针文件",
                "Read-only permission/attribute check passed; no probe file created",
            ),
            false,
        )),
        Writability::ReadOnly => checks.push(check(
            "cfg.writable",
            CLI_LAYERS[2],
            pick(english, "数据目录可写", "Data directory writable"),
            LEVEL_FAIL,
            pick(
                english,
                "数据目录为只读；请检查目录权限或挂载属性",
                "Data directory is read-only; check permissions or mount attributes",
            ),
            true,
        )),
        Writability::Unverified => checks.push(check(
            "cfg.writable",
            CLI_LAYERS[2],
            pick(english, "数据目录可写", "Data directory writable"),
            LEVEL_UNVERIFIED,
            pick(
                english,
                "无法仅凭只读权限/属性确认可写性；未创建探针文件",
                "Cannot confirm writability from permissions/attributes alone; no probe file created",
            ),
            false,
        )),
    }
    match fs::read_to_string(paths.config_path()) {
        Ok(raw) => match parse_yaml_tolerant(&raw) {
            Ok(serde_json::Value::Object(object)) => checks.push(check(
                "cfg.file",
                CLI_LAYERS[2],
                pick(english, "配置文件", "Configuration file"),
                LEVEL_OK,
                if english {
                    format!(
                        "{} ({} top-level keys)",
                        paths.config_path().display(),
                        object.len()
                    )
                } else {
                    format!(
                        "{}（{} 个顶级键）",
                        paths.config_path().display(),
                        object.len()
                    )
                },
                false,
            )),
            Ok(_) => checks.push(check(
                "cfg.file",
                CLI_LAYERS[2],
                pick(english, "配置文件", "Configuration file"),
                LEVEL_FAIL,
                if english {
                    format!(
                        "{}: YAML root must be a mapping; fix the configuration",
                        paths.config_path().display()
                    )
                } else {
                    format!(
                        "{}：YAML 根节点必须是映射；请修复配置",
                        paths.config_path().display()
                    )
                },
                true,
            )),
            Err(error) => checks.push(check(
                "cfg.file",
                CLI_LAYERS[2],
                pick(english, "配置文件", "Configuration file"),
                LEVEL_FAIL,
                if english {
                    format!(
                        "YAML parse failed: {}; check indentation or fix the file",
                        error.message
                    )
                } else {
                    format!("YAML 解析失败：{}；请检查缩进或修复该文件", error.message)
                },
                true,
            )),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => checks.push(check(
            "cfg.file",
            CLI_LAYERS[2],
            pick(english, "配置文件", "Configuration file"),
            LEVEL_WARN,
            if english {
                format!(
                    "Not found: {} (generated automatically on first run)",
                    paths.config_path().display()
                )
            } else {
                format!(
                    "不存在：{}（首次运行会自动生成）",
                    paths.config_path().display()
                )
            },
            true,
        )),
        Err(error) => checks.push(check(
            "cfg.file",
            CLI_LAYERS[2],
            pick(english, "配置文件", "Configuration file"),
            LEVEL_FAIL,
            if english {
                format!("Cannot read configuration file: {error}; check permissions")
            } else {
                format!("无法读取配置文件：{error}；请检查文件权限")
            },
            true,
        )),
    }
    let ai_path = paths.ai_config_path();
    match fs::symlink_metadata(&ai_path) {
        Ok(metadata) if !is_link_like(&metadata) && metadata.is_file() => checks.push(check(
            "cfg.ai",
            CLI_LAYERS[2],
            pick(english, "AI 配置", "AI configuration"),
            LEVEL_OK,
            ai_path.display().to_string(),
            false,
        )),
        Ok(_) => checks.push(check(
            "cfg.ai",
            CLI_LAYERS[2],
            pick(english, "AI 配置", "AI configuration"),
            LEVEL_WARN,
            pick(
                english,
                "AI 配置路径不是普通文件；请在设置页重新保存",
                "AI configuration path is not a regular file; save it again in Settings",
            ),
            true,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => checks.push(check(
            "cfg.ai",
            CLI_LAYERS[2],
            pick(english, "AI 配置", "AI configuration"),
            LEVEL_WARN,
            pick(
                english,
                "尚未配置；请在设置页填写端点与密钥",
                "Not configured; enter an endpoint and key in Settings",
            ),
            true,
        )),
        Err(error) => checks.push(check(
            "cfg.ai",
            CLI_LAYERS[2],
            pick(english, "AI 配置", "AI configuration"),
            LEVEL_WARN,
            if english {
                format!("Cannot inspect AI configuration: {error}")
            } else {
                format!("无法检查 AI 配置：{error}")
            },
            false,
        )),
    }
    Ok(checks)
}

fn business_checks(context: &DiagnosticsContext) -> Result<Vec<DiagnosticCheck>, AppError> {
    let english = sms_config::is_english(&context.language);
    let inventory = context
        .inventory
        .clone()
        .unwrap_or_else(|| derive_inventory(&context.paths));
    let healthy =
        inventory.managed_clients > 0 || inventory.installed_clients > 0 || inventory.skills > 0;
    let detail = if english {
        format!(
            "Managed clients {} (installed {}, with skill dirs {}) · skills {} · MCP {} · DSH {}",
            inventory.managed_clients,
            inventory.installed_clients,
            inventory.clients_with_skill_dirs,
            inventory.skills,
            inventory.mcp_endpoints,
            inventory.dsh_plugins
        )
    } else {
        format!(
            "受管客户端 {}（已装 {}，其中有技能目录 {}）· 技能 {} · MCP {} · DSH {}",
            inventory.managed_clients,
            inventory.installed_clients,
            inventory.clients_with_skill_dirs,
            inventory.skills,
            inventory.mcp_endpoints,
            inventory.dsh_plugins
        )
    };
    Ok(vec![check(
        "biz.inventory",
        CLI_LAYERS[3],
        pick(english, "本机探测", "Local inventory"),
        if healthy { LEVEL_OK } else { LEVEL_WARN },
        if healthy {
            detail
        } else if english {
            format!(
                "{detail}; check client configuration in Settings, or enable auto-discovery and verify scan paths"
            )
        } else {
            format!("{detail}；请在设置中检查客户端配置，或开启自动发现并核对扫描路径")
        },
        !healthy,
    )])
}

fn ai_checks(context: &DiagnosticsContext) -> Result<Vec<DiagnosticCheck>, AppError> {
    let english = sms_config::is_english(&context.language);
    let mut checks = Vec::new();
    let config = AiConfigStore::new(context.paths.clone()).load();
    match config {
        Ok(config) => {
            if config.is_ready() {
                checks.push(check(
                    "ai.ready",
                    CLI_LAYERS[4],
                    pick(english, "AI 接入", "AI integration"),
                    LEVEL_OK,
                    format!(
                        "{} @ {}",
                        config.model,
                        config.endpoint_label().unwrap_or_else(|| pick(
                            english,
                            "已配置",
                            "configured"
                        )
                        .to_string())
                    ),
                    false,
                ));
            } else {
                let mut missing = Vec::new();
                if config.api_key.is_empty() {
                    missing.push("API Key");
                }
                if config.model.trim().is_empty() {
                    missing.push(pick(english, "模型", "model"));
                }
                if config.base_url.trim().is_empty() {
                    missing.push(pick(english, "端点地址", "endpoint URL"));
                }
                let detail = if missing.is_empty() {
                    pick(
                        english,
                        "AI 接入未启用；请在设置页启用或填写后保存",
                        "AI integration is not enabled; enable it or fill it in and save in Settings",
                    )
                    .to_string()
                } else if english {
                    format!(
                        "Missing: {}; fill it in and save in Settings",
                        missing.join(", ")
                    )
                } else {
                    format!("缺：{}；请在设置页填写后保存", missing.join("、"))
                };
                checks.push(check(
                    "ai.ready",
                    CLI_LAYERS[4],
                    pick(english, "AI 接入", "AI integration"),
                    LEVEL_WARN,
                    detail,
                    true,
                ));
            }
            if let Some(report) = &context.model_spec {
                checks.push(model_spec_check(report, english));
            } else if config.model.trim().is_empty() {
                checks.push(check(
                    "ai.spec",
                    CLI_LAYERS[4],
                    pick(english, "模型容量", "Model capacity"),
                    LEVEL_WARN,
                    pick(
                        english,
                        "尚未配置模型；请在设置页填写模型或手动设置上下文与输出上限",
                        "No model configured; enter a model in Settings or set context/output limits manually",
                    ),
                    true,
                ));
            } else {
                let discovered =
                    builtin_spec(&config.model).or_else(|| guess_from_name(&config.model));
                let report = match discovered {
                    Some(spec) => ModelSpecReport {
                        context_window: config
                            .context_window
                            .filter(|value| *value > 0)
                            .unwrap_or(spec.context_window),
                        max_output: config
                            .max_output_tokens
                            .filter(|value| *value > 0)
                            .unwrap_or(spec.max_output),
                        model: spec.model,
                        source: spec.source,
                    },
                    None if config.context_window.unwrap_or(0) > 0
                        || config.max_output_tokens.unwrap_or(0) > 0 =>
                    {
                        ModelSpecReport {
                            context_window: config.context_window.unwrap_or(UNKNOWN_CONTEXT_WINDOW),
                            max_output: config.max_output_tokens.unwrap_or(UNKNOWN_MAX_OUTPUT),
                            model: config.model.clone(),
                            source: "config".to_string(),
                        }
                    }
                    None => {
                        checks.push(check(
                            "ai.spec",
                            CLI_LAYERS[4],
                            pick(english, "模型容量", "Model capacity"),
                            LEVEL_WARN,
                            pick(
                                english,
                                "模型容量未识别；请在设置里填写上下文与输出上限",
                                "Model capacity unknown; enter context and output limits in Settings",
                            ),
                            true,
                        ));
                        checks.push(check(
                            "ai.offline",
                            CLI_LAYERS[4],
                            pick(english, "离线诊断", "Offline diagnostics"),
                            LEVEL_OK,
                            pick(
                                english,
                                "未发送任何网络请求",
                                "No network requests were sent",
                            ),
                            false,
                        ));
                        return Ok(checks);
                    }
                };
                checks.push(model_spec_check(&report, english));
            }
        }
        Err(error) => {
            checks.push(check(
                "ai.ready",
                CLI_LAYERS[4],
                pick(english, "AI 接入", "AI integration"),
                LEVEL_WARN,
                if english {
                    format!(
                        "Cannot read AI configuration: {}; save it again in Settings",
                        error.message
                    )
                } else {
                    format!("AI 配置无法读取：{}；请在设置页重新保存", error.message)
                },
                true,
            ));
            if let Some(report) = &context.model_spec {
                checks.push(model_spec_check(report, english));
            } else {
                checks.push(check(
                    "ai.spec",
                    CLI_LAYERS[4],
                    pick(english, "模型容量", "Model capacity"),
                    LEVEL_UNVERIFIED,
                    pick(
                        english,
                        "无法读取模型配置，未进行任何联网探测",
                        "Cannot read model configuration; no network probe was performed",
                    ),
                    false,
                ));
            }
        }
    }
    checks.push(check(
        "ai.offline",
        CLI_LAYERS[4],
        pick(english, "离线诊断", "Offline diagnostics"),
        LEVEL_OK,
        pick(
            english,
            "未发送任何网络请求",
            "No network requests were sent",
        ),
        false,
    ));
    Ok(checks)
}

fn model_spec_check(report: &ModelSpecReport, english: bool) -> DiagnosticCheck {
    let ok = report.context_window >= 32_000;
    check(
        "ai.spec",
        CLI_LAYERS[4],
        pick(english, "模型容量", "Model capacity"),
        if ok { LEVEL_OK } else { LEVEL_WARN },
        if english {
            format!(
                "Context {} · Output {}  ({}){}",
                format_thousands(report.context_window),
                format_thousands(report.max_output),
                report.source,
                if ok {
                    ""
                } else {
                    "; capacity is low; verify it or enter limits manually"
                }
            )
        } else {
            format!(
                "上下文 {} · 输出 {}  ({}){}",
                format_thousands(report.context_window),
                format_thousands(report.max_output),
                report.source,
                if ok {
                    ""
                } else {
                    "；容量偏低，请核对或手动填写"
                }
            )
        },
        !ok,
    )
}

fn find_locale_file(paths: &AppPaths) -> Option<PathBuf> {
    let mut candidates = vec![
        paths.resource_dir().join("locale").join("zh.json"),
        paths.data_root().join("locales").join("zh.json"),
    ];
    if paths.mode() == AppMode::Source {
        if let Some(parent) = paths.resource_dir().parent() {
            candidates.push(parent.join("locale").join("zh.json"));
        }
    }
    if let Some(parent) = paths.config_path().parent() {
        candidates.push(parent.join("locale").join("zh.json"));
    }
    candidates.into_iter().find(|path| path.is_file())
}

fn embedded_locale_keys() -> Option<usize> {
    let raw = sms_config::locale::builtin_locale_text("zh")?;
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    value.as_object().map(|object| object.len())
}

fn derive_inventory(paths: &AppPaths) -> InventorySummary {
    let mut names = std::collections::BTreeSet::new();
    let mut endpoints = 0usize;
    if let Ok(raw) = fs::read_to_string(paths.config_path()) {
        if let Ok(serde_json::Value::Object(object)) = parse_yaml_tolerant(&raw) {
            for field in ["mcp_tools", "tools"] {
                if let Some(items) = object.get(field).and_then(serde_json::Value::as_array) {
                    for item in items {
                        if let Some(name) = item.get("name").and_then(serde_json::Value::as_str) {
                            names.insert(normalized_name(name));
                        }
                    }
                }
            }
            if let Some(profiles) = object
                .get("profiles")
                .and_then(serde_json::Value::as_object)
            {
                endpoints = profiles.values().filter(|value| !value.is_null()).count();
            } else if object
                .get("unified_mcp")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|profile| !profile.is_empty())
            {
                endpoints = 1;
            }
        }
    }
    if let Ok(discovered) = load_discovered(paths) {
        for item in discovered {
            if let Some(name) = item.get("name").and_then(serde_json::Value::as_str) {
                names.insert(normalized_name(name));
            }
        }
    }
    InventorySummary {
        managed_clients: names.len(),
        mcp_endpoints: endpoints,
        ..InventorySummary::default()
    }
}

fn check(
    id: impl Into<String>,
    layer: &'static str,
    title: &str,
    level: &'static str,
    detail: impl Into<String>,
    fixable: bool,
) -> DiagnosticCheck {
    let detail = detail.into();
    DiagnosticCheck {
        detail: truncate(&detail, 600),
        fixable,
        id: id.into(),
        layer: layer.to_string(),
        level: level.to_string(),
        title: title.to_string(),
    }
}

fn truncate(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn layer_code(layer: &'static str) -> &'static str {
    match layer {
        "L1 环境" => "env",
        "L2 资源" => "resource",
        "L3 配置" => "config",
        "L4 业务" => "business",
        "L5 AI" => "ai",
        _ => "unknown",
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic".to_string()
    }
}

fn format_thousands(value: u64) -> String {
    let text = value.to_string();
    let mut result = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index > 0 && (text.len() - index).is_multiple_of(3) {
            result.push(',');
        }
        result.push(ch);
    }
    result
}
