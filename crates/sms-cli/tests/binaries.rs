use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[test]
fn only_two_explicit_cli_binaries_are_defined() {
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.contains("autobins = false"));
    assert!(manifest.contains("name = \"skill-mcp-studio-cli\""));
    assert!(manifest.contains("name = \"scan\""));
    assert_eq!(manifest.matches("[[bin]]").count(), 2);
    assert!(!manifest.contains("name = \"skill-mcp-studio\"\n"));
}

#[test]
fn both_binaries_discover_help_without_side_effects() {
    for binary in [
        env!("CARGO_BIN_EXE_skill-mcp-studio-cli"),
        env!("CARGO_BIN_EXE_scan"),
    ] {
        let output = std::process::Command::new(binary)
            .arg("--help")
            .output()
            .unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("--management"));
        assert!(text.contains("--skill-cleanup-preview"));
    }
}

fn diagnose_json(binary: &Path, home: &Path) -> serde_json::Value {
    let output: Output = Command::new(binary)
        .args(["--diagnose", "--format", "json"])
        .current_dir(home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("LOCALAPPDATA", home.join("AppData").join("Local"))
        .env_remove("SMS_DEV")
        .env_remove("SKILL_MCP_STUDIO_HOME")
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "diagnose did not emit JSON: {error}; status={}; stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn locale_check(report: &serde_json::Value) -> &serde_json::Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "res.locale")
        .unwrap()
}

fn zh_locale_key_count() -> usize {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("locale")
        .join("zh.json");
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    value.as_object().unwrap().len()
}

fn copy_executable(source: &Path, destination: &Path) {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::copy(source, destination).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn standalone_cli_diagnose_uses_the_embedded_locale_without_bundle_files() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let source = Path::new(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"));
    let binary = temp
        .path()
        .join("standalone")
        .join(source.file_name().unwrap());
    copy_executable(source, &binary);
    let report = diagnose_json(&binary, &home);
    let locale = locale_check(&report);
    assert_eq!(locale["level"], "ok", "{locale}");
    let detail = locale["detail"].as_str().unwrap();
    assert!(
        detail.contains(&zh_locale_key_count().to_string()),
        "{detail}"
    );
    assert!(
        detail.contains("embedded") || detail.contains("内嵌"),
        "{detail}"
    );
}

#[test]
fn bundled_cli_diagnose_reads_locale_from_its_resource_dir() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let bundle = temp.path().join("Skill MCP Studio");
    let source = Path::new(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"));
    let binary = bundle.join("binaries").join(source.file_name().unwrap());
    copy_executable(source, &binary);
    let locale_dir = bundle.join("locale");
    fs::create_dir_all(&locale_dir).unwrap();
    let source_locale = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("locale")
        .join("zh.json");
    fs::copy(source_locale, locale_dir.join("zh.json")).unwrap();

    let report = diagnose_json(&binary, &home);
    let locale = locale_check(&report);
    assert_eq!(locale["level"], "ok", "{locale}");
    let detail = locale["detail"].as_str().unwrap();
    assert!(
        detail.contains(&zh_locale_key_count().to_string()),
        "{detail}"
    );
    assert!(detail.contains("zh.json"), "{detail}");
    assert!(
        !detail.contains("embedded") && !detail.contains("内嵌"),
        "{detail}"
    );
}
