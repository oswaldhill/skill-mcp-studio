use std::fs;

use serde_json::json;
use sms_dsh::{
    format_dsh_plugins_report, redact_sensitive_text, redact_with_known_secrets, scan_profiles,
    validate_dsh_package_name, DshPaths,
};
use sms_foundation::TestEnvironment;

const SYNTHETIC_SECRET: &str = "TEST_SYNTHETIC_API_VALUE_12345";
const SYNTHETIC_URL: &str = "https://synthetic.invalid/v1";

fn setup_with_patch() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    let dsh_home = env.root_path().join("dsh-home");
    let profile = dsh_home.join("profiles").join("desktop");
    fs::create_dir_all(&profile).expect("profile directory");
    let manifest = json!({
        "name": "profile-desktop",
        "dependencies": {"example-plugin": "^0.1.0"},
        "dsh": {"profile": {"bundles": ["example-plugin"]}},
    });
    fs::write(
        profile.join("package.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest"),
    )
    .expect("write manifest");
    fs::write(
        profile.join("cordis.patch.yml"),
        format!(
            "- id: example\n  config:\n    apiKey: {SYNTHETIC_SECRET}\n    baseURL: {SYNTHETIC_URL}\n"
        ),
    )
    .expect("write patch");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

#[test]
fn scan_output_has_no_secret() {
    let (env, paths) = setup_with_patch();
    let report = scan_profiles(paths.profiles_dir());
    let serialized = serde_json::to_string(&report).expect("serialize");
    assert!(!serialized.contains(SYNTHETIC_SECRET));
    assert!(!serialized.contains(SYNTHETIC_URL));
    assert!(report.secrets_redacted);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn text_output_has_no_secret() {
    let (env, paths) = setup_with_patch();
    let report = scan_profiles(paths.profiles_dir());
    let text = format_dsh_plugins_report(&report);
    assert!(!text.contains(SYNTHETIC_SECRET));
    assert!(!text.contains(SYNTHETIC_URL));
    assert!(text.contains("REDACTED"));
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn redacts_sensitive_lines_urls_and_tokens() {
    let input = format!(
        "apiKey: {SYNTHETIC_SECRET}\nurl: https://user:NeverUseThisCredential@example.invalid/path?token=QUERY_SECRET_1\nsk-synthetic12345\n"
    );
    let output = redact_sensitive_text(&input);
    assert!(!output.contains(SYNTHETIC_SECRET));
    assert!(!output.contains("QUERY_SECRET_1"));
    assert!(!output.contains("NeverUseThisCredential"));
    assert!(!output.contains("sk-synthetic12345"));
    assert!(output.contains("[REDACTED]"));
}

#[test]
fn known_secret_values_are_masked() {
    let input = format!("failure detail includes {SYNTHETIC_SECRET}");
    let output = redact_with_known_secrets(&input, &[SYNTHETIC_SECRET]);
    assert!(!output.contains(SYNTHETIC_SECRET));
    assert!(output.contains("[REDACTED]"));
}

#[test]
fn invalid_package_error_does_not_echo_secret_like_input() {
    let input = format!("bad;{SYNTHETIC_SECRET}");
    let error = validate_dsh_package_name(&input).expect_err("invalid package name");
    assert!(!error.message.contains(SYNTHETIC_SECRET));
    assert!(!error.to_string().contains(SYNTHETIC_SECRET));
}

#[test]
fn patch_config_keys_never_appear_in_scan_json() {
    let (env, paths) = setup_with_patch();
    let serialized =
        serde_json::to_string(&scan_profiles(paths.profiles_dir())).expect("serialize");
    assert!(!serialized.contains("apiKey"));
    assert!(!serialized.contains("baseURL"));
    // Plugin names are allowed, only config values/keys must never be emitted.
    assert!(serialized.contains("example-plugin"));
    env.assert_unchanged().expect("read-only scan");
}
