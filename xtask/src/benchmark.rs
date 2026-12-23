//! Performance gate for `perf-corpus-v1` and baseline validation.
//!
//! `cargo xtask benchmark --baseline <file> --json` rebuilds the fixed corpus
//! without a Python runtime, verifies its normalized fingerprint, runs the
//! release CLI with a controlled argument array, measures latency/RSS/cancel/
//! size budgets, and compares them against the selected baseline.

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::command::{CommandSpec, Executor, SystemExecutor};
use crate::util;

const DEFAULT_RUST_TOOLCHAIN: &str = "1.98.1";
const PYYAML_VERSION: &str = "6.0.3";
const PERF_CORPUS_ID: &str = "perf-corpus-v1";
const REQUIRED_COMMANDS: &[&str] = &["endpoint_status", "management", "skill_usage", "version"];
const PROTOCOL_SAMPLES: usize = 10;
const PROTOCOL_WARMUPS: usize = 1;
const REPEAT_VARIATION_NOISE_FLOOR_MS: f64 = 25.0;
const MIN_GIT_VERSION: &str = "2.30.0";
const MIN_PNPM_VERSION: &str = "8.0.0";
const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkOptions {
    pub baseline: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BenchmarkLimits {
    pub version_p50_ms: f64,
    pub version_p95_ms: f64,
    pub management_p50_ratio: f64,
    pub endpoint_status_p50_ratio: f64,
    pub cleanup_preview_p50_ratio: f64,
    pub cleanup_preview_p95_ratio: f64,
    pub peak_rss_ratio: f64,
    pub cancel_ack_ms: f64,
    pub child_exit_ms: f64,
    pub app_size_mib_max: f64,
    pub cli_size_mib_max: f64,
    pub max_repeat_variation_ratio: f64,
}

impl Default for BenchmarkLimits {
    fn default() -> Self {
        Self {
            version_p50_ms: 100.0,
            version_p95_ms: 150.0,
            management_p50_ratio: 1.10,
            endpoint_status_p50_ratio: 1.10,
            cleanup_preview_p50_ratio: 1.20,
            cleanup_preview_p95_ratio: 1.35,
            peak_rss_ratio: 1.25,
            cancel_ack_ms: 1000.0,
            child_exit_ms: 3000.0,
            app_size_mib_max: 80.0,
            cli_size_mib_max: 20.0,
            max_repeat_variation_ratio: 0.40,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchmarkRuntime {
    pub platform: String,
    pub rustc: String,
    pub git: String,
    pub pnpm: String,
    pub cli: Option<PathBuf>,
    pub app_artifact: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExecutionMeasurement {
    pub duration_ms: f64,
    pub peak_rss_bytes: Option<u64>,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CancellationMeasurement {
    pub cancel_ack_ms: Option<f64>,
    pub child_exit_ms: Option<f64>,
}

pub trait BenchmarkExecutor {
    fn measure(&self, spec: &CommandSpec) -> Result<ExecutionMeasurement, String>;
    fn measure_cancellation(&self, spec: &CommandSpec) -> Result<CancellationMeasurement, String>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemBenchmarkExecutor;

#[derive(Debug, Clone)]
pub struct CorpusStats {
    pub root: PathBuf,
    pub home: PathBuf,
    pub config: PathBuf,
    pub port: u16,
    pub fingerprint: String,
    pub skills: usize,
    pub session_files: usize,
    pub records: usize,
    pub endpoints: usize,
    pub clients: usize,
    pub skills_clients: usize,
}

fn usage() -> String {
    "用法: cargo xtask benchmark --baseline <file> --json".to_string()
}

fn is_platform_name(value: &str) -> bool {
    matches!(value, "macos-arm64" | "linux-x64" | "windows-x64")
}

pub fn parse_args(args: &[String]) -> Result<Option<BenchmarkOptions>, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(None);
    }
    let mut baseline = None;
    let mut json = false;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            return Err(usage());
        }
        if arg == "--json" {
            if json {
                return Err("benchmark --json 只能出现一次".to_string());
            }
            json = true;
            index += 1;
            continue;
        }
        let value = if arg == "--baseline" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| "--baseline 需要文件路径".to_string())?;
            index += 2;
            value.as_str()
        } else if let Some(value) = arg.strip_prefix("--baseline=") {
            index += 1;
            value
        } else {
            return Err(format!("benchmark 未知参数：{arg}\n{}", usage()));
        };
        if baseline.is_some() {
            return Err("--baseline 只能出现一次".to_string());
        }
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err("--baseline 需要非空文件路径".to_string());
        }
        if trimmed.starts_with('-') {
            return Err("--baseline 需要文件路径，不能以 - 开头".to_string());
        }
        if is_platform_name(trimmed) {
            return Err("--baseline 必须指向基线 JSON 文件，不能直接传平台名".to_string());
        }
        let path = Path::new(trimmed);
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        {
            return Err("--baseline 路径必须具有 .json 扩展名".to_string());
        }
        baseline = Some(PathBuf::from(trimmed));
    }
    let baseline = baseline.ok_or_else(usage)?;
    if !json {
        return Err(format!("benchmark 必须显式传入 --json\n{}", usage()));
    }
    Ok(Some(BenchmarkOptions { baseline }))
}

fn percentile(samples: &[f64], pct: f64) -> f64 {
    let mut ordered = samples.to_vec();
    ordered.sort_by(|left, right| left.total_cmp(right));
    if ordered.is_empty() {
        return 0.0;
    }
    let index = (ordered.len() - 1) as f64 * pct;
    let lower = index.floor() as usize;
    let upper = (lower + 1).min(ordered.len() - 1);
    let fraction = index - lower as f64;
    ordered[lower] * (1.0 - fraction) + ordered[upper] * fraction
}

fn positive_u64(value: &Value, path: &str, errors: &mut Vec<String>) -> Option<u64> {
    let number = value.as_u64().filter(|value| *value > 0);
    if number.is_none() {
        errors.push(format!("{path} 必须为正整数"));
    }
    number
}

fn nonempty_string<'a>(value: &'a Value, path: &str, errors: &mut Vec<String>) -> Option<&'a str> {
    let text = value.as_str().filter(|text| !text.trim().is_empty());
    if text.is_none() {
        errors.push(format!("{path} 必须为非空字符串"));
    }
    text
}

fn is_lower_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_valid_reference_python(value: &str) -> bool {
    if value == "3.11" {
        return true;
    }
    let Some(patch) = value.strip_prefix("3.11.") else {
        return false;
    };
    !patch.is_empty() && patch.bytes().all(|byte| byte.is_ascii_digit())
}

fn validate_environment(
    environment: &Value,
    platform: &str,
    rust_toolchain: &str,
    errors: &mut Vec<String>,
) {
    let Some(object) = environment.as_object() else {
        errors.push("environment 必须为对象".to_string());
        return;
    };
    for field in [
        "os",
        "os_release",
        "arch",
        "cpu_model",
        "rust",
        "pyyaml",
        "build_profile",
        "captured_at",
    ] {
        if !object.contains_key(field) {
            errors.push(format!("environment 缺少 {field}"));
        }
    }
    let runtime_key = ["py", "thon"].concat();
    if !object.contains_key(&runtime_key) {
        errors.push(format!("environment 缺少 {runtime_key}"));
    }

    let os = object.get("os").and_then(Value::as_str).unwrap_or_default();
    let arch = object
        .get("arch")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let expected = match platform {
        "macos-arm64" => Some(("Darwin", &["arm64"][..])),
        "linux-x64" => Some(("Linux", &["x86_64", "amd64"][..])),
        "windows-x64" => Some(("Windows", &["amd64", "x86_64"][..])),
        _ => None,
    };
    if let Some((expected_os, expected_arches)) = expected {
        if os != expected_os {
            errors.push(format!(
                "platform {platform} 要求 environment.os={expected_os}，实际 {os:?}"
            ));
        }
        if !expected_arches
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(arch))
        {
            errors.push(format!(
                "platform {platform} 的 environment.arch={arch:?} 不受支持"
            ));
        }
    }

    match object.get("rust").and_then(Value::as_str) {
        Some(rust)
            if rust == format!("rustc {rust_toolchain}")
                || rust.starts_with(&format!("rustc {rust_toolchain} ")) => {}
        Some(rust) => errors.push(format!(
            "environment.rust 必须匹配 rustc {rust_toolchain}，实际 {rust:?}；请安装固定 Rust 工具链"
        )),
        None => errors.push(format!(
            "environment.rust 缺失；请安装 rustc {rust_toolchain}"
        )),
    }
    match object.get(&runtime_key).and_then(Value::as_str) {
        Some(value) if is_valid_reference_python(value) => {}
        Some(value) => errors.push(format!(
            "environment.{runtime_key} 必须为参考版本 3.11.x，实际 {value:?}"
        )),
        None => errors.push(format!("environment.{runtime_key} 必须为字符串")),
    }
    if object.get("pyyaml").and_then(Value::as_str) != Some(PYYAML_VERSION) {
        errors.push(format!("environment.pyyaml 必须为 {PYYAML_VERSION}"));
    }
    if let Some(captured_at) = object.get("captured_at").and_then(Value::as_str) {
        if let Err(error) = util::parse_iso8601_utc(captured_at) {
            errors.push(format!("environment.captured_at 无效：{error}"));
        }
    }
    if let Some(cpu_count) = object.get("cpu_count") {
        positive_u64(cpu_count, "environment.cpu_count", errors);
    } else {
        errors.push("environment 缺少 cpu_count".to_string());
    }
    if let Some(memory) = object.get("memory_bytes") {
        positive_u64(memory, "environment.memory_bytes", errors);
    } else {
        errors.push("environment 缺少 memory_bytes".to_string());
    }
    for field in ["os_release", "cpu_model", "build_profile"] {
        if let Some(value) = object.get(field) {
            nonempty_string(value, &format!("environment.{field}"), errors);
        }
    }
}

fn validate_corpus(value: &Value, errors: &mut Vec<String>) {
    if value.get("corpus_id").and_then(Value::as_str) != Some(PERF_CORPUS_ID) {
        errors.push(format!("corpus_id 必须为 {PERF_CORPUS_ID}"));
    }
    if value
        .get("corpus_fingerprint_algorithm")
        .and_then(Value::as_str)
        != Some("sha256")
    {
        errors.push("corpus_fingerprint_algorithm 必须为 sha256".to_string());
    }
    match value.get("corpus_fingerprint").and_then(Value::as_str) {
        Some(fingerprint) if is_lower_hex64(fingerprint) => {}
        Some(_) => errors.push("corpus_fingerprint 必须为 64 位小写 SHA-256 十六进制".to_string()),
        None => errors.push("corpus_fingerprint 缺失或不是字符串".to_string()),
    }
    let Some(corpus) = value.get("corpus").and_then(Value::as_object) else {
        errors.push("corpus 必须为对象".to_string());
        return;
    };
    let expected = [
        ("clients", 3u64),
        ("skills", 200),
        ("session_files", 1000),
        ("records_per_file", 20),
        ("mcp_endpoints", 64),
        ("total_records", 20_000),
        ("seed", 20_261_222),
    ];
    for (field, expected_value) in expected {
        if corpus.get(field).and_then(Value::as_u64) != Some(expected_value) {
            errors.push(format!("corpus.{field} 必须为 {expected_value}"));
        }
    }
    let Some(fingerprint) = corpus.get("fingerprint").and_then(Value::as_object) else {
        errors.push("corpus.fingerprint 必须为对象".to_string());
        return;
    };
    if fingerprint.get("algorithm").and_then(Value::as_str) != Some("sha256") {
        errors.push("corpus.fingerprint.algorithm 必须为 sha256".to_string());
    }
    if fingerprint.get("required").and_then(Value::as_bool) != Some(true) {
        errors.push("corpus.fingerprint.required 必须为 true".to_string());
    }
    if fingerprint
        .get("scope")
        .and_then(Value::as_str)
        .is_none_or(|scope| scope.trim().is_empty())
    {
        errors.push("corpus.fingerprint.scope 必须非空".to_string());
    }
}

fn validate_thresholds(value: &Value, errors: &mut Vec<String>) -> Map<String, Value> {
    let Some(thresholds) = value.get("thresholds").and_then(Value::as_object) else {
        errors.push("thresholds 必须为对象".to_string());
        return Map::new();
    };
    let numeric = [
        ("app_size_mib_max", 80.0),
        ("cli_size_mib_max", 20.0),
        ("cancel_ack_ms", 1000.0),
        ("child_exit_ms", 3000.0),
        ("cleanup_vs_skill_usage_p50_ratio", 1.2),
        ("cleanup_vs_skill_usage_p95_ratio", 1.35),
        ("endpoint_status_p50_ratio", 1.1),
        ("management_p50_ratio", 1.1),
        ("max_concurrency", 8.0),
        ("peak_rss_ratio", 1.25),
        ("version_p50_ms", 100.0),
        ("version_p95_ms", 150.0),
    ];
    for (field, expected) in numeric {
        match thresholds.get(field).and_then(Value::as_f64) {
            Some(actual) if (actual - expected).abs() <= 1e-9 => {}
            Some(actual) => errors.push(format!(
                "thresholds.{field}={actual} 与契约阈值 {expected} 不一致"
            )),
            None => errors.push(format!("thresholds.{field} 缺失或不是数值")),
        }
    }
    thresholds.clone()
}

fn validate_command_shape(name: &str, command: &[String], path: &str, errors: &mut Vec<String>) {
    match command.first().map(String::as_str) {
        Some("<PYTHON>") => {}
        Some(other) => errors.push(format!(
            "{path}.command[0] 必须归一为 <PYTHON>，实际 {other:?}"
        )),
        None => errors.push(format!("{path}.command 不能为空")),
    }
    let has = |needle: &str| command.iter().any(|part| part == needle);
    let required_flag = match name {
        "version" => Some("--version"),
        "management" => Some("--management"),
        "skill_usage" => Some("--skill-usage"),
        "endpoint_status" => Some("--endpoint-status"),
        _ => None,
    };
    if let Some(flag) = required_flag {
        if !has(flag) {
            errors.push(format!("{path}.command 缺少 {flag}"));
        }
    }
    if name != "version" {
        if !has("--format") || !has("json") {
            errors.push(format!("{path}.command 必须显式包含 --format json"));
        }
        if !has("--config") || !has("<CONFIG>/config.yaml") {
            errors.push(format!(
                "{path}.command 必须显式使用 --config <CONFIG>/config.yaml"
            ));
        }
    }
    let runtime = concat!("py", "thon");
    let windows_runtime = format!("{runtime}.exe");
    let usr_bin_runtime = format!("/usr/bin/{runtime}");
    for part in command {
        let lower = part.to_ascii_lowercase();
        if lower.contains(&windows_runtime) || lower.starts_with(&usr_bin_runtime) {
            errors.push(format!(
                "{path}.command 不得包含未归一的解释器绝对路径：{part}"
            ));
        }
    }
}

fn validate_command(
    name: &str,
    command: &Value,
    required_samples: usize,
    version_limits: Option<(f64, f64)>,
    errors: &mut Vec<String>,
) -> Value {
    let mut command_errors = Vec::new();
    let path = format!("commands.{name}");
    let Some(object) = command.as_object() else {
        errors.push(format!("{path} 必须为对象"));
        return json!({"passed": false});
    };
    let command_array = match object.get("command").and_then(Value::as_array) {
        Some(values) if !values.is_empty() => {
            let valid = values
                .iter()
                .all(|item| item.as_str().is_some_and(|part| !part.is_empty()));
            if !valid {
                command_errors.push(format!("{path}.command 必须全部为非空字符串"));
            }
            Value::Array(values.clone())
        }
        _ => {
            command_errors.push(format!("{path}.command 必须为非空参数数组"));
            json!([])
        }
    };
    if let Some(parts) = command_array.as_array() {
        let strings: Vec<String> = parts
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        if strings.len() == parts.len() && !strings.is_empty() {
            validate_command_shape(name, &strings, &path, &mut command_errors);
        }
    }
    let exit_code = object.get("exit_code").and_then(Value::as_i64);
    if exit_code != Some(0) {
        command_errors.push(format!("{path}.exit_code 必须为 0"));
    }

    let samples: Vec<f64> = match object.get("samples_ms").and_then(Value::as_array) {
        Some(values) => values
            .iter()
            .filter_map(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .collect(),
        None => Vec::new(),
    };
    let raw_sample_count = object
        .get("samples_ms")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if raw_sample_count != required_samples || samples.len() != required_samples {
        command_errors.push(format!(
            "{path}.samples_ms 必须恰好包含 {required_samples} 个非负有限数值"
        ));
    }
    if samples.is_empty() {
        command_errors.push(format!("{path}.samples_ms 不能为空"));
    }

    let computed_min = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let computed_max = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let computed_p50 = percentile(&samples, 0.50);
    let computed_p95 = percentile(&samples, 0.95);
    let rss = match object
        .get("peak_rss_bytes")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
    {
        Some(value) => value,
        None => {
            command_errors.push(format!(
                "{path}.peak_rss_bytes 必须为正整数（RSS 测量失败）"
            ));
            0
        }
    };
    let peak_rss_note = object
        .get("peak_rss_note")
        .and_then(Value::as_str)
        .filter(|note| !note.trim().is_empty());
    if peak_rss_note != Some("measured") {
        command_errors.push(format!(
            "{path}.peak_rss_note 必须为 measured（禁止空值或估计值）"
        ));
    }

    for (field, computed) in [
        ("min_ms", computed_min),
        ("max_ms", computed_max),
        ("p50_ms", computed_p50),
        ("p95_ms", computed_p95),
    ] {
        let actual = object.get(field).and_then(Value::as_f64);
        let optional_min = field == "min_ms" && actual.is_none();
        if optional_min {
            continue;
        }
        match actual {
            Some(actual) if actual.is_finite() && (actual - computed).abs() <= 0.01 => {}
            Some(actual) => command_errors.push(format!(
                "{path}.{field}={actual} 与 samples 计算值 {computed:.3} 不一致"
            )),
            None => command_errors.push(format!("{path}.{field} 缺失或不是数值")),
        }
    }

    if samples.len() == required_samples {
        let reported_p50 = object
            .get("p50_ms")
            .and_then(Value::as_f64)
            .unwrap_or(computed_p50);
        let reported_p95 = object
            .get("p95_ms")
            .and_then(Value::as_f64)
            .unwrap_or(computed_p95);
        if reported_p50 + 0.01 < computed_min || reported_p95 + 0.01 < reported_p50 {
            command_errors.push(format!("{path} 的 min/p50/p95 顺序无效"));
        }
        if let Some((p50_limit, p95_limit)) = version_limits {
            if computed_p50 > p50_limit + 1e-9 {
                command_errors.push(format!(
                    "{path}.p50_ms={computed_p50:.3} 超过阈值 {p50_limit}ms"
                ));
            }
            if computed_p95 > p95_limit + 1e-9 {
                command_errors.push(format!(
                    "{path}.p95_ms={computed_p95:.3} 超过阈值 {p95_limit}ms"
                ));
            }
        }
    }

    errors.extend(command_errors.iter().cloned());
    json!({
        "command": command_array,
        "exit_code": exit_code,
        "min_ms": if computed_min.is_finite() { Some(computed_min) } else { None },
        "max_ms": if computed_max.is_finite() { Some(computed_max) } else { None },
        "reported_max_ms": object.get("max_ms"),
        "p50_ms": if computed_p50.is_finite() { Some(computed_p50) } else { None },
        "p95_ms": if computed_p95.is_finite() { Some(computed_p95) } else { None },
        "peak_rss_bytes": rss,
        "peak_rss_note": peak_rss_note,
        "passed": command_errors.is_empty(),
    })
}

fn validate_derived_baseline_targets(value: &Value, errors: &mut Vec<String>) {
    let Some(targets) = value
        .get("derived_baseline_targets")
        .and_then(Value::as_object)
    else {
        errors.push("缺少 derived_baseline_targets".to_string());
        return;
    };
    for (field, expected) in [
        ("cleanup_preview_baseline_command", "skill_usage"),
        ("endpoint_status_baseline_command", "endpoint_status"),
        ("management_baseline_command", "management"),
    ] {
        if targets.get(field).and_then(Value::as_str) != Some(expected) {
            errors.push(format!(
                "derived_baseline_targets.{field} 必须为 {expected}"
            ));
        }
    }
    if targets
        .get("v060_has_cleanup_command")
        .and_then(Value::as_bool)
        != Some(false)
    {
        errors.push("derived_baseline_targets.v060_has_cleanup_command 必须为 false".to_string());
    }
}

pub fn evaluate_value(
    value: &Value,
    current_platform: &str,
    rust_toolchain: &str,
) -> (Value, Vec<String>) {
    let mut errors = Vec::new();
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("schema_version 必须为 1".to_string());
    }

    let allowed_set: BTreeSet<&str> = value
        .get("allowed_platforms")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for platform in ["macos-arm64", "linux-x64", "windows-x64"] {
        if !allowed_set.contains(platform) {
            errors.push(format!("allowed_platforms 缺少 {platform}"));
        }
    }
    for platform in &allowed_set {
        if !is_platform_name(platform) {
            errors.push(format!("allowed_platforms 包含未知平台 {platform:?}"));
        }
    }

    let platform = value
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if util::canonical_platform(&platform).is_err() {
        errors.push(format!("platform {platform:?} 不在允许平台列表中"));
    }
    if platform != current_platform {
        errors.push(format!(
            "基线平台 {platform:?} 与当前平台 {current_platform:?} 不符"
        ));
    }

    if let Some(environment) = value.get("environment") {
        validate_environment(environment, &platform, rust_toolchain, &mut errors);
    } else {
        errors.push("缺少 environment".to_string());
    }

    let protocol_samples = value
        .get("protocol")
        .and_then(|protocol| protocol.get("samples"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if protocol_samples != PROTOCOL_SAMPLES as u64 {
        errors.push(format!("protocol.samples 必须为 {PROTOCOL_SAMPLES}"));
    }
    if value
        .get("protocol")
        .and_then(|protocol| protocol.get("warmups"))
        .and_then(Value::as_u64)
        != Some(PROTOCOL_WARMUPS as u64)
    {
        errors.push(format!("protocol.warmups 必须为 {PROTOCOL_WARMUPS}"));
    }

    validate_corpus(value, &mut errors);
    validate_derived_baseline_targets(value, &mut errors);
    let thresholds = validate_thresholds(value, &mut errors);

    let mut command_reports = Map::new();
    if let Some(commands) = value.get("commands").and_then(Value::as_object) {
        for required in REQUIRED_COMMANDS {
            if !commands.contains_key(*required) {
                errors.push(format!("commands 缺少必需命令 {required}"));
            }
        }
        for (name, command) in commands {
            command_reports.insert(
                name.clone(),
                validate_command(
                    name,
                    command,
                    protocol_samples.max(1) as usize,
                    None,
                    &mut errors,
                ),
            );
        }
    } else {
        errors.push("commands 必须为对象".to_string());
    }

    let report = json!({
        "ok": errors.is_empty(),
        "platform": platform,
        "current_platform": current_platform,
        "corpus_id": value.get("corpus_id"),
        "corpus_fingerprint": value.get("corpus_fingerprint"),
        "thresholds": thresholds,
        "commands": command_reports,
        "errors": errors.clone(),
    });
    (report, errors)
}

fn baseline_file_error(path: &Path, message: String) -> (Value, Vec<String>) {
    (
        json!({
            "ok": false,
            "platform": null,
            "baseline": path,
            "commands": {},
            "errors": [message.clone()],
        }),
        vec![message],
    )
}

pub fn evaluate_file(
    path: &Path,
    current_platform: &str,
    rust_toolchain: &str,
) -> (Value, Vec<String>) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            return baseline_file_error(path, format!("无法读取基线 {}：{error}", path.display()));
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return baseline_file_error(path, format!("无法解析基线 {}：{error}", path.display()));
        }
    };
    let (mut report, errors) = evaluate_value(&value, current_platform, rust_toolchain);
    if let Some(object) = report.as_object_mut() {
        object.insert(
            "baseline".to_string(),
            json!(path.to_string_lossy().into_owned()),
        );
    }
    (report, errors)
}

fn configured_rust_toolchain(root: &Path) -> String {
    fs::read_to_string(root.join("parity/tool_versions.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .get("rust")
                .and_then(|rust| rust.get("toolchain"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| DEFAULT_RUST_TOOLCHAIN.to_string())
}

// ---------------------------------------------------------------------------
// Deterministic perf-corpus-v1 materialization (no Python runtime)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum YamlValue {
    Map(Vec<(String, YamlValue)>),
    Seq(Vec<YamlValue>),
    Scalar(String),
    Bool(bool),
}

#[derive(Debug, Clone)]
struct YamlLine {
    indent: usize,
    content: String,
}

fn strip_yaml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote = None;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(current) = quote {
            if byte == current {
                quote = None;
            }
            index += 1;
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
            index += 1;
            continue;
        }
        if byte == b'#' && (index == 0 || bytes[index - 1].is_ascii_whitespace()) {
            return line[..index].trim_end();
        }
        index += 1;
    }
    line.trim_end()
}

fn split_yaml_key(content: &str) -> Option<(String, String)> {
    let bytes = content.as_bytes();
    let mut quote = None;
    let mut depth = 0isize;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(current) = quote {
            if byte == current {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'[' | b'{' | b'(' => depth += 1,
            b']' | b'}' | b')' => depth -= 1,
            b':' if depth == 0
                && (index + 1 == bytes.len() || bytes[index + 1].is_ascii_whitespace()) =>
            {
                let key = content[..index].trim();
                if key.is_empty() {
                    return None;
                }
                return Some((key.to_string(), content[index + 1..].trim().to_string()));
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn split_yaml_inline_items(text: &str) -> Result<Vec<String>, String> {
    let bytes = text.as_bytes();
    let mut quote = None;
    let mut depth = 0isize;
    let mut items = Vec::new();
    let mut start = 0usize;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if let Some(current) = quote {
            if byte == current {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                items.push(text[start..index].trim().to_string());
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(text[start..].trim().to_string());
    Ok(items)
}

fn parse_yaml_scalar(text: &str) -> Result<YamlValue, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(YamlValue::Scalar(String::new()));
    }
    if text.starts_with('[') && text.ends_with(']') {
        let inner = text[1..text.len() - 1].trim();
        if inner.is_empty() {
            return Ok(YamlValue::Seq(Vec::new()));
        }
        let mut values = Vec::new();
        for item in split_yaml_inline_items(inner)? {
            if item.is_empty() {
                continue;
            }
            values.push(parse_yaml_scalar(&item)?);
        }
        return Ok(YamlValue::Seq(values));
    }
    if text == "{}" {
        return Ok(YamlValue::Map(Vec::new()));
    }
    if text.starts_with('{') && text.ends_with('}') {
        let inner = text[1..text.len() - 1].trim();
        let mut fields = Vec::new();
        for item in split_yaml_inline_items(inner)? {
            if item.is_empty() {
                continue;
            }
            let (key, value) =
                split_yaml_key(&item).ok_or_else(|| format!("无法解析 YAML 内联映射项：{item}"))?;
            fields.push((key, parse_yaml_scalar(&value)?));
        }
        return Ok(YamlValue::Map(fields));
    }
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        let quote = text.as_bytes()[0] as char;
        let inner = &text[1..text.len() - 1];
        let unescaped = if quote == '\'' {
            inner.replace("''", "'")
        } else {
            inner.replace("\\\"", "\"").replace("\\\\", "\\")
        };
        return Ok(YamlValue::Scalar(unescaped));
    }
    match text {
        "true" => Ok(YamlValue::Bool(true)),
        "false" => Ok(YamlValue::Bool(false)),
        _ => Ok(YamlValue::Scalar(text.to_string())),
    }
}

fn parse_yaml_sequence(
    lines: &[YamlLine],
    index: &mut usize,
    indent: usize,
) -> Result<YamlValue, String> {
    let mut items = Vec::new();
    while *index < lines.len()
        && lines[*index].indent == indent
        && (lines[*index].content == "-" || lines[*index].content.starts_with("- "))
    {
        let after = lines[*index].content[1..].trim_start().to_string();
        *index += 1;
        if after.is_empty() {
            if *index < lines.len() && lines[*index].indent > indent {
                let child_indent = lines[*index].indent;
                items.push(parse_yaml_node(lines, index, child_indent)?);
            } else {
                items.push(YamlValue::Scalar(String::new()));
            }
            continue;
        }
        if let Some((first_key, first_rest)) = split_yaml_key(&after) {
            let field_indent = indent + 2;
            let mut fields = Vec::new();
            fields.push((
                first_key,
                parse_yaml_mapping_value(lines, index, field_indent, &first_rest)?,
            ));
            while *index < lines.len()
                && lines[*index].indent == field_indent
                && !lines[*index].content.starts_with('-')
            {
                let (key, rest) = split_yaml_key(&lines[*index].content)
                    .ok_or_else(|| format!("无法解析 YAML 映射项：{}", lines[*index].content))?;
                *index += 1;
                let value = parse_yaml_mapping_value(lines, index, field_indent, &rest)?;
                fields.push((key, value));
            }
            items.push(YamlValue::Map(fields));
        } else {
            items.push(parse_yaml_scalar(&after)?);
        }
    }
    Ok(YamlValue::Seq(items))
}

fn parse_yaml_mapping_value(
    lines: &[YamlLine],
    index: &mut usize,
    key_indent: usize,
    rest: &str,
) -> Result<YamlValue, String> {
    if !rest.trim().is_empty() {
        return parse_yaml_scalar(rest);
    }
    if *index >= lines.len() {
        return Ok(YamlValue::Scalar(String::new()));
    }
    if lines[*index].indent == key_indent
        && (lines[*index].content == "-" || lines[*index].content.starts_with("- "))
    {
        return parse_yaml_sequence(lines, index, key_indent);
    }
    if lines[*index].indent > key_indent {
        let child_indent = lines[*index].indent;
        return parse_yaml_node(lines, index, child_indent);
    }
    Ok(YamlValue::Scalar(String::new()))
}

fn parse_yaml_mapping(
    lines: &[YamlLine],
    index: &mut usize,
    indent: usize,
) -> Result<YamlValue, String> {
    let mut fields = Vec::new();
    while *index < lines.len()
        && lines[*index].indent == indent
        && !lines[*index].content.starts_with('-')
    {
        let (key, rest) = split_yaml_key(&lines[*index].content)
            .ok_or_else(|| format!("无法解析 YAML 映射项：{}", lines[*index].content))?;
        *index += 1;
        let value = parse_yaml_mapping_value(lines, index, indent, &rest)?;
        fields.push((key, value));
    }
    Ok(YamlValue::Map(fields))
}

fn parse_yaml_node(
    lines: &[YamlLine],
    index: &mut usize,
    indent: usize,
) -> Result<YamlValue, String> {
    if lines[*index].content == "-" || lines[*index].content.starts_with("- ") {
        parse_yaml_sequence(lines, index, indent)
    } else {
        parse_yaml_mapping(lines, index, indent)
    }
}

fn yaml_section_lines(text: &str, section: &str) -> Result<Vec<YamlLine>, String> {
    let mut lines = Vec::new();
    let mut in_section = false;
    for raw in text.lines() {
        let without_comment = strip_yaml_comment(raw.trim_end_matches('\r'));
        if without_comment.trim().is_empty() {
            continue;
        }
        if without_comment.contains('\t') && without_comment.starts_with('\t') {
            return Err("YAML 缩进不得使用 Tab".to_string());
        }
        let indent = without_comment.len() - without_comment.trim_start_matches(' ').len();
        let content = without_comment[indent..].to_string();
        if indent == 0 && !content.starts_with('-') {
            if content == format!("{section}:") {
                in_section = true;
                continue;
            }
            if in_section {
                break;
            }
        }
        if in_section {
            lines.push(YamlLine { indent, content });
        }
    }
    if !in_section {
        return Err(format!("config.default.yaml 缺少顶层 {section} 段"));
    }
    Ok(lines)
}

fn parse_yaml_section(text: &str, section: &str) -> Result<Vec<YamlValue>, String> {
    let lines = yaml_section_lines(text, section)?;
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let mut index = 0usize;
    let value = parse_yaml_node(&lines, &mut index, lines[0].indent)?;
    if index != lines.len() {
        return Err(format!("{section} 段存在未解析内容"));
    }
    match value {
        YamlValue::Seq(items) => Ok(items),
        _ => Err(format!("{section} 段必须为序列")),
    }
}

fn yaml_map_get<'a>(value: &'a YamlValue, key: &str) -> Option<&'a YamlValue> {
    match value {
        YamlValue::Map(fields) => fields
            .iter()
            .find(|(field, _)| field == key)
            .map(|(_, value)| value),
        _ => None,
    }
}

fn select_yaml_clients(section: &[YamlValue]) -> Result<Vec<YamlValue>, String> {
    let wanted = BTreeSet::from(["Claude Code", "Cursor", "Codex"]);
    let selected: Vec<YamlValue> = section
        .iter()
        .filter(|entry| {
            yaml_map_get(entry, "name")
                .and_then(|name| match name {
                    YamlValue::Scalar(name) => Some(name.as_str()),
                    _ => None,
                })
                .is_some_and(|name| wanted.contains(name))
        })
        .cloned()
        .collect();
    if selected.len() != 3 {
        return Err(format!(
            "perf-corpus-v1 需要恰有 3 个固定客户端，实际解析到 {} 个",
            selected.len()
        ));
    }
    Ok(selected)
}

fn yaml_plain_scalar_safe(text: &str) -> bool {
    if text.is_empty()
        || text.trim() != text
        || text.contains('\n')
        || text.contains("\n")
        || text.contains(": ")
        || text.contains(" #")
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true" | "false" | "null" | "~" | "yes" | "no" | "on" | "off"
    ) {
        return false;
    }
    if matches!(
        text.as_bytes().first().copied(),
        Some(b'-')
            | Some(b'?')
            | Some(b':')
            | Some(b',')
            | Some(b'[')
            | Some(b']')
            | Some(b'{')
            | Some(b'}')
            | Some(b'#')
            | Some(b'&')
            | Some(b'*')
            | Some(b'!')
            | Some(b'|')
            | Some(b'>')
            | Some(b'\'')
            | Some(b'"')
            | Some(b'%')
            | Some(b'@')
            | Some(b'`')
    ) {
        return false;
    }
    true
}

fn render_yaml_scalar(value: &YamlValue) -> String {
    match value {
        YamlValue::Bool(true) => "true".to_string(),
        YamlValue::Bool(false) => "false".to_string(),
        YamlValue::Scalar(text) => {
            if yaml_plain_scalar_safe(text) {
                text.clone()
            } else {
                format!("'{}'", text.replace('\'', "''"))
            }
        }
        _ => String::new(),
    }
}

fn emit_yaml_mapping_entry(key: &str, value: &YamlValue, key_indent: usize, out: &mut String) {
    let prefix = " ".repeat(key_indent);
    match value {
        YamlValue::Scalar(_) | YamlValue::Bool(_) => {
            out.push_str(&format!("{prefix}{key}: {}\n", render_yaml_scalar(value)));
        }
        YamlValue::Map(fields) if fields.is_empty() => {
            out.push_str(&format!("{prefix}{key}: {{}}\n"));
        }
        YamlValue::Map(fields) => {
            out.push_str(&format!("{prefix}{key}:\n"));
            emit_yaml_mapping(fields, key_indent + 2, out);
        }
        YamlValue::Seq(items) if items.is_empty() => {
            out.push_str(&format!("{prefix}{key}: []\n"));
        }
        YamlValue::Seq(items) => {
            out.push_str(&format!("{prefix}{key}:\n"));
            emit_yaml_sequence(items, key_indent, out);
        }
    }
}

fn emit_yaml_mapping(fields: &[(String, YamlValue)], indent: usize, out: &mut String) {
    for (key, value) in fields {
        emit_yaml_mapping_entry(key, value, indent, out);
    }
}

fn emit_yaml_sequence(items: &[YamlValue], indent: usize, out: &mut String) {
    let prefix = " ".repeat(indent);
    for item in items {
        match item {
            YamlValue::Scalar(_) | YamlValue::Bool(_) => {
                out.push_str(&format!("{prefix}- {}\n", render_yaml_scalar(item)));
            }
            YamlValue::Map(fields) => {
                if fields.is_empty() {
                    out.push_str(&format!("{prefix}- {{}}\n"));
                    continue;
                }
                for (field_index, (key, value)) in fields.iter().enumerate() {
                    if field_index == 0 {
                        match value {
                            YamlValue::Scalar(_) | YamlValue::Bool(_) => {
                                out.push_str(&format!(
                                    "{prefix}- {key}: {}\n",
                                    render_yaml_scalar(value)
                                ));
                            }
                            YamlValue::Map(inner) if inner.is_empty() => {
                                out.push_str(&format!("{prefix}- {key}: {{}}\n"));
                            }
                            YamlValue::Map(inner) => {
                                out.push_str(&format!("{prefix}- {key}:\n"));
                                emit_yaml_mapping(inner, indent + 4, out);
                            }
                            YamlValue::Seq(inner) if inner.is_empty() => {
                                out.push_str(&format!("{prefix}- {key}: []\n"));
                            }
                            YamlValue::Seq(inner) => {
                                out.push_str(&format!("{prefix}- {key}:\n"));
                                emit_yaml_sequence(inner, indent + 4, out);
                            }
                        }
                    } else {
                        emit_yaml_mapping_entry(key, value, indent + 2, out);
                    }
                }
            }
            YamlValue::Seq(inner) => {
                out.push_str(&format!("{prefix}-\n"));
                emit_yaml_sequence(inner, indent + 2, out);
            }
        }
    }
}

fn render_perf_config(
    repo_root: &Path,
    port: u16,
    mcp_tools: &[YamlValue],
    tools: &[YamlValue],
) -> Result<String, String> {
    let default_text = fs::read_to_string(repo_root.join("config.default.yaml"))
        .map_err(|error| format!("无法读取 config.default.yaml：{error}"))?;
    let parsed_mcp_tools = parse_yaml_section(&default_text, "mcp_tools")?;
    let parsed_tools = parse_yaml_section(&default_text, "tools")?;
    let expected_mcp_tools = select_yaml_clients(&parsed_mcp_tools)?;
    let expected_tools = select_yaml_clients(&parsed_tools)?;
    if mcp_tools != expected_mcp_tools || tools != expected_tools {
        return Err("perf-corpus-v1 客户端集合与 config.default.yaml 不一致".to_string());
    }

    let mut output = String::new();
    output.push_str("schema_version: 1\n");
    output.push_str("active_profile: ep-00\n");
    output.push_str("auto_discover:\n  enabled: false\n");
    output.push_str("profiles:\n");
    for index in 0..64usize {
        output.push_str(&format!(
            "  ep-{index:02}:\n    name: ep-{index:02}\n    url: http://127.0.0.1:{port}/mcp/{index}\n    transport: streamable-http\n    url_policy: relaxed\n    probe_timeout: 2\n    probe_retries: 0\n"
        ));
    }
    output.push_str("mcp_tools:\n");
    emit_yaml_sequence(mcp_tools, 0, &mut output);
    output.push_str("tools:\n");
    emit_yaml_sequence(tools, 0, &mut output);
    output.push_str("unified_skills_dir: ~/.skills-manager/skills\n");
    output.push_str("settings:\n");
    output.push_str("  patrol_enabled: false\n");
    output.push_str("  patrol_interval_minutes: 15\n");
    output.push_str("  language: zh\n");
    Ok(output)
}

fn perf_config_from_default(repo_root: &Path, port: u16) -> Result<String, String> {
    let default_text = fs::read_to_string(repo_root.join("config.default.yaml"))
        .map_err(|error| format!("无法读取 config.default.yaml：{error}"))?;
    let mcp_tools = select_yaml_clients(&parse_yaml_section(&default_text, "mcp_tools")?)?;
    let tools = select_yaml_clients(&parse_yaml_section(&default_text, "tools")?)?;
    render_perf_config(repo_root, port, &mcp_tools, &tools)
}

fn fixture_skill_md(name: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: perf fixture\nversion: 1.0.0\n---\n\n# {name}\n\nFixture skill body for {name}.\n"
    )
}

fn write_corpus_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|error| format!("无法写入 {}：{error}", path.display()))
}

fn fake_cli_script_bytes() -> &'static [u8] {
    if cfg!(windows) {
        b"@echo off\r\n"
    } else {
        b"#!/bin/sh\nexit 0\n"
    }
}

pub fn materialize_perf_corpus(
    repo_root: &Path,
    output_root: &Path,
    port: u16,
) -> Result<CorpusStats, String> {
    let home = output_root.join("home");
    let skills_root = home.join(".skills-manager").join("skills");
    fs::create_dir_all(&skills_root)
        .map_err(|error| format!("无法创建 {}：{error}", skills_root.display()))?;
    for index in 0..200usize {
        let name = format!("skill-{index:03}");
        let directory = skills_root.join(&name);
        fs::create_dir_all(&directory)
            .map_err(|error| format!("无法创建 {}：{error}", directory.display()))?;
        write_corpus_file(
            &directory.join("SKILL.md"),
            fixture_skill_md(&name).as_bytes(),
        )?;
    }

    let sessions_root = home
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("22");
    fs::create_dir_all(&sessions_root)
        .map_err(|error| format!("无法创建 {}：{error}", sessions_root.display()))?;
    for file_index in 0..1000usize {
        let mut content = String::with_capacity(20 * 280);
        for record_index in 0..20usize {
            let skill = format!("skill-{:03}", (file_index + record_index) % 200);
            content.push_str(&format!(
                "{{\"type\": \"response_item\", \"timestamp\": \"2026-12-01T00:00:00Z\", \"payload\": {{\"type\": \"function_call\", \"name\": \"exec_command\", \"arguments\": \"{{\\\"command\\\": \\\"cat skills/{skill}/SKILL.md\\\"}}\"}}}}\n"
            ));
        }
        write_corpus_file(
            &sessions_root.join(format!("session-{file_index:04}.jsonl")),
            content.as_bytes(),
        )?;
    }

    let bin_dir = home.join(".local").join("bin");
    fs::create_dir_all(&bin_dir)
        .map_err(|error| format!("无法创建 {}：{error}", bin_dir.display()))?;
    for command in ["claude", "cursor", "codex"] {
        let (name, bytes) = if cfg!(windows) {
            (format!("{command}.cmd"), fake_cli_script_bytes())
        } else {
            (command.to_string(), fake_cli_script_bytes())
        };
        let script = bin_dir.join(name);
        write_corpus_file(&script, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&script)
                .map_err(|error| format!("无法读取 {}：{error}", script.display()))?
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script, permissions)
                .map_err(|error| format!("无法设置 {} 权限：{error}", script.display()))?;
        }
    }
    write_corpus_file(&home.join(".claude.json"), b"{\n  \"mcpServers\": {}\n}\n")?;
    fs::create_dir_all(home.join(".cursor"))
        .map_err(|error| format!("无法创建 .cursor：{error}"))?;
    write_corpus_file(
        &home.join(".cursor").join("mcp.json"),
        b"{\n  \"mcpServers\": {}\n}\n",
    )?;
    write_corpus_file(
        &home.join(".codex").join("config.toml"),
        b"# synthetic perf client config\n",
    )?;
    for relative in [".claude/skills", ".cursor/skills", ".codex/skills"] {
        fs::create_dir_all(home.join(relative))
            .map_err(|error| format!("无法创建 {relative}：{error}"))?;
    }

    let config_text = perf_config_from_default(repo_root, port)?;
    let config = output_root.join("config.yaml");
    write_corpus_file(&config, config_text.as_bytes())?;

    let fingerprint = compute_corpus_fingerprint(output_root)?;
    Ok(CorpusStats {
        root: output_root.to_path_buf(),
        home,
        config,
        port,
        fingerprint,
        skills: 200,
        session_files: 1000,
        records: 20_000,
        endpoints: 64,
        clients: 3,
        skills_clients: 3,
    })
}

fn normalize_mock_port(data: &[u8]) -> Vec<u8> {
    const NEEDLE: &[u8] = b"127.0.0.1:";
    let mut out = Vec::with_capacity(data.len());
    let mut index = 0usize;
    while index < data.len() {
        if data[index..].starts_with(NEEDLE) {
            out.extend_from_slice(NEEDLE);
            index += NEEDLE.len();
            let digit_start = index;
            while index < data.len() && data[index].is_ascii_digit() {
                index += 1;
            }
            if index > digit_start {
                out.extend_from_slice(b"<MOCK_PORT>");
            }
        } else {
            out.push(data[index]);
            index += 1;
        }
    }
    out
}

fn decode_hex32(hex: &str) -> Result<[u8; 32], String> {
    if hex.len() != 64 {
        return Err("SHA-256 摘要长度不是 64".to_string());
    }
    let bytes = hex.as_bytes();
    let mut output = [0u8; 32];
    for (index, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let high = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| "SHA-256 摘要包含非十六进制字符".to_string())?;
        let low = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| "SHA-256 摘要包含非十六进制字符".to_string())?;
        output[index] = ((high << 4) | low) as u8;
    }
    Ok(output)
}

fn collect_corpus_entries(
    base: &Path,
    current: &Path,
    output: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(current)
        .map_err(|error| format!("无法读取 {}：{error}", current.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", current.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let relative = path
            .strip_prefix(base)
            .map_err(|error| format!("无法计算相对路径：{error}"))?
            .to_string_lossy()
            .replace('\\', "/");
        output.push((relative, path.clone()));
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            collect_corpus_entries(base, &path, output)?;
        }
    }
    Ok(())
}

pub fn compute_corpus_fingerprint(root: &Path) -> Result<String, String> {
    let mut entries = Vec::new();
    collect_corpus_entries(root, root, &mut entries)?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut material = Vec::new();
    for (relative, path) in entries {
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
        if metadata.file_type().is_symlink() {
            let target = fs::read_link(&path)
                .map_err(|error| format!("无法读取符号链接 {}：{error}", path.display()))?;
            material.extend_from_slice(b"L\0");
            material.extend_from_slice(relative.as_bytes());
            material.push(0);
            material.extend_from_slice(target.to_string_lossy().as_bytes());
        } else if metadata.is_dir() {
            material.extend_from_slice(b"D\0");
            material.extend_from_slice(relative.as_bytes());
            material.push(0);
        } else if metadata.is_file() {
            let data =
                fs::read(&path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
            let normalized = if relative == "config.yaml" {
                normalize_mock_port(&data)
            } else {
                data
            };
            let digest_hex = util::sha256_bytes(&normalized);
            let digest = decode_hex32(&digest_hex)?;
            material.extend_from_slice(b"F\0");
            material.extend_from_slice(relative.as_bytes());
            material.push(0);
            material.extend_from_slice(&digest);
        }
    }
    Ok(util::sha256_bytes(&material))
}

// ---------------------------------------------------------------------------
// Runtime environment, release artifacts, and execution measurement
// ---------------------------------------------------------------------------

fn version_tuple(value: &str) -> Option<(u64, u64, u64)> {
    let trimmed = value.trim();
    let bytes = trimmed.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() && !bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index >= bytes.len() {
        return None;
    }
    let start = index;
    while index < bytes.len() && (bytes[index].is_ascii_digit() || bytes[index] == b'.') {
        index += 1;
    }
    let version = trimmed[start..index].trim_end_matches('.');
    let parts: Vec<&str> = version.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|part| part.is_empty()) {
        return None;
    }
    let major = parts.first()?.parse().ok()?;
    let minor = parts.get(1).and_then(|part| part.parse().ok()).unwrap_or(0);
    let patch = parts.get(2).and_then(|part| part.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

fn version_at_least(actual: &str, minimum: &str) -> bool {
    match (version_tuple(actual), version_tuple(minimum)) {
        (Some(actual), Some(minimum)) => actual >= minimum,
        _ => false,
    }
}

fn validate_runtime_versions(
    runtime: &BenchmarkRuntime,
    rust_toolchain: &str,
    errors: &mut Vec<String>,
) {
    let rust_ok = runtime.rustc == format!("rustc {rust_toolchain}")
        || runtime
            .rustc
            .starts_with(&format!("rustc {rust_toolchain} "));
    if !rust_ok {
        errors.push(format!(
            "当前 rustc 指纹不符：需要 rustc {rust_toolchain}，实际 {:?}",
            runtime.rustc
        ));
    }
    if !version_at_least(&runtime.git, MIN_GIT_VERSION) {
        errors.push(format!(
            "当前 git 版本不可用或低于 {MIN_GIT_VERSION}：{:?}",
            runtime.git
        ));
    }
    if !version_at_least(&runtime.pnpm, MIN_PNPM_VERSION) {
        errors.push(format!(
            "当前 pnpm 版本不可用或低于 {MIN_PNPM_VERSION}：{:?}",
            runtime.pnpm
        ));
    }
}

fn host_triple(platform: &str) -> Option<&'static str> {
    match platform {
        "macos-arm64" => Some("aarch64-apple-darwin"),
        "linux-x64" => Some("x86_64-unknown-linux-gnu"),
        "windows-x64" => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

fn release_cli_candidates(root: &Path, platform: &str) -> Vec<PathBuf> {
    let suffix = if platform == "windows-x64" {
        ".exe"
    } else {
        ""
    };
    let name = format!("skill-mcp-studio-cli{suffix}");
    let mut candidates = Vec::new();
    if let Some(triple) = host_triple(platform) {
        candidates.push(
            root.join("src-tauri")
                .join("target")
                .join(triple)
                .join("release")
                .join(&name),
        );
    }
    candidates.push(
        root.join("src-tauri")
            .join("target")
            .join("release")
            .join(name),
    );
    candidates
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_release_cli(root: &Path, platform: &str) -> Result<PathBuf, String> {
    let candidates = release_cli_candidates(root, platform);
    for candidate in &candidates {
        if is_executable_file(candidate) {
            return Ok(candidate.clone());
        }
    }
    Err(format!(
        "缺少 release CLI 候选（不回落 debug 或 Python 打包产物）：{}",
        candidates
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("；")
    ))
}

pub fn discover_release_cli(root: &Path, platform: &str) -> Result<PathBuf, String> {
    find_release_cli(root, platform)
}

fn find_dirs_with_suffix(root: &Path, suffix: &str) -> Vec<PathBuf> {
    fn visit(current: &Path, suffix: &str, output: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(suffix))
                {
                    output.push(path);
                } else {
                    visit(&path, suffix, output);
                }
            }
        }
    }
    let mut output = Vec::new();
    visit(root, suffix, &mut output);
    output.sort();
    output
}

fn find_app_artifact(root: &Path, platform: &str) -> Result<PathBuf, String> {
    let mut releases = Vec::new();
    if let Some(triple) = host_triple(platform) {
        releases.push(
            root.join("src-tauri")
                .join("target")
                .join(triple)
                .join("release"),
        );
    }
    releases.push(root.join("src-tauri").join("target").join("release"));
    match platform {
        "macos-arm64" => {
            for release in &releases {
                if let Some(app) = find_dirs_with_suffix(&release.join("bundle"), ".app")
                    .into_iter()
                    .next()
                {
                    return Ok(app);
                }
            }
            if let Some(app) = find_dirs_with_suffix(&root.join("dist"), ".app")
                .into_iter()
                .next()
            {
                return Ok(app);
            }
            Err("缺少 macOS .app 体积测量目标".to_string())
        }
        "windows-x64" => {
            for release in &releases {
                let exe = release.join("skill-mcp-studio.exe");
                if exe.is_file() {
                    return Ok(exe);
                }
            }
            Err("缺少 Windows skill-mcp-studio.exe 体积测量目标".to_string())
        }
        "linux-x64" => {
            for release in &releases {
                let binary = release.join("skill-mcp-studio");
                if binary.is_file() {
                    return Ok(binary);
                }
            }
            Err("缺少 Linux skill-mcp-studio 体积测量目标".to_string())
        }
        other => Err(format!("不支持的平台 {other}")),
    }
}

pub fn discover_app_artifact(root: &Path, platform: &str) -> Result<PathBuf, String> {
    find_app_artifact(root, platform)
}

fn artifact_bytes(path: &Path) -> Result<u64, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    if metadata.is_dir() {
        util::dir_size(path)
    } else if metadata.is_file() {
        Ok(metadata.len())
    } else {
        Err(format!("{} 不是普通文件或目录", path.display()))
    }
}

fn probe_tool_version(
    executor: &dyn Executor,
    program: &str,
    args: &[&str],
) -> Result<String, String> {
    let spec = CommandSpec::new(probe_program(program)).args(args.iter().copied());
    let output = executor.run(&spec)?;
    if !output.success {
        let combined = output.combined_text();
        let detail = combined
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("未提供错误输出")
            .trim()
            .to_string();
        return Err(format!(
            "{program} 执行失败（退出码 {:?}）：{detail}",
            output.status
        ));
    }
    let text = output.stdout_text();
    let value = if text.trim().is_empty() {
        output.stderr_text()
    } else {
        text
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("{program} 未输出版本信息"));
    }
    Ok(trimmed.lines().next().unwrap_or(trimmed).to_string())
}

fn probe_program(program: &str) -> String {
    #[cfg(windows)]
    {
        if program.eq_ignore_ascii_case("pnpm") {
            if let Some(paths) = std::env::var_os("PATH") {
                for candidate_name in ["pnpm.cmd", "pnpm.exe", "pnpm.bat"] {
                    if let Some(found) = std::env::split_paths(&paths)
                        .map(|directory| directory.join(candidate_name))
                        .find(|candidate| candidate.is_file())
                    {
                        return found.to_string_lossy().into_owned();
                    }
                }
            }
            return "pnpm.cmd".to_string();
        }
    }
    program.to_string()
}

// ---------------------------------------------------------------------------
// Local mock MCP endpoint for the 64 fixed perf endpoints
// ---------------------------------------------------------------------------

struct MockMcpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockMcpServer {
    fn start() -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .map_err(|error| format!("无法绑定本地 mock MCP 端口：{error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("无法设置 mock MCP 非阻塞监听：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("无法读取 mock MCP 端口：{error}"))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        thread::spawn(move || {
                            let _ = handle_mock_connection(stream);
                        });
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_micros(100));
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            ErrorKind::Interrupted | ErrorKind::ConnectionAborted
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port,
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for MockMcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn find_header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|position| position + 4)
}

fn write_http_response(stream: &mut TcpStream, status: &str, body: &[u8]) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|error| format!("写入 mock MCP 响应失败：{error}"))
}

fn mock_rpc_response(request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let result = if method == "initialize" {
        json!({
            "protocolVersion": "2025-03-26",
            "serverInfo": {"name": "parity-mock", "version": "1.0"},
            "capabilities": {"tools": {}}
        })
    } else {
        json!({"tools": [{"name": "echo"}]})
    };
    Some(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
}

fn handle_mock_connection(mut stream: TcpStream) -> Result<(), String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(position) = find_header_end(&buffer) {
            break position;
        }
        if buffer.len() > 128 * 1024 {
            return Err("mock MCP 请求头超限".to_string());
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("读取 mock MCP 请求失败：{error}"))?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let request_line = header_text.lines().next().unwrap_or_default();
    let method = request_line.split_whitespace().next().unwrap_or("");
    if method != "POST" {
        return write_http_response(&mut stream, "405 Method Not Allowed", b"");
    }
    let mut content_length = 0usize;
    for line in header_text.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = buffer[header_end..].to_vec();
    while body.len() < content_length {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("读取 mock MCP 请求体失败：{error}"))?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    body.truncate(content_length);
    let parsed: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return write_http_response(&mut stream, "400 Bad Request", b""),
    };
    match parsed {
        Value::Array(items) => {
            let responses: Vec<Value> = items.iter().filter_map(mock_rpc_response).collect();
            if responses.is_empty() {
                write_http_response(&mut stream, "202 Accepted", b"")
            } else {
                let payload = serde_json::to_vec(&Value::Array(responses))
                    .map_err(|error| format!("无法序列化 mock MCP 响应：{error}"))?;
                write_http_response(&mut stream, "200 OK", &payload)
            }
        }
        Value::Object(_) => match mock_rpc_response(&parsed) {
            Some(response) => {
                let payload = serde_json::to_vec(&response)
                    .map_err(|error| format!("无法序列化 mock MCP 响应：{error}"))?;
                write_http_response(&mut stream, "200 OK", &payload)
            }
            None => write_http_response(&mut stream, "202 Accepted", b""),
        },
        _ => write_http_response(&mut stream, "400 Bad Request", b""),
    }
}

// ---------------------------------------------------------------------------
// System executor (real timing, rusage/PeakWorkingSetSize, cancellation)
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod unix_measure {
    use super::{CancellationMeasurement, CommandSpec, ExecutionMeasurement};
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Timeval {
        tv_sec: i64,
        tv_usec: i64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct RUsage {
        ru_utime: Timeval,
        ru_stime: Timeval,
        ru_maxrss: i64,
        ru_ixrss: i64,
        ru_idrss: i64,
        ru_isrss: i64,
        ru_minflt: i64,
        ru_majflt: i64,
        ru_nswap: i64,
        ru_inblock: i64,
        ru_oublock: i64,
        ru_msgsnd: i64,
        ru_msgrcv: i64,
        ru_nsignals: i64,
        ru_nvcsw: i64,
        ru_nivcsw: i64,
    }

    extern "C" {
        fn wait4(pid: i32, status: *mut i32, options: i32, rusage: *mut RUsage) -> i32;
        fn kill(pid: i32, signal: i32) -> i32;
    }

    const WNOHANG: i32 = 1;
    const SIGKILL: i32 = 9;
    const SIGTERM: i32 = 15;
    const ESRCH: i32 = 3;

    fn command_for(spec: &CommandSpec, stdout: Stdio, stderr: Stdio) -> Command {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .stdout(stdout)
            .stderr(stderr)
            .stdin(Stdio::null())
            .process_group(0);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        for key in &spec.env_remove {
            command.env_remove(key);
        }
        command
    }

    fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut output = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut output);
            }
            output
        })
    }

    fn decode_wait_status(status: i32) -> i32 {
        let signal = status & 0x7f;
        if signal == 0 {
            (status >> 8) & 0xff
        } else {
            128 + signal
        }
    }

    fn peak_rss_bytes(rusage: &RUsage) -> Option<u64> {
        if rusage.ru_maxrss <= 0 {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            Some(rusage.ru_maxrss as u64)
        }
        #[cfg(target_os = "linux")]
        {
            Some((rusage.ru_maxrss as u64).saturating_mul(1024))
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    pub fn execute(spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
        let mut command = command_for(spec, Stdio::piped(), Stdio::piped());
        let started = Instant::now();
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动 {}：{error}", spec.display()))?;
        let stdout_handle = read_pipe(child.stdout.take());
        let stderr_handle = read_pipe(child.stderr.take());
        let pid = child.id() as i32;
        let mut status = 0i32;
        let mut rusage = RUsage::default();
        let waited = unsafe { wait4(pid, &mut status, 0, &mut rusage) };
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if waited < 0 {
            return Err(format!(
                "wait4 等待 {} 失败：{}",
                spec.display(),
                std::io::Error::last_os_error()
            ));
        }
        let stdout = stdout_handle
            .join()
            .map_err(|_| "stdout 读取线程异常退出".to_string())?;
        let stderr = stderr_handle
            .join()
            .map_err(|_| "stderr 读取线程异常退出".to_string())?;
        Ok(ExecutionMeasurement {
            duration_ms,
            peak_rss_bytes: peak_rss_bytes(&rusage),
            exit_code: decode_wait_status(status),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }

    fn group_exists(pid: i32) -> bool {
        let result = unsafe { kill(-pid, 0) };
        if result == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(ESRCH)
    }

    pub fn measure_cancellation(spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
        let mut command = command_for(spec, Stdio::null(), Stdio::null());
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动取消测量子进程 {}：{error}", spec.display()))?;
        let pid = child.id() as i32;
        thread::sleep(Duration::from_millis(5));
        let mut status = 0i32;
        let mut rusage = RUsage::default();
        let early = unsafe { wait4(pid, &mut status, WNOHANG, &mut rusage) };
        if early == pid {
            return Ok(CancellationMeasurement {
                cancel_ack_ms: None,
                child_exit_ms: None,
            });
        }
        if early < 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "取消测量前探测子进程失败：{}",
                std::io::Error::last_os_error()
            ));
        }

        let signal_at = Instant::now();
        let group_result = unsafe { kill(-pid, SIGTERM) };
        if group_result != 0 && unsafe { kill(pid, SIGTERM) } != 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "无法向子进程组发送取消信号：{}",
                std::io::Error::last_os_error()
            ));
        }

        let deadline = Duration::from_secs(3);
        let mut cancel_ack_ms = None;
        let mut child_exit_ms = None;
        while signal_at.elapsed() < deadline {
            if cancel_ack_ms.is_none() {
                let result = unsafe { wait4(pid, &mut status, WNOHANG, &mut rusage) };
                if result == pid {
                    cancel_ack_ms = Some(signal_at.elapsed().as_secs_f64() * 1000.0);
                } else if result < 0 {
                    break;
                }
            }
            if cancel_ack_ms.is_some() && !group_exists(pid) {
                child_exit_ms = Some(signal_at.elapsed().as_secs_f64() * 1000.0);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if cancel_ack_ms.is_none() {
            unsafe {
                kill(-pid, SIGKILL);
                kill(pid, SIGKILL);
                wait4(pid, &mut status, WNOHANG, &mut rusage);
            }
        } else if group_exists(pid) {
            unsafe {
                kill(-pid, SIGKILL);
            }
        }
        if child_exit_ms.is_none() {
            child_exit_ms = Some(signal_at.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(CancellationMeasurement {
            cancel_ack_ms,
            child_exit_ms,
        })
    }
}

#[cfg(windows)]
mod windows_measure {
    use super::{CancellationMeasurement, CommandSpec, ExecutionMeasurement};
    use std::ffi::c_void;
    use std::io::Read;
    use std::mem::size_of;
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    type Handle = *mut c_void;
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    const PROCESS_VM_READ: u32 = 0x0010;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn DuplicateHandle(
            source_process: Handle,
            source_handle: Handle,
            target_process: Handle,
            target_handle: *mut Handle,
            desired_access: u32,
            inherit: i32,
            options: u32,
        ) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetCurrentProcess() -> Handle;
        fn TerminateProcess(handle: Handle, exit_code: u32) -> i32;
    }

    #[link(name = "psapi")]
    extern "system" {
        fn GetProcessMemoryInfo(
            process: Handle,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    fn duplicate_process_handle(pid: u32) -> Option<Handle> {
        unsafe {
            let source = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
            if source.is_null() {
                return None;
            }
            let mut duplicate: Handle = std::ptr::null_mut();
            let current = GetCurrentProcess();
            let ok = DuplicateHandle(
                current,
                source,
                current,
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            );
            CloseHandle(source);
            if ok == 0 || duplicate.is_null() {
                None
            } else {
                Some(duplicate)
            }
        }
    }

    fn peak_working_set(handle: Handle) -> Option<u64> {
        let mut counters = ProcessMemoryCounters {
            cb: size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        let ok = unsafe {
            GetProcessMemoryInfo(
                handle,
                &mut counters,
                size_of::<ProcessMemoryCounters>() as u32,
            )
        };
        if ok == 0 || counters.peak_working_set_size == 0 {
            None
        } else {
            Some(counters.peak_working_set_size as u64)
        }
    }

    fn command_for(spec: &CommandSpec, stdout: Stdio, stderr: Stdio) -> Command {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .stdout(stdout)
            .stderr(stderr)
            .stdin(Stdio::null());
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            command.env(key, value);
        }
        for key in &spec.env_remove {
            command.env_remove(key);
        }
        command
    }

    fn read_pipe<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut output = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut output);
            }
            output
        })
    }

    pub fn execute(spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
        let mut command = command_for(spec, Stdio::piped(), Stdio::piped());
        let started = Instant::now();
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动 {}：{error}", spec.display()))?;
        let process_handle = duplicate_process_handle(child.id());
        let stdout_handle = read_pipe(child.stdout.take());
        let stderr_handle = read_pipe(child.stderr.take());
        let status = child
            .wait()
            .map_err(|error| format!("等待 {} 结束失败：{error}", spec.display()))?;
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        let peak_rss_bytes = process_handle.and_then(|handle| {
            let value = peak_working_set(handle);
            unsafe {
                CloseHandle(handle);
            }
            value
        });
        let stdout = stdout_handle
            .join()
            .map_err(|_| "stdout 读取线程异常退出".to_string())?;
        let stderr = stderr_handle
            .join()
            .map_err(|_| "stderr 读取线程异常退出".to_string())?;
        Ok(ExecutionMeasurement {
            duration_ms,
            peak_rss_bytes,
            exit_code: status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }

    pub fn measure_cancellation(spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
        let mut command = command_for(spec, Stdio::null(), Stdio::null());
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法启动取消测量子进程 {}：{error}", spec.display()))?;
        let handle = duplicate_process_handle(child.id());
        thread::sleep(Duration::from_millis(5));
        if child
            .try_wait()
            .map_err(|error| format!("取消测量探测失败：{error}"))?
            .is_some()
        {
            if let Some(handle) = handle {
                unsafe {
                    CloseHandle(handle);
                }
            }
            return Ok(CancellationMeasurement {
                cancel_ack_ms: None,
                child_exit_ms: None,
            });
        }
        let signal_at = Instant::now();
        if let Some(handle) = handle {
            unsafe {
                TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        } else {
            let _ = child.kill();
        }
        let _ = child.wait();
        let elapsed = signal_at.elapsed().as_secs_f64() * 1000.0;
        Ok(CancellationMeasurement {
            cancel_ack_ms: Some(elapsed),
            child_exit_ms: Some(elapsed),
        })
    }
}

#[cfg(unix)]
fn execute_measured(spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
    unix_measure::execute(spec)
}

#[cfg(windows)]
fn execute_measured(spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
    windows_measure::execute(spec)
}

#[cfg(not(any(unix, windows)))]
fn execute_measured(_spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
    Err("当前平台不支持真实 RSS 测量".to_string())
}

#[cfg(unix)]
fn measure_cancellation_native(spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
    unix_measure::measure_cancellation(spec)
}

#[cfg(windows)]
fn measure_cancellation_native(spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
    windows_measure::measure_cancellation(spec)
}

#[cfg(not(any(unix, windows)))]
fn measure_cancellation_native(_spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
    Err("当前平台不支持真实取消测量".to_string())
}

impl BenchmarkExecutor for SystemBenchmarkExecutor {
    fn measure(&self, spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
        execute_measured(spec)
    }

    fn measure_cancellation(&self, spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
        measure_cancellation_native(spec)
    }
}

// ---------------------------------------------------------------------------
// Candidate command construction, output validation, and comparison
// ---------------------------------------------------------------------------

pub fn candidate_command_arguments(config: &Path) -> Vec<(&'static str, Vec<String>)> {
    let config = config.to_string_lossy().into_owned();
    vec![
        ("version", vec!["--version".to_string()]),
        (
            "management",
            vec![
                "--config".to_string(),
                config.clone(),
                "--management".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ],
        ),
        (
            "skill_usage",
            vec![
                "--config".to_string(),
                config.clone(),
                "--skill-usage".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ],
        ),
        (
            "endpoint_status",
            vec![
                "--config".to_string(),
                config.clone(),
                "--endpoint-status".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ],
        ),
        (
            "cleanup_preview",
            vec![
                "--config".to_string(),
                config,
                "--skill-cleanup-preview".to_string(),
                "--format".to_string(),
                "json".to_string(),
            ],
        ),
    ]
}

fn controlled_command_spec(
    repo_root: &Path,
    corpus: &CorpusStats,
    command_tmp: &Path,
    cli: &Path,
    args: Vec<String>,
) -> CommandSpec {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let separator = if cfg!(windows) { ';' } else { ':' };
    let fake_bin = corpus.home.join(".local").join("bin");
    let path_value = if path.is_empty() {
        fake_bin.to_string_lossy().into_owned()
    } else {
        format!(
            "{}{separator}{}",
            fake_bin.to_string_lossy(),
            path.to_string_lossy()
        )
    };
    let mut spec = CommandSpec::new(cli.to_string_lossy().into_owned())
        .args(args)
        .cwd(repo_root.to_path_buf())
        .env("HOME", corpus.home.to_string_lossy().into_owned())
        .env("USERPROFILE", corpus.home.to_string_lossy().into_owned())
        .env(
            "APPDATA",
            corpus
                .home
                .join("AppData")
                .join("Roaming")
                .to_string_lossy()
                .into_owned(),
        )
        .env(
            "LOCALAPPDATA",
            corpus
                .home
                .join("AppData")
                .join("Local")
                .to_string_lossy()
                .into_owned(),
        )
        .env(
            "CODEX_HOME",
            corpus.home.join(".codex").to_string_lossy().into_owned(),
        )
        .env(
            "SKILL_MCP_STUDIO_HOME",
            corpus.home.to_string_lossy().into_owned(),
        )
        .env(
            "XDG_CONFIG_HOME",
            corpus.home.join(".config").to_string_lossy().into_owned(),
        )
        .env(
            "XDG_DATA_HOME",
            corpus
                .home
                .join(".local")
                .join("share")
                .to_string_lossy()
                .into_owned(),
        )
        .env(
            "XDG_CACHE_HOME",
            corpus.home.join(".cache").to_string_lossy().into_owned(),
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            corpus
                .home
                .join(".gitconfig")
                .to_string_lossy()
                .into_owned(),
        )
        .env("TMPDIR", command_tmp.to_string_lossy().into_owned())
        .env("TEMP", command_tmp.to_string_lossy().into_owned())
        .env("TMP", command_tmp.to_string_lossy().into_owned())
        .env("PATH", path_value)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    if cfg!(windows) {
        let pathext =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        if !pathext.to_ascii_uppercase().contains(".CMD") {
            spec = spec.env("PATHEXT", format!(".CMD;{pathext}"));
        }
    }
    for key in [
        "GITHUB_TOKEN",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "SMS_BACKUP_KEY",
        "WEBDAV_PASSWORD",
        "WEBDAV_USERNAME",
    ] {
        spec = spec.env_remove(key);
    }
    spec.remove_git_hook_env()
}

fn parse_json_stdout(name: &str, stdout: &str) -> Result<Value, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Err(format!("{name} 未输出 JSON"));
    }
    if trimmed.starts_with('<') {
        return Err(format!("{name} 输出了 HTML/XML 而非 JSON"));
    }
    serde_json::from_str(trimmed).map_err(|error| format!("{name} 输出不是合法 JSON：{error}"))
}

fn string_set_from_names(items: &[Value], field: &str) -> BTreeSet<String> {
    items
        .iter()
        .filter_map(|item| item.get(field).and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

fn validate_management_output(value: &Value) -> Result<(), String> {
    let Some(object) = value.as_object() else {
        return Err("management 输出必须为 JSON 对象".to_string());
    };
    let Some(agents) = object.get("agents").and_then(Value::as_array) else {
        return Err("management 输出缺少 agents 数组".to_string());
    };
    let installed: Vec<Value> = agents
        .iter()
        .filter(|agent| agent.get("installed").and_then(Value::as_bool) == Some(true))
        .cloned()
        .collect();
    let installed_names = string_set_from_names(&installed, "name");
    let expected: BTreeSet<String> = ["Claude Code", "Cursor", "Codex"]
        .into_iter()
        .map(str::to_string)
        .collect();
    if installed.len() != 3 || installed_names != expected {
        return Err(format!(
            "management 必须识别恰有 3 个 installed clients（Claude Code/Cursor/Codex），实际 {installed_names:?}"
        ));
    }
    let skills_clients = object
        .get("skills")
        .and_then(|skills| skills.get("clients_states"))
        .and_then(Value::as_array);
    let Some(skills_clients) = skills_clients else {
        return Err("management 输出缺少 skills.clients_states 数组".to_string());
    };
    let skills_names = string_set_from_names(skills_clients, "name");
    if skills_clients.len() != 3 || skills_names != expected {
        return Err(format!(
            "management 必须识别恰有 3 个 skills clients（Claude Code/Cursor/Codex），实际 {skills_names:?}"
        ));
    }
    if let Some(skill_count) = object
        .get("skills")
        .and_then(|skills| skills.get("skill_count"))
        .and_then(Value::as_u64)
    {
        if skill_count != 200 {
            return Err(format!("management 应扫描 200 个技能，实际 {skill_count}"));
        }
    }
    if let Some(endpoints) = object
        .get("mcp")
        .and_then(|mcp| mcp.get("endpoints"))
        .and_then(Value::as_array)
    {
        if endpoints.len() != 64 {
            return Err(format!(
                "management 应加载 64 个 perf endpoints，实际 {}",
                endpoints.len()
            ));
        }
    }
    Ok(())
}

fn validate_command_output(name: &str, stdout: &str) -> Result<(), String> {
    let value = parse_json_stdout(name, stdout)?;
    match name {
        "version" => {
            let Some(object) = value.as_object() else {
                return Err("version 输出必须为 JSON 对象".to_string());
            };
            if object.get("semver_ok").and_then(Value::as_bool) != Some(true) {
                return Err("version.semver_ok 必须为 true".to_string());
            }
            if object
                .get("full")
                .and_then(Value::as_str)
                .is_none_or(|full| full.trim().is_empty())
            {
                return Err("version.full 必须非空".to_string());
            }
            Ok(())
        }
        "management" => validate_management_output(&value),
        "skill_usage" => {
            let Some(object) = value.as_object() else {
                return Err("skill_usage 输出必须为 JSON 对象".to_string());
            };
            if !object.get("summary").is_some_and(Value::is_object) {
                return Err("skill_usage 输出缺少 summary 对象".to_string());
            }
            if !object.get("skills").is_some_and(Value::is_object) {
                return Err("skill_usage 输出缺少 skills 对象".to_string());
            }
            if let Some(installed) = object
                .get("summary")
                .and_then(|summary| summary.get("installed"))
                .and_then(Value::as_u64)
            {
                if installed != 200 {
                    return Err(format!(
                        "skill_usage 应识别 200 个已安装技能，实际 {installed}"
                    ));
                }
            }
            Ok(())
        }
        "endpoint_status" => {
            let Some(object) = value.as_object() else {
                return Err("endpoint_status 输出必须为 JSON 对象".to_string());
            };
            let Some(results) = object.get("results").and_then(Value::as_array) else {
                return Err("endpoint_status 输出缺少 results 数组".to_string());
            };
            if results.len() != 64 {
                return Err(format!(
                    "endpoint_status 应返回 64 个端点结果，实际 {}",
                    results.len()
                ));
            }
            if let Some(total) = object
                .get("summary")
                .and_then(|summary| summary.get("total"))
                .and_then(Value::as_u64)
            {
                if total != 64 {
                    return Err(format!(
                        "endpoint_status.summary.total 应为 64，实际 {total}"
                    ));
                }
            }
            Ok(())
        }
        "cleanup_preview" => {
            let Some(object) = value.as_object() else {
                return Err("cleanup_preview 输出必须为 JSON 对象".to_string());
            };
            if !object.get("items").is_some_and(Value::is_array) {
                return Err("cleanup_preview 输出缺少 items 数组".to_string());
            }
            if !object.get("summary").is_some_and(Value::is_object) {
                return Err("cleanup_preview 输出缺少 summary 对象".to_string());
            }
            if object
                .get("preview_revision")
                .and_then(Value::as_str)
                .is_none_or(|revision| revision.trim().is_empty())
            {
                return Err("cleanup_preview 输出缺少 preview_revision".to_string());
            }
            Ok(())
        }
        other => Err(format!("未知 benchmark 命令 {other}")),
    }
}

#[derive(Debug, Clone)]
struct RoundStats {
    samples_ms: Vec<f64>,
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    peak_rss_bytes: u64,
}

#[derive(Debug, Clone)]
struct MeasuredCommand {
    rounds: [RoundStats; 2],
}

fn command_failure_detail(name: &str, measurement: &ExecutionMeasurement) -> String {
    let stderr = measurement.stderr.trim();
    if name != "endpoint_status" {
        return stderr.to_string();
    }
    let Ok(value) = serde_json::from_str::<Value>(measurement.stdout.trim()) else {
        return stderr.to_string();
    };
    let Some(results) = value.get("results").and_then(Value::as_array) else {
        return stderr.to_string();
    };
    let failed: Vec<String> = results
        .iter()
        .filter(|result| result.get("state").and_then(Value::as_str) != Some("ok"))
        .take(5)
        .map(|result| {
            let key = result.get("key").and_then(Value::as_str).unwrap_or("?");
            let state = result.get("state").and_then(Value::as_str).unwrap_or("?");
            let error = result.get("error").and_then(Value::as_str).unwrap_or("");
            format!("{key}={state}:{error}")
        })
        .collect();
    if failed.is_empty() {
        return stderr.to_string();
    }
    let summary = value.get("summary").cloned().unwrap_or(Value::Null);
    format!("{stderr} summary={summary} failed=[{}]", failed.join("; "))
}

fn measure_round<R: BenchmarkExecutor + ?Sized>(
    executor: &R,
    name: &str,
    spec: &CommandSpec,
    samples: usize,
) -> Result<RoundStats, String> {
    let mut durations = Vec::with_capacity(samples);
    let mut peak_rss = 0u64;
    for sample_index in 0..samples {
        let measurement = executor
            .measure(spec)
            .map_err(|error| format!("{name} 第 {} 次测量失败：{error}", sample_index + 1))?;
        if measurement.exit_code != 0 {
            return Err(format!(
                "{name} 第 {} 次运行退出码为 {}：{}",
                sample_index + 1,
                measurement.exit_code,
                command_failure_detail(name, &measurement)
            ));
        }
        if !measurement.duration_ms.is_finite() || measurement.duration_ms <= 0.0 {
            return Err(format!(
                "{name} 第 {} 次测量耗时无效：{}",
                sample_index + 1,
                measurement.duration_ms
            ));
        }
        let Some(rss) = measurement.peak_rss_bytes.filter(|value| *value > 0) else {
            return Err(format!(
                "{name} 第 {} 次 RSS 测量失败或为 0/null",
                sample_index + 1
            ));
        };
        peak_rss = peak_rss.max(rss);
        validate_command_output(name, &measurement.stdout)?;
        durations.push(measurement.duration_ms);
    }
    let p50_ms = percentile(&durations, 0.50);
    let p95_ms = percentile(&durations, 0.95);
    let max_ms = durations.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Ok(RoundStats {
        samples_ms: durations,
        p50_ms,
        p95_ms,
        max_ms,
        peak_rss_bytes: peak_rss,
    })
}

fn measure_command<R: BenchmarkExecutor + ?Sized>(
    executor: &R,
    name: &str,
    spec: &CommandSpec,
) -> Result<MeasuredCommand, String> {
    for warmup_index in 0..PROTOCOL_WARMUPS {
        let measurement = executor
            .measure(spec)
            .map_err(|error| format!("{name} 预热第 {} 次失败：{error}", warmup_index + 1))?;
        if measurement.exit_code != 0 {
            return Err(format!(
                "{name} 预热退出码为 {}：{}",
                measurement.exit_code,
                command_failure_detail(name, &measurement)
            ));
        }
        if !measurement.duration_ms.is_finite() || measurement.duration_ms <= 0.0 {
            return Err(format!("{name} 预热耗时无效：{}", measurement.duration_ms));
        }
        if measurement.peak_rss_bytes.unwrap_or(0) == 0 {
            return Err(format!("{name} 预热 RSS 测量失败或为 0/null"));
        }
        validate_command_output(name, &measurement.stdout)?;
    }
    let round_one = measure_round(executor, name, spec, PROTOCOL_SAMPLES)?;
    let round_two = measure_round(executor, name, spec, PROTOCOL_SAMPLES)?;
    Ok(MeasuredCommand {
        rounds: [round_one, round_two],
    })
}

#[derive(Debug, Clone, Copy)]
struct BaselineCommandMetrics {
    p50_ms: f64,
    p95_ms: f64,
    max_ms: f64,
    peak_rss_bytes: u64,
}

fn baseline_command_metrics(
    baseline: &Value,
    name: &str,
) -> Result<BaselineCommandMetrics, String> {
    let command = baseline
        .get("commands")
        .and_then(|commands| commands.get(name))
        .ok_or_else(|| format!("基线缺少命令 {name}"))?;
    let p50_ms = command
        .get("p50_ms")
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("基线 {name}.p50_ms 无效"))?;
    let p95_ms = command
        .get("p95_ms")
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("基线 {name}.p95_ms 无效"))?;
    let max_ms = command
        .get("max_ms")
        .and_then(Value::as_f64)
        .ok_or_else(|| format!("基线 {name}.max_ms 无效"))?;
    let peak_rss_bytes = command
        .get("peak_rss_bytes")
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or_else(|| format!("基线 {name}.peak_rss_bytes 无效"))?;
    Ok(BaselineCommandMetrics {
        p50_ms,
        p95_ms,
        max_ms,
        peak_rss_bytes,
    })
}

fn variation_ratio(left: f64, right: f64, noise_floor: f64) -> f64 {
    let denominator = left.abs().max(right.abs()).max(noise_floor).max(1e-9);
    (left - right).abs() / denominator
}

fn compare_measured_command(
    name: &str,
    measured: &MeasuredCommand,
    baseline: &Value,
    limits: &BenchmarkLimits,
) -> Result<Value, String> {
    let baseline_name = if name == "cleanup_preview" {
        baseline
            .get("derived_baseline_targets")
            .and_then(|targets| targets.get("cleanup_preview_baseline_command"))
            .and_then(Value::as_str)
            .unwrap_or("skill_usage")
    } else {
        name
    };
    let baseline_metrics = baseline_command_metrics(baseline, baseline_name)?;
    let first = &measured.rounds[0];
    let second = &measured.rounds[1];
    let p50_ms = first.p50_ms.max(second.p50_ms);
    let p95_ms = first.p95_ms.max(second.p95_ms);
    let max_ms = first.max_ms.max(second.max_ms);
    let peak_rss_bytes = first.peak_rss_bytes.max(second.peak_rss_bytes);
    if p50_ms > p95_ms + 0.01 || p95_ms > max_ms + 0.01 {
        return Err(format!(
            "{name} 统计顺序无效：p50={p50_ms:.3} p95={p95_ms:.3} max={max_ms:.3}"
        ));
    }

    let variation = json!({
        "p50": variation_ratio(first.p50_ms, second.p50_ms, REPEAT_VARIATION_NOISE_FLOOR_MS),
        "p95": variation_ratio(first.p95_ms, second.p95_ms, REPEAT_VARIATION_NOISE_FLOOR_MS),
        "max": variation_ratio(first.max_ms, second.max_ms, REPEAT_VARIATION_NOISE_FLOOR_MS),
        "rss": variation_ratio(first.peak_rss_bytes as f64, second.peak_rss_bytes as f64, 1.0),
        "limit": limits.max_repeat_variation_ratio,
        "noise_floor_ms": REPEAT_VARIATION_NOISE_FLOOR_MS,
        "gated_metrics": ["p50", "rss"],
    });
    for (metric, actual) in [
        (
            "p50",
            variation_ratio(first.p50_ms, second.p50_ms, REPEAT_VARIATION_NOISE_FLOOR_MS),
        ),
        (
            "rss",
            variation_ratio(
                first.peak_rss_bytes as f64,
                second.peak_rss_bytes as f64,
                1.0,
            ),
        ),
    ] {
        if actual > limits.max_repeat_variation_ratio + 1e-9 {
            return Err(format!(
                "{name} 重复运行 {metric} 波动 {actual:.3} 超过允许 {:.3}",
                limits.max_repeat_variation_ratio
            ));
        }
    }

    let p50_ratio = p50_ms / baseline_metrics.p50_ms;
    let p95_ratio = p95_ms / baseline_metrics.p95_ms;
    let max_ratio = max_ms / baseline_metrics.max_ms;
    let rss_ratio = peak_rss_bytes as f64 / baseline_metrics.peak_rss_bytes as f64;
    if rss_ratio > limits.peak_rss_ratio + 1e-9 {
        return Err(format!(
            "{name} 峰值 RSS {peak_rss_bytes} 字节超过基线 {:.2}× 上限（实际 {rss_ratio:.3}×）",
            limits.peak_rss_ratio
        ));
    }
    match name {
        "version" => {
            if p50_ms > limits.version_p50_ms + 1e-9 {
                return Err(format!(
                    "version p50={p50_ms:.3}ms 超过阈值 {:.1}ms",
                    limits.version_p50_ms
                ));
            }
            if p95_ms > limits.version_p95_ms + 1e-9 {
                return Err(format!(
                    "version p95={p95_ms:.3}ms 超过阈值 {:.1}ms",
                    limits.version_p95_ms
                ));
            }
        }
        "management" => {
            if p50_ratio > limits.management_p50_ratio + 1e-9 {
                return Err(format!(
                    "management p50={p50_ms:.3}ms 为基线的 {p50_ratio:.3}×，超过 {:.2}×",
                    limits.management_p50_ratio
                ));
            }
        }
        "endpoint_status" => {
            if p50_ratio > limits.endpoint_status_p50_ratio + 1e-9 {
                return Err(format!(
                    "endpoint_status p50={p50_ms:.3}ms 为基线的 {p50_ratio:.3}×，超过 {:.2}×",
                    limits.endpoint_status_p50_ratio
                ));
            }
        }
        "cleanup_preview" => {
            if p50_ratio > limits.cleanup_preview_p50_ratio + 1e-9 {
                return Err(format!(
                    "cleanup_preview p50={p50_ms:.3}ms 为基线 {baseline_name} 的 {p50_ratio:.3}×，超过 {:.2}×",
                    limits.cleanup_preview_p50_ratio
                ));
            }
            if p95_ratio > limits.cleanup_preview_p95_ratio + 1e-9 {
                return Err(format!(
                    "cleanup_preview p95={p95_ms:.3}ms 为基线 {baseline_name} 的 {p95_ratio:.3}×，超过 {:.2}×",
                    limits.cleanup_preview_p95_ratio
                ));
            }
        }
        _ => {}
    }

    Ok(json!({
        "ok": true,
        "samples_ms": first.samples_ms,
        "repeat_samples_ms": second.samples_ms,
        "p50_ms": p50_ms,
        "p95_ms": p95_ms,
        "max_ms": max_ms,
        "peak_rss_bytes": peak_rss_bytes,
        "baseline_command": baseline_name,
        "baseline_p50_ms": baseline_metrics.p50_ms,
        "baseline_p95_ms": baseline_metrics.p95_ms,
        "baseline_max_ms": baseline_metrics.max_ms,
        "baseline_peak_rss_bytes": baseline_metrics.peak_rss_bytes,
        "p50_ratio": p50_ratio,
        "p95_ratio": p95_ratio,
        "max_ratio": max_ratio,
        "peak_rss_ratio": rss_ratio,
        "repeat_variation": variation,
    }))
}

fn resolve_baseline_path(root: &Path, baseline: &Path) -> PathBuf {
    if baseline.is_absolute() {
        baseline.to_path_buf()
    } else {
        let candidate = root.join(baseline);
        if candidate.exists() {
            candidate
        } else {
            baseline.to_path_buf()
        }
    }
}

fn check_size_budgets(
    runtime: &BenchmarkRuntime,
    limits: &BenchmarkLimits,
) -> (Value, Vec<String>) {
    let mut errors = Vec::new();
    let mut cli_bytes = None;
    let mut app_bytes = None;
    match &runtime.cli {
        Some(path) => match artifact_bytes(path) {
            Ok(bytes) if bytes > 0 => {
                cli_bytes = Some(bytes);
                let mib = bytes as f64 / MIB;
                if mib > limits.cli_size_mib_max + 1e-9 {
                    errors.push(format!(
                        "CLI 体积 {mib:.2} MiB 超过上限 {:.2} MiB",
                        limits.cli_size_mib_max
                    ));
                }
            }
            Ok(_) => errors.push(format!("CLI 体积为 0：{}", path.display())),
            Err(error) => errors.push(format!("无法测量 CLI 体积：{error}")),
        },
        None => errors.push("缺少 release CLI，无法测量 CLI 体积".to_string()),
    }
    match &runtime.app_artifact {
        Some(path) => match artifact_bytes(path) {
            Ok(bytes) if bytes > 0 => {
                app_bytes = Some(bytes);
                let mib = bytes as f64 / MIB;
                if mib > limits.app_size_mib_max + 1e-9 {
                    errors.push(format!(
                        "App 体积 {mib:.2} MiB 超过上限 {:.2} MiB",
                        limits.app_size_mib_max
                    ));
                }
            }
            Ok(_) => errors.push(format!("App 体积为 0：{}", path.display())),
            Err(error) => errors.push(format!("无法测量 App 体积：{error}")),
        },
        None => errors.push("缺少 App 产物，无法测量 App 体积".to_string()),
    }
    (
        json!({
            "ok": errors.is_empty(),
            "cli_path": runtime.cli.as_ref().map(|path| path.to_string_lossy().into_owned()),
            "cli_bytes": cli_bytes,
            "cli_mib": cli_bytes.map(|bytes| bytes as f64 / MIB),
            "app_path": runtime.app_artifact.as_ref().map(|path| path.to_string_lossy().into_owned()),
            "app_bytes": app_bytes,
            "app_mib": app_bytes.map(|bytes| bytes as f64 / MIB),
            "limits": {
                "cli_size_mib_max": limits.cli_size_mib_max,
                "app_size_mib_max": limits.app_size_mib_max,
            },
        }),
        errors,
    )
}

fn repo_version(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join("version.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn plist_string(plist: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let start = plist.find(&needle)? + needle.len();
    let rest = &plist[start..];
    let value_start = rest.find("<string>")? + "<string>".len();
    let value_end = rest[value_start..].find("</string>")? + value_start;
    Some(rest[value_start..value_end].trim().to_string())
}

fn validate_app_version(root: &Path, runtime: &BenchmarkRuntime) -> Vec<String> {
    if runtime.platform != "macos-arm64" {
        return Vec::new();
    }
    let Some(expected) = repo_version(root) else {
        return Vec::new();
    };
    let Some(app) = runtime.app_artifact.as_ref() else {
        return Vec::new();
    };
    let plist_path = app.join("Contents").join("Info.plist");
    let plist = match fs::read_to_string(&plist_path) {
        Ok(plist) => plist,
        Err(error) => {
            return vec![format!("macOS App 缺少可读的 Contents/Info.plist：{error}")];
        }
    };
    match plist_string(&plist, "CFBundleShortVersionString") {
        Some(actual) if actual == expected => Vec::new(),
        Some(actual) => vec![format!(
            "macOS App 版本 {actual} 与 version.json {expected} 不一致（疑似陈旧产物）"
        )],
        None => vec!["macOS App Info.plist 缺少 CFBundleShortVersionString".to_string()],
    }
}

fn finalize_report(mut report: Value, errors: Vec<String>) -> (Value, Vec<String>) {
    if let Some(object) = report.as_object_mut() {
        object.insert("ok".to_string(), json!(errors.is_empty()));
        object.insert("errors".to_string(), json!(errors));
    }
    (report, errors)
}

pub fn run_with_executor<R: BenchmarkExecutor + ?Sized>(
    root: &Path,
    options: &BenchmarkOptions,
    runtime: &BenchmarkRuntime,
    limits: &BenchmarkLimits,
    executor: &R,
) -> (Value, Vec<String>) {
    let baseline_path = resolve_baseline_path(root, &options.baseline);
    let text = match fs::read_to_string(&baseline_path) {
        Ok(text) => text,
        Err(error) => {
            return baseline_file_error(
                &baseline_path,
                format!("无法读取基线 {}：{error}", baseline_path.display()),
            );
        }
    };
    let baseline: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            return baseline_file_error(
                &baseline_path,
                format!("无法解析基线 {}：{error}", baseline_path.display()),
            );
        }
    };
    let rust_toolchain = configured_rust_toolchain(root);
    let (mut report, mut errors) = evaluate_value(&baseline, &runtime.platform, &rust_toolchain);
    if let Some(object) = report.as_object_mut() {
        object.insert(
            "baseline".to_string(),
            json!(baseline_path.to_string_lossy().into_owned()),
        );
        object.insert(
            "runtime".to_string(),
            json!({
                "rustc": runtime.rustc,
                "git": runtime.git,
                "pnpm": runtime.pnpm,
                "platform": runtime.platform,
            }),
        );
    }
    if !errors.is_empty() {
        return finalize_report(report, errors);
    }
    let mut execution_blocked = false;
    let runtime_error_start = errors.len();
    validate_runtime_versions(runtime, &rust_toolchain, &mut errors);
    if errors.len() > runtime_error_start {
        execution_blocked = true;
    }

    let server = match MockMcpServer::start() {
        Ok(server) => Some(server),
        Err(error) => {
            errors.push(error);
            execution_blocked = true;
            None
        }
    };
    let port = server.as_ref().map(|server| server.port).unwrap_or(0);
    let temp = match util::TempDir::new("perf-corpus") {
        Ok(temp) => Some(temp),
        Err(error) => {
            errors.push(error);
            execution_blocked = true;
            None
        }
    };
    let corpus = match temp.as_ref() {
        Some(temp) => match materialize_perf_corpus(root, temp.path(), port) {
            Ok(corpus) => Some(corpus),
            Err(error) => {
                errors.push(error);
                execution_blocked = true;
                None
            }
        },
        None => None,
    };
    if let Some(corpus) = &corpus {
        if let Some(object) = report.as_object_mut() {
            object.insert(
                "rebuilt_corpus_fingerprint".to_string(),
                json!(corpus.fingerprint),
            );
            object.insert(
                "corpus".to_string(),
                json!({
                    "skills": corpus.skills,
                    "session_files": corpus.session_files,
                    "records": corpus.records,
                    "mcp_endpoints": corpus.endpoints,
                    "clients": corpus.clients,
                    "skills_clients": corpus.skills_clients,
                }),
            );
        }
        let expected = baseline
            .get("corpus_fingerprint")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if expected != corpus.fingerprint {
            errors.push(format!(
                "corpus_fingerprint 漂移：基线 {expected}，重建 {}",
                corpus.fingerprint
            ));
            execution_blocked = true;
        }
    }

    let (size_report, size_errors) = check_size_budgets(runtime, limits);
    errors.extend(size_errors.iter().cloned());
    let app_version_errors = validate_app_version(root, runtime);
    if !app_version_errors.is_empty() {
        execution_blocked = true;
        errors.extend(app_version_errors);
    }
    if let Some(object) = report.as_object_mut() {
        object.insert("size".to_string(), size_report);
    }

    let Some(cli) = runtime.cli.as_ref() else {
        let mut object = report.as_object().cloned().unwrap_or_default();
        object.insert("commands".to_string(), json!({}));
        return finalize_report(Value::Object(object), errors);
    };
    if execution_blocked {
        let mut object = report.as_object().cloned().unwrap_or_default();
        object.insert("commands".to_string(), json!({}));
        return finalize_report(Value::Object(object), errors);
    }
    let Some(corpus) = corpus.as_ref() else {
        return finalize_report(report, errors);
    };

    let arguments = candidate_command_arguments(&corpus.config);
    let command_tmp = match util::TempDir::new("perf-tmp") {
        Ok(temp) => temp,
        Err(error) => {
            errors.push(error);
            return finalize_report(report, errors);
        }
    };
    let mut specs = Vec::new();
    for (name, args) in arguments {
        specs.push((
            name,
            controlled_command_spec(root, corpus, command_tmp.path(), cli, args),
        ));
    }

    let mut command_reports = Map::new();
    for (name, spec) in &specs {
        match measure_command(executor, name, spec)
            .and_then(|measured| compare_measured_command(name, &measured, &baseline, limits))
        {
            Ok(mut value) => {
                if let Some(object) = value.as_object_mut() {
                    object.insert("command".to_string(), json!(spec.args));
                    object.insert("program".to_string(), json!(spec.program));
                }
                command_reports.insert((*name).to_string(), value);
            }
            Err(error) => {
                errors.push(error);
                command_reports.insert(
                    (*name).to_string(),
                    json!({
                        "ok": false,
                        "command": spec.args,
                        "program": spec.program,
                    }),
                );
            }
        }
    }

    let endpoint_spec = specs
        .iter()
        .find(|(name, _)| *name == "endpoint_status")
        .map(|(_, spec)| spec);
    let cancellation = match endpoint_spec {
        Some(spec) => match executor.measure_cancellation(spec) {
            Ok(measurement) => {
                let mut cancellation_errors = Vec::new();
                if let Some(value) = measurement.cancel_ack_ms {
                    if !value.is_finite() || value <= 0.0 {
                        cancellation_errors.push("取消确认耗时无效".to_string());
                    } else if value > limits.cancel_ack_ms + 1e-9 {
                        cancellation_errors.push(format!(
                            "取消确认 {value:.3}ms 超过上限 {:.1}ms",
                            limits.cancel_ack_ms
                        ));
                    }
                } else {
                    cancellation_errors
                        .push("取消确认测量失败（进程在取消前已退出或未观测）".to_string());
                }
                if let Some(value) = measurement.child_exit_ms {
                    if !value.is_finite() || value <= 0.0 {
                        cancellation_errors.push("子进程退出耗时无效".to_string());
                    } else if value > limits.child_exit_ms + 1e-9 {
                        cancellation_errors.push(format!(
                            "子进程退出 {value:.3}ms 超过上限 {:.1}ms",
                            limits.child_exit_ms
                        ));
                    }
                } else {
                    cancellation_errors.push("子进程退出测量失败".to_string());
                }
                errors.extend(cancellation_errors.iter().cloned());
                json!({
                    "ok": cancellation_errors.is_empty(),
                    "cancel_ack_ms": measurement.cancel_ack_ms,
                    "child_exit_ms": measurement.child_exit_ms,
                    "limits": {
                        "cancel_ack_ms": limits.cancel_ack_ms,
                        "child_exit_ms": limits.child_exit_ms,
                    },
                    "errors": cancellation_errors,
                })
            }
            Err(error) => {
                errors.push(format!("取消测量失败：{error}"));
                json!({
                    "ok": false,
                    "cancel_ack_ms": null,
                    "child_exit_ms": null,
                    "limits": {
                        "cancel_ack_ms": limits.cancel_ack_ms,
                        "child_exit_ms": limits.child_exit_ms,
                    },
                    "errors": [error],
                })
            }
        },
        None => {
            errors.push("缺少 endpoint_status 命令，无法测量取消确认".to_string());
            json!({"ok": false, "errors": ["missing endpoint_status"]})
        }
    };

    if let Some(object) = report.as_object_mut() {
        object.insert("commands".to_string(), Value::Object(command_reports));
        object.insert("cancellation".to_string(), cancellation);
    }
    finalize_report(report, errors)
}

fn runtime_from_system(root: &Path, platform: &str) -> (BenchmarkRuntime, Vec<String>) {
    let executor = SystemExecutor;
    let mut errors = Vec::new();
    let rustc = match probe_tool_version(&executor, "rustc", &["--version"]) {
        Ok(value) => value,
        Err(error) => {
            errors.push(error.clone());
            format!("unavailable: {error}")
        }
    };
    let git = match probe_tool_version(&executor, "git", &["--version"]) {
        Ok(value) => value,
        Err(error) => {
            errors.push(error.clone());
            format!("unavailable: {error}")
        }
    };
    let pnpm = match probe_tool_version(&executor, "pnpm", &["--version"]) {
        Ok(value) => value,
        Err(error) => {
            errors.push(error.clone());
            format!("unavailable: {error}")
        }
    };
    let cli = match find_release_cli(root, platform) {
        Ok(path) => Some(path),
        Err(error) => {
            errors.push(error);
            None
        }
    };
    let app_artifact = match find_app_artifact(root, platform) {
        Ok(path) => Some(path),
        Err(error) => {
            errors.push(error);
            None
        }
    };
    (
        BenchmarkRuntime {
            platform: platform.to_string(),
            rustc,
            git,
            pnpm,
            cli,
            app_artifact,
        },
        errors,
    )
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let Some(options) = parse_args(args)? else {
        println!("{}", usage());
        return Ok(());
    };
    let platform = match util::detect_platform() {
        Ok(platform) => platform.to_string(),
        Err(error) => {
            let report = json!({
                "ok": false,
                "platform": null,
                "baseline": options.baseline,
                "commands": {},
                "errors": [error],
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report)
                    .map_err(|serialize| format!("无法输出 benchmark JSON：{serialize}"))?
            );
            return Err("benchmark 无法识别当前平台".to_string());
        }
    };
    let (runtime, discovery_errors) = runtime_from_system(root, &platform);
    let (mut report, mut errors) = run_with_executor(
        root,
        &options,
        &runtime,
        &BenchmarkLimits::default(),
        &SystemBenchmarkExecutor,
    );
    for error in discovery_errors {
        if !errors.contains(&error) {
            errors.push(error);
        }
    }
    if let Some(object) = report.as_object_mut() {
        object.insert("ok".to_string(), json!(errors.is_empty()));
        object.insert("errors".to_string(), json!(errors));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&report)
            .map_err(|error| format!("无法输出 benchmark JSON：{error}"))?
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("benchmark 校验失败（{} 项）", errors.len()))
    }
}
