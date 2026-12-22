mod support;

use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use support::{workspace_root, TempDir};
use xtask::benchmark::{
    self, BenchmarkExecutor, BenchmarkLimits, BenchmarkOptions, BenchmarkRuntime,
    CancellationMeasurement, ExecutionMeasurement, SystemBenchmarkExecutor,
};
use xtask::command::CommandSpec;

const MACOS_BASELINE_FINGERPRINT: &str =
    "4cb9161ac11c8cbc44f8e4be0dfc43ba5bde2765938c90349897dc459c44838c";

fn baseline() -> Value {
    let path = workspace_root().join("parity/performance/macos-arm64.json");
    serde_json::from_str(&fs::read_to_string(path).expect("read baseline")).expect("parse baseline")
}

fn current_perf_fingerprint() -> &'static str {
    static FINGERPRINT: OnceLock<String> = OnceLock::new();
    FINGERPRINT.get_or_init(|| {
        let temp = TempDir::new("benchmark-fingerprint");
        benchmark::materialize_perf_corpus(&workspace_root(), temp.path(), 0)
            .expect("materialize perf corpus")
            .fingerprint
    })
}

fn baseline_with_current_fingerprint() -> Value {
    let mut value = baseline();
    value["corpus_fingerprint"] = json!(current_perf_fingerprint());
    value
}

fn workspace_version() -> String {
    let text = fs::read_to_string(workspace_root().join("version.json")).expect("version.json");
    let value: Value = serde_json::from_str(&text).expect("parse version.json");
    value["version"]
        .as_str()
        .expect("version string")
        .to_string()
}

fn app_plist(version: &str) -> String {
    format!(
        "<?xml version=\"1.0\"?><plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string></dict></plist>\n"
    )
}

struct BenchmarkFixture {
    temp: TempDir,
    options: BenchmarkOptions,
    runtime: BenchmarkRuntime,
}

fn make_fixture(value: &Value) -> BenchmarkFixture {
    let temp = TempDir::new("benchmark-fixture");
    let cli = temp.path().join(if cfg!(windows) {
        "skill-mcp-studio-cli.exe"
    } else {
        "skill-mcp-studio-cli"
    });
    fs::write(&cli, b"synthetic-cli").expect("write fake cli");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&cli).expect("cli metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&cli, permissions).expect("chmod fake cli");
    }
    let app = temp.path().join("Synthetic.app");
    fs::create_dir_all(&app).expect("create app bundle");
    fs::write(app.join("Synthetic"), b"synthetic-app").expect("write app payload");
    let contents = app.join("Contents");
    fs::create_dir_all(&contents).expect("create app Contents");
    fs::write(contents.join("Info.plist"), app_plist(&workspace_version()))
        .expect("write app Info.plist");
    let baseline_path = temp.path().join("baseline.json");
    fs::write(
        &baseline_path,
        serde_json::to_vec_pretty(value).expect("serialize baseline"),
    )
    .expect("write baseline");
    let platform = value
        .get("platform")
        .and_then(Value::as_str)
        .unwrap_or("macos-arm64")
        .to_string();
    let runtime = BenchmarkRuntime {
        platform,
        rustc: "rustc 1.98.1 (synthetic)".to_string(),
        git: "git version 2.54.0 (synthetic)".to_string(),
        pnpm: "10.0.0".to_string(),
        cli: Some(cli),
        app_artifact: Some(app),
    };
    BenchmarkFixture {
        temp,
        options: BenchmarkOptions {
            baseline: baseline_path,
        },
        runtime,
    }
}

fn command_name(spec: &CommandSpec) -> String {
    if spec.args.iter().any(|arg| arg == "--version") {
        "version".to_string()
    } else if spec.args.iter().any(|arg| arg == "--management") {
        "management".to_string()
    } else if spec.args.iter().any(|arg| arg == "--skill-usage") {
        "skill_usage".to_string()
    } else if spec.args.iter().any(|arg| arg == "--endpoint-status") {
        "endpoint_status".to_string()
    } else if spec.args.iter().any(|arg| arg == "--skill-cleanup-preview") {
        "cleanup_preview".to_string()
    } else {
        "unknown".to_string()
    }
}

#[derive(Default)]
struct FakeState {
    timings: BTreeMap<String, (f64, f64)>,
    rss: BTreeMap<String, Result<Option<u64>, String>>,
    cancel: Option<Result<CancellationMeasurement, String>>,
    calls: BTreeMap<String, usize>,
    cancellation_calls: usize,
    cancellation_specs: Vec<CommandSpec>,
    specs: Vec<CommandSpec>,
    management_installed: usize,
    fail_exit: Option<String>,
}

#[derive(Clone)]
struct FakeExecutor {
    state: Arc<Mutex<FakeState>>,
}

impl FakeExecutor {
    fn passing() -> Self {
        let mut state = FakeState {
            management_installed: 3,
            ..FakeState::default()
        };
        for name in [
            "version",
            "management",
            "skill_usage",
            "endpoint_status",
            "cleanup_preview",
        ] {
            state.timings.insert(name.to_string(), (60.0, 60.0));
            state.rss.insert(name.to_string(), Ok(Some(10_000_000)));
        }
        state
            .timings
            .insert("management".to_string(), (1000.0, 1000.0));
        state
            .timings
            .insert("endpoint_status".to_string(), (200.0, 200.0));
        state
            .timings
            .insert("skill_usage".to_string(), (30.0, 30.0));
        state
            .timings
            .insert("cleanup_preview".to_string(), (50.0, 50.0));
        state.cancel = Some(Ok(CancellationMeasurement {
            cancel_ack_ms: Some(25.0),
            child_exit_ms: Some(80.0),
        }));
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn set_timing(&self, name: &str, round_one: f64, round_two: f64) {
        self.state
            .lock()
            .unwrap()
            .timings
            .insert(name.to_string(), (round_one, round_two));
    }

    fn set_rss(&self, name: &str, result: Result<Option<u64>, String>) {
        self.state
            .lock()
            .unwrap()
            .rss
            .insert(name.to_string(), result);
    }

    fn set_cancel(&self, result: Result<CancellationMeasurement, String>) {
        self.state.lock().unwrap().cancel = Some(result);
    }

    fn set_management_installed(&self, count: usize) {
        self.state.lock().unwrap().management_installed = count;
    }

    fn fail_exit(&self, name: &str) {
        self.state.lock().unwrap().fail_exit = Some(name.to_string());
    }

    fn total_measure_calls(&self) -> usize {
        self.state.lock().unwrap().specs.len()
    }

    fn specs(&self) -> Vec<CommandSpec> {
        self.state.lock().unwrap().specs.clone()
    }

    fn cancellation_calls(&self) -> usize {
        self.state.lock().unwrap().cancellation_calls
    }

    fn cancellation_specs(&self) -> Vec<CommandSpec> {
        self.state.lock().unwrap().cancellation_specs.clone()
    }
}

fn fake_management_json(installed_count: usize) -> String {
    let names = ["Claude Code", "Cursor", "Codex", "Synthetic Extra"];
    let selected: Vec<Value> = names
        .iter()
        .take(installed_count)
        .map(|name| {
            json!({
                "name": name,
                "installed": true,
                "install_state": "installed",
                "fix_supported": true,
                "auto_configurable": true,
                "supports_mcp": true,
                "skills_paths": ["~/.synthetic/skills"],
                "mcp_config_path": "~/.synthetic/config.json",
                "type": "AI Agent"
            })
        })
        .collect();
    let skills_clients: Vec<Value> = names
        .iter()
        .take(installed_count)
        .map(|name| json!({"name": name, "skill_link_form": "per_skill", "states": {}}))
        .collect();
    let endpoints: Vec<Value> = (0..64)
        .map(|index| json!({"key": format!("ep-{index:02}"), "name": format!("ep-{index:02}")}))
        .collect();
    json!({
        "schema_version": 1,
        "agents": selected,
        "skills": {
            "clients_states": skills_clients,
            "skill_count": 200,
            "skills": [],
            "unified_dir": "~/.skills-manager/skills"
        },
        "mcp": {
            "endpoints": endpoints,
            "clients": [],
            "endpoint_keys": []
        }
    })
    .to_string()
}

fn fake_output(name: &str, installed_count: usize) -> String {
    match name {
        "version" => json!({
            "version": "1.0.0",
            "build": 248,
            "build_number": 248,
            "full": "v1.0.0 (build 248)",
            "semver_ok": true
        })
        .to_string(),
        "management" => fake_management_json(installed_count),
        "skill_usage" => {
            let mut skills = serde_json::Map::new();
            for index in 0..200 {
                skills.insert(
                    format!("skill-{index:03}"),
                    json!({"load": 1, "used": true, "reason": "used"}),
                );
            }
            json!({
                "summary": {"installed": 200, "used": 200},
                "skills": skills
            })
            .to_string()
        }
        "endpoint_status" => {
            let results: Vec<Value> = (0..64)
                .map(|index| {
                    json!({
                        "key": format!("ep-{index:02}"),
                        "name": format!("ep-{index:02}"),
                        "state": "ok"
                    })
                })
                .collect();
            json!({
                "results": results,
                "summary": {"total": 64, "ok": 64, "failed": 0, "not_run": 0}
            })
            .to_string()
        }
        "cleanup_preview" => json!({
            "items": [],
            "summary": {"total": 0},
            "preview_revision": "rev-synthetic",
            "snoozed": false
        })
        .to_string(),
        _ => "{}".to_string(),
    }
}

impl BenchmarkExecutor for FakeExecutor {
    fn measure(&self, spec: &CommandSpec) -> Result<ExecutionMeasurement, String> {
        let name = command_name(spec);
        let mut state = self.state.lock().unwrap();
        state.specs.push(spec.clone());
        let count = state.calls.entry(name.clone()).or_insert(0);
        *count += 1;
        let call_index = *count;
        let (round_one, round_two) = state.timings.get(&name).copied().unwrap_or((50.0, 50.0));
        let base = if call_index <= 11 {
            round_one
        } else {
            round_two
        };
        let duration_ms = base + (call_index % 5) as f64 * 0.1;
        let rss = state
            .rss
            .get(&name)
            .cloned()
            .unwrap_or(Ok(Some(10_000_000)));
        let fail_exit = state.fail_exit.as_deref() == Some(name.as_str());
        let installed = state.management_installed;
        drop(state);
        let peak_rss_bytes = rss?;
        Ok(ExecutionMeasurement {
            duration_ms,
            peak_rss_bytes,
            exit_code: if fail_exit { 1 } else { 0 },
            stdout: if fail_exit {
                String::new()
            } else {
                fake_output(&name, installed)
            },
            stderr: if fail_exit {
                "synthetic failure".to_string()
            } else {
                String::new()
            },
        })
    }

    fn measure_cancellation(&self, spec: &CommandSpec) -> Result<CancellationMeasurement, String> {
        let mut state = self.state.lock().unwrap();
        state.cancellation_calls += 1;
        state.cancellation_specs.push(spec.clone());
        let result = state.cancel.clone().unwrap_or(Ok(CancellationMeasurement {
            cancel_ack_ms: Some(25.0),
            child_exit_ms: Some(80.0),
        }));
        drop(state);
        result
    }
}

fn run_fixture(
    fixture: &BenchmarkFixture,
    executor: &FakeExecutor,
    limits: &BenchmarkLimits,
) -> (Value, Vec<String>) {
    benchmark::run_with_executor(
        &workspace_root(),
        &fixture.options,
        &fixture.runtime,
        limits,
        executor,
    )
}

#[test]
fn valid_platform_baseline_reports_machine_readable_metrics() {
    let value = baseline();
    let (report, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(report["ok"], true);
    assert_eq!(report["platform"], "macos-arm64");
    assert_eq!(report["corpus_id"], "perf-corpus-v1");
    assert_eq!(report["commands"]["version"]["exit_code"], 0);
    assert!(report["commands"]["version"]["min_ms"].is_number());
    assert!(report["commands"]["version"]["max_ms"].is_number());
    assert!(report["commands"]["version"]["p50_ms"].is_number());
    assert!(report["commands"]["version"]["p95_ms"].is_number());
    assert!(report["commands"]["version"]["peak_rss_bytes"]
        .as_u64()
        .is_some_and(|bytes| bytes > 0));
}

#[test]
fn platform_mismatch_and_missing_baseline_fail() {
    let value = baseline();
    let (report, errors) = benchmark::evaluate_value(&value, "linux-x64", "1.98.1");
    assert_eq!(report["ok"], false);
    assert!(errors.iter().any(|item| item.contains("平台")));

    let temp = TempDir::new("benchmark-missing");
    let (report, errors) =
        benchmark::evaluate_file(&temp.path().join("missing.json"), "macos-arm64", "1.98.1");
    assert_eq!(report["ok"], false);
    assert!(!errors.is_empty());
}

#[test]
fn corrupted_percentiles_min_max_and_sample_count_fail() {
    let mut value = baseline();
    value["commands"]["version"]["p50_ms"] = serde_json::json!(77.0);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("p50")));

    let mut value = baseline();
    value["commands"]["version"]["p95_ms"] = serde_json::json!(77.0);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("p95")));

    let mut value = baseline();
    value["commands"]["version"]["max_ms"] = serde_json::json!(77.0);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("max")));

    let mut value = baseline();
    value["commands"]["version"]["min_ms"] = serde_json::json!(1.0);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("min")));

    let mut value = baseline();
    let mut samples = value["commands"]["version"]["samples_ms"]
        .as_array()
        .expect("samples")
        .clone();
    samples.pop();
    value["commands"]["version"]["samples_ms"] = Value::Array(samples);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("samples")));
}

#[test]
fn rss_fingerprint_environment_and_thresholds_are_enforced() {
    let mut value = baseline();
    value["commands"]["version"]["peak_rss_bytes"] = Value::Null;
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("RSS")));

    let mut value = baseline();
    value["commands"]["version"]["peak_rss_bytes"] = serde_json::json!(0);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("RSS")));

    let mut value = baseline();
    value["corpus_fingerprint"] = serde_json::json!("not-a-sha256");
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors
        .iter()
        .any(|item| item.contains("fingerprint") || item.contains("指纹")));

    let mut value = baseline();
    value["environment"]["rust"] = serde_json::json!("unavailable");
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors.iter().any(|item| item.contains("rustc")));

    let mut value = baseline();
    value["thresholds"]["version_p50_ms"] = serde_json::json!(500);
    let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
    assert!(errors
        .iter()
        .any(|item| item.contains("threshold") || item.contains("阈值")));

    let fixture = make_fixture(&baseline_with_current_fingerprint());
    let executor = FakeExecutor::passing();
    executor.set_timing("version", 120.0, 120.0);
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors
            .iter()
            .any(|item| item.contains("version") && item.contains("100")),
        "{errors:?}"
    );
}

#[test]
fn cli_requires_baseline_and_json_and_supports_help() {
    let options = benchmark::parse_args(&[
        "--baseline".to_string(),
        "parity/performance/macos-arm64.json".to_string(),
        "--json".to_string(),
    ])
    .expect("valid args")
    .expect("not help");
    assert_eq!(
        options.baseline,
        std::path::PathBuf::from("parity/performance/macos-arm64.json")
    );
    let equals = benchmark::parse_args(&[
        "--baseline=parity/performance/macos-arm64.json".to_string(),
        "--json".to_string(),
    ])
    .expect("equals form")
    .expect("not help");
    assert_eq!(equals.baseline, options.baseline);
    assert!(benchmark::parse_args(&["--help".to_string()])
        .expect("help")
        .is_none());
    assert!(benchmark::parse_args(&["--json".to_string()]).is_err());
    assert!(benchmark::parse_args(&["--baseline".to_string(), "a.json".to_string()]).is_err());
    assert!(benchmark::parse_args(&[
        "--baseline".to_string(),
        "a.json".to_string(),
        "--json".to_string(),
        "--json".to_string(),
    ])
    .is_err());
    assert!(benchmark::parse_args(&[
        "--baseline".to_string(),
        "a.json".to_string(),
        "--json".to_string(),
        "--wat".to_string(),
    ])
    .is_err());
    for platform in ["macos-arm64", "linux-x64", "windows-x64"] {
        assert!(benchmark::parse_args(&[
            "--baseline".to_string(),
            platform.to_string(),
            "--json".to_string(),
        ])
        .is_err());
    }
    assert!(benchmark::parse_args(&[
        "--baseline".to_string(),
        "macos-arm64".to_string(),
        "--json".to_string(),
    ])
    .is_err());
    assert!(benchmark::parse_args(&[
        "--baseline".to_string(),
        "baseline.txt".to_string(),
        "--json".to_string(),
    ])
    .is_err());
    assert!(benchmark::parse_args(&["--baseline".to_string(), "--json".to_string(),]).is_err());
    assert!(benchmark::parse_args(&["--help".to_string(), "--json".to_string()]).is_err());
}

#[test]
fn perf_corpus_materialization_matches_fixed_fingerprint_and_counts() {
    let temp = TempDir::new("benchmark-corpus");
    let stats = benchmark::materialize_perf_corpus(&workspace_root(), temp.path(), 0)
        .expect("materialize corpus");
    assert_eq!(stats.skills, 200);
    assert_eq!(stats.session_files, 1000);
    assert_eq!(stats.records, 20_000);
    assert_eq!(stats.endpoints, 64);
    assert_eq!(stats.clients, 3);
    assert_eq!(stats.skills_clients, 3);
    let fingerprint = benchmark::compute_corpus_fingerprint(temp.path()).expect("fingerprint");
    assert_eq!(fingerprint, stats.fingerprint);
    if cfg!(not(windows)) {
        assert_eq!(fingerprint, MACOS_BASELINE_FINGERPRINT);
        assert_eq!(
            fingerprint,
            baseline()["corpus_fingerprint"].as_str().unwrap()
        );
    }

    let skill_dirs = fs::read_dir(temp.path().join("home/.skills-manager/skills"))
        .expect("skills dir")
        .count();
    assert_eq!(skill_dirs, 200);
    let session_files = fs::read_dir(temp.path().join("home/.codex/sessions/2026/12/22"))
        .expect("sessions dir")
        .count();
    assert_eq!(session_files, 1000);
    let first_session = fs::read_to_string(
        temp.path()
            .join("home/.codex/sessions/2026/12/22/session-0000.jsonl"),
    )
    .expect("first session");
    assert_eq!(first_session.lines().count(), 20);
    assert!(first_session.contains("response_item"));
    assert!(first_session.contains("exec_command"));
    assert!(first_session.contains("cat skills/skill-000/SKILL.md"));
    assert!(first_session.contains("cat skills/skill-019/SKILL.md"));

    for relative in [
        "home/.claude.json",
        "home/.cursor/mcp.json",
        "home/.codex/config.toml",
        "home/.claude/skills",
        "home/.cursor/skills",
        "home/.codex/skills",
    ] {
        assert!(temp.path().join(relative).exists(), "missing {relative}");
    }
    let config = fs::read_to_string(&stats.config).expect("config text");
    assert_eq!(
        config.matches("    url: http://127.0.0.1:0/mcp/").count(),
        64
    );
    assert!(config.contains("mcp_tools:\n- name: Claude Code\n"));
    assert!(config.contains("- name: Cursor\n"));
    assert!(config.contains("- name: Codex\n"));
    assert!(config.contains("unified_skills_dir: ~/.skills-manager/skills\n"));

    let other = TempDir::new("benchmark-corpus-port");
    let other_stats = benchmark::materialize_perf_corpus(&workspace_root(), other.path(), 12345)
        .expect("materialize with another port");
    assert_eq!(other_stats.fingerprint, stats.fingerprint);
}

#[test]
fn perf_corpus_fingerprints_match_platform_baselines() {
    let read_baseline = |platform: &str| -> Value {
        let path = workspace_root().join(format!("parity/performance/{platform}.json"));
        serde_json::from_str(&fs::read_to_string(&path).expect("read baseline"))
            .expect("parse baseline")
    };
    let macos = read_baseline("macos-arm64");
    let linux = read_baseline("linux-x64");
    let windows = read_baseline("windows-x64");
    let temp = TempDir::new("benchmark-platform-fingerprint");
    let stats =
        benchmark::materialize_perf_corpus(&workspace_root(), temp.path(), 0).expect("corpus");
    if cfg!(windows) {
        assert_eq!(stats.fingerprint, windows["corpus_fingerprint"]);
        return;
    }
    assert_eq!(stats.fingerprint, macos["corpus_fingerprint"]);
    assert_eq!(stats.fingerprint, linux["corpus_fingerprint"]);
    let bin = temp.path().join("home").join(".local").join("bin");
    for command in ["claude", "cursor", "codex"] {
        fs::remove_file(bin.join(command)).expect("remove posix fake cli");
        fs::write(bin.join(format!("{command}.cmd")), b"@echo off\r\n")
            .expect("write windows fake cli");
    }
    assert_eq!(
        benchmark::compute_corpus_fingerprint(temp.path()).expect("windows fingerprint"),
        windows["corpus_fingerprint"]
    );
}

#[test]
fn baseline_environment_commands_and_fingerprint_format_are_strict() {
    for mutation in [
        |value: &mut Value| value["environment"][concat!("py", "thon")] = json!("3.10.7"),
        |value: &mut Value| value["environment"]["pyyaml"] = json!("5.4.0"),
        |value: &mut Value| value["environment"]["os"] = json!("Linux"),
        |value: &mut Value| value["environment"]["arch"] = json!("x86_64"),
        |value: &mut Value| {
            value["commands"]["version"]["command"][0] = json!(concat!("/usr/bin/py", "thon3"))
        },
        |value: &mut Value| {
            value["corpus_fingerprint"] = json!(MACOS_BASELINE_FINGERPRINT.to_uppercase())
        },
        |value: &mut Value| value["corpus"]["fingerprint"]["required"] = json!(false),
        |value: &mut Value| value["commands"]["version"]["peak_rss_note"] = json!("estimated"),
        |value: &mut Value| {
            value["derived_baseline_targets"]["cleanup_preview_baseline_command"] =
                json!("management")
        },
    ] {
        let mut value = baseline();
        mutation(&mut value);
        let (_, errors) = benchmark::evaluate_value(&value, "macos-arm64", "1.98.1");
        assert!(!errors.is_empty(), "mutation should fail: {value}");
    }
}

#[test]
fn run_with_executor_runs_candidate_plan_and_enforces_thresholds() {
    let value = baseline_with_current_fingerprint();
    let fixture = make_fixture(&value);
    let executor = FakeExecutor::passing();
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(errors.is_empty(), "{errors:?}\n{report}");
    assert_eq!(report["ok"], true);
    for name in [
        "version",
        "management",
        "skill_usage",
        "endpoint_status",
        "cleanup_preview",
    ] {
        let command = &report["commands"][name];
        assert_eq!(command["ok"], true, "{name}: {command}");
        assert_eq!(command["samples_ms"].as_array().unwrap().len(), 10);
        assert_eq!(command["repeat_samples_ms"].as_array().unwrap().len(), 10);
        assert!(command["p50_ms"].as_f64().unwrap() > 0.0);
        assert!(command["p95_ms"].as_f64().unwrap() >= command["p50_ms"].as_f64().unwrap());
        assert!(command["max_ms"].as_f64().unwrap() >= command["p95_ms"].as_f64().unwrap());
        assert!(command["peak_rss_bytes"].as_u64().unwrap() > 0);
    }
    assert_eq!(report["cancellation"]["ok"], true);
    assert_eq!(report["cancellation"]["cancel_ack_ms"], 25.0);
    assert_eq!(report["cancellation"]["child_exit_ms"], 80.0);
    assert_eq!(report["size"]["ok"], true);
    assert_eq!(executor.cancellation_calls(), 1);
    let cancellation_specs = executor.cancellation_specs();
    assert_eq!(cancellation_specs.len(), 1);
    assert!(cancellation_specs[0]
        .args
        .iter()
        .any(|arg| arg == "--endpoint-status"));

    assert_eq!(executor.total_measure_calls(), 5 * (1 + 10 + 10));
    let specs = executor.specs();
    let find_args = |needle: &str| {
        specs
            .iter()
            .find(|spec| spec.args.iter().any(|arg| arg == needle))
            .unwrap_or_else(|| panic!("missing {needle}"))
    };
    assert_eq!(find_args("--version").args, vec!["--version".to_string()]);
    let management = find_args("--management");
    assert_eq!(
        management.args,
        vec![
            "--config".to_string(),
            report["commands"]["management"]["command"][1]
                .as_str()
                .unwrap()
                .to_string(),
            "--management".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]
    );
    assert!(management.args[1].ends_with("/config.yaml"));
    assert_eq!(
        find_args("--skill-usage").args,
        vec![
            "--config".to_string(),
            management.args[1].clone(),
            "--skill-usage".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]
    );
    assert_eq!(
        find_args("--endpoint-status").args,
        vec![
            "--config".to_string(),
            management.args[1].clone(),
            "--endpoint-status".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]
    );
    assert_eq!(
        find_args("--skill-cleanup-preview").args,
        vec![
            "--config".to_string(),
            management.args[1].clone(),
            "--skill-cleanup-preview".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]
    );
    for spec in &specs {
        assert!(
            spec.program.ends_with("skill-mcp-studio-cli")
                || spec.program.ends_with("skill-mcp-studio-cli.exe")
        );
        let home = spec.env.get("HOME").expect("HOME controlled");
        assert!(home.contains("sms-xtask-perf-corpus"), "HOME={home}");
        assert!(home.contains("home"));
        for secret in [
            "GITHUB_TOKEN",
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "SMS_BACKUP_KEY",
            "WEBDAV_PASSWORD",
        ] {
            assert!(!spec.env.contains_key(secret), "env leaked {secret}");
            assert!(spec.env_remove.contains(secret), "not removed {secret}");
        }
    }

    let tight_version = BenchmarkLimits {
        version_p50_ms: 50.0,
        ..BenchmarkLimits::default()
    };
    let (report, errors) = run_fixture(&fixture, &FakeExecutor::passing(), &tight_version);
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version p50") && error.contains("超过阈值")),
        "{errors:?}"
    );

    let tight_cleanup = BenchmarkLimits {
        cleanup_preview_p50_ratio: 0.1,
        ..BenchmarkLimits::default()
    };
    let (_, errors) = run_fixture(&fixture, &FakeExecutor::passing(), &tight_cleanup);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("cleanup_preview") && error.contains("超过")),
        "{errors:?}"
    );

    let tight_rss = BenchmarkLimits {
        peak_rss_ratio: 0.1,
        ..BenchmarkLimits::default()
    };
    let (_, errors) = run_fixture(&fixture, &FakeExecutor::passing(), &tight_rss);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("RSS") && error.contains("超过")),
        "{errors:?}"
    );

    let tight_cancel = BenchmarkLimits {
        cancel_ack_ms: 10.0,
        child_exit_ms: 20.0,
        ..BenchmarkLimits::default()
    };
    let (_, errors) = run_fixture(&fixture, &FakeExecutor::passing(), &tight_cancel);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("取消确认") && error.contains("超过")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("子进程退出") && error.contains("超过")),
        "{errors:?}"
    );

    let tight_size = BenchmarkLimits {
        cli_size_mib_max: 0.000001,
        app_size_mib_max: 0.000001,
        ..BenchmarkLimits::default()
    };
    let (_, errors) = run_fixture(&fixture, &FakeExecutor::passing(), &tight_size);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("CLI 体积") && error.contains("超过")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|error| error.contains("App 体积") && error.contains("超过")),
        "{errors:?}"
    );
}

#[test]
fn run_with_executor_rejects_volatile_repeat_runs() {
    let value = baseline_with_current_fingerprint();
    let fixture = make_fixture(&value);
    let executor = FakeExecutor::passing();
    executor.set_timing("version", 60.0, 120.0);
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version") && error.contains("波动")),
        "{errors:?}"
    );
}

#[test]
fn stale_macos_app_version_blocks_candidate_execution() {
    let value = baseline_with_current_fingerprint();
    let fixture = make_fixture(&value);
    fs::write(
        fixture
            .runtime
            .app_artifact
            .as_ref()
            .unwrap()
            .join("Contents/Info.plist"),
        app_plist("0.0.1"),
    )
    .expect("overwrite stale Info.plist");
    let executor = FakeExecutor::passing();
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("App 版本") && error.contains("version.json")),
        "{errors:?}"
    );
    assert_eq!(executor.total_measure_calls(), 0);
}

#[test]
fn run_with_executor_blocks_bad_baselines_environment_and_fingerprint_drift() {
    let mut value = baseline_with_current_fingerprint();
    value["corpus_fingerprint"] = json!("0".repeat(64));
    let fixture = make_fixture(&value);
    let executor = FakeExecutor::passing();
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("corpus_fingerprint 漂移")),
        "{errors:?}"
    );
    assert_eq!(executor.total_measure_calls(), 0);
    assert_eq!(executor.cancellation_calls(), 0);

    let value = baseline_with_current_fingerprint();
    let mut fixture = make_fixture(&value);
    fixture.runtime.platform = "linux-x64".to_string();
    let executor = FakeExecutor::passing();
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors.iter().any(|error| error.contains("平台")),
        "{errors:?}"
    );
    assert_eq!(executor.total_measure_calls(), 0);

    let mut value = baseline_with_current_fingerprint();
    value["environment"]["rust"] = json!("rustc 1.97.0");
    let fixture = make_fixture(&value);
    let executor = FakeExecutor::passing();
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors.iter().any(|error| error.contains("rustc")),
        "{errors:?}"
    );
    assert_eq!(executor.total_measure_calls(), 0);

    let value = baseline_with_current_fingerprint();
    let mut fixture = make_fixture(&value);
    fixture.options.baseline = fixture.temp.path().join("missing-baseline.json");
    let executor = FakeExecutor::passing();
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors.iter().any(|error| error.contains("无法读取基线")),
        "{errors:?}"
    );
    assert_eq!(executor.total_measure_calls(), 0);
}

#[test]
fn rss_measurement_failures_and_bad_cli_output_block() {
    let value = baseline_with_current_fingerprint();
    let fixture = make_fixture(&value);

    let executor = FakeExecutor::passing();
    executor.set_rss("version", Ok(Some(0)));
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version") && error.contains("RSS")),
        "{errors:?}"
    );

    let executor = FakeExecutor::passing();
    executor.set_rss("version", Ok(None));
    let (report, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert_eq!(report["ok"], false);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version") && error.contains("RSS")),
        "{errors:?}"
    );

    let executor = FakeExecutor::passing();
    executor.set_rss("version", Err("rss probe failed".to_string()));
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version") && error.contains("rss probe failed")),
        "{errors:?}"
    );

    let executor = FakeExecutor::passing();
    executor.fail_exit("version");
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors
            .iter()
            .any(|error| error.contains("version") && error.contains("退出码")),
        "{errors:?}"
    );

    let executor = FakeExecutor::passing();
    executor.set_management_installed(2);
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors
            .iter()
            .any(|error| error.contains("management") && error.contains("installed clients")),
        "{errors:?}"
    );

    let executor = FakeExecutor::passing();
    executor.set_cancel(Ok(CancellationMeasurement {
        cancel_ack_ms: None,
        child_exit_ms: Some(10.0),
    }));
    let (_, errors) = run_fixture(&fixture, &executor, &BenchmarkLimits::default());
    assert!(
        errors
            .iter()
            .any(|error| error.contains("取消确认测量失败")),
        "{errors:?}"
    );
}

#[test]
fn real_release_cli_discovery_never_falls_back_to_debug_or_python_artifacts() {
    let temp = TempDir::new("benchmark-discovery");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let debug = temp
        .path()
        .join("src-tauri/target/debug")
        .join(format!("skill-mcp-studio-cli{suffix}"));
    fs::create_dir_all(debug.parent().unwrap()).unwrap();
    fs::write(&debug, b"debug").unwrap();
    let packaged = temp
        .path()
        .join("src-tauri/target/release/binaries/skill-mcp-studio-cli")
        .join(format!("skill-mcp-studio-cli{suffix}"));
    fs::create_dir_all(packaged.parent().unwrap()).unwrap();
    fs::write(&packaged, b"packaged").unwrap();
    #[cfg(unix)]
    for path in [&debug, &packaged] {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }
    assert!(benchmark::discover_release_cli(temp.path(), "macos-arm64").is_err());

    let release = temp
        .path()
        .join("src-tauri/target/release")
        .join(format!("skill-mcp-studio-cli{suffix}"));
    fs::write(&release, b"release").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&release).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&release, permissions).unwrap();
        fs::remove_file(&release).unwrap();
        let host_triple = if cfg!(target_os = "macos") {
            "aarch64-apple-darwin"
        } else {
            "x86_64-unknown-linux-gnu"
        };
        let platform = if cfg!(target_os = "macos") {
            "macos-arm64"
        } else {
            "linux-x64"
        };
        let host_release = temp
            .path()
            .join(format!("src-tauri/target/{host_triple}/release"))
            .join("skill-mcp-studio-cli");
        fs::create_dir_all(host_release.parent().unwrap()).unwrap();
        fs::write(&host_release, b"release").unwrap();
        let mut permissions = fs::metadata(&host_release).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&host_release, permissions).unwrap();
        assert_eq!(
            benchmark::discover_release_cli(temp.path(), platform).unwrap(),
            host_release
        );
    }

    assert!(benchmark::discover_app_artifact(temp.path(), "macos-arm64").is_err());
    let triple_macos_app = temp.path().join(
        "src-tauri/target/aarch64-apple-darwin/release/bundle/macos/SyntheticTriple.app/Contents",
    );
    fs::create_dir_all(&triple_macos_app).unwrap();
    fs::write(triple_macos_app.join("Info.plist"), b"plist").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "macos-arm64").unwrap(),
        temp.path()
            .join("src-tauri/target/aarch64-apple-darwin/release/bundle/macos/SyntheticTriple.app")
    );
    let triple_linux_app = temp
        .path()
        .join("src-tauri/target/x86_64-unknown-linux-gnu/release/skill-mcp-studio");
    fs::create_dir_all(triple_linux_app.parent().unwrap()).unwrap();
    fs::write(&triple_linux_app, b"app").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "linux-x64").unwrap(),
        triple_linux_app
    );
    let triple_windows_app = temp
        .path()
        .join("src-tauri/target/x86_64-pc-windows-msvc/release/skill-mcp-studio.exe");
    fs::create_dir_all(triple_windows_app.parent().unwrap()).unwrap();
    fs::write(&triple_windows_app, b"app").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "windows-x64").unwrap(),
        triple_windows_app
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let windows_cli = temp
            .path()
            .join("src-tauri/target/x86_64-pc-windows-msvc/release/skill-mcp-studio-cli.exe");
        fs::create_dir_all(windows_cli.parent().unwrap()).unwrap();
        fs::write(&windows_cli, b"cli").unwrap();
        let mut permissions = fs::metadata(&windows_cli).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&windows_cli, permissions).unwrap();
        assert_eq!(
            benchmark::discover_release_cli(temp.path(), "windows-x64").unwrap(),
            windows_cli
        );
    }
    fs::remove_dir_all(triple_macos_app.parent().unwrap()).unwrap();
    fs::remove_file(&triple_linux_app).unwrap();
    fs::remove_file(&triple_windows_app).unwrap();
    let app = temp
        .path()
        .join("src-tauri/target/release/bundle/macos/Synthetic.app/Contents");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("Info.plist"), b"plist").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "macos-arm64").unwrap(),
        temp.path()
            .join("src-tauri/target/release/bundle/macos/Synthetic.app")
    );
    let linux_app = temp
        .path()
        .join("src-tauri/target/release/skill-mcp-studio");
    fs::write(&linux_app, b"app").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "linux-x64").unwrap(),
        linux_app
    );
    let windows_app = temp
        .path()
        .join("src-tauri/target/release/skill-mcp-studio.exe");
    fs::write(&windows_app, b"app").unwrap();
    assert_eq!(
        benchmark::discover_app_artifact(temp.path(), "windows-x64").unwrap(),
        windows_app
    );
}

#[test]
fn tag_build_workflows_enforce_platform_benchmarks() {
    let root = workspace_root();
    for (workflow, platform) in [
        ("build-macos.yml", "macos-arm64"),
        ("build-linux.yml", "linux-x64"),
        ("build-windows.yml", "windows-x64"),
    ] {
        let text = fs::read_to_string(root.join(".github/workflows").join(workflow))
            .unwrap_or_else(|error| panic!("read {workflow}: {error}"));
        assert!(
            text.contains("if: startsWith(github.ref, 'refs/tags/v')"),
            "{workflow} must gate performance benchmarks to release tags"
        );
        assert!(
            text.contains(&format!(
                "cargo xtask benchmark --baseline parity/performance/{platform}.json --json"
            )),
            "{workflow} must run the {platform} performance baseline"
        );
        assert!(
            text.contains("pnpm@10.28.2"),
            "{workflow} must install the Node 20-compatible pnpm version"
        );
    }
}

#[cfg(unix)]
#[test]
fn system_executor_measures_real_rss_and_cancels_process_group() {
    let executor = SystemBenchmarkExecutor;
    let spec = CommandSpec::new("/bin/sh").args(["-c", "printf synthetic-ok"]);
    let measurement = executor.measure(&spec).expect("real measurement");
    assert_eq!(measurement.exit_code, 0);
    assert_eq!(measurement.stdout, "synthetic-ok");
    assert!(measurement.duration_ms > 0.0);
    assert!(measurement.peak_rss_bytes.unwrap_or(0) > 0);

    let long_spec = CommandSpec::new("/bin/sh").args(["-c", "sleep 2"]);
    let cancellation = executor
        .measure_cancellation(&long_spec)
        .expect("cancellation measurement");
    assert!(
        cancellation
            .cancel_ack_ms
            .is_some_and(|value| value > 0.0 && value <= 1000.0),
        "{cancellation:?}"
    );
    assert!(
        cancellation
            .child_exit_ms
            .is_some_and(|value| value > 0.0 && value <= 3000.0),
        "{cancellation:?}"
    );
}

#[test]
fn repository_baseline_declares_perf_corpus_and_required_commands() {
    for platform in ["macos-arm64", "linux-x64", "windows-x64"] {
        let path = workspace_root().join(format!("parity/performance/{platform}.json"));
        let value: Value = serde_json::from_str(
            &fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
        )
        .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()));
        let (report, errors) = benchmark::evaluate_value(&value, platform, "1.98.1");
        assert!(errors.is_empty(), "{platform}: {errors:?}");
        assert_eq!(report["ok"], true, "{platform}");
        assert_eq!(value["platform"], platform);
        let corpus = &value["corpus"];
        assert_eq!(corpus["clients"], 3);
        assert_eq!(corpus["skills"], 200);
        assert_eq!(corpus["session_files"], 1000);
        assert_eq!(corpus["records_per_file"], 20);
        assert_eq!(corpus["mcp_endpoints"], 64);
        assert_eq!(corpus["total_records"], 20_000);
        for name in ["version", "management", "skill_usage", "endpoint_status"] {
            let command = &value["commands"][name];
            let argv = command["command"].as_array().expect("argv");
            assert_eq!(argv[0], "<PYTHON>");
            assert!(command["peak_rss_bytes"].as_u64().unwrap() > 0);
        }
    }
}
