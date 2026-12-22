use std::fs;

use skill_mcp_studio_lib::compat::{
    canonical_window_page, diagnose_env_result, navigation_script, open_url_command_for,
    resource_cli_candidates_for, validate_legacy_cli_args, validate_open_url, validate_reveal_path,
    RunCliBoundary,
};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};

#[test]
fn open_url_windows_uses_explorer_without_shell() {
    let command = open_url_command_for("windows", "https://example.com/docs").unwrap();
    assert_eq!(command.program, "explorer.exe");
    assert_eq!(command.args, vec!["https://example.com/docs".to_string()]);
    assert!(!command.program.to_ascii_lowercase().contains("cmd"));
    assert!(!command
        .args
        .iter()
        .any(|arg| arg.to_ascii_lowercase().contains("/c")));
}

#[test]
fn open_url_rejects_non_http_and_injection_inputs() {
    for bad in [
        "",
        "ftp://example.com",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://user:password@example.com/",
        "https://example.com/a&calc",
        "https://example.com/a\ncalc",
        "https://example.com/%PATH%",
    ] {
        assert!(validate_open_url(bad).is_err(), "{bad:?}");
    }
    assert!(validate_open_url("http://127.0.0.1:5173/docs").is_ok());
    assert!(validate_open_url("https://example.com/docs?q=rust").is_ok());
}

#[test]
fn show_main_window_maps_changes_to_data_without_run_snapshot() {
    assert_eq!(
        canonical_window_page(Some("changes")).unwrap(),
        Some("data")
    );
    let script = navigation_script(Some("changes")).unwrap().unwrap();
    assert!(script.contains("switchPage('data')"));
    assert!(!script.contains("runSnapshot"));
    assert!(canonical_window_page(Some("overview")).is_ok());
    assert!(canonical_window_page(Some("data")).is_ok());
    assert!(canonical_window_page(Some("not-a-page")).is_err());
    assert!(canonical_window_page(Some("data');alert(1)//")).is_err());
}

#[test]
fn windows_resource_path_has_no_extra_resources_layer() {
    let root = std::path::Path::new(r"C:\Program Files\Skill MCP Studio");
    let candidates = resource_cli_candidates_for(root, true);
    assert_eq!(
        candidates[0],
        root.join("binaries").join("skill-mcp-studio-cli.exe")
    );
    assert!(candidates
        .iter()
        .all(|path| !path.to_string_lossy().contains("resources\\")));
}

#[test]
fn reveal_path_requires_an_allowed_existing_root() {
    let temp = tempfile::tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let inside_file = allowed.join("item.txt");
    let outside_file = outside.join("item.txt");
    fs::write(&inside_file, "ok").unwrap();
    fs::write(&outside_file, "no").unwrap();

    let resolved = validate_reveal_path(
        inside_file.to_str().unwrap(),
        std::slice::from_ref(&allowed),
    )
    .unwrap();
    assert!(resolved.starts_with(allowed.canonicalize().unwrap()));
    assert!(validate_reveal_path(
        outside_file.to_str().unwrap(),
        std::slice::from_ref(&allowed)
    )
    .is_err());
    assert!(validate_reveal_path("relative/path", &[allowed]).is_err());
}

#[test]
fn transitional_run_cli_still_accepts_legacy_ui_paths_but_blocks_redirection() {
    let legacy = vec![
        "--export-config".to_string(),
        "/tmp/skill-mcp-studio-export.json".to_string(),
        "--dry-run".to_string(),
    ];
    assert!(validate_legacy_cli_args(&legacy, RunCliBoundary::Transitional).is_ok());

    for bad in [
        vec!["--config".to_string(), "evil.yaml".to_string()],
        vec!["--progress-file".to_string(), "p.json".to_string()],
        vec!["--ai-stream-file".to_string(), "ai.ndjson".to_string()],
        vec!["--dsh-home".to_string(), "/tmp/dsh".to_string()],
        vec!["--git-source-target".to_string(), "/tmp/repo".to_string()],
        vec!["--unknown-flag".to_string()],
    ] {
        assert!(
            validate_legacy_cli_args(&bad, RunCliBoundary::Transitional).is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn strict_run_cli_rejects_all_path_url_and_credential_commands() {
    let allowed = vec![
        "--management".to_string(),
        "--format".to_string(),
        "json".to_string(),
    ];
    assert!(validate_legacy_cli_args(&allowed, RunCliBoundary::Strict).is_ok());
    assert!(validate_legacy_cli_args(&["--version".to_string()], RunCliBoundary::Strict).is_ok());
    for bad in [
        vec!["--export-config".to_string(), "/tmp/x.json".to_string()],
        vec!["--import-config".to_string(), "/tmp/x.json".to_string()],
        vec!["--rules-file".to_string(), "/tmp/rules.md".to_string()],
        vec![
            "--add-client".to_string(),
            "x".to_string(),
            "--client-config-path".to_string(),
            "/tmp/c.json".to_string(),
        ],
        vec![
            "--set-webdav-url".to_string(),
            "https://user:pass@example.com".to_string(),
        ],
        vec!["--wat".to_string()],
    ] {
        assert!(
            validate_legacy_cli_args(&bad, RunCliBoundary::Strict).is_err(),
            "{bad:?}"
        );
    }
}

#[test]
fn diagnose_env_is_read_only_and_never_creates_probe_files() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let data = temp.path().join("data");
    let resources = temp.path().join("resources");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(resources.join("binaries")).unwrap();
    let paths = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: if cfg!(windows) {
                PathPlatform::Windows
            } else {
                PathPlatform::MacOsLinux
            },
            repo_root: None,
            resource_dir: Some(resources),
            local_app_data: Some(data.clone()),
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    let before = fs::read_dir(temp.path()).unwrap().count();
    let report = diagnose_env_result(&paths);
    assert_eq!(report["ok"], true);
    assert!(report["checks"].as_array().unwrap().len() >= 2);
    assert!(!paths.data_root().join(".diagnose_probe").exists());
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), before);
}
