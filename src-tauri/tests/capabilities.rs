use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use serde_json::Value;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_json(relative: &str) -> Value {
    let path = manifest_dir().join(relative);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("cannot parse {}: {error}", path.display()))
}

#[test]
fn production_capability_is_local_only() {
    let config = read_json("tauri.conf.json");
    let capabilities = config["app"]["security"]["capabilities"]
        .as_array()
        .expect("production capabilities array");
    assert_eq!(capabilities, &[Value::String("default".to_string())]);
    let default = read_json("capabilities/default.json");
    assert_eq!(default["local"], Value::Bool(true));
    assert!(default.get("remote").is_none());
    let permissions = default["permissions"]
        .as_array()
        .expect("default permissions");
    let schema = read_json("../parity/tauri_commands.json");
    let expected: BTreeSet<String> = schema["commands"]
        .as_array()
        .expect("schema commands")
        .iter()
        .map(|command| {
            command["permission"]
                .as_str()
                .expect("command permission")
                .to_string()
        })
        .collect();
    let actual: BTreeSet<String> = permissions
        .iter()
        .filter_map(Value::as_str)
        .filter(|permission| permission.starts_with("allow-"))
        .map(str::to_string)
        .collect();
    assert_eq!(actual, expected);
    assert!(
        actual.contains("allow-run-audit"),
        "typed run_audit must be granted"
    );
}

#[test]
fn development_capability_is_separate_and_restricted_to_loopback() {
    let dev = read_json("tauri.dev.conf.json");
    let capabilities = dev["app"]["security"]["capabilities"]
        .as_array()
        .expect("dev capabilities");
    assert!(capabilities.iter().any(|item| item == "default"));
    assert!(capabilities.iter().any(|item| item == "dev-remote"));

    let remote = read_json("capabilities/dev-remote.json");
    assert_eq!(remote["local"], Value::Bool(false));
    let urls = remote["remote"]["urls"]
        .as_array()
        .expect("dev remote urls");
    assert_eq!(urls.len(), 2);
    for url in urls {
        let url = url.as_str().unwrap();
        assert!(
            url == "http://127.0.0.1:*" || url == "http://localhost:*",
            "unexpected dev remote URL {url}"
        );
    }
    let default = read_json("capabilities/default.json");
    assert_eq!(remote["permissions"], default["permissions"]);
}

#[test]
fn tauri_build_hook_uses_supported_object_form() {
    let config = read_json("tauri.conf.json");
    let hook = &config["build"]["beforeBuildCommand"];
    assert_eq!(hook["script"], "cargo xtask build-gui");
    assert_eq!(hook["cwd"], "..");
    assert!(hook.get("wait").is_none());
    assert_eq!(config["bundle"]["useLocalToolsDir"], Value::Bool(true));
}

#[test]
fn production_and_windows_resources_use_flat_binaries_path() {
    let config = read_json("tauri.conf.json");
    assert_eq!(
        config["bundle"]["resources"],
        serde_json::json!(["binaries/skill-mcp-studio-cli"])
    );
    let windows = read_json("tauri.windows.conf.json");
    assert_eq!(
        windows["bundle"]["resources"],
        serde_json::json!({"binaries/skill-mcp-studio-cli.exe": "binaries/skill-mcp-studio-cli.exe"})
    );
    assert_eq!(
        windows["bundle"]["targets"],
        serde_json::json!(["nsis", "msi"])
    );
    let linux = read_json("tauri.linux.conf.json");
    assert_eq!(
        linux["bundle"]["targets"],
        serde_json::json!(["deb", "rpm", "appimage"])
    );
    let depends = linux["bundle"]["linux"]["deb"]["depends"]
        .as_array()
        .expect("linux deb depends");
    assert!(depends
        .iter()
        .any(|item| item.as_str() == Some("libwebkit2gtk-4.1-0")));
}
