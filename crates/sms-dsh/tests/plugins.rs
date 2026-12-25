use std::fs;
use std::path::Path;

use serde_json::json;
use sms_dsh::{
    contains_sensitive_content, scan_profile, scan_profiles, scan_with_filter, DshPaths,
    PluginKind, PluginState,
};
use sms_foundation::TestEnvironment;

fn setup() -> (TestEnvironment, DshPaths) {
    let env = TestEnvironment::new().expect("test environment");
    env.assert_isolated().expect("isolated environment");
    let dsh_home = env.root_path().join("dsh-home");
    fs::create_dir_all(dsh_home.join("profiles")).expect("profiles directory");
    let paths = DshPaths::with_dsh_home(&env.paths, &dsh_home);
    (env, paths)
}

fn write_profile(
    paths: &DshPaths,
    name: &str,
    deps: &[(&str, &str)],
    bundles: &[&str],
    patch: Option<&str>,
    installed: &[(&str, &str)],
) {
    let profile = paths.profiles_dir().join(name);
    fs::create_dir_all(&profile).expect("profile directory");
    let dependencies = deps
        .iter()
        .map(|(key, value)| ((*key).to_string(), json!(value)))
        .collect::<serde_json::Map<String, serde_json::Value>>();
    let manifest = json!({
        "name": format!("profile-{name}"),
        "dependencies": dependencies,
        "dsh": {"profile": {"bundles": bundles}},
    });
    fs::write(
        profile.join("package.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write package.json");
    if let Some(patch) = patch {
        fs::write(profile.join("cordis.patch.yml"), patch).expect("write patch");
    }
    for (plugin, version) in installed {
        write_file(
            &profile
                .join("node_modules")
                .join(plugin)
                .join("package.json"),
            &serde_json::to_string_pretty(&json!({"name": plugin, "version": version}))
                .expect("installed json"),
        );
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent directory");
    }
    fs::write(path, content).expect("write file");
}

#[test]
fn three_states_are_distinguished() {
    let (env, paths) = setup();
    let local_plugin = paths.dsh_home().join("local-plugin");
    write_file(
        &local_plugin.join("package.json"),
        r#"{"name":"plug-local","version":"9.9.9"}"#,
    );
    write_profile(
        &paths,
        "desktop",
        &[
            ("@deepseek-ai/dsh-base", "^1.0.0"),
            ("plug-enabled", "^1.2.0"),
            ("plug-installed", "^0.1.0"),
            ("plug-broken", "link:../../missing-plugin"),
            ("plug-local", "link:../../local-plugin"),
        ],
        &[
            "@deepseek-ai/dsh-base",
            "plug-enabled",
            "plug-broken",
            "plug-local",
        ],
        Some("[]\n"),
        &[
            ("plug-enabled", "1.2.3"),
            ("plug-installed", "0.1.0"),
            ("plug-local", "9.9.9"),
        ],
    );

    let report = scan_profiles(paths.profiles_dir());
    let profile = &report.profiles[0];
    let by_name = profile
        .plugins
        .iter()
        .map(|plugin| (plugin.name.as_str(), plugin))
        .collect::<std::collections::BTreeMap<_, _>>();

    assert_eq!(by_name["@deepseek-ai/dsh-base"].kind, "builtin");
    assert_eq!(by_name["@deepseek-ai/dsh-base"].state, "enabled");
    assert_eq!(by_name["plug-enabled"].state, "enabled");
    assert_eq!(by_name["plug-enabled"].version.as_deref(), Some("1.2.3"));
    assert_eq!(by_name["plug-installed"].state, "installed");
    assert_eq!(by_name["plug-broken"].state, "broken");
    assert_eq!(by_name["plug-local"].kind, "local");
    assert_eq!(by_name["plug-local"].state, "enabled");
    assert!(report.secrets_redacted);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn builtin_scope_detected() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "web",
        &[("@deepseek-ai/dsh-web-app", "^2.0.0")],
        &["@deepseek-ai/dsh-web-app"],
        None,
        &[],
    );
    let report = scan_profiles(paths.profiles_dir());
    let plugin = &report.profiles[0].plugins[0];
    assert_eq!(plugin.kind, PluginKind::Builtin.as_str());
    assert_eq!(plugin.state, PluginState::Enabled.as_str());
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn link_target_gone_is_broken_even_if_installed() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "desktop",
        &[("plug-local", "link:../../gone-dir")],
        &["plug-local"],
        Some("[]\n"),
        &[("plug-local", "1.0.0")],
    );
    let report = scan_profiles(paths.profiles_dir());
    let plugin = &report.profiles[0].plugins[0];
    assert_eq!(plugin.version.as_deref(), Some("1.0.0"));
    assert_eq!(plugin.state, "broken");
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn summary_counts_are_separate_not_merged() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "p1",
        &[("alpha", "^1"), ("beta", "^2")],
        &["alpha"],
        None,
        &[("alpha", "1.0.0"), ("beta", "1.0.0")],
    );
    let report = scan_profiles(paths.profiles_dir());
    assert_eq!(report.summary.plugins, 2);
    assert_eq!(report.summary.enabled, 1);
    assert_eq!(report.summary.installed_only, 1);
    assert_eq!(report.summary.broken, 0);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn node_modules_is_not_a_profile() {
    let (env, paths) = setup();
    fs::create_dir_all(paths.profiles_dir().join("node_modules").join("x"))
        .expect("node_modules tree");
    write_profile(&paths, "desktop", &[], &[], None, &[]);
    let report = scan_profiles(paths.profiles_dir());
    assert_eq!(report.profiles.len(), 1);
    assert_eq!(report.profiles[0].name, "desktop");
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn patch_stats_reports_declared_secrets() {
    let (env, paths) = setup();
    write_profile(
        &paths,
        "secret",
        &[],
        &[],
        Some("- id: example\n  config:\n    apiKey: synthetic-token\n"),
        &[],
    );
    write_profile(&paths, "plain", &[], &[], None, &[]);
    let report = scan_profiles(paths.profiles_dir());
    let secret = report
        .profiles
        .iter()
        .find(|profile| profile.name == "secret")
        .expect("secret profile");
    let plain = report
        .profiles
        .iter()
        .find(|profile| profile.name == "plain")
        .expect("plain profile");
    let secret_json = serde_json::to_value(&secret.patch).expect("secret patch json");
    assert_eq!(secret_json["has_secrets"], json!(true));
    assert_eq!(secret_json["redacted"], json!(true));
    let plain_json = serde_json::to_value(&plain.patch).expect("plain patch json");
    assert_eq!(plain_json["has_secrets"], json!(false));
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn patch_stats_distinguishes_empty_plain_and_real_secret_content() {
    let (env, paths) = setup();
    let cases = [
        ("empty", "[]\n", false, 0, 1),
        ("blank", "\n", false, 0, 0),
        (
            "plain",
            "- id: vision\n  config:\n    provider: custom\n",
            false,
            1,
            1,
        ),
        (
            "redacted",
            "- id: vision\n  config:\n    apiKey: \"[REDACTED]\"\n",
            false,
            1,
            1,
        ),
        (
            "secret",
            "- id: vision\n  config:\n    apiKey: value-123\n",
            true,
            1,
            1,
        ),
        (
            "token",
            "- id: vision\n  config:\n    header: tok_synthetic12345\n",
            true,
            1,
            1,
        ),
    ];
    for (name, patch, _, _, _) in cases {
        write_profile(&paths, name, &[], &[], Some(patch), &[]);
    }
    let report = scan_profiles(paths.profiles_dir());
    for (name, _, expected_secrets, expected_entries, expected_layers) in cases {
        let profile = report
            .profiles
            .iter()
            .find(|profile| profile.name == name)
            .expect("profile report");
        assert_eq!(profile.patch.has_secrets, expected_secrets, "{name}");
        assert_eq!(profile.patch.entries, expected_entries, "{name}");
        assert_eq!(profile.patch.layers, expected_layers, "{name}");
        assert!(profile.patch.redacted);
    }
    assert!(!contains_sensitive_content("[]\n"));
    assert!(!contains_sensitive_content("apiKey: \"\"\n"));
    assert!(!contains_sensitive_content(
        "baseURL: https://example.invalid/v1\n"
    ));
    assert!(contains_sensitive_content("apiKey: value-123\n"));
    assert!(contains_sensitive_content(
        "url: https://user:value-123@example.invalid/v1\n"
    ));
    assert!(contains_sensitive_content(
        "url: https://example.invalid/v1?token=unit-test-query-value\n"
    ));
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn missing_profiles_dir_reports_reason() {
    let (env, paths) = setup();
    let missing = paths.dsh_home().join("not-there");
    let report = scan_profiles(&missing);
    assert!(report.profiles.is_empty());
    assert!(report.reason.contains("未找到 DSH profile 目录"));
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn patch_structure_counted() {
    let (env, paths) = setup();
    let patch = "- id: vision\n  config:\n    provider: custom\n---\n- id: some-plugin\n- insert:\n    - id: extra\n";
    write_profile(&paths, "desktop", &[], &[], Some(patch), &[]);
    let report = scan_profiles(paths.profiles_dir());
    let stats = &report.profiles[0].patch;
    assert_eq!(stats.entries, 3);
    assert_eq!(stats.layers, 2);
    assert!(!stats.has_secrets);
    assert!(stats.redacted);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn missing_patch_reported_as_absent() {
    let (env, paths) = setup();
    write_profile(&paths, "desktop", &[], &[], None, &[]);
    let profile = scan_profile(&paths.profiles_dir().join("desktop"));
    assert_eq!(profile.patch.entries, 0);
    assert_eq!(profile.patch.layers, 0);
    assert!(!profile.patch.has_secrets);
    assert!(profile.patch.redacted);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn scan_filter_rejects_traversal_and_selects_profile() {
    let (env, paths) = setup();
    write_profile(&paths, "work", &[], &[], None, &[]);
    let report = scan_with_filter(&paths, Some("work")).expect("filtered scan");
    assert_eq!(report.profiles.len(), 1);
    assert_eq!(report.profiles[0].name, "work");
    let error = scan_with_filter(&paths, Some("../escape")).expect_err("must reject traversal");
    assert_eq!(error.code, sms_contracts::ErrorCode::BlockedPolicy);
    env.assert_unchanged().expect("read-only scan");
}

#[test]
fn dsh_paths_use_dsh_home_override_when_present() {
    let env = TestEnvironment::new().expect("test environment");
    let custom = env.root_path().join("custom-dsh");
    let paths = env
        .paths
        .clone()
        .with_dsh_home_override(Some(custom.clone()));
    let dsh = DshPaths::from_app_paths(&paths);
    assert_eq!(dsh.dsh_home(), custom.as_path());
    assert_eq!(dsh.profiles_dir(), custom.join("profiles"));
    let default = DshPaths::from_app_paths(&env.paths);
    assert_eq!(default.dsh_home(), env.paths.user_home().join(".dsh"));
}
