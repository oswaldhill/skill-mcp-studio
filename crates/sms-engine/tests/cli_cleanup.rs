use std::fs;
use std::path::Path;

use sms_engine::cli::dispatch::run_args_with_services;
use sms_engine::cli::EXIT_ERROR;
use sms_engine::services::AppServices;
use sms_foundation::test_env::TestEnvironment;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

const CURSOR_TOOLS_YAML: &str = "tools:
  - name: Cursor
    type: AI IDE
    skills_paths:
      - \"~/.cursor/skills\"
    config_path: \"~/.cursor/mcp.json\"
    format: json
    fix_supported: true
";

fn create_dir_link(target: &Path, link: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

fn write_cleanup_fixture(env: &TestEnvironment) {
    let unified = env.home_dir().join(".skills-manager").join("skills");
    let config = env.paths.config_path();
    if let Some(parent) = config.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let unified_json = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &config,
        format!("schema_version: 1\nunified_skills_dir: {unified_json}\n{CURSOR_TOOLS_YAML}"),
    )
    .unwrap();
    let skill = unified.join("demo");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo\ndescription: synthetic unused skill\n---\n\n# demo\n",
    )
    .unwrap();
    create_dir_link(
        &skill,
        &env.home_dir().join(".cursor").join("skills").join("demo"),
    );
    let sessions = env
        .home_dir()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("20");
    fs::create_dir_all(&sessions).unwrap();
    let record = serde_json::json!({
        "timestamp": "2026-12-20T00:00:00Z",
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "read_file",
            "arguments": "{\"path\":\"skills/other-skill/SKILL.md\"}"
        }
    });
    fs::write(
        sessions.join("session-a.jsonl"),
        format!("{}\n", serde_json::to_string(&record).unwrap()),
    )
    .unwrap();
}

#[test]
fn cleanup_preview_snooze_and_dry_run_apply_use_real_state() {
    let env = TestEnvironment::new().unwrap();
    write_cleanup_fixture(&env);
    let services = AppServices::from_test_environment(&env).unwrap();

    let preview = run_args_with_services(
        &strings(&["--skill-cleanup-preview", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(preview.code, 0, "{}", preview.stderr);
    let preview_json: serde_json::Value = serde_json::from_str(&preview.stdout).unwrap();
    assert_eq!(preview_json["kind"], "skill-cleanup-preview");
    assert_eq!(preview_json["snoozed"], false);
    assert!(preview_json["preview_revision"].as_str().is_some());
    assert!(!env.paths.cleanup_state_path().exists());

    let dry_snooze = run_args_with_services(
        &strings(&[
            "--skill-cleanup-snooze",
            "dismiss",
            "--dry-run",
            "--format",
            "json",
        ]),
        services.clone(),
    );
    assert_eq!(dry_snooze.code, 0, "{}", dry_snooze.stderr);
    let dry_json: serde_json::Value = serde_json::from_str(&dry_snooze.stdout).unwrap();
    assert_eq!(dry_json["status"], "dry-run");
    assert!(!env.paths.cleanup_state_path().exists());

    let dismiss = run_args_with_services(
        &strings(&["--skill-cleanup-snooze", "dismiss", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(dismiss.code, 0, "{}", dismiss.stderr);
    let dismissed: serde_json::Value = serde_json::from_str(&dismiss.stdout).unwrap();
    assert_eq!(dismissed["state"]["dismissed"], true);
    assert!(env.paths.cleanup_state_path().is_file());

    let preview_after = run_args_with_services(
        &strings(&["--skill-cleanup-preview", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(preview_after.code, 0, "{}", preview_after.stderr);
    let preview_after_json: serde_json::Value =
        serde_json::from_str(&preview_after.stdout).unwrap();
    assert_eq!(preview_after_json["snoozed"], true);
    assert_ne!(
        preview_after_json["preview_revision"],
        preview_json["preview_revision"]
    );

    let dry_apply = run_args_with_services(
        &strings(&[
            "--skill-cleanup-apply",
            "--cleanup-skills",
            "demo",
            "--dry-run",
            "--format",
            "json",
        ]),
        services.clone(),
    );
    assert_eq!(dry_apply.code, 0, "{}", dry_apply.stderr);
    let apply_json: serde_json::Value = serde_json::from_str(&dry_apply.stdout).unwrap();
    assert_eq!(apply_json["dry_run"], true);
    assert_eq!(
        apply_json["state_changed_since_preview"],
        serde_json::Value::Null
    );

    let restore = run_args_with_services(
        &strings(&["--skill-cleanup-snooze", "restore", "--format", "json"]),
        services,
    );
    assert_eq!(restore.code, 0, "{}", restore.stderr);
    let restored: serde_json::Value = serde_json::from_str(&restore.stdout).unwrap();
    assert_eq!(restored["state"]["dismissed"], false);
}

#[test]
fn cleanup_flag_conflicts_and_invalid_filters_fail_before_writing() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    for args in [
        strings(&["--cleanup-filter", "1"]),
        strings(&["--skill-cleanup-preview", "--skill-cleanup-apply"]),
        strings(&["--cleanup-skills", "demo"]),
    ] {
        let outcome = run_args_with_services(&args, services.clone());
        assert_eq!(outcome.code, EXIT_ERROR, "{args:?}");
        assert!(!outcome.stderr.is_empty());
    }
    assert!(!env.paths.cleanup_state_path().exists());
    assert!(!env.paths.config_path().exists());
}
