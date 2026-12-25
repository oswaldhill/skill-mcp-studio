use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use chrono::Utc;
use sms_audit::diagnostics::{
    run, run_diagnostics, run_layer_isolated, writability_check, DiagnosticsContext,
    InventorySummary, ModelSpecReport, Writability, CLI_LAYERS, GUI_GROUPS,
};
use sms_contracts::diagnostics::{
    DiagnosticCheck, DiagnosticProbe, DiagnosticProbeResult, DiagnosticsRequest, ProbeDescriptor,
    ProbeStatus,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn app_paths(root: &Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        root.join("home"),
    )
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn healthy_paths(root: &Path) -> AppPaths {
    let paths = app_paths(root);
    fs::create_dir_all(paths.data_root()).unwrap();
    let locale_dir = paths.resource_dir().join("locale");
    fs::create_dir_all(&locale_dir).unwrap();
    let messages: serde_json::Map<String, serde_json::Value> = (0..120)
        .map(|index| {
            (
                format!("key.{index}"),
                serde_json::Value::String(format!("value-{index}")),
            )
        })
        .collect();
    fs::write(
        locale_dir.join("zh.json"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    fs::write(
        paths.config_path(),
        "tools:\n- name: Demo Client\n  skills_paths:\n  - ~/demo/skills\n",
    )
    .unwrap();
    paths
}

fn tree(root: &Path) -> Vec<(PathBuf, bool, u64, Option<SystemTime>)> {
    let mut entries = Vec::new();
    fn visit(root: &Path, current: &Path, out: &mut Vec<(PathBuf, bool, u64, Option<SystemTime>)>) {
        let Ok(read) = fs::read_dir(current) else {
            return;
        };
        let mut children: Vec<_> = read.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for path in children {
            let metadata = fs::symlink_metadata(&path).unwrap();
            out.push((
                path.strip_prefix(root).unwrap().to_path_buf(),
                metadata.is_dir(),
                metadata.len(),
                metadata.modified().ok(),
            ));
            if metadata.is_dir() {
                visit(root, &path, out);
            }
        }
    }
    visit(root, root, &mut entries);
    entries
}

fn descriptor(id: &str, layer: &str) -> ProbeDescriptor {
    ProbeDescriptor {
        id: id.to_string(),
        label: format!("Probe {id}"),
        layer: layer.to_string(),
        requires_network: false,
        read_only: true,
        timeout_ms: 1_000,
    }
}

fn result(id: &str, status: ProbeStatus, summary: &str) -> DiagnosticProbeResult {
    DiagnosticProbeResult {
        id: id.to_string(),
        status,
        summary: summary.to_string(),
        details: Vec::new(),
        duration_ms: 1,
        checked_at: Utc::now(),
    }
}

struct ErrorProbe;

impl DiagnosticProbe for ErrorProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        vec![descriptor("biz.err", "L4 业务")]
    }

    fn run_probe(&self, _id: &str) -> Result<DiagnosticProbeResult, AppError> {
        Err(AppError::new(
            ErrorCode::ExecutionError,
            "synthetic probe error",
        ))
    }
}

struct PanicProbe;

impl DiagnosticProbe for PanicProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        vec![descriptor("biz.panic", "L4 业务")]
    }

    fn run_probe(&self, _id: &str) -> Result<DiagnosticProbeResult, AppError> {
        panic!("synthetic probe panic")
    }
}

struct PanicDescribeProbe;

impl DiagnosticProbe for PanicDescribeProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        panic!("synthetic describe panic")
    }

    fn run_probe(&self, _id: &str) -> Result<DiagnosticProbeResult, AppError> {
        panic!("must not run")
    }
}

struct NetworkProbe {
    called: Arc<AtomicBool>,
}

impl DiagnosticProbe for NetworkProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        let mut descriptor = descriptor("net.probe", "L4 业务");
        descriptor.requires_network = true;
        vec![descriptor]
    }

    fn run_probe(&self, id: &str) -> Result<DiagnosticProbeResult, AppError> {
        self.called.store(true, Ordering::SeqCst);
        Ok(result(id, ProbeStatus::Ok, "should not run"))
    }
}

struct StatusProbe {
    status: ProbeStatus,
    layer: &'static str,
}

impl DiagnosticProbe for StatusProbe {
    fn probes(&self) -> Vec<ProbeDescriptor> {
        vec![descriptor("probe.status", self.layer)]
    }

    fn run_probe(&self, id: &str) -> Result<DiagnosticProbeResult, AppError> {
        Ok(result(id, self.status, "status summary"))
    }
}

#[test]
fn cli_layers_and_gui_groups_are_exact() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let context = DiagnosticsContext::new(paths).with_app_version("1.2.3", "1.2.3");
    let report = run(&context);

    let mut layer_order = Vec::new();
    for check in &report.checks {
        assert!(!check.level.is_empty());
        assert!(!check.title.is_empty());
        assert!(CLI_LAYERS.contains(&check.layer.as_str()));
        if !layer_order.contains(&check.layer) {
            layer_order.push(check.layer.clone());
        }
    }
    assert_eq!(layer_order, CLI_LAYERS);
    let group_ids: Vec<&str> = report
        .groups
        .iter()
        .map(|group| group.id.as_str())
        .collect();
    assert_eq!(group_ids, GUI_GROUPS);
    assert!(!group_ids.contains(&"P 引擎"));
    assert_eq!(report.groups[0].id, "R 宿主");
    assert_eq!(report.groups[1].id, "P 诊断");
    assert_eq!(report.groups[2].id, "W 界面");
    assert_eq!(report.groups[1].count, report.checks.len());
    assert!(report.checks.len() > 5);
}

#[test]
fn diagnostics_copy_is_english_for_english_language() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let report = run(&DiagnosticsContext::new(paths)
        .with_language("en")
        .with_app_version("1.2.3", "1.2.3"));
    assert!(!report.checks.is_empty());
    for check in &report.checks {
        assert!(!contains_cjk(&check.title), "title: {}", check.title);
        assert!(!contains_cjk(&check.detail), "detail: {}", check.detail);
        assert!(!contains_cjk(&check.layer), "layer: {}", check.layer);
    }
    assert_eq!(report.groups[0].id, "R Host");
    assert_eq!(report.groups[1].id, "P Diagnostics");
    assert_eq!(report.groups[2].id, "W UI");
    assert!(report
        .checks
        .iter()
        .any(|check| check.id == "env.platform" && check.title == "Operating system"));

    let zh = run(
        &DiagnosticsContext::new(healthy_paths(temp.path())).with_app_version("1.2.3", "1.2.3")
    );
    assert_eq!(zh.groups[0].id, "R 宿主");
    assert!(zh
        .checks
        .iter()
        .any(|check| check.id == "env.platform" && check.title == "操作系统"));
}

#[test]
fn locale_check_prefers_a_bundled_locale_file() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let report = run_diagnostics(
        &DiagnosticsRequest {
            layers: vec!["L2 资源".to_string()],
        },
        &DiagnosticsContext::new(paths),
    );
    let locale = report
        .checks
        .iter()
        .find(|check| check.id == "res.locale")
        .unwrap();
    assert_eq!(locale.level, "ok");
    assert!(locale.detail.contains("120"), "{}", locale.detail);
    assert!(locale.detail.contains("zh.json"), "{}", locale.detail);
}

#[test]
fn locale_check_falls_back_to_the_embedded_pack_when_no_file_exists() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../../../locale/zh.json")).unwrap();
    let expected_keys = expected.as_object().unwrap().len().to_string();
    let report = run_diagnostics(
        &DiagnosticsRequest {
            layers: vec!["L2 资源".to_string()],
        },
        &DiagnosticsContext::new(paths),
    );
    let locale = report
        .checks
        .iter()
        .find(|check| check.id == "res.locale")
        .unwrap();
    assert_eq!(locale.level, "ok");
    assert!(locale.detail.contains(&expected_keys), "{}", locale.detail);
    assert!(
        locale.detail.contains("内嵌") || locale.detail.contains("embedded"),
        "{}",
        locale.detail
    );
}

#[test]
fn layer_failure_is_isolated() {
    let error_checks = run_layer_isolated("L4 业务", || {
        Err(AppError::new(
            ErrorCode::ExecutionError,
            "synthetic layer failure",
        ))
    });
    assert_eq!(error_checks.len(), 1);
    assert_eq!(error_checks[0].layer, "L4 业务");
    assert_eq!(error_checks[0].level, "fail");
    assert!(error_checks[0].detail.contains("synthetic layer failure"));

    let panic_checks =
        run_layer_isolated("L4 业务", || -> Result<Vec<DiagnosticCheck>, AppError> {
            panic!("synthetic layer panic")
        });
    assert_eq!(panic_checks.len(), 1);
    assert_eq!(panic_checks[0].level, "fail");
    assert!(panic_checks[0].detail.contains("synthetic layer panic"));

    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let context = DiagnosticsContext::new(paths)
        .with_probe(Arc::new(ErrorProbe))
        .with_probe(Arc::new(PanicProbe));
    let report = run(&context);
    let layers: BTreeSet<&str> = report
        .checks
        .iter()
        .map(|check| check.layer.as_str())
        .collect();
    for layer in CLI_LAYERS {
        assert!(layers.contains(layer));
    }
    assert!(report.checks.iter().any(|check| {
        check.id == "probe.biz.err"
            && check.level == "fail"
            && check.detail.contains("synthetic probe error")
    }));
    assert!(report.checks.iter().any(|check| {
        check.id == "probe.biz.panic"
            && check.level == "fail"
            && check.detail.contains("synthetic probe panic")
    }));
}

#[test]
fn network_probes_are_skipped_without_network_calls() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let called = Arc::new(AtomicBool::new(false));
    let context = DiagnosticsContext::new(paths).with_probe(Arc::new(NetworkProbe {
        called: called.clone(),
    }));
    let report = run(&context);
    assert!(!called.load(Ordering::SeqCst));
    let check = report
        .checks
        .iter()
        .find(|check| check.id == "probe.net.probe")
        .unwrap();
    assert_eq!(check.level, "skipped");
    assert!(check.detail.contains("跳过"));
}

#[test]
fn writability_check_does_not_create_files() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    fs::write(paths.data_root().join("marker.txt"), b"keep").unwrap();
    let before = tree(temp.path());
    let context = DiagnosticsContext::new(paths.clone());
    let report = run(&context);
    let writable = report
        .checks
        .iter()
        .find(|check| check.id == "cfg.writable")
        .unwrap();
    assert_eq!(writable.level, "ok");
    assert!(!temp.path().join("repo/data/.diagnose_write_probe").exists());
    assert!(!tree(temp.path())
        .iter()
        .any(|(path, _, _, _)| path.to_string_lossy().contains(".diagnose_write_probe")));
    assert_eq!(tree(temp.path()), before);

    let missing = temp.path().join("missing-directory");
    assert_eq!(writability_check(&missing), Writability::Unverified);
    assert!(!missing.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let original = fs::metadata(paths.data_root()).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_mode(0o555);
        fs::set_permissions(paths.data_root(), readonly).unwrap();
        assert_eq!(writability_check(paths.data_root()), Writability::ReadOnly);
        let report = run(&DiagnosticsContext::new(paths.clone()));
        let writable = report
            .checks
            .iter()
            .find(|check| check.id == "cfg.writable")
            .unwrap();
        assert_eq!(writable.level, "fail");
        assert!(writable.fixable);
        fs::set_permissions(paths.data_root(), original).unwrap();
    }
}

#[test]
fn unverified_writability_is_reported_for_missing_data_directory() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(paths.config_path(), "tools: []\n").unwrap();
    let report = run_diagnostics(
        &DiagnosticsRequest {
            layers: vec!["L3 配置".to_string()],
        },
        &DiagnosticsContext::new(paths),
    );
    let writable = report
        .checks
        .iter()
        .find(|check| check.id == "cfg.writable")
        .unwrap();
    assert_eq!(writable.level, "unverified");
    assert!(!temp.path().join("repo/data").exists());
}

#[test]
fn corrupt_config_reports_cfg_file_failure() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    fs::write(paths.config_path(), "tools: [\n  - broken\n").unwrap();
    let before = tree(temp.path());
    let report = run(&DiagnosticsContext::new(paths));
    let file_check = report
        .checks
        .iter()
        .find(|check| check.id == "cfg.file")
        .unwrap();
    assert_eq!(file_check.level, "fail");
    assert!(file_check.fixable);
    assert!(file_check.detail.contains("YAML"));
    assert_eq!(tree(temp.path()), before);
}

#[test]
fn inventory_and_model_spec_checks_are_offline() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let context = DiagnosticsContext::new(paths.clone())
        .with_inventory(InventorySummary::default())
        .with_model_spec(ModelSpecReport {
            context_window: 1_000_000,
            max_output: 393_216,
            model: "sample-model".to_string(),
            source: "test".to_string(),
        });
    let report = run(&context);
    let inventory = report
        .checks
        .iter()
        .find(|check| check.id == "biz.inventory")
        .unwrap();
    assert_eq!(inventory.level, "warn");
    assert!(inventory.fixable);
    let spec = report
        .checks
        .iter()
        .find(|check| check.id == "ai.spec")
        .unwrap();
    assert_eq!(spec.level, "ok");
    assert!(spec.detail.contains("1,000,000"));

    let healthy = DiagnosticsContext::new(paths.clone()).with_inventory(InventorySummary {
        managed_clients: 3,
        installed_clients: 2,
        skills: 4,
        mcp_endpoints: 1,
        ..InventorySummary::default()
    });
    let report = run(&healthy);
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.id == "biz.inventory")
            .unwrap()
            .level,
        "ok"
    );

    let low = DiagnosticsContext::new(paths).with_model_spec(ModelSpecReport {
        context_window: 8_192,
        max_output: 2_048,
        model: "small-model".to_string(),
        source: "test".to_string(),
    });
    let report = run(&low);
    assert_eq!(
        report
            .checks
            .iter()
            .find(|check| check.id == "ai.spec")
            .unwrap()
            .level,
        "warn"
    );
}

#[test]
fn probe_statuses_map_to_check_levels() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    for (status, expected) in [
        (ProbeStatus::Ok, "ok"),
        (ProbeStatus::Warning, "warn"),
        (ProbeStatus::Failed, "fail"),
        (ProbeStatus::Unverified, "unverified"),
        (ProbeStatus::Skipped, "skipped"),
    ] {
        let context = DiagnosticsContext::new(paths.clone()).with_probe(Arc::new(StatusProbe {
            status,
            layer: "L5 AI",
        }));
        let report = run(&context);
        let check = report
            .checks
            .iter()
            .find(|check| check.id == "probe.status")
            .unwrap();
        assert_eq!(check.level, expected);
    }
}

#[test]
fn diagnostics_run_is_read_only_for_the_whole_tree() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let before = tree(temp.path());
    let _ = run(&DiagnosticsContext::new(paths));
    assert_eq!(tree(temp.path()), before);
}

#[test]
fn probe_describe_panic_does_not_add_unselected_layers() {
    let temp = tempdir().unwrap();
    let paths = healthy_paths(temp.path());
    let context = DiagnosticsContext::new(paths).with_probe(Arc::new(PanicDescribeProbe));
    let report = run_diagnostics(
        &DiagnosticsRequest {
            layers: vec!["L1 环境".to_string()],
        },
        &context,
    );
    assert!(!report.checks.is_empty());
    assert!(report.checks.iter().all(|check| check.layer == "L1 环境"));
}
