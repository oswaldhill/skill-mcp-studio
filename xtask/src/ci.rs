//! Offline CI runner with failure accumulation, Git hook environment cleanup,
//! and strict skip-baseline / waiver enforcement.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::command::{CommandSpec, Executor, SystemExecutor};
use crate::util;

const ALLOWED_PLATFORMS: &[&str] = &["macos-arm64", "linux-x64", "windows-x64"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiStepKind {
    Other,
    RustTests,
    UiTests,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiStep {
    pub name: String,
    pub kind: CiStepKind,
    pub spec: CommandSpec,
}

#[derive(Debug, Clone)]
pub struct CiPlan {
    pub steps: Vec<CiStep>,
    pub include_repo_gates: bool,
    pub check_skip_baseline: bool,
    pub platform: Option<String>,
    pub waiver_json: Option<String>,
    pub now_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiReport {
    pub failures: Vec<String>,
    pub commands_run: Vec<String>,
    pub rust_ignored: Option<usize>,
    pub node_skipped: Option<usize>,
    pub chrome_skipped: Option<usize>,
    pub waiver_log: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SkipBaseline {
    rust: usize,
    node: usize,
    chrome: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SkipActual {
    rust: Option<usize>,
    node: Option<usize>,
    chrome: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipWaiver {
    pub platform: String,
    pub reason: String,
    pub rust: u64,
    pub node: u64,
    pub chrome: u64,
    pub expires_at: String,
}

fn usage() -> String {
    "用法: cargo xtask ci".to_string()
}

pub fn parse_args(args: &[String]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--help" || flag == "-h" => Ok(true),
        _ => Err(usage()),
    }
}

fn step(name: &str, kind: CiStepKind, args: &[&str]) -> CiStep {
    CiStep {
        name: name.to_string(),
        kind,
        spec: CommandSpec::new("cargo")
            .args(args.iter().copied())
            .remove_git_hook_env(),
    }
}

fn default_steps() -> Vec<CiStep> {
    vec![
        step("fmt", CiStepKind::Other, &["fmt", "--all", "--", "--check"]),
        step(
            "clippy",
            CiStepKind::Other,
            &[
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
        ),
        step(
            "workspace-tests",
            CiStepKind::RustTests,
            &["test", "--workspace"],
        ),
        step("ui-tests", CiStepKind::UiTests, &["xtask", "test-ui"]),
    ]
}

impl CiPlan {
    pub fn external_only(platform: &str, waiver_json: Option<String>, now_unix: i64) -> Self {
        Self {
            steps: default_steps(),
            include_repo_gates: false,
            check_skip_baseline: true,
            platform: Some(platform.to_string()),
            waiver_json,
            now_unix,
        }
    }

    fn repository_default(platform: &str, waiver_json: Option<String>, now_unix: i64) -> Self {
        Self {
            steps: default_steps(),
            include_repo_gates: true,
            check_skip_baseline: true,
            platform: Some(platform.to_string()),
            waiver_json,
            now_unix,
        }
    }
}

pub fn parse_rust_ignored(output: &str) -> Result<usize, String> {
    let mut total = 0usize;
    let mut summaries = 0usize;
    for line in output.lines() {
        if !line.contains("test result:") {
            continue;
        }
        let mut ignored = None;
        for segment in line.split(';') {
            let tokens: Vec<&str> = segment.split_whitespace().collect();
            for pair in tokens.windows(2) {
                let label = pair[1].trim_matches(|ch: char| !ch.is_ascii_alphabetic());
                if label == "ignored" {
                    ignored = pair[0].parse::<usize>().ok();
                }
            }
        }
        let ignored =
            ignored.ok_or_else(|| format!("无法从 cargo test 汇总行解析 ignored 计数：{line}"))?;
        summaries += 1;
        total = total.saturating_add(ignored);
    }
    if summaries == 0 {
        return Err(
            "未能从 cargo test 输出解析 test result summary（缺少 ignored 计数）".to_string(),
        );
    }
    Ok(total)
}

fn json_summary_candidates(output: &str) -> Vec<(Option<&str>, Value)> {
    let mut values = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut prefix = None;
        let json_text = if let Some(rest) = trimmed.strip_prefix("NODE_TEST_SUMMARY") {
            prefix = Some("node");
            rest.trim_start_matches(['=', ':', ' '])
        } else if let Some(rest) = trimmed.strip_prefix("CHROME_TEST_SUMMARY") {
            prefix = Some("chrome");
            rest.trim_start_matches(['=', ':', ' '])
        } else if trimmed.starts_with('{') && trimmed.ends_with('}') {
            trimmed
        } else {
            continue;
        };
        if let Ok(value) = serde_json::from_str::<Value>(json_text) {
            values.push((prefix, value));
        }
    }
    values
}

fn suite_name(value: &Value) -> Option<&str> {
    value
        .get("suite")
        .or_else(|| value.get("runner"))
        .and_then(Value::as_str)
}

fn parse_tap_or_spec_summary(output: &str, chrome: bool) -> Result<usize, String> {
    let mut found = None;
    for line in output.lines() {
        let raw = line.trim();
        let stripped = raw.trim_start_matches(['#', 'ℹ']);
        if stripped.len() == raw.len() {
            continue;
        }
        let trimmed = stripped.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if chrome {
            if !lower.contains("chrome") || !lower.contains("skip") {
                continue;
            }
        } else if lower.contains("chrome") {
            continue;
        }
        let mut cursor = 0usize;
        while let Some(offset) = lower[cursor..].find("skip") {
            let start = cursor + offset + "skip".len();
            let mut number = String::new();
            for ch in lower[start..].chars() {
                if ch.is_ascii_digit() {
                    number.push(ch);
                } else if !number.is_empty() {
                    break;
                }
            }
            if let Ok(value) = number.parse::<usize>() {
                found = Some(value);
                break;
            }
            cursor = start;
        }
    }
    found.ok_or_else(|| {
        if chrome {
            "未能解析 Chrome 套件 skip 汇总（缺少 machine-readable summary）".to_string()
        } else {
            "未能解析 node:test skip 汇总（缺少 TAP 或 node:test summary）".to_string()
        }
    })
}

pub fn parse_node_skipped(output: &str) -> Result<usize, String> {
    for (prefix, value) in json_summary_candidates(output) {
        let is_node = prefix == Some("node") || suite_name(&value) == Some("node");
        if !is_node {
            continue;
        }
        if let Some(skipped) = value.get("skipped").and_then(Value::as_u64) {
            return Ok(skipped as usize);
        }
    }
    parse_tap_or_spec_summary(output, false)
}

pub fn parse_chrome_skipped(output: &str) -> Result<usize, String> {
    for (prefix, value) in json_summary_candidates(output) {
        let is_chrome = prefix == Some("chrome") || suite_name(&value) == Some("chrome");
        if is_chrome {
            if let Some(skipped) = value.get("skipped").and_then(Value::as_u64) {
                return Ok(skipped as usize);
            }
        }
        if let Some(skipped) = value
            .get("chrome")
            .and_then(|chrome| chrome.get("skipped"))
            .and_then(Value::as_u64)
        {
            return Ok(skipped as usize);
        }
    }
    parse_tap_or_spec_summary(output, true)
}

pub fn validate_skip_waiver(
    raw: &str,
    current_platform: &str,
    now_unix: i64,
) -> Result<SkipWaiver, String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("SMS_SKIP_WAIVER_JSON 不是合法 JSON：{error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| "SMS_SKIP_WAIVER_JSON 顶层必须为对象".to_string())?;
    let required: BTreeSet<&str> = [
        "platform",
        "reason",
        "expected_temporary_delta",
        "expires_at",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    if actual != required {
        return Err(format!(
            "SMS_SKIP_WAIVER_JSON 顶层键必须恰好为 platform/reason/expected_temporary_delta/expires_at，实际为 {:?}",
            actual
        ));
    }
    let platform = object
        .get("platform")
        .and_then(Value::as_str)
        .ok_or_else(|| "waiver.platform 必须为字符串".to_string())?;
    if !ALLOWED_PLATFORMS.contains(&platform) {
        return Err(format!("waiver.platform={platform:?} 不在允许列表中"));
    }
    if platform != current_platform {
        return Err(format!(
            "waiver.platform={platform:?} 与当前 runner {current_platform:?} 不符"
        ));
    }
    let reason = object
        .get("reason")
        .and_then(Value::as_str)
        .ok_or_else(|| "waiver.reason 必须为字符串".to_string())?;
    if reason.trim().is_empty() {
        return Err("waiver.reason 去空白后不能为空".to_string());
    }
    let expires_at = object
        .get("expires_at")
        .and_then(Value::as_str)
        .ok_or_else(|| "waiver.expires_at 必须为字符串".to_string())?;
    let expires_unix = util::parse_iso8601_utc(expires_at)
        .map_err(|error| format!("waiver.expires_at 无效：{error}"))?;
    if expires_unix <= now_unix {
        return Err(format!("waiver.expires_at={expires_at} 已过期"));
    }
    let delta = object
        .get("expected_temporary_delta")
        .and_then(Value::as_object)
        .ok_or_else(|| "waiver.expected_temporary_delta 必须为对象".to_string())?;
    let required_delta: BTreeSet<&str> = ["rust", "node", "chrome"].into_iter().collect();
    let actual_delta: BTreeSet<&str> = delta.keys().map(String::as_str).collect();
    if actual_delta != required_delta {
        return Err(format!(
            "expected_temporary_delta 必须恰好包含 rust/node/chrome，实际为 {:?}",
            actual_delta
        ));
    }
    let integer = |key: &str| -> Result<u64, String> {
        delta
            .get(key)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("expected_temporary_delta.{key} 必须为非负整数"))
    };
    Ok(SkipWaiver {
        platform: platform.to_string(),
        reason: reason.to_string(),
        rust: integer("rust")?,
        node: integer("node")?,
        chrome: integer("chrome")?,
        expires_at: expires_at.to_string(),
    })
}

fn load_skip_baseline(root: &Path, platform: &str) -> Result<SkipBaseline, String> {
    let path = root
        .join("parity")
        .join("skip_baselines")
        .join(format!("{platform}.json"));
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("skip 基线缺失或无法读取 {}：{error}", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|error| format!("skip 基线 JSON 无法解析 {}：{error}", path.display()))?;
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        return Err(format!(
            "skip 基线 {} 的 schema_version 必须为 1",
            path.display()
        ));
    }
    if value.get("platform").and_then(Value::as_str) != Some(platform) {
        return Err(format!(
            "skip 基线 {} 的 platform 必须为 {platform}",
            path.display()
        ));
    }
    let field = |name: &str| -> Result<usize, String> {
        value
            .get(name)
            .and_then(Value::as_u64)
            .map(|value| value as usize)
            .ok_or_else(|| format!("skip 基线 {} 的 {name} 必须为非负整数", path.display()))
    };
    Ok(SkipBaseline {
        rust: field("rust_expected_ignored")?,
        node: field("node_expected_skipped")?,
        chrome: field("chrome_expected_skipped")?,
    })
}

fn delta(actual: usize, expected: usize) -> usize {
    actual.saturating_sub(expected)
}

fn evaluate_skip_baseline(
    root: &Path,
    platform: &str,
    actual: SkipActual,
    waiver_raw: Option<&str>,
    now_unix: i64,
) -> Result<Option<String>, String> {
    let baseline = load_skip_baseline(root, platform)?;
    let waiver = match waiver_raw {
        Some(raw) => Some((raw, validate_skip_waiver(raw, platform, now_unix)?)),
        None => None,
    };
    let rust = actual
        .rust
        .ok_or_else(|| "cargo/node/chrome skip 计数解析不完整（缺少 rust）".to_string())?;
    let node = actual
        .node
        .ok_or_else(|| "cargo/node/chrome skip 计数解析不完整（缺少 node）".to_string())?;
    let chrome = actual
        .chrome
        .ok_or_else(|| "cargo/node/chrome skip 计数解析不完整（缺少 chrome）".to_string())?;
    let deltas = (
        delta(rust, baseline.rust),
        delta(node, baseline.node),
        delta(chrome, baseline.chrome),
    );
    if deltas != (0, 0, 0) {
        let Some((raw, waiver)) = waiver.as_ref() else {
            return Err(format!(
                "skip 计数相对基线增长：rust +{}, node +{}, chrome +{}；必须显式提供有效 SMS_SKIP_WAIVER_JSON",
                deltas.0, deltas.1, deltas.2
            ));
        };
        if deltas.0 as u64 > waiver.rust
            || deltas.1 as u64 > waiver.node
            || deltas.2 as u64 > waiver.chrome
        {
            return Err(format!(
                "实际 skip 增量（rust +{}, node +{}, chrome +{}）超过豁免允许值（rust {}, node {}, chrome {}）",
                deltas.0, deltas.1, deltas.2, waiver.rust, waiver.node, waiver.chrome
            ));
        }
        let validated = format!(
            "SMS_SKIP_WAIVER_JSON={raw}\nvalidated waiver: platform={} reason={} expected_temporary_delta={{\"rust\":{},\"node\":{},\"chrome\":{}}} expires_at={}",
            waiver.platform, waiver.reason, waiver.rust, waiver.node, waiver.chrome, waiver.expires_at
        );
        return Ok(Some(validated));
    }
    Ok(waiver.map(|(raw, waiver)| {
        format!(
            "SMS_SKIP_WAIVER_JSON={raw}\nvalidated waiver: platform={} reason={} expected_temporary_delta={{\"rust\":{},\"node\":{},\"chrome\":{}}} expires_at={}",
            waiver.platform, waiver.reason, waiver.rust, waiver.node, waiver.chrome, waiver.expires_at
        )
    }))
}

pub fn run_with_executor<R: Executor + ?Sized>(root: &Path, plan: &CiPlan, runner: &R) -> CiReport {
    let mut report = CiReport {
        failures: Vec::new(),
        commands_run: Vec::new(),
        rust_ignored: None,
        node_skipped: None,
        chrome_skipped: None,
        waiver_log: None,
    };

    for step in &plan.steps {
        report.commands_run.push(step.name.clone());
        let mut spec = step.spec.clone();
        if spec.cwd.is_none() {
            spec.cwd = Some(root.to_path_buf());
        }
        match runner.run(&spec) {
            Ok(output) => {
                if !output.success {
                    report.failures.push(format!(
                        "{} 失败（退出码 {:?}）：{}",
                        step.name,
                        output.status,
                        output.combined_text().trim()
                    ));
                }
                let combined = output.combined_text();
                match step.kind {
                    CiStepKind::RustTests => match parse_rust_ignored(&combined) {
                        Ok(count) => report.rust_ignored = Some(count),
                        Err(error) => report
                            .failures
                            .push(format!("{} 的 Rust skip 计数解析失败：{error}", step.name)),
                    },
                    CiStepKind::UiTests => {
                        match parse_node_skipped(&combined) {
                            Ok(count) => report.node_skipped = Some(count),
                            Err(error) => report
                                .failures
                                .push(format!("{} 的 node skip 计数解析失败：{error}", step.name)),
                        }
                        match parse_chrome_skipped(&combined) {
                            Ok(count) => report.chrome_skipped = Some(count),
                            Err(error) => report.failures.push(format!(
                                "{} 的 Chrome skip 计数解析失败：{error}",
                                step.name
                            )),
                        }
                    }
                    CiStepKind::Other => {}
                }
            }
            Err(error) => report
                .failures
                .push(format!("{} 无法执行：{error}", step.name)),
        }
    }

    if plan.include_repo_gates {
        if let Err(error) = crate::verify::check_dependency_graph(root) {
            report.failures.push(format!("依赖图门禁失败：{error}"));
        }
        if let Err(errors) = crate::doc_checks::check_contracts(root) {
            report
                .failures
                .push(format!("契约/文档门禁失败：{}", errors.join("；")));
        }
        if let Err(errors) = crate::doc_checks::open_url_policy_has_no_cmd_start(root) {
            report
                .failures
                .push(format!("open_url 策略门禁失败：{}", errors.join("；")));
        }
    }

    if plan.check_skip_baseline {
        let platform = plan
            .platform
            .clone()
            .or_else(|| util::detect_platform().ok().map(str::to_string))
            .unwrap_or_default();
        if platform.is_empty() {
            report
                .failures
                .push("skip 基线检查失败：无法识别当前平台".to_string());
        } else {
            let actual = SkipActual {
                rust: report.rust_ignored,
                node: report.node_skipped,
                chrome: report.chrome_skipped,
            };
            match evaluate_skip_baseline(
                root,
                &platform,
                actual,
                plan.waiver_json.as_deref(),
                plan.now_unix,
            ) {
                Ok(waiver_log) => report.waiver_log = waiver_log,
                Err(error) => report.failures.push(format!("skip 基线检查失败：{error}")),
            }
        }
    }

    report
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    if parse_args(args)? {
        println!("{}", usage());
        return Ok(());
    }
    let platform = util::detect_platform()?;
    let waiver = std::env::var("SMS_SKIP_WAIVER_JSON").ok();
    let plan = CiPlan::repository_default(platform, waiver, util::current_unix_secs());
    let report = run_with_executor(root, &plan, &SystemExecutor);
    for command in &report.commands_run {
        println!("==> {command}");
    }
    if let Some(waiver_log) = &report.waiver_log {
        println!("{waiver_log}");
    }
    if report.failures.is_empty() {
        println!("==> 全部 CI 门禁通过");
        Ok(())
    } else {
        for failure in &report.failures {
            eprintln!("✗ {failure}");
        }
        Err(format!("CI 失败（{} 项门禁）", report.failures.len()))
    }
}

impl CiReport {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "ok": self.failures.is_empty(),
            "failures": self.failures,
            "commands_run": self.commands_run,
            "rust_ignored": self.rust_ignored,
            "node_skipped": self.node_skipped,
            "chrome_skipped": self.chrome_skipped,
            "waiver_log": self.waiver_log,
        })
    }
}
