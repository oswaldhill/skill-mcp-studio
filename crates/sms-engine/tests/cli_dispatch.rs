use sms_engine::cli::dispatch::run_args_with_services;
use sms_engine::cli::{run_args, EXIT_ERROR, EXIT_OK};
use sms_engine::services::AppServices;
use sms_foundation::test_env::{scoped_tempdir, TestEnvironment};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn version_and_help_have_no_side_effects() {
    let dir = scoped_tempdir().unwrap();
    let before = std::fs::read_dir(dir.path()).unwrap().count();

    let version = run_args(&strings(&["--version"]));
    assert_eq!(version.code, EXIT_OK);
    let value: serde_json::Value = serde_json::from_str(&version.stdout).unwrap();
    for key in ["version", "semver_ok", "build", "build_number", "full"] {
        assert!(value.get(key).is_some(), "missing {key}");
    }
    assert!(version.stderr.is_empty());

    let help = run_args(&strings(&["--help"]));
    assert_eq!(help.code, EXIT_OK);
    assert!(help.stdout.contains("--skill-cleanup-preview"));
    assert!(help.stdout.contains("--management"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), before);
}

#[test]
fn parse_errors_exit_two_and_do_not_pretend_success() {
    let missing = run_args(&strings(&["--keep"]));
    assert_eq!(missing.code, EXIT_ERROR);
    assert!(!missing.stderr.is_empty());
    let unknown = run_args(&strings(&["--not-a-real-flag"]));
    assert_eq!(unknown.code, EXIT_ERROR);
}

#[test]
fn explicit_action_beats_generic_format() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();

    let action = run_args_with_services(
        &strings(&["--list-endpoints", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(action.code, EXIT_OK, "{}", action.stderr);
    let action_json: serde_json::Value = serde_json::from_str(&action.stdout).unwrap();
    assert!(action_json.get("endpoints").is_some());
    assert!(action_json.get("schema_version").is_none());

    let management = run_args_with_services(
        &strings(&["--management", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(management.code, EXIT_OK, "{}", management.stderr);
    let management_json: serde_json::Value = serde_json::from_str(&management.stdout).unwrap();
    assert!(management_json.get("schema_version").is_some());
    assert!(management_json.get("agents").is_some());

    let generic = run_args_with_services(&strings(&["--format", "json"]), services);
    assert_eq!(generic.code, EXIT_OK, "{}", generic.stderr);
    let generic_json: serde_json::Value = serde_json::from_str(&generic.stdout).unwrap();
    assert!(generic_json.get("schema_version").is_some());
}
