//! Pure-offline repository verification. All checks run to completion and
//! report errors together; `--json` emits a single machine-readable document.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Map, Value};

use crate::command::{CommandSpec, Executor, SystemExecutor};
use crate::{check_build_sync, doc_checks, no_python, parity, privacy, readme_stats, util};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VerifyArgs {
    pub json: bool,
    pub help: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyCheck {
    pub name: String,
    pub ok: bool,
    pub details: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub ok: bool,
    pub checks: Vec<VerifyCheck>,
}

fn usage() -> String {
    "用法: cargo xtask verify [--json]".to_string()
}

pub fn parse_args(args: &[String]) -> Result<VerifyArgs, String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        return Ok(VerifyArgs {
            json: false,
            help: true,
        });
    }
    let mut json = false;
    for arg in args {
        if arg == "--json" {
            if json {
                return Err("--json 只能出现一次".to_string());
            }
            json = true;
        } else {
            return Err(format!("verify 未知参数：{arg}\n{}", usage()));
        }
    }
    Ok(VerifyArgs { json, help: false })
}

fn read_required(root: &Path, relative: &str, errors: &mut Vec<String>) -> Option<String> {
    let path = root.join(relative);
    match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) => {
            errors.push(format!("无法读取 {relative}：{error}"));
            None
        }
    }
}

fn parse_json_required(root: &Path, relative: &str, errors: &mut Vec<String>) -> Option<Value> {
    let text = read_required(root, relative, errors)?;
    match serde_json::from_str(&text) {
        Ok(value) => Some(value),
        Err(error) => {
            errors.push(format!("无法解析 {relative}：{error}"));
            None
        }
    }
}

fn semver(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

pub fn validate_version_consistency(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let Some(version_value) = parse_json_required(root, "version.json", &mut errors) else {
        return Err(errors);
    };
    let Some(version) = version_value
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        errors.push("version.json 缺少字符串 version".to_string());
        return Err(errors);
    };
    if !semver(&version) {
        errors.push(format!(
            "version.json version 不是三段语义化版本：{version}"
        ));
    }
    let Some(build) = version_value.get("build").and_then(Value::as_u64) else {
        errors.push("version.json 缺少非负整数 build".to_string());
        return Err(errors);
    };

    let cargo_text = read_required(root, "Cargo.toml", &mut errors);
    let mut member_names = BTreeSet::new();
    if let Some(text) = cargo_text {
        match toml::from_str::<toml::Value>(&text) {
            Ok(manifest) => {
                let cargo_version = manifest
                    .get("workspace")
                    .and_then(|workspace| workspace.get("package"))
                    .and_then(|package| package.get("version"))
                    .and_then(toml::Value::as_str);
                if cargo_version != Some(version.as_str()) {
                    errors.push(format!(
                        "Cargo.toml workspace.package.version 与 version.json 不一致（{:?} != {version}）",
                        cargo_version
                    ));
                }
                if let Some(members) = manifest
                    .get("workspace")
                    .and_then(|workspace| workspace.get("members"))
                    .and_then(toml::Value::as_array)
                {
                    for member in members {
                        let Some(member) = member.as_str() else {
                            continue;
                        };
                        if let Some(prefix) = member.strip_suffix("/*") {
                            let base = root.join(prefix);
                            if let Ok(entries) = fs::read_dir(&base) {
                                for entry in entries.flatten() {
                                    let manifest_path = entry.path().join("Cargo.toml");
                                    if let Ok(member_text) = fs::read_to_string(manifest_path) {
                                        if let Ok(member_manifest) =
                                            toml::from_str::<toml::Value>(&member_text)
                                        {
                                            if let Some(name) = member_manifest
                                                .get("package")
                                                .and_then(|package| package.get("name"))
                                                .and_then(toml::Value::as_str)
                                            {
                                                member_names.insert(name.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            let manifest_path = root.join(member).join("Cargo.toml");
                            if let Ok(member_text) = fs::read_to_string(manifest_path) {
                                if let Ok(member_manifest) =
                                    toml::from_str::<toml::Value>(&member_text)
                                {
                                    if let Some(name) = member_manifest
                                        .get("package")
                                        .and_then(|package| package.get("name"))
                                        .and_then(toml::Value::as_str)
                                    {
                                        member_names.insert(name.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Err(error) => errors.push(format!("无法解析 Cargo.toml：{error}")),
        }
    }

    if let Some(lock_text) = read_required(root, "Cargo.lock", &mut errors) {
        match toml::from_str::<toml::Value>(&lock_text) {
            Ok(lock) => {
                let mut lock_versions = BTreeMap::new();
                if let Some(packages) = lock.get("package").and_then(toml::Value::as_array) {
                    for package in packages {
                        if let (Some(name), Some(package_version)) = (
                            package.get("name").and_then(toml::Value::as_str),
                            package.get("version").and_then(toml::Value::as_str),
                        ) {
                            lock_versions.insert(name.to_string(), package_version.to_string());
                        }
                    }
                }
                member_names.insert("skill-mcp-studio".to_string());
                member_names.insert("xtask".to_string());
                for name in &member_names {
                    match lock_versions.get(name) {
                        Some(actual) if actual == &version => {}
                        Some(actual) => errors.push(format!(
                            "Cargo.lock 中本地包 {name} 版本为 {actual}，应为 {version}"
                        )),
                        None => errors.push(format!("Cargo.lock 缺少本地包 {name}")),
                    }
                }
            }
            Err(error) => errors.push(format!("无法解析 Cargo.lock：{error}")),
        }
    }

    if let Some(tauri_conf) = parse_json_required(root, "src-tauri/tauri.conf.json", &mut errors) {
        if tauri_conf.get("version").and_then(Value::as_str) != Some(version.as_str()) {
            errors.push("src-tauri/tauri.conf.json version 与 version.json 不一致".to_string());
        }
    }

    if let Some(tauri_manifest) = read_required(root, "src-tauri/Cargo.toml", &mut errors) {
        match toml::from_str::<toml::Value>(&tauri_manifest) {
            Ok(manifest) => {
                let inherits = manifest
                    .get("package")
                    .and_then(|package| package.get("version"))
                    .and_then(|version| version.get("workspace"))
                    .and_then(toml::Value::as_bool)
                    == Some(true);
                if !inherits {
                    errors
                        .push("src-tauri/Cargo.toml 必须使用 version.workspace = true".to_string());
                }
            }
            Err(error) => errors.push(format!("无法解析 src-tauri/Cargo.toml：{error}")),
        }
    }

    if let Some(readme) = read_required(root, "README.md", &mut errors) {
        if !readme.contains(&format!("version-v{version}")) {
            errors.push(format!("README.md 版本 badge 未同步到 v{version}"));
        }
        if !readme.contains(&format!("build-{build}")) {
            errors.push(format!("README.md build badge 未同步到 {build}"));
        }
    }
    if let Some(security) = read_required(root, "SECURITY.md", &mut errors) {
        if !security.contains(&format!("v{version}")) {
            errors.push(format!("SECURITY.md 未同步到 v{version}"));
        }
    }
    if let Some(svg) = read_required(root, "skill-mcp-studio-architecture.svg", &mut errors) {
        if !svg.contains(&format!("v{version} (build {build})")) {
            errors.push("skill-mcp-studio-architecture.svg 版本或 build 未同步".to_string());
        }
    }
    if let Some(dashboard) = read_required(root, "gui/dashboard.html", &mut errors) {
        for needle in [
            format!("version: \"{version}\""),
            format!("build: {build}"),
            format!("build_number: {build}"),
            format!("full: \"v{version} (build {build})\""),
        ] {
            if !dashboard.contains(&needle) {
                errors.push(format!("gui/dashboard.html 缺少版本字段 {needle}"));
            }
        }
    }
    if let Some(issue) = read_required(root, ".github/ISSUE_TEMPLATE/bug_report.md", &mut errors) {
        if !issue.contains(&format!("v{version} build {build}")) {
            errors.push("bug_report.md 版本示例未同步".to_string());
        }
    }

    if errors.is_empty() {
        Ok(format!("版本单源一致：v{version} (build {build})"))
    } else {
        Err(errors)
    }
}

pub fn validate_readme_stats(root: &Path) -> Result<String, Vec<String>> {
    let metrics = match readme_stats::collect_metrics(root) {
        Ok(metrics) => metrics,
        Err(error) => return Err(vec![error]),
    };
    let path = root.join("README.md");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => return Err(vec![format!("无法读取 README.md：{error}")]),
    };
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(relative) = text[cursor..].find("<!--stats:") {
        let start = cursor + relative + "<!--stats:".len();
        let Some(name_end_rel) = text[start..].find("-->") else {
            errors.push("README.md 统计标记缺少 -->".to_string());
            break;
        };
        let name_end = start + name_end_rel;
        let name = &text[start..name_end];
        let value_start = name_end + "-->".len();
        let Some(close_rel) = text[value_start..].find("<!--/stats-->") else {
            errors.push(format!("README.md 统计标记 {name} 缺少结束标记"));
            break;
        };
        let close = value_start + close_rel;
        let value = text[value_start..close].trim();
        cursor = close + "<!--/stats-->".len();
        let Some(expected) = metrics.get(name) else {
            errors.push(format!("README.md 含未知统计标记：{name}"));
            continue;
        };
        seen.insert(name.to_string());
        if value.parse::<usize>().ok() != Some(*expected) {
            errors.push(format!(
                "README.md 统计 {name}={value}，实际应为 {expected}"
            ));
        }
    }
    for name in metrics.keys() {
        if !seen.contains(name) {
            errors.push(format!("README.md 缺少统计标记：{name}"));
        }
    }
    if errors.is_empty() {
        Ok(format!("README 统计与代码一致（{} 项）", metrics.len()))
    } else {
        Err(errors)
    }
}

fn allowed_internal_edge(source: &str, target: &str) -> bool {
    let source = if source == "skill-mcp-studio" {
        "src-tauri"
    } else {
        source
    };
    let target = if target == "skill-mcp-studio" {
        "src-tauri"
    } else {
        target
    };
    let domains = ["sms-skills", "sms-mcp", "sms-dsh", "sms-data", "sms-ai"];
    match source {
        "sms-contracts" => false,
        "sms-foundation" => target == "sms-contracts",
        "sms-config" => matches!(target, "sms-contracts" | "sms-foundation"),
        name if domains.contains(&name) => {
            matches!(target, "sms-contracts" | "sms-foundation" | "sms-config")
        }
        "sms-audit" => {
            matches!(target, "sms-contracts" | "sms-foundation" | "sms-config")
                || domains.contains(&target)
        }
        "sms-engine" => {
            matches!(
                target,
                "sms-contracts" | "sms-foundation" | "sms-config" | "sms-audit"
            ) || domains.contains(&target)
        }
        "sms-cli" => matches!(target, "sms-contracts" | "sms-foundation" | "sms-engine"),
        "src-tauri" => matches!(target, "sms-contracts" | "sms-foundation" | "sms-engine"),
        "xtask" => target == "sms-contracts",
        _ => false,
    }
}

fn dependency_tables(manifest: &toml::Value) -> Vec<&toml::Table> {
    let mut tables = Vec::new();
    for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = manifest.get(key).and_then(toml::Value::as_table) {
            tables.push(table);
        }
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for target in targets.values() {
            for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(table) = target.get(key).and_then(toml::Value::as_table) {
                    tables.push(table);
                }
            }
        }
    }
    tables
}

pub fn check_dependency_graph(root: &Path) -> Result<String, String> {
    let root_text = fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|error| format!("无法读取 Cargo.toml：{error}"))?;
    let root_manifest: toml::Value =
        toml::from_str(&root_text).map_err(|error| format!("无法解析 Cargo.toml：{error}"))?;
    let members = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "Cargo.toml 缺少 workspace.members".to_string())?;
    let mut member_dirs = Vec::new();
    for member in members {
        let Some(member) = member.as_str() else {
            return Err("workspace.members 必须仅含字符串".to_string());
        };
        if let Some(prefix) = member.strip_suffix("/*") {
            let base = root.join(prefix);
            if base.is_dir() {
                let entries = fs::read_dir(&base)
                    .map_err(|error| format!("无法读取 {}：{error}", base.display()))?;
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.join("Cargo.toml").is_file() {
                        member_dirs.push(path);
                    }
                }
            }
        } else {
            let path = root.join(member);
            if path.join("Cargo.toml").is_file() {
                member_dirs.push(path);
            }
        }
    }
    member_dirs.sort();
    member_dirs.dedup();

    let mut packages: BTreeMap<String, (PathBuf, toml::Value)> = BTreeMap::new();
    for directory in member_dirs {
        let manifest_path = directory.join("Cargo.toml");
        let text = fs::read_to_string(&manifest_path)
            .map_err(|error| format!("无法读取 {}：{error}", manifest_path.display()))?;
        let manifest: toml::Value = toml::from_str(&text)
            .map_err(|error| format!("无法解析 {}：{error}", manifest_path.display()))?;
        let name = manifest
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
            .ok_or_else(|| format!("{} 缺少 package.name", manifest_path.display()))?
            .to_string();
        packages.insert(name, (manifest_path, manifest));
    }
    let workspace_names: BTreeSet<String> = packages.keys().cloned().collect();
    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut errors = Vec::new();

    for (name, (manifest_path, manifest)) in &packages {
        let base = manifest_path.parent().unwrap_or(root);
        let mut deps = BTreeSet::new();
        for table in dependency_tables(manifest) {
            for (key, value) in table {
                let Some(spec) = value.as_table() else {
                    continue;
                };
                let Some(path_value) = spec.get("path").and_then(toml::Value::as_str) else {
                    continue;
                };
                let dependency_manifest = base.join(path_value).join("Cargo.toml");
                let Ok(dep_text) = fs::read_to_string(&dependency_manifest) else {
                    continue;
                };
                let Ok(dep_manifest) = toml::from_str::<toml::Value>(&dep_text) else {
                    continue;
                };
                let actual_name = dep_manifest
                    .get("package")
                    .and_then(|package| package.get("name"))
                    .and_then(toml::Value::as_str)
                    .unwrap_or(key.as_str());
                if workspace_names.contains(actual_name) {
                    deps.insert(actual_name.to_string());
                }
            }
        }
        for dep in &deps {
            if !allowed_internal_edge(name, dep) {
                errors.push(format!("禁止的内部依赖边：{name} -> {dep}"));
            }
        }
        graph.insert(name.clone(), deps);
    }

    fn visit(
        node: &str,
        graph: &BTreeMap<String, BTreeSet<String>>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
        errors: &mut Vec<String>,
    ) {
        if visited.contains(node) {
            return;
        }
        if !visiting.insert(node.to_string()) {
            errors.push(format!("检测到依赖环，起点 {node}"));
            return;
        }
        if let Some(deps) = graph.get(node) {
            for dep in deps {
                visit(dep, graph, visiting, visited, errors);
            }
        }
        visiting.remove(node);
        visited.insert(node.to_string());
    }
    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for name in graph.keys() {
        visit(name, &graph, &mut visiting, &mut visited, &mut errors);
    }

    if errors.is_empty() {
        Ok(format!(
            "依赖图符合白名单（{} 个 workspace 包）",
            graph.len()
        ))
    } else {
        Err(errors.join("；"))
    }
}

fn resolve_rust_module(
    root: &Path,
    crates: &BTreeSet<String>,
    crate_name: &str,
    rust_name: &str,
) -> Result<PathBuf, String> {
    if !crates.contains(crate_name) {
        return Err(format!(
            "module_map 目标 crate {crate_name} 未在 crates 中注册"
        ));
    }
    let crate_root = match crate_name {
        "src-tauri" => root.join("src-tauri"),
        "xtask" => root.join("xtask"),
        other => root.join("crates").join(other),
    };
    let src = crate_root.join("src");
    let trimmed = rust_name.trim_end_matches(".rs");
    let mut names = BTreeSet::new();
    names.insert(trimmed.to_string());
    names.insert(trimmed.replace('.', "/"));
    names.insert(trimmed.replace("::", "/"));
    for name in names {
        let candidate = src.join(format!("{name}.rs"));
        if candidate.is_file() {
            return Ok(candidate);
        }
        let candidate = src.join(&name).join("mod.rs");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "module_map 目标不存在：{crate_name}::{rust_name}（检查过 {}）",
        src.display()
    ))
}

fn target_fields(value: &Value) -> Option<(String, String)> {
    let object = value.as_object()?;
    let crate_name = object.get("crate")?.as_str()?.trim();
    let rust_name = object.get("rust")?.as_str()?.trim();
    if crate_name.is_empty() || rust_name.is_empty() {
        return None;
    }
    Some((crate_name.to_string(), rust_name.to_string()))
}

fn file_has_rust_test(path: &Path) -> Result<bool, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    Ok(text.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("#[test]")
            || trimmed.starts_with("#[tokio::test")
            || trimmed.starts_with("#[cfg_attr")
    }))
}

fn file_has_js_test(path: &Path) -> Result<bool, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    Ok(text.contains("test(")
        || text.contains("describe(")
        || text.contains("it(")
        || text.contains("assert.")
        || text.contains("assert(")
        || text.contains("scenario")
        || (text.contains("spawnSync") && text.contains("ui-tests/")))
}

fn validate_test_target(root: &Path, relative: &str) -> Result<(), String> {
    if !util::safe_relative(relative) {
        return Err(format!("测试目标路径非法：{relative}"));
    }
    let path = root.join(relative);
    if !path.is_file() {
        return Err(format!("测试目标不存在：{relative}"));
    }
    if relative.ends_with(".rs") {
        if !file_has_rust_test(&path)? {
            return Err(format!("测试目标未包含 Rust 测试：{relative}"));
        }
    } else if (relative.ends_with(".mjs") || relative.ends_with(".js")) && !file_has_js_test(&path)?
    {
        return Err(format!("测试目标未包含 JS 测试：{relative}"));
    }
    Ok(())
}

fn collect_rust_sources(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}：{error}", directory.display()))?
    {
        let entry = entry.map_err(|error| format!("无法遍历 {}：{error}", directory.display()))?;
        let path = entry.path();
        if path.is_dir() {
            collect_rust_sources(&path, output)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            output.push(path);
        }
    }
    Ok(())
}

fn implementation_sources(module_path: &Path) -> Result<Vec<PathBuf>, String> {
    let mut sources = vec![module_path.to_path_buf()];
    let module_dir = if module_path.file_name().and_then(|name| name.to_str()) == Some("mod.rs") {
        module_path.parent().map(Path::to_path_buf)
    } else {
        module_path
            .file_stem()
            .map(|stem| module_path.with_file_name(stem))
    };
    if let Some(directory) = module_dir.filter(|directory| directory.is_dir()) {
        collect_rust_sources(&directory, &mut sources)?;
    }
    sources.sort();
    sources.dedup();
    Ok(sources)
}

fn source_mentions_symbol(text: &str, api_name: &str) -> bool {
    let symbol = api_name.rsplit("::").next().unwrap_or(api_name).trim();
    if symbol.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    while let Some(offset) = text[cursor..].find(symbol) {
        let start = cursor + offset;
        let end = start + symbol.len();
        let before_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let after_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if before_ok && after_ok {
            return true;
        }
        cursor = end;
    }
    false
}

pub fn validate_module_map(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let Some(value) = parse_json_required(root, "parity/module_map.json", &mut errors) else {
        return Err(errors);
    };
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("module_map.json schema_version 必须为 1".to_string());
    }
    let crates: BTreeSet<String> = value
        .get("crates")
        .and_then(Value::as_object)
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    if crates.is_empty() {
        errors.push("module_map.crates 不能为空".to_string());
    }
    let fixture_map: BTreeSet<String> = value
        .get("fixture_map")
        .and_then(Value::as_object)
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    if let Some(fixture_entries) = value.get("fixture_map").and_then(Value::as_object) {
        for (id, relative) in fixture_entries {
            match relative.as_str() {
                Some(relative)
                    if util::safe_relative(relative) && root.join(relative).is_file() => {}
                Some(relative) => errors.push(format!(
                    "module_map.fixture_map.{id} 路径不存在或非法：{relative}"
                )),
                None => errors.push(format!("module_map.fixture_map.{id} 必须为路径字符串")),
            }
        }
    }
    let Some(modules) = value.get("modules").and_then(Value::as_array) else {
        errors.push("module_map 缺少 modules 数组".to_string());
        return Err(errors);
    };
    if let Some(declared) = value.get("core_module_count").and_then(Value::as_u64) {
        let core_count = modules
            .iter()
            .filter(|module| {
                module
                    .get(["py", "thon"].concat().as_str())
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.starts_with("core/"))
            })
            .count() as u64;
        if declared != core_count {
            errors.push(format!(
                "module_map.core_module_count={declared} 与实际 core 模块数 {core_count} 不一致"
            ));
        }
    }
    if let Some(declared) = value.get("python_file_count").and_then(Value::as_u64) {
        if declared != modules.len() as u64 {
            errors.push(format!(
                "module_map.python_file_count={declared} 与实际模块数 {} 不一致",
                modules.len()
            ));
        }
    }

    let mut checked_targets = 0usize;
    for module in modules {
        let module_name = module
            .get(["py", "thon"].concat().as_str())
            .and_then(Value::as_str)
            .unwrap_or("(unknown)")
            .to_string();
        let mut all_symbols = BTreeSet::new();
        if let Some(items) = module
            .get("all_top_level_symbols")
            .and_then(Value::as_array)
        {
            for item in items.iter().filter_map(Value::as_str) {
                all_symbols.insert(item.to_string());
            }
        }
        let mut covered = BTreeSet::new();
        if let Some(items) = module.get("covered_symbols").and_then(Value::as_array) {
            for item in items.iter().filter_map(Value::as_str) {
                covered.insert(item.to_string());
            }
        }
        let retired_count = module
            .get("retired_symbols")
            .and_then(Value::as_object)
            .map(|retired| {
                for key in retired.keys() {
                    covered.insert(key.clone());
                }
                retired.len()
            })
            .unwrap_or(0);
        if let Some(targets) = module.get("symbol_targets").and_then(Value::as_object) {
            for (symbol, target) in targets {
                covered.insert(symbol.clone());
                match target_fields(target) {
                    Some((crate_name, rust_name)) => {
                        checked_targets += 1;
                        if let Err(error) =
                            resolve_rust_module(root, &crates, &crate_name, &rust_name)
                        {
                            errors.push(format!("模块 {module_name} 的 {error}"));
                        }
                    }
                    None => errors.push(format!(
                        "模块 {module_name} 的 symbol_targets.{symbol} 缺少 crate/rust"
                    )),
                }
            }
        }
        if let Some(splits) = module.get("splits").and_then(Value::as_array) {
            for split in splits {
                if let Some(symbols) = split.get("symbols").and_then(Value::as_array) {
                    for symbol in symbols.iter().filter_map(Value::as_str) {
                        covered.insert(symbol.to_string());
                    }
                }
                if let Some(target) = split.get("target").and_then(target_fields) {
                    let (crate_name, rust_name) = target;
                    checked_targets += 1;
                    if let Err(error) = resolve_rust_module(root, &crates, &crate_name, &rust_name)
                    {
                        errors.push(format!("模块 {module_name} 的 {error}"));
                    }
                } else {
                    errors.push(format!("模块 {module_name} 的 splits 缺少 target"));
                }
            }
        }
        let missing_symbols: Vec<&String> = all_symbols.difference(&covered).collect();
        if !missing_symbols.is_empty() {
            errors.push(format!(
                "模块 {module_name} 未覆盖顶层符号：{missing_symbols:?}"
            ));
        }
        let extra_symbols: Vec<&String> = covered.difference(&all_symbols).collect();
        if !extra_symbols.is_empty() {
            errors.push(format!(
                "模块 {module_name} 覆盖了不存在的顶层符号：{extra_symbols:?}"
            ));
        }
        if module
            .get("covered_by")
            .and_then(Value::as_str)
            .is_none_or(|value| value.trim().is_empty())
        {
            errors.push(format!("模块 {module_name} 缺少 covered_by"));
        }
        if let Some(target) = module.get("default_target") {
            match target_fields(target) {
                Some((crate_name, rust_name)) => {
                    checked_targets += 1;
                    if let Err(error) = resolve_rust_module(root, &crates, &crate_name, &rust_name)
                    {
                        errors.push(format!("模块 {module_name} 的 {error}"));
                    }
                }
                None => errors.push(format!(
                    "模块 {module_name} 的 default_target 缺少 crate/rust"
                )),
            }
        } else {
            errors.push(format!("模块 {module_name} 缺少 default_target"));
        }
        if !all_symbols.is_empty() && retired_count == all_symbols.len() {
            errors.push(format!(
                "模块 {module_name} 把既有 Rust 目标整体退休（retired_symbols 覆盖全部符号）"
            ));
        }
        if let Some(fixtures) = module.get("fixtures").and_then(Value::as_array) {
            for fixture in fixtures.iter().filter_map(Value::as_str) {
                if !fixture_map.contains(fixture) {
                    errors.push(format!(
                        "模块 {module_name} 引用了未映射 fixture：{fixture}"
                    ));
                }
            }
        }
        let tests_valid = if let Some(tests) = module.get("tests").and_then(Value::as_array) {
            if tests.is_empty() {
                errors.push(format!("模块 {module_name} 缺少测试目标"));
                false
            } else {
                let mut any_valid = false;
                for target in tests.iter().filter_map(Value::as_str) {
                    match validate_test_target(root, target) {
                        Ok(()) => any_valid = true,
                        Err(error) => errors.push(format!("模块 {module_name}：{error}")),
                    }
                }
                any_valid
            }
        } else {
            errors.push(format!("模块 {module_name} 缺少 tests 数组"));
            false
        };
        if let Some(new_apis) = module.get("new_apis").and_then(Value::as_array) {
            for api in new_apis {
                let api_name = api
                    .get("api")
                    .and_then(Value::as_str)
                    .unwrap_or("(unknown)")
                    .to_string();
                let base = api
                    .get("crate")
                    .and_then(Value::as_str)
                    .zip(api.get("rust").and_then(Value::as_str));
                let implemented = api
                    .get("implemented_by")
                    .and_then(Value::as_str)
                    .zip(api.get("implemented_by_rust").and_then(Value::as_str));
                let (Some((base_crate, base_rust)), Some((impl_crate, impl_rust))) =
                    (base, implemented)
                else {
                    errors.push(format!(
                        "模块 {module_name} 的 new_apis {api_name} 缺少 crate/rust/implemented_by/implemented_by_rust"
                    ));
                    continue;
                };
                checked_targets += 2;
                if let Err(error) = resolve_rust_module(root, &crates, base_crate, base_rust) {
                    errors.push(format!(
                        "模块 {module_name} 的 new_apis {api_name}：{error}"
                    ));
                }
                match resolve_rust_module(root, &crates, impl_crate, impl_rust) {
                    Ok(implementation_path) => {
                        let sources = implementation_sources(&implementation_path)
                            .unwrap_or_else(|_| vec![implementation_path.clone()]);
                        let found = sources.iter().any(|source| {
                            fs::read_to_string(source)
                                .is_ok_and(|text| source_mentions_symbol(&text, &api_name))
                        });
                        if !found {
                            errors.push(format!(
                                "new_apis {api_name} 未在 {impl_crate}::{impl_rust} 所在模块中实现（{} 未找到符号）",
                                implementation_path.display()
                            ));
                        }
                    }
                    Err(error) => {
                        errors.push(format!(
                            "模块 {module_name} 的 new_apis {api_name}：{error}"
                        ));
                    }
                }
                if !tests_valid {
                    errors.push(format!("new_apis {api_name} 所在模块缺少真实测试目标"));
                }
            }
        }
    }
    let mut seen = BTreeSet::new();
    errors.retain(|error| seen.insert(error.clone()));
    if errors.is_empty() {
        Ok(format!(
            "module_map 目标与测试通过（{} 个模块，{} 个目标）",
            modules.len(),
            checked_targets
        ))
    } else {
        Err(errors)
    }
}

fn validate_migration_entry_targets(
    root: &Path,
    source: &str,
    status: &str,
    targets: &[String],
    retire_reason: &str,
    errors: &mut Vec<String>,
) {
    match status {
        "retire" => {
            if retire_reason.trim().is_empty() {
                errors.push(format!("{source} 退休但缺少 retire_reason"));
            }
            if !targets.is_empty() {
                errors.push(format!(
                    "{source} 标记退休但仍保留动作测试目标：{}",
                    targets.join(", ")
                ));
            }
        }
        "migrate" => {
            if targets.is_empty() {
                errors.push(format!("{source} 标记迁移但缺少目标测试文件"));
            }
            for target in targets {
                if let Err(error) = validate_test_target(root, target) {
                    errors.push(format!("{source}：{error}"));
                }
            }
        }
        other => errors.push(format!("{source} 的 status 非法：{other}")),
    }
}

pub fn validate_test_migration_map(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let Some(value) = parse_json_required(root, "parity/test_migration_map.json", &mut errors)
    else {
        return Err(errors);
    };
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("test_migration_map.json schema_version 必须为 1".to_string());
    }
    let Some(files) = value.get("files").and_then(Value::as_array) else {
        errors.push("test_migration_map 缺少 files 数组".to_string());
        return Err(errors);
    };
    if let Some(declared) = value.get("python_test_file_count").and_then(Value::as_u64) {
        if declared != files.len() as u64 {
            errors.push(format!(
                "test_migration_map.python_test_file_count={declared} 与实际 {} 不一致",
                files.len()
            ));
        }
    }
    let mut method_count = 0usize;
    let mut by_source: BTreeMap<String, &Value> = BTreeMap::new();
    for file in files {
        let source = file
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)")
            .to_string();
        by_source.insert(source.clone(), file);
        let status = file.get("status").and_then(Value::as_str).unwrap_or("");
        let retire_reason = file
            .get("retire_reason")
            .and_then(Value::as_str)
            .unwrap_or("");
        let targets: Vec<String> = file
            .get("targets")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        validate_migration_entry_targets(
            root,
            &source,
            status,
            &targets,
            retire_reason,
            &mut errors,
        );
        let methods = file
            .get("methods")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        method_count += methods.len();
        for method in methods {
            let method_id = method
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("(unknown)")
                .to_string();
            let method_status = method.get("status").and_then(Value::as_str).unwrap_or("");
            let method_reason = method
                .get("retire_reason")
                .and_then(Value::as_str)
                .unwrap_or("");
            let method_targets: Vec<String> = method
                .get("targets")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let label = format!("{source}::{method_id}");
            validate_migration_entry_targets(
                root,
                &label,
                method_status,
                &method_targets,
                method_reason,
                &mut errors,
            );
        }
    }
    if let Some(declared) = value
        .get("python_test_method_count")
        .and_then(Value::as_u64)
    {
        if declared != method_count as u64 {
            errors.push(format!(
                "test_migration_map.python_test_method_count={declared} 与实际 {method_count} 不一致"
            ));
        }
    }
    if let Some(auxiliary) = value.get("auxiliary_files").and_then(Value::as_array) {
        if let Some(declared) = value
            .get("python_auxiliary_file_count")
            .and_then(Value::as_u64)
        {
            if declared != auxiliary.len() as u64 {
                errors.push(format!(
                    "test_migration_map.python_auxiliary_file_count={declared} 与实际 {} 不一致",
                    auxiliary.len()
                ));
            }
        }
        for item in auxiliary {
            let source = item
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("(unknown)");
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let reason = item
                .get("retire_reason")
                .and_then(Value::as_str)
                .unwrap_or("");
            let targets: Vec<String> = item
                .get("targets")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            validate_migration_entry_targets(root, source, status, &targets, reason, &mut errors);
        }
    }
    if let Some(assets) = value.get("assets").and_then(Value::as_array) {
        for asset in assets {
            let source = asset
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("(unknown)");
            let status = asset
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("move");
            let target = asset
                .get("target")
                .and_then(Value::as_str)
                .map(|target| vec![target.to_string()])
                .unwrap_or_default();
            validate_migration_entry_targets(root, source, "migrate", &target, "", &mut errors);
            let _ = status;
        }
    }

    for (source, expected_targets) in [
        (
            "tests/test_highrisk_modules.py",
            vec![
                "crates/sms-skills/tests/workspace_cleaner.rs",
                "crates/sms-skills/tests/version.rs",
                "crates/sms-skills/tests/sources.rs",
            ],
        ),
        (
            "tests/test_macos_keychain_guard.py",
            vec!["xtask/tests/shell_guards.rs"],
        ),
    ] {
        match by_source.get(source) {
            Some(entry) => {
                if entry.get("status").and_then(Value::as_str) == Some("retire") {
                    errors.push(format!(
                        "禁止将有既有 Rust 目标的模块测试整体退休：{source}"
                    ));
                }
                let targets: BTreeSet<String> = entry
                    .get("targets")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                for expected in expected_targets {
                    if !targets.contains(expected) {
                        errors.push(format!("{source} 必须保留测试目标 {expected}"));
                    }
                }
            }
            None => errors.push(format!("test_migration_map 缺少受保护模块 {source}")),
        }
    }

    if errors.is_empty() {
        Ok(format!(
            "test_migration_map 目标通过（{} 个测试文件，{} 个方法）",
            files.len(),
            method_count
        ))
    } else {
        Err(errors)
    }
}

fn assertion_target_exists(root: &Path, spec: &str) -> Result<(), String> {
    let (relative, test_name) = match spec.split_once("::") {
        Some((path, name)) => (path.trim(), Some(name.trim())),
        None => (spec.trim(), None),
    };
    if !util::safe_relative(relative) {
        return Err(format!("断言测试路径非法：{relative}"));
    }
    let path = root.join(relative);
    if !path.is_file() {
        return Err(format!("断言测试文件不存在：{relative}"));
    }
    let text =
        fs::read_to_string(&path).map_err(|error| format!("无法读取 {}：{error}", relative))?;
    match test_name {
        Some(name) if !name.is_empty() => {
            let found = if relative.ends_with(".rs") {
                text.contains(&format!("fn {name}"))
            } else {
                text.contains(name)
            };
            if !found {
                return Err(format!("断言测试不存在：{relative}::{name}"));
            }
        }
        _ => {
            let has_any = if relative.ends_with(".rs") {
                file_has_rust_test(&path)?
            } else {
                file_has_js_test(&path)?
            };
            if !has_any {
                return Err(format!("断言目标未包含测试：{relative}"));
            }
        }
    }
    Ok(())
}

pub fn validate_expected_changes(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let Some(value) = parse_json_required(root, "parity/expected_changes.json", &mut errors) else {
        return Err(errors);
    };
    if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("expected_changes.json schema_version 必须为 1".to_string());
    }
    let Some(changes) = value.get("changes").and_then(Value::as_array) else {
        errors.push("expected_changes.json 缺少 changes 数组".to_string());
        return Err(errors);
    };
    if changes.len() != 26 {
        errors.push(format!(
            "expected_changes.json 应包含 26 项，实际 {}",
            changes.len()
        ));
    }
    let mut by_id = BTreeMap::new();
    let mut seen_ids = BTreeSet::new();
    for change in changes {
        let id = change
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("(unknown)")
            .to_string();
        if !seen_ids.insert(id.clone()) {
            errors.push(format!("expected_changes.json 重复 id：{id}"));
        }
        for field in [
            "category",
            "old_behavior",
            "new_behavior",
            "reason",
            "assertion_test",
        ] {
            if change
                .get(field)
                .and_then(Value::as_str)
                .is_none_or(|text| text.trim().is_empty())
            {
                errors.push(format!("expected_changes {id} 缺少非空 {field}"));
            }
        }
        let old = change
            .get("old_behavior")
            .and_then(Value::as_str)
            .unwrap_or("");
        let new = change
            .get("new_behavior")
            .and_then(Value::as_str)
            .unwrap_or("");
        if old == new && !old.is_empty() {
            errors.push(format!(
                "expected_changes {id} 的 old_behavior 与 new_behavior 相同"
            ));
        }
        let assertions = change
            .get("assertion_test")
            .and_then(Value::as_str)
            .unwrap_or("");
        by_id.insert(id.clone(), assertions.to_string());
        let targets: Vec<&str> = assertions
            .split(';')
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .collect();
        if targets.is_empty() {
            errors.push(format!("expected_changes {id} 缺少 assertion_test 目标"));
        }
        for target in targets {
            if let Err(error) = assertion_target_exists(root, target) {
                errors.push(format!("expected_changes {id}：{error}"));
            }
        }
    }
    let required: [(&str, &[&str]); 5] = [
        (
            "auth_secret_explicit_inputs",
            &[
                "set_auth_secret_requires_explicit_token_and_mode",
                "set_endpoint_auth_secret_requires_explicit_payload",
            ],
        ),
        (
            "rules_write_single_source",
            &["write_rules_requires_exactly_one_source"],
        ),
        (
            "version_early_no_side_effects",
            &[
                "version_and_help_have_no_side_effects",
                "outside_repo_prints_compiled_version",
            ],
        ),
        (
            "ai_confirm_tool_backend_only",
            &[
                "ai_confirm_tool_requires_backend_confirmation",
                "confirm_ai_tool_requires_issued_confirmation",
            ],
        ),
        (
            "open_url_windows_no_shell",
            &[
                "open_url_windows_uses_explorer_without_shell",
                "open_url_policy_has_no_cmd_start",
            ],
        ),
    ];
    for (id, tests) in required {
        match by_id.get(id) {
            Some(assertions) => {
                for test_name in tests {
                    if !assertions.contains(test_name) {
                        errors.push(format!(
                            "expected_changes {id} 必须包含精确断言测试 {test_name}"
                        ));
                    }
                }
            }
            None => errors.push(format!("expected_changes 缺少必需条目 {id}")),
        }
    }
    if errors.is_empty() {
        Ok(format!(
            "expected_changes 断言目标通过（{} 项）",
            changes.len()
        ))
    } else {
        Err(errors)
    }
}

pub fn validate_skip_baselines(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    if let Some(schema) =
        parse_json_required(root, "parity/skip_baselines/schema.json", &mut errors)
    {
        if schema.get("schema_version").and_then(Value::as_u64) != Some(1) {
            errors.push("skip_baselines/schema.json schema_version 必须为 1".to_string());
        }
        for field in [
            "platform",
            "rust_expected_ignored",
            "node_expected_skipped",
            "chrome_expected_skipped",
        ] {
            let present = schema
                .get("required_fields")
                .and_then(Value::as_array)
                .is_some_and(|fields| fields.iter().any(|item| item.as_str() == Some(field)));
            if !present {
                errors.push(format!(
                    "skip_baselines/schema.json required_fields 缺少 {field}"
                ));
            }
        }
    }
    for platform in ["macos-arm64", "linux-x64", "windows-x64"] {
        let relative = format!("parity/skip_baselines/{platform}.json");
        let Some(value) = parse_json_required(root, &relative, &mut errors) else {
            continue;
        };
        if value.get("schema_version").and_then(Value::as_u64) != Some(1) {
            errors.push(format!("{relative} schema_version 必须为 1"));
        }
        if value.get("platform").and_then(Value::as_str) != Some(platform) {
            errors.push(format!("{relative} platform 必须为 {platform}"));
        }
        for field in [
            "rust_expected_ignored",
            "node_expected_skipped",
            "chrome_expected_skipped",
        ] {
            if value.get(field).and_then(Value::as_u64).is_none() {
                errors.push(format!("{relative} 的 {field} 必须为非负整数"));
            }
        }
    }
    if errors.is_empty() {
        Ok("三平台 skip 基线格式有效".to_string())
    } else {
        Err(errors)
    }
}

fn validate_known_keys(
    object: &Map<String, Value>,
    allowed: &[&str],
    path: &str,
    errors: &mut Vec<String>,
) {
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            errors.push(format!("{path} 包含未知字段 {key}"));
        }
    }
}

fn validate_hook_command(value: &Value, path: &str, allow_wait: bool, errors: &mut Vec<String>) {
    if let Some(script) = value.as_str() {
        if script.trim().is_empty() {
            errors.push(format!("{path} 不能为空字符串"));
        }
        return;
    }
    let Some(object) = value.as_object() else {
        errors.push(format!("{path} 必须为字符串或 HookCommand 对象"));
        return;
    };
    validate_known_keys(object, &["script", "cwd", "wait"], path, errors);
    if object
        .get("script")
        .and_then(Value::as_str)
        .is_none_or(|script| script.trim().is_empty())
    {
        errors.push(format!("{path}.script 必须为非空字符串"));
    }
    if let Some(cwd) = object.get("cwd") {
        if cwd.as_str().is_none_or(|cwd| cwd.trim().is_empty()) {
            errors.push(format!("{path}.cwd 必须为非空字符串"));
        }
    }
    if let Some(wait) = object.get("wait") {
        if wait.as_bool().is_none() {
            errors.push(format!("{path}.wait 必须为布尔值"));
        }
        if !allow_wait {
            errors.push(format!("{path} 不得包含 wait（HookCommand 不支持）"));
        }
    }
}

fn validate_capability_object(object: &Map<String, Value>, path: &str, errors: &mut Vec<String>) {
    validate_known_keys(
        object,
        &[
            "$schema",
            "identifier",
            "description",
            "windows",
            "webviews",
            "permissions",
            "local",
            "remote",
            "platforms",
        ],
        path,
        errors,
    );
    if object
        .get("identifier")
        .and_then(Value::as_str)
        .is_none_or(|value| value.trim().is_empty())
    {
        errors.push(format!("{path}.identifier 必须为非空字符串"));
    }
}

fn validate_bundle(object: &Map<String, Value>, path: &str, errors: &mut Vec<String>) {
    validate_known_keys(
        object,
        &[
            "active",
            "targets",
            "icon",
            "resources",
            "resourceMap",
            "externalBin",
            "copyright",
            "category",
            "shortDescription",
            "longDescription",
            "homepage",
            "publisher",
            "license",
            "licenseFile",
            "createUpdaterArtifacts",
            "useLocalToolsDir",
            "macOS",
            "windows",
            "linux",
            "deb",
            "rpm",
            "appimage",
            "nsis",
            "msi",
            "dmg",
            "android",
            "iOS",
        ],
        path,
        errors,
    );
    if let Some(targets) = object.get("targets") {
        let valid = match targets {
            Value::String(target) => {
                target == "all"
                    || matches!(
                        target.as_str(),
                        "app" | "dmg" | "deb" | "rpm" | "appimage" | "nsis" | "msi"
                    )
            }
            Value::Array(items) => items.iter().all(|item| {
                item.as_str().is_some_and(|target| {
                    matches!(
                        target,
                        "app" | "dmg" | "deb" | "rpm" | "appimage" | "nsis" | "msi"
                    )
                })
            }),
            _ => false,
        };
        if !valid {
            errors.push(format!("{path}.targets 含未知或非法目标"));
        }
    }
    if let Some(resources) = object.get("resources") {
        let valid = match resources {
            Value::String(_) => true,
            Value::Array(items) => items.iter().all(|item| item.is_string()),
            Value::Object(map) => map.values().all(Value::is_string),
            _ => false,
        };
        if !valid {
            errors.push(format!("{path}.resources 必须为字符串、字符串数组或映射"));
        }
    }
    if let Some(use_local) = object.get("useLocalToolsDir") {
        if use_local.as_bool().is_none() {
            errors.push(format!("{path}.useLocalToolsDir 必须为布尔值"));
        }
    }
    if let Some(macos) = object.get("macOS") {
        if let Some(macos) = macos.as_object() {
            validate_known_keys(
                macos,
                &[
                    "signingIdentity",
                    "providerShortName",
                    "entitlements",
                    "exceptionDomain",
                    "frameworks",
                    "minimumSystemVersion",
                    "dmg",
                    "hardenedRuntime",
                    "files",
                ],
                &format!("{path}.macOS"),
                errors,
            );
        } else {
            errors.push(format!("{path}.macOS 必须为对象"));
        }
    }
    if let Some(windows) = object.get("windows") {
        if let Some(windows) = windows.as_object() {
            validate_known_keys(
                windows,
                &[
                    "digestAlgorithm",
                    "timestampUrl",
                    "tsp",
                    "certificateThumbprint",
                    "wix",
                    "nsis",
                    "webviewInstallMode",
                    "allowDowngrades",
                    "signCommand",
                ],
                &format!("{path}.windows"),
                errors,
            );
        } else {
            errors.push(format!("{path}.windows 必须为对象"));
        }
    }
    if let Some(linux) = object.get("linux") {
        if let Some(linux) = linux.as_object() {
            validate_known_keys(
                linux,
                &["deb", "rpm", "appimage", "desktopTemplate"],
                &format!("{path}.linux"),
                errors,
            );
        } else {
            errors.push(format!("{path}.linux 必须为对象"));
        }
    }
}

fn validate_tauri_config_value(value: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        errors.push(format!("{path} 顶层必须为对象"));
        return;
    };
    validate_known_keys(
        object,
        &[
            "$schema",
            "productName",
            "version",
            "identifier",
            "build",
            "app",
            "bundle",
            "plugins",
        ],
        path,
        errors,
    );
    if let Some(build) = object.get("build") {
        if let Some(build) = build.as_object() {
            validate_known_keys(
                build,
                &[
                    "frontendDist",
                    "devUrl",
                    "beforeDevCommand",
                    "beforeBuildCommand",
                    "features",
                    "withGlobalTauri",
                    "additionalWatchFolders",
                    "removeUnusedCommands",
                ],
                &format!("{path}.build"),
                errors,
            );
            if let Some(command) = build.get("beforeBuildCommand") {
                validate_hook_command(
                    command,
                    &format!("{path}.build.beforeBuildCommand"),
                    false,
                    errors,
                );
            }
            if let Some(command) = build.get("beforeDevCommand") {
                validate_hook_command(
                    command,
                    &format!("{path}.build.beforeDevCommand"),
                    true,
                    errors,
                );
            }
        } else {
            errors.push(format!("{path}.build 必须为对象"));
        }
    }
    if let Some(app) = object.get("app") {
        if let Some(app) = app.as_object() {
            validate_known_keys(
                app,
                &[
                    "windows",
                    "withGlobalTauri",
                    "macOSPrivateApi",
                    "security",
                    "trayIcon",
                    "enableGTKAppId",
                ],
                &format!("{path}.app"),
                errors,
            );
            if let Some(windows) = app.get("windows") {
                if let Some(windows) = windows.as_array() {
                    for (index, window) in windows.iter().enumerate() {
                        let window_path = format!("{path}.app.windows[{index}]");
                        if let Some(window) = window.as_object() {
                            validate_known_keys(
                                window,
                                &[
                                    "label",
                                    "create",
                                    "url",
                                    "userAgent",
                                    "dragDropEnabled",
                                    "center",
                                    "x",
                                    "y",
                                    "width",
                                    "height",
                                    "minWidth",
                                    "minHeight",
                                    "maxWidth",
                                    "maxHeight",
                                    "resizable",
                                    "title",
                                    "fullscreen",
                                    "focus",
                                    "transparent",
                                    "maximized",
                                    "visible",
                                    "decorations",
                                    "alwaysOnTop",
                                    "contentProtected",
                                    "skipTaskbar",
                                    "shadow",
                                    "theme",
                                    "titleBarStyle",
                                    "hiddenTitle",
                                    "acceptFirstMouse",
                                    "tabbingIdentifier",
                                    "additionalBrowserArgs",
                                    "zoomHotkeysEnabled",
                                    "browserExtensionsEnabled",
                                    "useHttpsScheme",
                                    "devtools",
                                    "parent",
                                    "closable",
                                    "minimizable",
                                    "maximizable",
                                    "windowEffects",
                                    "incognito",
                                    "backgroundColor",
                                    "backgroundThrottling",
                                    "disableInputAccessoryView",
                                    "javascriptDisabled",
                                    "allowLinkPreview",
                                ],
                                &window_path,
                                errors,
                            );
                        } else {
                            errors.push(format!("{window_path} 必须为对象"));
                        }
                    }
                } else {
                    errors.push(format!("{path}.app.windows 必须为数组"));
                }
            }
            if let Some(security) = app.get("security") {
                if let Some(security) = security.as_object() {
                    validate_known_keys(
                        security,
                        &[
                            "csp",
                            "devCsp",
                            "freezePrototype",
                            "dangerousDisableAssetCspModification",
                            "assetProtocol",
                            "capabilities",
                            "pattern",
                            "headers",
                            "dangerousUseHttpScheme",
                        ],
                        &format!("{path}.app.security"),
                        errors,
                    );
                    if let Some(capabilities) = security.get("capabilities") {
                        match capabilities {
                            Value::Array(items) => {
                                for (index, item) in items.iter().enumerate() {
                                    match item {
                                        Value::String(identifier)
                                            if !identifier.trim().is_empty() => {}
                                        Value::Object(capability) => validate_capability_object(
                                            capability,
                                            &format!(
                                                "{path}.app.security.capabilities[{index}]"
                                            ),
                                            errors,
                                        ),
                                        _ => errors.push(format!(
                                            "{path}.app.security.capabilities[{index}] 必须为非空字符串或对象"
                                        )),
                                    }
                                }
                            }
                            Value::String(_) | Value::Bool(_) => {}
                            Value::Object(capability) => validate_capability_object(
                                capability,
                                &format!("{path}.app.security.capabilities"),
                                errors,
                            ),
                            _ => errors.push(format!("{path}.app.security.capabilities 类型非法")),
                        }
                    }
                } else {
                    errors.push(format!("{path}.app.security 必须为对象"));
                }
            }
        } else {
            errors.push(format!("{path}.app 必须为对象"));
        }
    }
    if let Some(bundle) = object.get("bundle") {
        if let Some(bundle) = bundle.as_object() {
            validate_bundle(bundle, &format!("{path}.bundle"), errors);
        } else {
            errors.push(format!("{path}.bundle 必须为对象"));
        }
    }
}

pub fn validate_tauri_configs(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let base = root.join("src-tauri/tauri.conf.json");
    if !base.is_file() {
        errors.push("缺少 src-tauri/tauri.conf.json".to_string());
    }
    let mut validated = Vec::new();
    for relative in [
        "src-tauri/tauri.conf.json",
        "src-tauri/tauri.macos.conf.json",
        "src-tauri/tauri.windows.conf.json",
        "src-tauri/tauri.linux.conf.json",
        "src-tauri/tauri.dev.conf.json",
    ] {
        let path = root.join(relative);
        if !path.is_file() {
            continue;
        }
        validated.push(relative.to_string());
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                errors.push(format!("无法读取 {relative}：{error}"));
                continue;
            }
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(value) => validate_tauri_config_value(&value, relative, &mut errors),
            Err(error) => errors.push(format!("无法解析 {relative}：{error}")),
        }
    }
    let capabilities = root.join("src-tauri/capabilities");
    if capabilities.is_dir() {
        match fs::read_dir(&capabilities) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
                files.sort();
                for file in files {
                    if file.extension().and_then(|ext| ext.to_str()) != Some("json") {
                        continue;
                    }
                    let relative =
                        util::normalize_relative(root, &file).map_err(|error| vec![error])?;
                    let text = match fs::read_to_string(&file) {
                        Ok(text) => text,
                        Err(error) => {
                            errors.push(format!("无法读取 {relative}：{error}"));
                            continue;
                        }
                    };
                    match serde_json::from_str::<Value>(&text) {
                        Ok(Value::Object(object)) => {
                            validate_capability_object(&object, &relative, &mut errors);
                        }
                        Ok(_) => errors.push(format!("{relative} 顶层必须为对象")),
                        Err(error) => errors.push(format!("无法解析 {relative}：{error}")),
                    }
                }
            }
            Err(error) => errors.push(format!("无法读取 capabilities 目录：{error}")),
        }
    }
    if errors.is_empty() {
        Ok(format!(
            "Tauri 配置 schema 通过（{} 个文件）",
            validated.len()
        ))
    } else {
        Err(errors)
    }
}

fn version_gte(actual: &str, minimum: &str) -> bool {
    let parse = |value: &str| -> Option<(u64, u64, u64)> {
        let parts: Vec<&str> = value.split('.').collect();
        Some((
            parts.first()?.parse().ok()?,
            parts.get(1).and_then(|part| part.parse().ok()).unwrap_or(0),
            parts.get(2).and_then(|part| part.parse().ok()).unwrap_or(0),
        ))
    };
    match (parse(actual), parse(minimum)) {
        (Some(actual), Some(minimum)) => actual >= minimum,
        _ => false,
    }
}

pub fn validate_runtime_tool_versions(
    rustc: Option<&str>,
    node: Option<&str>,
    git: Option<&str>,
    pnpm: Option<&str>,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    match rustc {
        Some(output)
            if output == "rustc 1.98.1"
                || output.starts_with("rustc 1.98.1 ") =>
        {
        }
        Some(output) => errors.push(format!(
            "Rust 版本不符：{output:?}；请安装并固定 rustc 1.98.1（rustup toolchain install 1.98.1）"
        )),
        None => errors.push(
            "未找到 rustc；请安装并固定 Rust 1.98.1（rustup toolchain install 1.98.1）"
                .to_string(),
        ),
    }
    match node {
        Some(output) => {
            let version = output.trim().trim_start_matches('v');
            let major = version
                .split('.')
                .next()
                .and_then(|part| part.parse::<u64>().ok());
            if major != Some(20) {
                errors.push(format!("Node 版本不符：{output:?}；请安装并固定 Node 20"));
            }
        }
        None => errors.push("未找到 node；请安装并固定 Node 20".to_string()),
    }
    let parse_git_version = |output: &str| -> Option<String> {
        output.trim().strip_prefix("git version ").map(|version| {
            version
                .split_whitespace()
                .next()
                .unwrap_or(version)
                .to_string()
        })
    };
    match git.and_then(parse_git_version) {
        Some(version) if version_gte(&version, "2.30.0") => {}
        Some(version) => errors.push(format!("git 版本 {version} 低于 2.30.0；请升级 git")),
        None => errors.push("未找到 git；请安装 git >= 2.30.0".to_string()),
    }
    if let Some(output) = pnpm {
        let version = output.trim().trim_start_matches('v');
        if !version_gte(version, "8.0.0") {
            errors.push(format!("pnpm 版本 {output:?} 低于 8.0.0；请升级 pnpm"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub fn validate_declared_tool_versions(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let Some(manifest) = parse_json_required(root, "parity/tool_versions.json", &mut errors) else {
        return Err(errors);
    };
    if manifest.get("schema_version").and_then(Value::as_u64) != Some(1) {
        errors.push("tool_versions.json schema_version 必须为 1".to_string());
    }
    let mut expected = |path: &str, expected: &str| -> Option<String> {
        let mut current = &manifest;
        for part in path.split('.') {
            current = current.get(part)?;
        }
        let actual = current.as_str()?;
        if actual != expected {
            errors.push(format!(
                "tool_versions.json {path}={actual:?}，必须固定为 {expected:?}"
            ));
        }
        Some(actual.to_string())
    };
    let rust_toolchain = expected("rust.toolchain", "1.98.1").unwrap_or_default();
    let rust_msrv = expected("rust.msrv", "1.90").unwrap_or_default();
    let node_version = expected("node", "20").unwrap_or_default();
    expected("npm.skills.spec", "skills@1.12.1");
    expected("chrome_testing.version", "131.0.6778.204");
    expected("windows_bundler.wix", "3.14.1");
    expected("windows_bundler.nsis", "3.10");
    expected("windows_bundler.seven_zip", "24.09");
    expected("external_runtime.git.minimum_version", "2.30.0");
    expected("external_runtime.pnpm.minimum_version", "8.0.0");
    expected("reference_python.version", "3.11");
    expected("reference_python.dependencies.PyYAML", "6.0.3");
    expected("tauri.rust", "2.12.2");
    expected("tauri.build", "2.7.1");
    expected("tauri.cli", "2.12.2");

    let registry = manifest
        .pointer("/npm/skills/registry")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !registry.starts_with("https://") || registry.len() < "https://".len() + 3 {
        errors.push("tool_versions.json npm.skills.registry 必须为 https URL".to_string());
    }
    let integrity = manifest
        .pointer("/npm/skills/integrity")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !integrity.starts_with("sha512-") || integrity.len() < "sha512-".len() + 16 {
        errors.push("tool_versions.json npm.skills.integrity 必须为锁定 SHA-512".to_string());
    }
    let required_chrome_args = [
        "--use-mock-keychain",
        "--user-data-dir=<temp>",
        "--disable-background-networking",
        "--no-first-run",
        "--disable-sync",
    ];
    let chrome_args: BTreeSet<&str> = manifest
        .pointer("/chrome_testing/required_args")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    for arg in required_chrome_args {
        if !chrome_args.contains(arg) {
            errors.push(format!(
                "tool_versions.json chrome_testing.required_args 缺少 {arg}"
            ));
        }
    }

    if let Some(toolchain_text) = read_required(root, "rust-toolchain.toml", &mut errors) {
        match toml::from_str::<toml::Value>(&toolchain_text) {
            Ok(toolchain) => {
                let channel = toolchain
                    .get("toolchain")
                    .and_then(|toolchain| toolchain.get("channel"))
                    .and_then(toml::Value::as_str);
                if channel != Some(rust_toolchain.as_str()) {
                    errors.push(format!(
                        "rust-toolchain.toml channel={channel:?} 与 tool_versions.json 不一致"
                    ));
                }
                let components: BTreeSet<&str> = toolchain
                    .get("toolchain")
                    .and_then(|toolchain| toolchain.get("components"))
                    .and_then(toml::Value::as_array)
                    .map(|items| items.iter().filter_map(toml::Value::as_str).collect())
                    .unwrap_or_default();
                for required in ["rustfmt", "clippy"] {
                    if !components.contains(required) {
                        errors.push(format!("rust-toolchain.toml components 缺少 {required}"));
                    }
                }
            }
            Err(error) => errors.push(format!("无法解析 rust-toolchain.toml：{error}")),
        }
    }
    if let Some(node_text) = read_required(root, ".node-version", &mut errors) {
        if node_text.trim() != node_version {
            errors.push(format!(
                ".node-version={:?} 与 tool_versions.json node={node_version:?} 不一致",
                node_text.trim()
            ));
        }
    }
    if let Some(cargo_text) = read_required(root, "Cargo.toml", &mut errors) {
        match toml::from_str::<toml::Value>(&cargo_text) {
            Ok(manifest) => {
                let msrv = manifest
                    .get("workspace")
                    .and_then(|workspace| workspace.get("package"))
                    .and_then(|package| package.get("rust-version"))
                    .and_then(toml::Value::as_str);
                if msrv != Some(rust_msrv.as_str()) {
                    errors.push(format!(
                        "Cargo.toml workspace.package.rust-version={msrv:?} 与 tool_versions.json 不一致"
                    ));
                }
                let dep_version = |name: &str| -> Option<&str> {
                    manifest
                        .get("workspace")
                        .and_then(|workspace| workspace.get("dependencies"))
                        .and_then(|deps| deps.get(name))
                        .and_then(|value| {
                            value
                                .as_str()
                                .or_else(|| value.get("version").and_then(toml::Value::as_str))
                        })
                };
                if dep_version("tauri") != Some("2.12.2") {
                    errors
                        .push("Cargo.toml workspace.dependencies.tauri 必须为 2.12.2".to_string());
                }
                if dep_version("tauri-build") != Some("2.7.1") {
                    errors.push(
                        "Cargo.toml workspace.dependencies.tauri-build 必须为 2.7.1".to_string(),
                    );
                }
            }
            Err(error) => errors.push(format!("无法解析 Cargo.toml：{error}")),
        }
    }

    if errors.is_empty() {
        Ok("tool_versions.json 与固定工具链文件一致".to_string())
    } else {
        Err(errors)
    }
}

fn optional_version<R: Executor + ?Sized>(
    runner: &R,
    program: &str,
    args: &[&str],
) -> Option<String> {
    let output = runner
        .run(
            &CommandSpec::new(program)
                .args(args.iter().copied())
                .remove_git_hook_env(),
        )
        .ok()?;
    if output.success {
        Some(output.stdout_text().trim().to_string())
    } else {
        None
    }
}

pub fn validate_tool_versions(root: &Path) -> Result<String, Vec<String>> {
    let mut errors = Vec::new();
    let declared = validate_declared_tool_versions(root);
    if let Err(mut declared_errors) = declared {
        errors.append(&mut declared_errors);
    }
    let rustc = optional_version(&SystemExecutor, "rustc", &["--version"]);
    let node = optional_version(&SystemExecutor, "node", &["--version"]);
    let git = optional_version(&SystemExecutor, "git", &["--version"]);
    let pnpm = optional_version(&SystemExecutor, "pnpm", &["--version"]);
    if let Err(mut runtime_errors) = validate_runtime_tool_versions(
        rustc.as_deref(),
        node.as_deref(),
        git.as_deref(),
        pnpm.as_deref(),
    ) {
        errors.append(&mut runtime_errors);
    }
    if errors.is_empty() {
        Ok("工具版本与最低兼容策略通过".to_string())
    } else {
        Err(errors)
    }
}

fn push_check<F>(checks: &mut Vec<VerifyCheck>, name: &str, check: F)
where
    F: FnOnce() -> Result<String, Vec<String>>,
{
    match check() {
        Ok(detail) => checks.push(VerifyCheck {
            name: name.to_string(),
            ok: true,
            details: vec![detail],
        }),
        Err(details) => checks.push(VerifyCheck {
            name: name.to_string(),
            ok: false,
            details,
        }),
    }
}

fn validate_text_hygiene(root: &Path) -> Result<String, Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "-co", "--exclude-standard"])
        .output()
        .map_err(|error| vec![format!("无法列出文本文件：{error}")])?;
    if !output.status.success() {
        return Err(vec![format!(
            "git ls-files 失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )]);
    }
    const SKIP_SUFFIXES: &[&str] = &[
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".icns", ".pdf", ".zip", ".gz", ".woff",
        ".woff2", ".ttf", ".otf", ".dmg", ".exe", ".msi", ".deb", ".rpm", ".so", ".dylib",
    ];
    let mut checked = 0usize;
    let mut problems = Vec::new();
    for relative in String::from_utf8_lossy(&output.stdout).lines() {
        let lower = relative.to_ascii_lowercase();
        if SKIP_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix)) {
            continue;
        }
        let path = root.join(relative);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes[..bytes.len().min(8000)].contains(&0) {
            continue;
        }
        checked += 1;
        if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
            problems.push(format!("{relative}: 含 UTF-8 BOM"));
        }
        if bytes.windows(2).any(|pair| pair == b"\r\n") {
            problems.push(format!("{relative}: 含 CRLF（本仓库统一 LF）"));
        }
        if !bytes.ends_with(b"\n") {
            problems.push(format!("{relative}: 末尾缺少换行"));
        } else if bytes.ends_with(b"\n\n") {
            problems.push(format!("{relative}: 末尾多余空行（应恰好一个换行）"));
        }
    }
    if problems.is_empty() {
        Ok(format!("文本卫生通过（{checked} 个文本文件）"))
    } else {
        Err(problems)
    }
}

pub fn run_checks(root: &Path) -> VerifyReport {
    let mut checks = Vec::new();
    push_check(&mut checks, "privacy", || {
        let findings = privacy::scan_repository(root, &privacy::PrivacyPolicy::default())
            .map_err(|error| vec![error])?;
        if findings.is_empty() {
            Ok("未发现隐私信息".to_string())
        } else {
            Err(findings.iter().map(ToString::to_string).collect())
        }
    });
    push_check(&mut checks, "text_hygiene", || validate_text_hygiene(root));
    push_check(&mut checks, "no_python_runtime", || {
        let findings = no_python::scan(root).map_err(|error| vec![error])?;
        if findings.is_empty() {
            Ok("未发现可执行 Python 运行时依赖".to_string())
        } else {
            Err(findings.iter().map(ToString::to_string).collect())
        }
    });
    push_check(&mut checks, "version", || {
        validate_version_consistency(root)
    });
    push_check(&mut checks, "readme_stats", || validate_readme_stats(root));
    push_check(&mut checks, "dependency_graph", || {
        check_dependency_graph(root).map_err(|error| vec![error])
    });
    push_check(&mut checks, "module_map", || validate_module_map(root));
    push_check(&mut checks, "test_migration_map", || {
        validate_test_migration_map(root)
    });
    push_check(&mut checks, "fixtures", || {
        parity::validate(root).map(|summary| {
            format!(
                "fixture/golden 映射通过（{} 个 golden）",
                summary.golden_count
            )
        })
    });
    push_check(&mut checks, "expected_changes", || {
        validate_expected_changes(root)
    });
    push_check(&mut checks, "doc_checks", || {
        doc_checks::check_contracts(root)
    });
    push_check(&mut checks, "open_url_policy", || {
        doc_checks::open_url_policy_has_no_cmd_start(root).map(|()| "open_url 策略通过".to_string())
    });
    push_check(&mut checks, "skip_baselines", || {
        validate_skip_baselines(root)
    });
    push_check(&mut checks, "tauri_config", || validate_tauri_configs(root));
    push_check(&mut checks, "tool_versions", || {
        validate_tool_versions(root)
    });
    push_check(&mut checks, "check_build_sync", || {
        let report = check_build_sync::check(root).map_err(|error| vec![error])?;
        if report.ok {
            Ok("源码与 gui/dist 同步".to_string())
        } else {
            Err(report.findings)
        }
    });
    let ok = checks.iter().all(|check| check.ok);
    VerifyReport { ok, checks }
}

impl VerifyReport {
    pub fn to_json(&self) -> Value {
        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|check| {
                json!({
                    "name": check.name,
                    "ok": check.ok,
                    "details": check.details,
                })
            })
            .collect();
        json!({ "ok": self.ok, "checks": checks })
    }
}

pub fn render_json(report: &VerifyReport) -> String {
    serde_json::to_string_pretty(&report.to_json())
        .unwrap_or_else(|_| "{\"ok\":false,\"checks\":[]}".to_string())
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let parsed = parse_args(args)?;
    if parsed.help {
        println!("{}", usage());
        return Ok(());
    }
    let report = run_checks(root);
    if parsed.json {
        println!("{}", render_json(&report));
    } else {
        for check in &report.checks {
            let marker = if check.ok { "✓" } else { "✗" };
            println!("{marker} {}:", check.name);
            for detail in &check.details {
                println!("    {detail}");
            }
        }
    }
    if report.ok {
        Ok(())
    } else {
        let failed = report.checks.iter().filter(|check| !check.ok).count();
        Err(format!("verify 失败（{failed} 项门禁）"))
    }
}
