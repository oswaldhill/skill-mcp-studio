use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live under workspace root")
        .to_path_buf()
}

fn read_toml(path: &Path) -> toml::Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    toml::from_str(&text).unwrap_or_else(|error| panic!("cannot parse {}: {error}", path.display()))
}

fn package_name(manifest: &toml::Value) -> String {
    manifest["package"]["name"]
        .as_str()
        .expect("package.name must be a string")
        .to_string()
}

fn expand_members(root: &Path, members: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for member in members {
        if let Some(prefix) = member.strip_suffix("/*") {
            let dir = root.join(prefix);
            let mut children: Vec<PathBuf> = fs::read_dir(&dir)
                .unwrap_or_else(|error| panic!("cannot list {}: {error}", dir.display()))
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.join("Cargo.toml").is_file())
                .collect();
            children.sort();
            out.extend(children);
        } else {
            out.push(root.join(member));
        }
    }
    out.sort();
    out.dedup();
    out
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

fn internal_dependencies(
    manifest_path: &Path,
    manifest: &toml::Value,
    workspace_names: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let base = manifest_path.parent().expect("manifest has parent");
    for table in dependency_tables(manifest) {
        for (key, value) in table {
            let Some(spec) = value.as_table() else {
                continue;
            };
            let Some(path_value) = spec.get("path").and_then(toml::Value::as_str) else {
                continue;
            };
            let dependency_path = base.join(path_value);
            let dependency_name = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            let dependency_manifest_path = dependency_path.join("Cargo.toml");
            if dependency_manifest_path.is_file() {
                let dependency_manifest = read_toml(&dependency_manifest_path);
                let actual_name = package_name(&dependency_manifest);
                assert_eq!(
                    actual_name, dependency_name,
                    "renamed dependency {key} points to {actual_name}"
                );
                if workspace_names.contains(&actual_name) {
                    deps.insert(actual_name);
                }
            }
        }
    }
    deps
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

fn parse_version(value: &str) -> (u64, u64) {
    let mut parts = value.split('.');
    let major = parts
        .next()
        .and_then(|part| part.parse().ok())
        .expect("major version");
    let minor = parts
        .next()
        .and_then(|part| part.parse().ok())
        .expect("minor version");
    (major, minor)
}

#[test]
fn workspace_graph_matches_architecture_whitelist() {
    let root = workspace_root();
    let root_manifest = read_toml(&root.join("Cargo.toml"));
    let members: Vec<String> = root_manifest["workspace"]["members"]
        .as_array()
        .expect("workspace.members")
        .iter()
        .map(|value| value.as_str().expect("member string").to_string())
        .collect();
    let member_dirs = expand_members(&root, &members);

    let mut packages: BTreeMap<String, (PathBuf, toml::Value)> = BTreeMap::new();
    for dir in member_dirs {
        let manifest_path = dir.join("Cargo.toml");
        let manifest = read_toml(&manifest_path);
        packages.insert(package_name(&manifest), (manifest_path, manifest));
    }
    let workspace_names: BTreeSet<String> = packages.keys().cloned().collect();
    for required in [
        "sms-contracts",
        "sms-foundation",
        "skill-mcp-studio",
        "xtask",
    ] {
        assert!(
            workspace_names.contains(required),
            "missing member {required}"
        );
    }

    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (name, (manifest_path, manifest)) in &packages {
        let deps = internal_dependencies(manifest_path, manifest, &workspace_names);
        for dep in &deps {
            assert!(
                allowed_internal_edge(name, dep),
                "disallowed internal dependency: {name} -> {dep}"
            );
        }
        graph.insert(name.clone(), deps);
    }

    assert!(graph["sms-contracts"].is_empty());
    assert!(!graph["skill-mcp-studio"].contains("sms-cli"));
    assert!(graph["xtask"].iter().all(|dep| dep == "sms-contracts"));

    fn visit(
        node: &str,
        graph: &BTreeMap<String, BTreeSet<String>>,
        visiting: &mut BTreeSet<String>,
        visited: &mut BTreeSet<String>,
    ) {
        if visited.contains(node) {
            return;
        }
        assert!(
            visiting.insert(node.to_string()),
            "dependency cycle reaches {node}"
        );
        for dep in &graph[node] {
            visit(dep, graph, visiting, visited);
        }
        visiting.remove(node);
        visited.insert(node.to_string());
    }

    let mut visiting = BTreeSet::new();
    let mut visited = BTreeSet::new();
    for name in graph.keys() {
        visit(name, &graph, &mut visiting, &mut visited);
    }
}

#[test]
fn workspace_toolchain_and_dependency_baseline() {
    let root = workspace_root();
    let root_manifest = read_toml(&root.join("Cargo.toml"));
    let version_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(root.join("version.json")).unwrap()).unwrap();
    assert_eq!(
        root_manifest["workspace"]["package"]["version"].as_str(),
        version_json["version"].as_str()
    );
    assert_eq!(
        root_manifest["workspace"]["package"]["edition"].as_str(),
        Some("2021")
    );
    let rust_version = root_manifest["workspace"]["package"]["rust-version"]
        .as_str()
        .expect("workspace rust-version");
    assert!(parse_version(rust_version) >= (1, 90));

    let toolchain = read_toml(&root.join("rust-toolchain.toml"));
    assert_eq!(toolchain["toolchain"]["channel"].as_str(), Some("1.98.1"));
    let components: Vec<&str> = toolchain["toolchain"]["components"]
        .as_array()
        .expect("components")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    assert!(components.contains(&"rustfmt"));
    assert!(components.contains(&"clippy"));

    let cargo_config = read_toml(&root.join(".cargo/config.toml"));
    assert_eq!(
        cargo_config["build"]["target-dir"].as_str(),
        Some("src-tauri/target")
    );
    assert_eq!(
        cargo_config["alias"]["xtask"].as_str(),
        Some("run --quiet --package xtask --")
    );

    assert!(
        root.join("Cargo.lock").is_file(),
        "root Cargo.lock is required"
    );
    assert!(
        !root.join("src-tauri/Cargo.lock").exists(),
        "nested src-tauri/Cargo.lock must be removed"
    );

    let gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(gitignore.lines().any(|line| line.trim() == "/target/"));
    assert!(gitignore
        .lines()
        .any(|line| line.trim() == "src-tauri/target/"));

    let tauri_manifest = read_toml(&root.join("src-tauri/Cargo.toml"));
    for key in ["version", "edition", "rust-version"] {
        assert_eq!(
            tauri_manifest["package"][key]["workspace"].as_bool(),
            Some(true),
            "src-tauri package.{key} must inherit workspace"
        );
    }

    let workspace_deps = root_manifest["workspace"]["dependencies"]
        .as_table()
        .expect("workspace.dependencies");
    for dep in ["async-trait", "nix", "windows-sys"] {
        assert!(
            workspace_deps.contains_key(dep),
            "missing workspace dependency {dep}"
        );
    }

    let tokio_features: Vec<&str> = workspace_deps["tokio"]["features"]
        .as_array()
        .expect("tokio features")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    for feature in [
        "rt-multi-thread",
        "macros",
        "fs",
        "process",
        "sync",
        "time",
        "io-util",
        "signal",
        "net",
    ] {
        assert!(
            tokio_features.contains(&feature),
            "tokio is missing feature {feature}"
        );
    }

    let reqwest_features: Vec<&str> = workspace_deps["reqwest"]["features"]
        .as_array()
        .expect("reqwest features")
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();
    for feature in ["rustls-tls-native-roots", "json", "stream", "system-proxy"] {
        assert!(
            reqwest_features.contains(&feature),
            "reqwest is missing feature {feature}"
        );
    }
}
