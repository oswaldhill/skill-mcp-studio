use std::process::Command;

#[test]
fn errors_go_to_stderr_and_exit_two() {
    let output = Command::new(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"))
        .arg("--does-not-exist")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!output.stderr.is_empty());
}

#[test]
fn version_json_has_no_stderr() {
    let output = Command::new(env!("CARGO_BIN_EXE_skill-mcp-studio-cli"))
        .args(["--version", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["full"].as_str().unwrap().contains("build"));
}
