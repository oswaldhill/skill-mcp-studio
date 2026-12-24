use std::sync::{Arc, Mutex};
use std::{fs, path::PathBuf};

use sms_contracts::{AiConfigPatch, AppError, SetAiConfigRequest, SetAiPermissionsRequest};
use sms_engine::cli::dispatch::{
    run_args_with_services, run_args_with_services_and_interaction, CliInteraction,
};
use sms_engine::cli::{decide_ai_cli, parse_args, run_args, AiCliDecision, EXIT_ERROR};
use sms_engine::services::AppServices;
use sms_foundation::test_env::TestEnvironment;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn set_auth_secret_requires_explicit_token_and_mode() {
    for invalid in [
        strings(&["--set-auth-secret", "endpoint"]),
        strings(&[
            "--set-auth-secret",
            "endpoint",
            "--endpoint-auth-token",
            "v",
        ]),
        strings(&[
            "--set-auth-secret",
            "endpoint",
            "--endpoint-auth-mode",
            "keychain",
        ]),
        strings(&[
            "--set-auth-secret",
            "endpoint",
            "--endpoint-auth-token",
            "v",
            "--endpoint-auth-mode",
            "token",
        ]),
    ] {
        let error = parse_args(&invalid).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let outcome = run_args(&invalid);
        assert_eq!(outcome.code, EXIT_ERROR);
        assert!(!outcome.stderr.is_empty());
    }

    for valid in [
        strings(&[
            "--set-auth-secret",
            "endpoint",
            "--endpoint-auth-token",
            "v",
            "--endpoint-auth-mode",
            "keychain",
        ]),
        strings(&[
            "--set-auth-secret",
            "endpoint",
            "--endpoint-auth-token",
            "v",
            "--endpoint-auth-mode",
            "file",
        ]),
    ] {
        assert!(parse_args(&valid).is_ok(), "expected valid: {valid:?}");
    }
}

#[test]
fn write_rules_requires_exactly_one_source() {
    for invalid in [
        strings(&["--write-rules", "codex"]),
        strings(&[
            "--write-rules",
            "codex",
            "--rules-file",
            "rules.md",
            "--rules-content",
            "inline",
        ]),
    ] {
        let error = parse_args(&invalid).unwrap_err();
        assert_eq!(error.exit_code(), 2);
    }

    assert!(parse_args(&strings(&[
        "--write-rules",
        "codex",
        "--rules-file",
        "rules.md",
    ]))
    .is_ok());
    assert!(parse_args(&strings(&[
        "--write-rules",
        "codex",
        "--rules-content",
        "inline",
    ]))
    .is_ok());
}

#[test]
fn ai_cli_noninteractive_never_prompts() {
    for (stdin, stdout, no_interactive, yes) in [
        (false, true, false, false),
        (true, false, false, false),
        (true, true, true, false),
        (true, true, false, true),
    ] {
        assert_eq!(
            decide_ai_cli(false, stdin, stdout, no_interactive, yes, Some("yes")),
            AiCliDecision::ConsentRequired,
            "stdin={stdin} stdout={stdout} no_interactive={no_interactive} yes={yes}"
        );
    }
    assert_eq!(
        decide_ai_cli(true, false, false, true, true, None),
        AiCliDecision::DryRun
    );
}

#[test]
fn ai_cli_confirmation_same_process_only() {
    assert_eq!(
        decide_ai_cli(false, true, true, false, false, Some("y")),
        AiCliDecision::Confirmed
    );
    assert_eq!(
        decide_ai_cli(false, true, true, false, false, Some("yes")),
        AiCliDecision::Confirmed
    );
    for denied in [None, Some(""), Some("n"), Some("no")] {
        assert_eq!(
            decide_ai_cli(false, true, true, false, false, denied),
            AiCliDecision::Cancelled
        );
    }
    // Confirmation is a one-shot decision: replaying the same text in a later
    // invocation still requires a fresh pending record and a new explicit yes.
    assert_eq!(
        decide_ai_cli(false, true, true, false, false, Some("yes")),
        AiCliDecision::Confirmed
    );
}

#[test]
fn ai_confirm_tool_requires_backend_confirmation() {
    let env = TestEnvironment::new().unwrap();
    let before = std::fs::read_dir(env.root_path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    for extra in [
        strings(&["--ai-confirm-tool", "{\"tool\":\"fix_skill_links\"}"]),
        strings(&[
            "--ai-confirm-tool",
            "{\"tool\":\"fix_skill_links\"}",
            "--yes",
        ]),
        strings(&[
            "--ai-confirm-tool",
            "{\"tool\":\"fix_skill_links\"}",
            "--dry-run",
        ]),
    ] {
        let services = AppServices::from_test_environment(&env).unwrap();
        let outcome = run_args_with_services(&extra, services);
        assert_eq!(outcome.code, EXIT_ERROR, "{extra:?}");
        assert!(
            outcome.stderr.contains("confirmation_id"),
            "legacy --ai-confirm-tool must remain a safe rejection: {}",
            outcome.stderr
        );
    }
    let after = std::fs::read_dir(env.root_path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(after, before);
}

#[derive(Debug)]
struct FakeInteraction {
    stdin_tty: bool,
    stdout_tty: bool,
    answer: Mutex<Option<String>>,
    prompts: Mutex<Vec<String>>,
}

impl FakeInteraction {
    fn new(stdin_tty: bool, stdout_tty: bool, answer: Option<&str>) -> Self {
        Self {
            stdin_tty,
            stdout_tty,
            answer: Mutex::new(answer.map(str::to_string)),
            prompts: Mutex::new(Vec::new()),
        }
    }
}

impl CliInteraction for FakeInteraction {
    fn stdin_is_tty(&self) -> bool {
        self.stdin_tty
    }

    fn stdout_is_tty(&self) -> bool {
        self.stdout_tty
    }

    fn prompt(&self, prompt: &str) -> Result<Option<String>, AppError> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        Ok(self.answer.lock().unwrap().clone())
    }
}

fn configure_ready_ai(services: &AppServices) {
    services
        .set_ai_config(&SetAiConfigRequest {
            dry_run: false,
            patch: AiConfigPatch {
                api_key: Some("synthetic".to_string()),
                base_url: Some("https://api.example.invalid/v1".to_string()),
                enabled: Some(true),
                model: Some("deepseek-chat".to_string()),
            },
        })
        .unwrap();
    services
        .set_ai_permissions(&SetAiPermissionsRequest {
            added_read_roots: Vec::new(),
            allow_local_reads: false,
            allow_modifications: false,
            allow_network_tools: true,
            dry_run: false,
            removed_read_roots: Vec::new(),
        })
        .unwrap();
}

#[test]
fn ai_cli_tty_confirmation_controls_same_process_egress() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ready_ai(&services);

    let dry = run_args_with_services_and_interaction(
        &strings(&["--ai-test", "--dry-run", "--format", "json"]),
        services.clone(),
        Arc::new(FakeInteraction::new(true, true, Some("y"))),
    );
    assert_eq!(dry.code, 0, "{}", dry.stderr);
    assert_eq!(env.http.requests().len(), 0);

    for (args, interaction) in [
        (
            vec!["--ai-test", "--format", "json"],
            FakeInteraction::new(false, true, Some("y")),
        ),
        (
            vec!["--ai-test", "--format", "json", "--no-interactive"],
            FakeInteraction::new(true, true, Some("y")),
        ),
        (
            vec!["--ai-test", "--format", "json", "--yes"],
            FakeInteraction::new(true, true, Some("y")),
        ),
        (
            vec!["--ai-models", "--format", "json"],
            FakeInteraction::new(true, false, Some("y")),
        ),
    ] {
        let outcome = run_args_with_services_and_interaction(
            &strings(&args),
            services.clone(),
            Arc::new(interaction),
        );
        assert_eq!(outcome.code, 2, "{args:?}: {}", outcome.stderr);
        let value: serde_json::Value = serde_json::from_str(&outcome.stdout).unwrap();
        assert_eq!(value["status"], "consent_required", "{args:?}");
        assert_eq!(env.http.requests().len(), 0, "{args:?}");
    }

    let rejected = run_args_with_services_and_interaction(
        &strings(&["--ai-test", "--format", "json"]),
        services.clone(),
        Arc::new(FakeInteraction::new(true, true, Some("no"))),
    );
    assert_eq!(rejected.code, 2);
    let rejected_json: serde_json::Value = serde_json::from_str(&rejected.stdout).unwrap();
    assert_eq!(rejected_json["status"], "cancelled");
    assert_eq!(env.http.requests().len(), 0);

    env.http.push_response(
        200,
        r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}"#,
    );
    let confirmed = FakeInteraction::new(true, true, Some("y"));
    let outcome = run_args_with_services_and_interaction(
        &strings(&["--ai-test", "--format", "json"]),
        services.clone(),
        Arc::new(confirmed),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let confirmed_json: serde_json::Value = serde_json::from_str(&outcome.stdout).unwrap();
    assert_eq!(confirmed_json["status"], "completed");
    assert_eq!(env.http.requests().len(), 1);

    env.http
        .push_response(200, r#"{"data":[{"id":"deepseek-chat"}]}"#);
    let confirmed = FakeInteraction::new(true, true, Some("yes"));
    let outcome = run_args_with_services_and_interaction(
        &strings(&["--ai-models", "--format", "json"]),
        services.clone(),
        Arc::new(confirmed),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let models_json: serde_json::Value = serde_json::from_str(&outcome.stdout).unwrap();
    assert_eq!(models_json["status"], "completed");
    assert_eq!(env.http.requests().len(), 2);
}

#[test]
fn invalid_ai_inventory_json_is_rejected_before_egress() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ready_ai(&services);
    let outcome = run_args_with_services(
        &strings(&[
            "--ai-feedback",
            "synthetic question",
            "--ai-inv-json",
            "{not-json",
            "--format",
            "json",
        ]),
        services,
    );
    assert_eq!(outcome.code, 2);
    assert!(outcome.stderr.contains("ai-inv-json"));
    assert_eq!(env.http.requests().len(), 0);
}

fn write_cli_compat_fixture(env: &TestEnvironment) -> PathBuf {
    let unified = env.home_dir().join(".skills-manager").join("skills");
    let demo = unified.join("demo");
    fs::create_dir_all(&demo).unwrap();
    fs::write(
        demo.join("SKILL.md"),
        "---\nname: demo\ndescription: synthetic\n---\n\n# demo\n",
    )
    .unwrap();
    let cursor_dir = env.home_dir().join(".cursor").join("skills");
    fs::create_dir_all(&cursor_dir).unwrap();
    let link = cursor_dir.join("demo");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&demo, &link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&demo, &link).unwrap();
    let codex_dir = env.home_dir().join(".codex").join("skills");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(env.home_dir().join(".codex").join("config.toml"), b"").unwrap();
    fs::write(env.home_dir().join(".cursor").join("mcp.json"), b"{}").unwrap();
    let discovered = env.home_dir().join(".windsurf").join("skills");
    fs::create_dir_all(&discovered).unwrap();
    let config = env.paths.config_path();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let unified_json = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &config,
        format!(
            "schema_version: 1\nunified_skills_dir: {unified_json}\nauto_discover:\n  enabled: true\n  scan_paths:\n    - \"~/.windsurf/skills\"\ntools:\n  - name: Cursor\n    type: AI IDE\n    config_path: \"~/.cursor/mcp.json\"\n    skills_paths:\n      - \"~/.cursor/skills\"\n  - name: Codex\n    type: AI IDE\n    config_path: \"~/.codex/config.toml\"\n    skills_paths:\n      - \"~/.codex/skills\"\n"
        ),
    )
    .unwrap();
    unified
}

#[test]
fn compatibility_modifier_flags_are_wired() {
    let env = TestEnvironment::new().unwrap();
    write_cli_compat_fixture(&env);
    let services = AppServices::from_test_environment(&env).unwrap();

    let discover = run_args_with_services(
        &strings(&["--discover", "--dry-run", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(discover.code, 0, "{}", discover.stderr);
    let discover_json: serde_json::Value = serde_json::from_str(&discover.stdout).unwrap();
    assert_eq!(discover_json["discovery"]["found"][0]["name"], ".windsurf");
    assert!(!env.paths.discovered_tools_path().exists());

    let analyze = run_args_with_services(
        &strings(&["--analyze", "--format", "json"]),
        services.clone(),
    );
    assert!(
        !analyze.stdout.is_empty(),
        "analyze must render JSON: {}",
        analyze.stderr
    );
    let analyze_json: serde_json::Value = serde_json::from_str(&analyze.stdout).unwrap();
    assert_eq!(analyze_json["analysis"]["distribution"]["total_skills"], 1);

    let strict = run_args_with_services(
        &strings(&[
            "--audit-skill-states",
            "--strict-skill-state",
            "--format",
            "json",
        ]),
        services.clone(),
    );
    let strict_json: serde_json::Value = serde_json::from_str(&strict.stdout).unwrap();
    assert_eq!(
        strict_json["skill_state_audit"]["skill_state_consistent"],
        false
    );

    let export = env.root_path().join("export.json");
    let export_arg = export.to_string_lossy().into_owned();
    let exported = run_args_with_services(
        &strings(&[
            "--export-config",
            &export_arg,
            "--skip-discovered",
            "--format",
            "json",
        ]),
        services,
    );
    assert_eq!(exported.code, 0, "{}", exported.stderr);
    let exported_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(export).unwrap()).unwrap();
    assert!(exported_json.get("discovered_tools").is_none());
}
