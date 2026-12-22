mod support;

use std::fs;
use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};
use support::{copy_dir_all, temp_copy, workspace_root, write_file, TempDir};
use xtask::{doc_checks, parity, verify};

fn module_map_key() -> String {
    ["py", "thon"].concat()
}

fn write_test_file(root: &Path, relative: &str, test_name: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create test parent");
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .expect("open synthetic test target");
    if relative.ends_with(".rs") {
        writeln!(file, "#[test]\nfn {test_name}() {{}}").expect("write rust test target");
    } else {
        writeln!(file, "test('{test_name}', () => {{}});").expect("write js test target");
    }
}

#[test]
fn open_url_policy_has_no_cmd_start() {
    let good = TempDir::new("open-url-good");
    write_file(
        good.path(),
        "src-tauri/src/lib.rs",
        r#"
// Historical note only: cmd /C start was removed.
fn unrelated_search() {
    let _ = ["cmd", "/C", "start"];
}
fn open_url(url: String) {
    if cfg!(target_os = "windows") {
        let program = "explorer.exe";
        let _args = vec![url];
    }
}
"#,
    );
    doc_checks::open_url_policy_has_no_cmd_start(good.path()).expect("explorer policy passes");

    let bad = TempDir::new("open-url-bad");
    write_file(
        bad.path(),
        "src-tauri/src/lib.rs",
        r#"
fn open_url(url: String) {
    let program = "cmd";
    let args = vec!["/C", "start", "", url.as_str()];
}
"#,
    );
    let errors =
        doc_checks::open_url_policy_has_no_cmd_start(bad.path()).expect_err("cmd must fail");
    assert!(
        errors
            .iter()
            .any(|error| error.to_ascii_lowercase().contains("cmd /c start")),
        "{errors:?}"
    );

    let combined = TempDir::new("open-url-combined");
    write_file(
        combined.path(),
        "src-tauri/src/lib.rs",
        r#"
fn open_url(url: String) {
    let _ = ("cmd /C start", url);
    let _program = "explorer.exe";
}
"#,
    );
    let errors =
        doc_checks::open_url_policy_has_no_cmd_start(combined.path()).expect_err("cmd must fail");
    assert!(errors
        .iter()
        .any(|error| error.to_ascii_lowercase().contains("cmd /c start")));

    let no_explorer = TempDir::new("open-url-no-explorer");
    write_file(
        no_explorer.path(),
        "src-tauri/src/lib.rs",
        r#"
fn open_url(url: String) {
    if cfg!(target_os = "windows") {
        let _ = url;
    }
}
"#,
    );
    assert!(doc_checks::open_url_policy_has_no_cmd_start(no_explorer.path()).is_err());
}

#[test]
fn tauri_config_schema_rejects_unknown_fields_and_wait_hook() {
    let temp = TempDir::new("tauri-schema");
    let valid = json!({
        "$schema": "https://schema.tauri.app/config/2",
        "productName": "skill-mcp-studio",
        "version": "0.60.0",
        "identifier": "io.skillmcp.studio",
        "build": {
            "frontendDist": "../gui/dist",
            "beforeBuildCommand": {"script": "cargo xtask build-gui", "cwd": ".."}
        },
        "app": {
            "withGlobalTauri": true,
            "windows": [{"title": "Synthetic", "width": 1280, "height": 860, "url": "dashboard.html"}],
            "security": {"csp": "default-src 'self'"}
        },
        "bundle": {
            "active": true,
            "targets": ["app", "dmg"],
            "resources": ["binaries/skill-mcp-studio-cli"],
            "useLocalToolsDir": true,
            "macOS": {"hardenedRuntime": true}
        }
    });
    write_file(temp.path(), "src-tauri/tauri.conf.json", valid.to_string());
    verify::validate_tauri_configs(temp.path()).expect("valid Tauri config");

    let mut unknown = valid.clone();
    unknown["mysteryField"] = json!(true);
    write_file(
        temp.path(),
        "src-tauri/tauri.conf.json",
        unknown.to_string(),
    );
    let errors = verify::validate_tauri_configs(temp.path()).expect_err("unknown root key");
    assert!(errors.iter().any(|error| error.contains("mysteryField")));

    let mut wait = valid.clone();
    wait["build"]["beforeBuildCommand"]["wait"] = json!(true);
    write_file(temp.path(), "src-tauri/tauri.conf.json", wait.to_string());
    let errors = verify::validate_tauri_configs(temp.path()).expect_err("wait in build hook");
    assert!(errors.iter().any(|error| error.contains("wait")));

    write_file(temp.path(), "src-tauri/tauri.conf.json", valid.to_string());
    write_file(
        temp.path(),
        "src-tauri/tauri.windows.conf.json",
        json!({"bundle": {"targets": ["nsis", "msi"], "unknown": true}}).to_string(),
    );
    let errors = verify::validate_tauri_configs(temp.path()).expect_err("unknown platform key");
    assert!(errors.iter().any(|error| error.contains("unknown")));
}

#[test]
fn tool_version_manifest_and_runtime_floor_are_checked() {
    let temp = TempDir::new("tool-versions");
    temp_copy(temp.path(), "parity/tool_versions.json");
    write_file(
        temp.path(),
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.98.1\"\ncomponents = [\"rustfmt\", \"clippy\"]\n",
    );
    write_file(temp.path(), ".node-version", "20\n");
    write_file(
        temp.path(),
        "Cargo.toml",
        "[workspace.package]\nversion = \"0.60.0\"\nrust-version = \"1.90\"\n\n[workspace.dependencies]\ntauri = \"2.12.2\"\ntauri-build = \"2.7.1\"\n",
    );
    write_file(
        temp.path(),
        "src-tauri/Cargo.toml",
        "[package]\nname = \"skill-mcp-studio\"\nversion.workspace = true\n",
    );
    verify::validate_declared_tool_versions(temp.path()).expect("declared versions");

    verify::validate_runtime_tool_versions(
        Some("rustc 1.98.1 (synthetic)"),
        Some("v20.20.2"),
        Some("git version 2.54.0"),
        Some("8.15.0"),
    )
    .expect("runtime versions");

    for (rustc, node, git, pnpm) in [
        (
            Some("rustc 1.97.0"),
            Some("v20.0.0"),
            Some("git version 2.54.0"),
            None,
        ),
        (
            Some("rustc 1.98.1"),
            Some("v18.20.0"),
            Some("git version 2.54.0"),
            None,
        ),
        (
            Some("rustc 1.98.1"),
            Some("v20.0.0"),
            Some("git version 2.29.0"),
            None,
        ),
        (
            Some("rustc 1.98.1"),
            Some("v20.0.0"),
            Some("git version 2.54.0"),
            Some("7.9.0"),
        ),
    ] {
        let errors =
            verify::validate_runtime_tool_versions(rustc, node, git, pnpm).expect_err("too old");
        assert!(
            errors.iter().any(|error| error.contains("安装")
                || error.contains("升级")
                || error.contains("1.98.1")),
            "{errors:?}"
        );
    }

    let manifest_path = temp.path().join("parity/tool_versions.json");
    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).expect("manifest"))
            .expect("parse manifest");
    manifest["node"] = json!("18");
    fs::write(&manifest_path, manifest.to_string()).expect("mutate manifest");
    assert!(verify::validate_declared_tool_versions(temp.path()).is_err());
}

fn seed_module_map(root: &Path) {
    write_file(root, "fixtures/parity/demo.json", "{}\n");
    write_file(root, "crates/sms-demo/src/demo.rs", "pub fn run() {}\n");
    write_test_file(root, "crates/sms-demo/tests/demo.rs", "module_map_demo");
    write_file(
        root,
        "crates/sms-engine/src/ai_host.rs",
        "pub struct AdvisorContextSource;\n",
    );
    write_test_file(
        root,
        "crates/sms-engine/tests/ai_host.rs",
        "module_map_ai_host",
    );
    let mut module = json!({
        "all_top_level_symbols": ["run"],
        "covered_symbols": ["run"],
        "retired_symbols": {},
        "covered_by": "single_symbol_target_map",
        "default_target": {"crate": "sms-demo", "rust": "demo"},
        "splits": [],
        "symbol_targets": {"run": {"crate": "sms-demo", "rust": "demo"}},
        "new_apis": [{
            "api": "AdvisorContextSource",
            "crate": "sms-demo",
            "rust": "demo",
            "implemented_by": "sms-engine",
            "implemented_by_rust": "ai_host"
        }],
        "fixtures": ["demo"],
        "tests": [
            "crates/sms-demo/tests/demo.rs",
            "crates/sms-engine/tests/ai_host.rs"
        ]
    });
    module[module_map_key()] = json!("core/demo.py");
    let map = json!({
        "schema_version": 1,
        "crates": {
            "sms-demo": {"depends_on": [], "layer": 0},
            "sms-engine": {"depends_on": [], "layer": 1}
        },
        "fixture_map": {"demo": "fixtures/parity/demo.json"},
        "modules": [module]
    });
    write_file(root, "parity/module_map.json", map.to_string());
}

#[test]
fn module_map_requires_real_targets_new_api_impls_and_tests() {
    let temp = TempDir::new("verify-module-map");
    seed_module_map(temp.path());
    verify::validate_module_map(temp.path()).expect("valid module map");

    // Qualified API names must resolve by their final symbol, including async
    // trait methods (`ProcessRunner::spawn` -> `async fn spawn`).
    let path = temp.path().join("parity/module_map.json");
    let mut qualified: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    write_file(
        temp.path(),
        "crates/sms-engine/src/ai_host.rs",
        "pub struct AdvisorContextSource;\npub async fn spawn() {}\n",
    );
    qualified["modules"][0]["new_apis"][0]["api"] = json!("ProcessRunner::spawn");
    fs::write(&path, qualified.to_string()).expect("mutate");
    verify::validate_module_map(temp.path()).expect("qualified async symbol resolves");
    write_file(
        temp.path(),
        "crates/sms-engine/src/ai_host.rs",
        "pub struct AdvisorContextSource;\n",
    );
    let mut restored: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    restored["modules"][0]["new_apis"][0]["api"] = json!("AdvisorContextSource");
    fs::write(&path, restored.to_string()).expect("mutate");

    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["modules"][0]["new_apis"][0]["implemented_by_rust"] = json!("advisor");
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_module_map(temp.path()).expect_err("missing implementation");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("sms-engine") && error.contains("advisor")),
        "{errors:?}"
    );

    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["modules"][0]["new_apis"][0]["implemented_by_rust"] = json!("other");
    write_file(
        temp.path(),
        "crates/sms-engine/src/other.rs",
        "pub fn unrelated() {}\n",
    );
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_module_map(temp.path()).expect_err("wrong impl module");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("other") || error.contains("所在模块")),
        "{errors:?}"
    );

    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["modules"][0]["new_apis"][0]["implemented_by_rust"] = json!("ai_host");
    map["modules"][0]["default_target"]["rust"] = json!("missing_target");
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_module_map(temp.path()).expect_err("missing target");
    assert!(errors
        .iter()
        .any(|error| error.contains("不存在") || error.contains("missing_target")));

    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["modules"][0]["default_target"]["rust"] = json!("demo");
    map["modules"][0]["retired_symbols"] = json!({"run": "retired"});
    map["modules"][0]["covered_symbols"] = json!([]);
    map["modules"][0]["symbol_targets"] = json!({});
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_module_map(temp.path()).expect_err("whole-module retirement");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("退休") || error.contains("retired")),
        "{errors:?}"
    );
}

fn seed_migration_map(root: &Path) {
    for path in [
        "crates/sms-skills/tests/workspace_cleaner.rs",
        "crates/sms-skills/tests/version.rs",
        "crates/sms-skills/tests/sources.rs",
    ] {
        write_test_file(root, path, "migrated_highrisk");
    }
    write_test_file(root, "xtask/tests/shell_guards.rs", "migrated_shell_guards");
    let map = json!({
        "schema_version": 1,
        "python_test_file_count": 2,
        "python_test_method_count": 2,
        "python_auxiliary_file_count": 0,
        "assets": [],
        "auxiliary_files": [],
        "files": [
            {
                "source": "tests/test_highrisk_modules.py",
                "status": "migrate",
                "retire_reason": "",
                "targets": [
                    "crates/sms-skills/tests/workspace_cleaner.rs",
                    "crates/sms-skills/tests/version.rs",
                    "crates/sms-skills/tests/sources.rs"
                ],
                "methods": [
                    {
                        "id": "WorkspaceCleanerTest.test_temp",
                        "status": "migrate",
                        "retire_reason": "",
                        "targets": ["crates/sms-skills/tests/workspace_cleaner.rs"]
                    },
                    {
                        "id": "VersionCheckerTest.test_version",
                        "status": "migrate",
                        "retire_reason": "",
                        "targets": ["crates/sms-skills/tests/version.rs"]
                    }
                ]
            },
            {
                "source": "tests/test_macos_keychain_guard.py",
                "status": "migrate",
                "retire_reason": "",
                "targets": ["xtask/tests/shell_guards.rs"],
                "methods": []
            }
        ]
    });
    write_file(root, "parity/test_migration_map.json", map.to_string());
}

#[test]
fn migration_map_requires_targets_and_protects_existing_module_tests() {
    let temp = TempDir::new("verify-migration-map");
    seed_migration_map(temp.path());
    verify::validate_test_migration_map(temp.path()).expect("valid migration map");

    let path = temp.path().join("parity/test_migration_map.json");
    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["files"][0]["status"] = json!("retire");
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_test_migration_map(temp.path()).expect_err("retired module");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("test_highrisk_modules.py")),
        "{errors:?}"
    );

    let mut map: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("map")).expect("parse");
    map["files"][0]["status"] = json!("migrate");
    map["files"][1]["targets"] = json!(["xtask/tests/missing_shell.rs"]);
    fs::write(&path, map.to_string()).expect("mutate");
    let errors = verify::validate_test_migration_map(temp.path()).expect_err("missing target");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("missing_shell.rs") || error.contains("不存在")),
        "{errors:?}"
    );
}

#[test]
fn expected_changes_require_exact_assertion_targets() {
    let temp = TempDir::new("verify-expected-changes");
    temp_copy(temp.path(), "parity/expected_changes.json");
    let value: Value = serde_json::from_str(
        &fs::read_to_string(temp.path().join("parity/expected_changes.json")).expect("json"),
    )
    .expect("parse");
    for change in value["changes"].as_array().expect("changes") {
        for assertion in change["assertion_test"]
            .as_str()
            .expect("assertion")
            .split(';')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            let (path, name) = assertion
                .split_once("::")
                .unwrap_or((assertion, "placeholder_assertion"));
            write_test_file(temp.path(), path, name);
        }
    }
    verify::validate_expected_changes(temp.path()).expect("valid expected changes");

    let path = temp.path().join("parity/expected_changes.json");
    let mut mutated = value.clone();
    mutated["changes"][0]["assertion_test"] = json!("crates/missing/tests/nope.rs::missing_test");
    fs::write(&path, mutated.to_string()).expect("mutate");
    let errors = verify::validate_expected_changes(temp.path()).expect_err("missing assertion");
    assert!(errors
        .iter()
        .any(|error| error.contains("missing_test") || error.contains("nope.rs")));

    let mut mutated = value.clone();
    mutated["changes"].as_array_mut().expect("array").pop();
    fs::write(&path, mutated.to_string()).expect("mutate count");
    assert!(verify::validate_expected_changes(temp.path()).is_err());
}

#[test]
fn dependency_graph_check_passes_real_workspace_and_rejects_disallowed_edges() {
    verify::check_dependency_graph(&workspace_root()).expect("real workspace graph");

    let temp = TempDir::new("verify-graph");
    write_file(
        temp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/sms-contracts\", \"crates/sms-foundation\", \"crates/sms-data\", \"xtask\"]\nresolver = \"2\"\n",
    );
    write_file(
        temp.path(),
        "crates/sms-contracts/Cargo.toml",
        "[package]\nname = \"sms-contracts\"\nversion = \"0.60.0\"\n",
    );
    write_file(
        temp.path(),
        "crates/sms-foundation/Cargo.toml",
        "[package]\nname = \"sms-foundation\"\nversion = \"0.60.0\"\n[dependencies]\nsms-contracts = { path = \"../sms-contracts\" }\n",
    );
    write_file(
        temp.path(),
        "crates/sms-data/Cargo.toml",
        "[package]\nname = \"sms-data\"\nversion = \"0.60.0\"\n[dependencies]\nsms-contracts = { path = \"../sms-contracts\" }\n",
    );
    write_file(
        temp.path(),
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.60.0\"\n[dependencies]\nsms-data = { path = \"../crates/sms-data\" }\n",
    );
    let errors = verify::check_dependency_graph(temp.path()).expect_err("disallowed edge");
    assert!(
        errors.contains("xtask") && errors.contains("sms-data"),
        "unexpected error: {errors}"
    );

    write_file(
        temp.path(),
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.60.0\"\n[dependencies]\nsms-contracts = { path = \"../crates/sms-contracts\" }\n",
    );
    verify::check_dependency_graph(temp.path()).expect("allowed xtask edges");
}

#[test]
fn parity_validates_golden_mapping_and_fixture_paths() {
    let temp = TempDir::new("verify-parity");
    copy_dir_all(
        &workspace_root().join("parity"),
        &temp.path().join("parity"),
    )
    .expect("copy parity");
    copy_dir_all(
        &workspace_root().join("fixtures/parity"),
        &temp.path().join("fixtures/parity"),
    )
    .expect("copy fixtures");
    parity::validate(temp.path()).expect("valid parity assets");

    write_file(
        temp.path(),
        "parity/golden/unmapped.json",
        "{\"schema_version\":1}\n",
    );
    let errors = parity::validate(temp.path()).expect_err("unmapped golden");
    assert!(
        errors.iter().any(|error| error.contains("未映射")),
        "{errors:?}"
    );
    write_file(
        temp.path(),
        "fixtures/parity/gui/unmapped.bin",
        b"synthetic",
    );
    let errors = parity::validate(temp.path()).expect_err("unmapped GUI fixture");
    assert!(
        errors.iter().any(|error| error.contains("未映射 GUI")),
        "{errors:?}"
    );

    let temp = TempDir::new("verify-parity-missing");
    copy_dir_all(
        &workspace_root().join("parity"),
        &temp.path().join("parity"),
    )
    .expect("copy parity");
    copy_dir_all(
        &workspace_root().join("fixtures/parity"),
        &temp.path().join("fixtures/parity"),
    )
    .expect("copy fixtures");
    fs::remove_file(temp.path().join("fixtures/parity/usage/usage_cases.json"))
        .expect("remove fixture");
    assert!(parity::validate(temp.path()).is_err());
    assert!(parity::parse_args(&["--help".to_string()]).is_ok());
    assert!(parity::parse_args(&["--wat".to_string()]).is_err());
}

fn seed_version_tree(root: &Path) {
    write_file(
        root,
        "version.json",
        "{\"version\":\"0.60.0\",\"build\":247}\n",
    );
    write_file(
        root,
        "Cargo.toml",
        "[workspace.package]\nversion = \"0.60.0\"\nrust-version = \"1.90\"\n",
    );
    write_file(
        root,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"skill-mcp-studio\"\nversion = \"0.60.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"0.60.0\"\n",
    );
    write_file(
        root,
        "src-tauri/tauri.conf.json",
        "{\"version\":\"0.60.0\"}\n",
    );
    write_file(
        root,
        "README.md",
        "version-v0.60.0-blue\nbuild-247-lightgrey\n",
    );
    write_file(root, "SECURITY.md", "当前 `v0.60.0`。\n");
    write_file(
        root,
        "skill-mcp-studio-architecture.svg",
        "v0.60.0 (build 247)\n",
    );
    write_file(
        root,
        "gui/dashboard.html",
        "app: { name: \"Skill MCP Studio\", version: \"0.60.0\", build: 247, build_number: 247, semver_ok: true, full: \"v0.60.0 (build 247)\" }\n",
    );
    write_file(
        root,
        ".github/ISSUE_TEMPLATE/bug_report.md",
        "如 `v0.60.0 build 247`\n",
    );
    write_file(
        root,
        "src-tauri/Cargo.toml",
        "[package]\nname = \"skill-mcp-studio\"\nversion.workspace = true\n",
    );
}

#[test]
fn version_consistency_checks_all_consumers() {
    let temp = TempDir::new("verify-version");
    seed_version_tree(temp.path());
    verify::validate_version_consistency(temp.path()).expect("consistent version");
    write_file(temp.path(), "SECURITY.md", "当前 `v0.59.0`。\n");
    let errors = verify::validate_version_consistency(temp.path()).expect_err("stale consumer");
    assert!(
        errors.iter().any(|error| error.contains("SECURITY.md")),
        "{errors:?}"
    );
}

#[test]
fn skip_baselines_validate_all_platform_files() {
    let temp = TempDir::new("verify-skip");
    temp_copy(temp.path(), "parity/skip_baselines/schema.json");
    for platform in ["macos-arm64", "linux-x64", "windows-x64"] {
        write_file(
            temp.path(),
            &format!("parity/skip_baselines/{platform}.json"),
            json!({
                "schema_version": 1,
                "platform": platform,
                "rust_expected_ignored": 0,
                "node_expected_skipped": 0,
                "chrome_expected_skipped": 0
            })
            .to_string(),
        );
    }
    verify::validate_skip_baselines(temp.path()).expect("valid baselines");
    write_file(
        temp.path(),
        "parity/skip_baselines/linux-x64.json",
        json!({
            "schema_version": 1,
            "platform": "linux-x64",
            "rust_expected_ignored": -1,
            "node_expected_skipped": 0,
            "chrome_expected_skipped": 0
        })
        .to_string(),
    );
    assert!(verify::validate_skip_baselines(temp.path()).is_err());
}

#[test]
fn verify_report_is_json_serializable_and_arguments_are_strict() {
    let temp = TempDir::new("verify-empty");
    let report = verify::run_checks(temp.path());
    assert!(!report.ok);
    assert!(!report.checks.is_empty());
    let json = report.to_json();
    assert_eq!(json["ok"], false);
    let rendered = verify::render_json(&report);
    let parsed: Value = serde_json::from_str(&rendered).expect("valid JSON");
    assert_eq!(parsed["ok"], false);

    let parsed = verify::parse_args(&["--json".to_string()]).expect("json flag");
    assert!(parsed.json);
    assert!(
        verify::parse_args(&["--help".to_string()])
            .expect("help")
            .help
    );
    assert!(verify::parse_args(&["--wat".to_string()]).is_err());
    assert!(verify::parse_args(&["extra".to_string()]).is_err());
}
