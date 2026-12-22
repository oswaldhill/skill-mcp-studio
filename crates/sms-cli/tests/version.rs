use std::process::Command;

fn copy_binary(binary: &str, dir: &std::path::Path) -> std::path::PathBuf {
    let source = std::path::Path::new(binary);
    let target = dir.join(source.file_name().unwrap());
    std::fs::copy(source, &target).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&target).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&target, permissions).unwrap();
    }
    target
}

#[test]
fn outside_repo_prints_compiled_version() {
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../../../version.json")).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let binary = copy_binary(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"), temp.path());
    let output = Command::new(&binary)
        .arg("--version")
        .current_dir(temp.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["version"], expected["version"]);
    assert_eq!(value["build"], expected["build"]);
    assert_eq!(value["build_number"], expected["build"]);
    assert_eq!(value["semver_ok"], true);
    assert_eq!(
        value["full"],
        format!(
            "v{} (build {})",
            expected["version"].as_str().unwrap(),
            expected["build"].as_u64().unwrap()
        )
    );
}

#[test]
fn scan_alias_uses_the_same_version_source() {
    let output = Command::new(env!("CARGO_BIN_EXE_scan"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let direct = Command::new(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"))
        .arg("--version")
        .output()
        .unwrap();
    let direct_value: serde_json::Value = serde_json::from_slice(&direct.stdout).unwrap();
    assert_eq!(value, direct_value);
}
