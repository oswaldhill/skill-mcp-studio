mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde_json::Value;
use support::{copy_dir_all, workspace_root, TempDir};
use xtask::parity;

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read json")).expect("parse json")
}

fn write_json(path: &Path, value: &Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create json parent");
    }
    fs::write(
        path,
        serde_json::to_string_pretty(value).expect("serialize json"),
    )
    .expect("write json");
}

fn write_text(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, text).expect("write text");
}

fn crate_root(crate_name: &str) -> String {
    match crate_name {
        "src-tauri" | "skill-mcp-studio" => "src-tauri".to_string(),
        "xtask" => "xtask".to_string(),
        other => format!("crates/{other}"),
    }
}

fn crate_key(relative: &str) -> Option<String> {
    if let Some(rest) = relative.strip_prefix("crates/") {
        return rest.split('/').next().map(str::to_string);
    }
    if relative.starts_with("src-tauri/") {
        return Some("src-tauri".to_string());
    }
    if relative.starts_with("xtask/") {
        return Some("xtask".to_string());
    }
    None
}

fn module_source_relative(crate_name: &str, rust_name: &str) -> String {
    let trimmed = rust_name.trim_end_matches(".rs");
    let normalized = trimmed.replace("::", "/").replace('.', "/");
    format!("{}/src/{normalized}.rs", crate_root(crate_name))
}

fn add_target(
    sources: &mut BTreeMap<String, BTreeSet<String>>,
    crate_name: &str,
    rust_name: &str,
    declaration: Option<String>,
) {
    let relative = module_source_relative(crate_name, rust_name);
    let entry = sources.entry(relative).or_default();
    if let Some(declaration) = declaration {
        entry.insert(declaration);
    }
}

fn declaration_for_api(api: &str) -> String {
    if let Some((type_path, member)) = api.rsplit_once("::") {
        let type_name = type_path.rsplit("::").next().unwrap_or(type_path);
        return format!(
            "pub struct {type_name};\nimpl {type_name} {{\n    pub fn {member}(&self) {{}}\n}}"
        );
    }
    match api {
        "SecretStore" => "pub trait SecretStore {}".to_string(),
        "AdvisorContextSource" | "AdvisorMarketSource" => {
            format!("pub trait {api} {{}}\npub struct SyntheticHost;\nimpl {api} for SyntheticHost {{}}")
        }
        "AtomicFileStore" => "pub struct AtomicFileStore;".to_string(),
        "ProcessHandle" => "pub struct ProcessHandle;".to_string(),
        _ if api.chars().next().is_some_and(|ch| ch.is_ascii_uppercase()) => {
            format!("pub struct {api};")
        }
        _ => format!("pub fn {api}() {{}}"),
    }
}

struct SyntheticWorkspace {
    temp: TempDir,
}

impl SyntheticWorkspace {
    fn path(&self) -> &Path {
        self.temp.path()
    }
}

fn add_rust_test_entry(
    rust_tests: &mut BTreeMap<String, BTreeSet<String>>,
    crate_roots: &mut BTreeSet<String>,
    relative: &str,
    name: &str,
) {
    rust_tests
        .entry(relative.to_string())
        .or_default()
        .insert(name.to_string());
    if let Some(crate_name) = crate_key(relative) {
        crate_roots.insert(crate_root(&crate_name));
    }
}

fn seed_workspace() -> SyntheticWorkspace {
    let temp = TempDir::new("parity-full");
    let root = temp.path();
    copy_dir_all(&workspace_root().join("parity"), &root.join("parity"))
        .expect("copy parity assets");
    copy_dir_all(
        &workspace_root().join("fixtures/parity"),
        &root.join("fixtures/parity"),
    )
    .expect("copy parity fixtures");
    write_text(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = []\nresolver = \"2\"\n",
    );

    let module_map = read_json(&root.join("parity/module_map.json"));
    let migration = read_json(&root.join("parity/test_migration_map.json"));
    let expected = read_json(&root.join("parity/expected_changes.json"));

    let mut crate_roots = BTreeSet::new();
    if let Some(crates) = module_map.get("crates").and_then(Value::as_object) {
        for crate_name in crates.keys() {
            crate_roots.insert(crate_root(crate_name));
        }
    }

    let mut sources: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut rust_tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut rust_refs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut js_named_tests: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut js_modes: BTreeMap<String, String> = BTreeMap::new();

    if let Some(modules) = module_map.get("modules").and_then(Value::as_array) {
        for module in modules {
            let mut module_test_paths = Vec::new();
            for target in module
                .get("tests")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                module_test_paths.push(target.to_string());
                if target.ends_with(".rs") {
                    add_rust_test_entry(
                        &mut rust_tests,
                        &mut crate_roots,
                        target,
                        "synthetic_module_test",
                    );
                } else if target.ends_with(".mjs") || target.ends_with(".js") {
                    js_modes.insert(target.to_string(), "test".to_string());
                }
            }

            let mut targets_to_seed = Vec::new();
            if let Some(target) = module.get("default_target").and_then(Value::as_object) {
                if let (Some(crate_name), Some(rust_name)) = (
                    target.get("crate").and_then(Value::as_str),
                    target.get("rust").and_then(Value::as_str),
                ) {
                    targets_to_seed.push((crate_name.to_string(), rust_name.to_string()));
                }
            }
            for target in module
                .get("symbol_targets")
                .and_then(Value::as_object)
                .into_iter()
                .flat_map(|targets| targets.values())
            {
                if let (Some(crate_name), Some(rust_name)) = (
                    target.get("crate").and_then(Value::as_str),
                    target.get("rust").and_then(Value::as_str),
                ) {
                    targets_to_seed.push((crate_name.to_string(), rust_name.to_string()));
                }
            }
            for split in module
                .get("splits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(target) = split.get("target") {
                    if let (Some(crate_name), Some(rust_name)) = (
                        target.get("crate").and_then(Value::as_str),
                        target.get("rust").and_then(Value::as_str),
                    ) {
                        targets_to_seed.push((crate_name.to_string(), rust_name.to_string()));
                    }
                }
            }
            for api in module
                .get("new_apis")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let api_name = api
                    .get("api")
                    .and_then(Value::as_str)
                    .expect("new api name");
                let base_crate = api
                    .get("crate")
                    .and_then(Value::as_str)
                    .expect("new api crate");
                let base_rust = api
                    .get("rust")
                    .and_then(Value::as_str)
                    .expect("new api rust");
                let impl_crate = api
                    .get("implemented_by")
                    .and_then(Value::as_str)
                    .expect("new api implemented_by");
                let impl_rust = api
                    .get("implemented_by_rust")
                    .and_then(Value::as_str)
                    .expect("new api implemented_by_rust");
                add_target(
                    &mut sources,
                    base_crate,
                    base_rust,
                    Some(declaration_for_api(api_name)),
                );
                let impl_decl = if base_crate == impl_crate && base_rust == impl_rust {
                    None
                } else if api_name.contains("::") {
                    Some(declaration_for_api(api_name))
                } else {
                    Some(format!(
                        "pub struct SyntheticImpl;\nimpl {api_name} for SyntheticImpl {{}}"
                    ))
                };
                add_target(&mut sources, impl_crate, impl_rust, impl_decl);

                for target_crate in [base_crate, impl_crate] {
                    if let Some(test_path) = module_test_paths
                        .iter()
                        .find(|path| crate_key(path).as_deref() == Some(target_crate))
                    {
                        rust_refs
                            .entry(test_path.clone())
                            .or_default()
                            .insert(format!("let _ = {api_name};"));
                    }
                }
            }
            for (crate_name, rust_name) in targets_to_seed {
                add_target(&mut sources, &crate_name, &rust_name, None);
            }
        }
    }

    for file in migration
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if file.get("status").and_then(Value::as_str) == Some("migrate") {
            for target in file
                .get("targets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                seed_migration_target(
                    root,
                    target,
                    &mut crate_roots,
                    &mut rust_tests,
                    &mut js_modes,
                );
            }
        }
        for method in file
            .get("methods")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if method.get("status").and_then(Value::as_str) != Some("migrate") {
                continue;
            }
            for target in method
                .get("targets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                seed_migration_target(
                    root,
                    target,
                    &mut crate_roots,
                    &mut rust_tests,
                    &mut js_modes,
                );
            }
        }
    }
    for item in migration
        .get("auxiliary_files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item.get("status").and_then(Value::as_str) != Some("migrate") {
            continue;
        }
        for target in item
            .get("targets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if target.ends_with(".rs") {
                add_rust_test_entry(
                    &mut rust_tests,
                    &mut crate_roots,
                    target,
                    "synthetic_helper_test",
                );
            } else {
                js_modes
                    .entry(target.to_string())
                    .or_insert_with(|| "helper".to_string());
            }
        }
    }
    for asset in migration
        .get("assets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(target) = asset.get("target").and_then(Value::as_str) else {
            continue;
        };
        if target.ends_with(".rs") {
            add_rust_test_entry(
                &mut rust_tests,
                &mut crate_roots,
                target,
                "synthetic_asset_helper",
            );
        } else if target.ends_with(".mjs") || target.ends_with(".js") {
            js_modes
                .entry(target.to_string())
                .or_insert_with(|| "asset".to_string());
        } else {
            write_text(root, target, "synthetic baseline\n");
        }
    }

    for change in expected
        .get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let assertions = change
            .get("assertion_test")
            .and_then(Value::as_str)
            .unwrap_or("");
        for assertion in assertions
            .split(';')
            .map(str::trim)
            .filter(|item| !item.is_empty())
        {
            seed_assertion(
                assertion,
                &mut crate_roots,
                &mut rust_tests,
                &mut js_named_tests,
                &mut js_modes,
            );
        }
    }

    for fixture_name in [
        "security_cases.json",
        "symlink_cases.json",
        "recovery_cases.json",
    ] {
        let fixture = read_json(&root.join("fixtures/parity/security").join(fixture_name));
        for case in fixture
            .get("cases")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let assertions = case
                .get("assertion_test")
                .and_then(Value::as_str)
                .unwrap_or("");
            for assertion in assertions
                .split(';')
                .map(str::trim)
                .filter(|item| !item.is_empty())
            {
                seed_assertion(
                    assertion,
                    &mut crate_roots,
                    &mut rust_tests,
                    &mut js_named_tests,
                    &mut js_modes,
                );
            }
        }
    }

    for crate_path in &crate_roots {
        let package_name = if crate_path == "src-tauri" {
            "skill-mcp-studio"
        } else {
            crate_path.rsplit('/').next().unwrap_or(crate_path.as_str())
        };
        write_text(
            root,
            &format!("{crate_path}/Cargo.toml"),
            &format!("[package]\nname = \"{package_name}\"\nversion = \"0.0.0\"\n"),
        );
    }

    let mut all_rust_paths: BTreeSet<String> = BTreeSet::new();
    all_rust_paths.extend(sources.keys().cloned());
    all_rust_paths.extend(rust_tests.keys().cloned());
    all_rust_paths.extend(rust_refs.keys().cloned());
    for relative in all_rust_paths {
        let mut text = String::new();
        if let Some(declarations) = sources.get(&relative) {
            for declaration in declarations {
                text.push_str(declaration);
                text.push_str("\n\n");
            }
        }
        if let Some(refs) = rust_refs.get(&relative) {
            text.push_str("#[allow(dead_code)]\nfn synthetic_api_coverage_refs() {\n");
            for reference in refs {
                text.push_str("    ");
                text.push_str(reference);
                text.push('\n');
            }
            text.push_str("}\n\n");
        }
        if let Some(tests) = rust_tests.get(&relative) {
            for test_name in tests {
                text.push_str(&format!("#[test]\nfn {test_name}() {{}}\n\n"));
            }
        }
        if text.is_empty() {
            text.push_str("#[allow(dead_code)]\nfn synthetic_module() {}\n");
        }
        write_text(root, &relative, &text);
    }

    let mut all_js_paths: BTreeSet<String> = BTreeSet::new();
    all_js_paths.extend(js_modes.keys().cloned());
    all_js_paths.extend(js_named_tests.keys().cloned());
    for relative in all_js_paths {
        let mode = js_modes
            .get(&relative)
            .map(String::as_str)
            .unwrap_or("test");
        let named = js_named_tests.get(&relative);
        let content = match mode {
            "helper" | "asset" => {
                "export function syntheticHelper(value) { return Boolean(value); }\nexport const scenario = syntheticHelper;\n".to_string()
            }
            "runner" => {
                "import { spawnSync } from \"node:child_process\";\nspawnSync(process.execPath, [\"--test\", \"ui-tests/gui_helpers.test.mjs\"]);\nprocess.exit(1);\n".to_string()
            }
            _ => {
                let mut text = String::new();
                if let Some(names) = named {
                    text.push_str("import { test } from \"node:test\";\n");
                    for name in names {
                        text.push_str(&format!("test(\"{name}\", () => {{}});\n"));
                    }
                } else {
                    text.push_str(
                        "import assert from \"node:assert/strict\";\nmain(async () => { assert.equal(1, 1); });\n",
                    );
                }
                text
            }
        };
        write_text(root, &relative, &content);
    }

    SyntheticWorkspace { temp }
}

fn seed_migration_target(
    root: &Path,
    target: &str,
    crate_roots: &mut BTreeSet<String>,
    rust_tests: &mut BTreeMap<String, BTreeSet<String>>,
    js_modes: &mut BTreeMap<String, String>,
) {
    if target.ends_with(".rs") {
        add_rust_test_entry(rust_tests, crate_roots, target, "synthetic_migrated_test");
    } else if target.ends_with(".mjs") || target.ends_with(".js") {
        let mode = if target.ends_with("run.mjs") {
            "runner"
        } else if target.contains("/lib/") {
            "helper"
        } else {
            "test"
        };
        js_modes.insert(target.to_string(), mode.to_string());
    } else {
        write_text(root, target, "synthetic baseline\n");
    }
}

fn seed_assertion(
    assertion: &str,
    crate_roots: &mut BTreeSet<String>,
    rust_tests: &mut BTreeMap<String, BTreeSet<String>>,
    js_named_tests: &mut BTreeMap<String, BTreeSet<String>>,
    js_modes: &mut BTreeMap<String, String>,
) {
    let (relative, name) = match assertion.split_once("::") {
        Some((path, name)) => (path.trim(), Some(name.trim())),
        None => (assertion.trim(), None),
    };
    if relative.ends_with(".rs") {
        if let Some(name) = name {
            add_rust_test_entry(rust_tests, crate_roots, relative, name);
        } else {
            add_rust_test_entry(rust_tests, crate_roots, relative, "synthetic_assertion");
        }
    } else if relative.ends_with(".mjs") || relative.ends_with(".js") {
        if let Some(name) = name {
            js_named_tests
                .entry(relative.to_string())
                .or_default()
                .insert(name.to_string());
            js_modes
                .entry(relative.to_string())
                .or_insert_with(|| "test".to_string());
        } else {
            js_modes
                .entry(relative.to_string())
                .or_insert_with(|| "test".to_string());
        }
    }
}

#[test]
fn complete_synthetic_workspace_passes_and_exposes_executable_test_plan() {
    let workspace = seed_workspace();
    let summary = parity::validate_full(workspace.path()).expect("synthetic parity gate");
    assert_eq!(summary.golden_count, 10);
    assert!(summary.fixture_count >= 15);

    let plan = parity::resolve_test_plan(
        workspace.path(),
        "crates/sms-foundation/tests/ssrf.rs::dns_rebinding_and_redirect_rejected",
    )
    .expect("rust test plan");
    assert_eq!(plan.len(), 1);
    assert!(plan[0].contains("cargo test -p sms-foundation"), "{plan:?}");
    assert!(plan[0].contains("--test ssrf"), "{plan:?}");
    assert!(
        plan[0].contains("--exact dns_rebinding_and_redirect_rejected"),
        "{plan:?}"
    );

    let js_plan = parity::resolve_test_plan(
        workspace.path(),
        "ui-tests/overview.mjs::explicit_snapshot_only",
    )
    .expect("js test plan");
    assert!(js_plan[0].contains("node --test"), "{js_plan:?}");
    assert!(js_plan[0].contains("explicit_snapshot_only"), "{js_plan:?}");
}

#[test]
fn expected_changes_and_security_fixtures_reject_comment_only_tests() {
    let workspace = seed_workspace();
    write_text(
        workspace.path(),
        "crates/sms-foundation/tests/ssrf.rs",
        "// #[test]\n// fn dns_rebinding_and_redirect_rejected() {}\nconst NOT_A_TEST: &str = \"#[test] fn dns_rebinding_and_redirect_rejected() {}\";\n",
    );
    let errors = parity::validate_full(workspace.path()).expect_err("comment test must fail");
    assert!(
        errors.iter().any(|error| {
            error.contains("dns_rebinding_and_redirect_rejected")
                && (error.contains("未包含可执行") || error.contains("不存在"))
        }),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    write_text(
        workspace.path(),
        "ui-tests/overview.mjs",
        "// test(\"explicit_snapshot_only\", () => {});\nexport const note = \"explicit_snapshot_only\";\n",
    );
    let errors = parity::validate_full(workspace.path()).expect_err("comment js test must fail");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("explicit_snapshot_only")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    write_text(
        workspace.path(),
        "ui-tests/overview.mjs",
        "import assert from \"node:assert/strict\";\nfunction main() { assert.equal(1, 1); }\n",
    );
    let error = parity::resolve_test_plan(workspace.path(), "ui-tests/overview.mjs")
        .expect_err("function declaration is not an executable entry");
    assert!(
        error.contains("可执行") || error.contains("未包含"),
        "{error:?}"
    );
}

#[test]
fn module_map_requires_both_new_api_targets_and_real_tests() {
    let workspace = seed_workspace();
    let map_path = workspace.path().join("parity/module_map.json");
    let mut map = read_json(&map_path);
    let module = map["modules"]
        .as_array_mut()
        .expect("modules")
        .iter_mut()
        .find(|module| {
            module.get(concat!("py", "thon")).and_then(Value::as_str) == Some("core/ai_advisor.py")
        })
        .expect("ai_advisor module");
    module["new_apis"][0]["implemented_by"] = serde_json::json!("sms-audit");
    module["new_apis"][0]["implemented_by_rust"] = serde_json::json!("diagnostics");
    write_json(&map_path, &map);

    let errors = parity::validate_full(workspace.path()).expect_err("missing implementation test");
    assert!(
        errors.iter().any(|error| {
            error.contains("AdvisorContextSource")
                && error.contains("sms-audit::diagnostics")
                && error.contains("测试目标")
        }),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    write_text(
        workspace.path(),
        "crates/sms-engine/tests/ai_host.rs",
        "// #[test]\n// fn fake() {}\nfn helper_only() {}\n",
    );
    let errors = parity::validate_full(workspace.path()).expect_err("comment module test");
    assert!(
        errors.iter().any(|error| {
            error.contains("crates/sms-engine/tests/ai_host.rs")
                && (error.contains("未包含可执行") || error.contains("AdvisorContextSource"))
        }),
        "{errors:?}"
    );
}

#[test]
fn module_map_rejects_missing_sources_and_fixture_targets() {
    let workspace = seed_workspace();
    fs::remove_file(
        workspace
            .path()
            .join("crates/sms-foundation/src/config_backups.rs"),
    )
    .unwrap_or_else(|_| {
        let fallback = workspace.path().join("crates/sms-config/src/bootstrap.rs");
        fs::remove_file(fallback).expect("remove source target");
    });
    let errors = parity::validate_full(workspace.path()).expect_err("missing rust target");
    assert!(
        errors.iter().any(|error| {
            error.contains("module_map 目标不存在") || error.contains("目标 crate")
        }),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    let map_path = workspace.path().join("parity/module_map.json");
    let mut map = read_json(&map_path);
    map["fixture_map"]["security_cases"] =
        serde_json::json!("fixtures/parity/security/missing_cases.json");
    write_json(&map_path, &map);
    let errors = parity::validate_full(workspace.path()).expect_err("missing fixture map target");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("fixture_map.security_cases")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    let map_path = workspace.path().join("parity/module_map.json");
    let mut map = read_json(&map_path);
    let scan = map["modules"]
        .as_array_mut()
        .expect("modules")
        .iter_mut()
        .find(|module| {
            module.get(concat!("py", "thon")).and_then(Value::as_str)
                == Some(concat!("scan", ".py"))
        })
        .expect("scan module");
    let webdav = scan["splits"]
        .as_array_mut()
        .expect("splits")
        .iter_mut()
        .find(|split| {
            split["symbols"]
                .as_array()
                .is_some_and(|symbols| symbols.iter().any(|symbol| symbol == "_run_webdav"))
        })
        .expect("webdav split");
    webdav["target"]["crate"] = serde_json::json!("sms-engine");
    webdav["target"]["rust"] = serde_json::json!("services");
    write_json(&map_path, &map);
    let errors = parity::validate_full(workspace.path())
        .expect_err(concat!("wrong scan", ".py split target"));
    assert!(
        errors
            .iter()
            .any(|error| { error.contains("_run_webdav") && error.contains("sms-data::webdav") }),
        "{errors:?}"
    );
}

#[test]
fn test_migration_map_checks_counts_auxiliary_targets_and_protected_modules() {
    let workspace = seed_workspace();
    let migration_path = workspace.path().join("parity/test_migration_map.json");
    let mut migration = read_json(&migration_path);
    migration["files"].as_array_mut().expect("files").pop();
    write_json(&migration_path, &migration);
    let errors = parity::validate_full(workspace.path()).expect_err("missing migration file");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("176") || error.contains("2791")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    write_text(
        workspace.path(),
        "crates/sms-foundation/src/test_env.rs",
        "// #[test]\n// fn fake() {}\n",
    );
    let errors = parity::validate_full(workspace.path()).expect_err("helper without test");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("crates/sms-foundation/src/test_env.rs")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    let migration_path = workspace.path().join("parity/test_migration_map.json");
    let mut migration = read_json(&migration_path);
    let entry = migration["files"]
        .as_array_mut()
        .expect("files")
        .iter_mut()
        .find(|file| {
            file.get("source").and_then(Value::as_str) == Some("tests/test_highrisk_modules.py")
        })
        .expect("protected module");
    entry["status"] = serde_json::json!("retire");
    entry["retire_reason"] = serde_json::json!("synthetic retirement");
    entry["targets"] = serde_json::json!([]);
    write_json(&migration_path, &migration);
    let errors = parity::validate_full(workspace.path()).expect_err("retired protected module");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("test_highrisk_modules.py")),
        "{errors:?}"
    );
}

#[test]
fn security_fixtures_must_point_to_real_tests_and_cover_recovery_states() {
    let workspace = seed_workspace();
    let path = workspace
        .path()
        .join("fixtures/parity/security/recovery_cases.json");
    let mut fixture = read_json(&path);
    fixture["cases"][0]["assertion_test"] =
        serde_json::json!("crates/sms-foundation/tests/transaction.rs::does_not_exist");
    write_json(&path, &fixture);
    let errors = parity::validate_full(workspace.path()).expect_err("missing assertion test");
    assert!(
        errors.iter().any(|error| error.contains("does_not_exist")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    let path = workspace
        .path()
        .join("fixtures/parity/security/recovery_cases.json");
    let mut fixture = read_json(&path);
    let cases = fixture["cases"].as_array_mut().expect("cases");
    cases.retain(|case| {
        case["expected"]["state"].as_str() != Some("rolling_back")
            && case["input"]["state"].as_str() != Some("rolling_back")
    });
    write_json(&path, &fixture);
    let errors = parity::validate_full(workspace.path()).expect_err("missing recovery state");
    assert!(
        errors.iter().any(|error| error.contains("rolling_back")),
        "{errors:?}"
    );
}

#[test]
fn skip_baselines_require_three_platforms_and_valid_counts() {
    let workspace = seed_workspace();
    fs::remove_file(
        workspace
            .path()
            .join("parity/skip_baselines/linux-x64.json"),
    )
    .expect("remove baseline");
    let errors = parity::validate_full(workspace.path()).expect_err("missing platform baseline");
    assert!(
        errors.iter().any(|error| error.contains("linux-x64")),
        "{errors:?}"
    );

    let workspace = seed_workspace();
    let path = workspace
        .path()
        .join("parity/skip_baselines/windows-x64.json");
    let mut baseline = read_json(&path);
    baseline["rust_expected_ignored"] = serde_json::json!(-1);
    write_json(&path, &baseline);
    let errors = parity::validate_full(workspace.path()).expect_err("negative skip count");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("rust_expected_ignored")),
        "{errors:?}"
    );
}

#[test]
fn parity_parser_remains_strict_and_help_is_explicit() {
    assert!(parity::parse_args(&["--help".to_string()]).expect("help"));
    assert!(!parity::parse_args(&[]).expect("no args"));
    assert!(parity::parse_args(&["--json".to_string()]).is_err());
    assert!(parity::parse_args(&["--wat".to_string()]).is_err());
}
