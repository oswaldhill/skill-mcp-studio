use serde_json::Value;
use skill_mcp_studio_lib::compat::{
    run_legacy_cli_in_process, validate_legacy_cli_args, RunCliBoundary,
};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn run_cli_returns_the_legacy_envelope_in_process() {
    let raw =
        run_legacy_cli_in_process(&strings(&["--version"]), RunCliBoundary::Transitional).unwrap();
    let envelope: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(envelope["code"], 0);
    assert_eq!(envelope["cancelled"], false);
    let stdout: Value = serde_json::from_str(envelope["stdout"].as_str().unwrap()).unwrap();
    assert!(stdout["version"].is_string());
    assert!(stdout["semver_ok"].is_boolean());
    assert!(stdout["build"].is_number());
    assert!(stdout["build_number"].is_number());
    assert!(stdout["full"].is_string());
}

#[test]
fn transitional_mode_preserves_legacy_path_arguments_until_ui_migration() {
    let args = strings(&[
        "--export-config",
        "/tmp/skill-mcp-studio-export.json",
        "--dry-run",
    ]);
    // The boundary validation itself must accept the transitional form; the
    // engine may later return a domain error if the export is not valid.
    validate_legacy_cli_args(&args, RunCliBoundary::Transitional).unwrap();
}

#[test]
fn final_strict_mode_rejects_path_url_and_credential_legacy_flags() {
    for args in [
        strings(&["--export-config", "/tmp/out.json"]),
        strings(&["--import-config", "/tmp/in.json"]),
        strings(&["--rules-file", "/tmp/rules.md", "--write-rules", "codex"]),
        strings(&[
            "--add-client",
            "demo",
            "--client-config-path",
            "/tmp/config.json",
        ]),
        strings(&["--set-webdav-url", "https://user:password@example.com"]),
        strings(&["--unknown-flag"]),
    ] {
        let error = run_legacy_cli_in_process(&args, RunCliBoundary::Strict).unwrap_err();
        assert!(error.contains("run_cli"), "{args:?}: {error}");
    }
}

#[test]
fn transition_mode_still_blocks_config_and_sidecar_redirection() {
    for args in [
        strings(&["--config", "/tmp/evil.yaml"]),
        strings(&["--progress-file", "/tmp/progress.json"]),
        strings(&["--ai-stream-file", "/tmp/ai.ndjson"]),
        strings(&["--dsh-home", "/tmp/dsh"]),
        strings(&["--git-source-target", "/tmp/repo"]),
    ] {
        let error = run_legacy_cli_in_process(&args, RunCliBoundary::Transitional).unwrap_err();
        assert!(error.contains("安全边界"), "{args:?}: {error}");
    }
}
