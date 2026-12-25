use std::fs;
use std::path::PathBuf;

use sms_config::config_store::{
    default_market_sources, load_config, load_config_for_paths, load_market_sources,
    merge_profiles, read_config, save_market_sources, set_market_source, set_setting_in_text,
    validate_config_text, ConfigStore, MarketSource,
};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn installed_paths(root: &std::path::Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        root.join("home"),
    )
}

#[test]
fn set_setting_preserves_unrelated_bytes_and_comment() {
    let raw = include_str!("../../../fixtures/parity/config/config_comments.yaml");
    let updated = set_setting_in_text(raw, "language", &serde_json::json!("en")).unwrap();
    assert!(updated.contains("language: en  # trailing comment must survive"));
    assert!(updated.contains("custom_anchor: &base"));
    assert!(updated.contains("custom_ref: *base"));
}

#[test]
fn config_store_loads_trunk_and_profile_overlays() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    let overlay = paths.local_overrides_path();
    fs::create_dir_all(overlay.parent().unwrap()).unwrap();
    fs::write(
        &overlay,
        "profiles:\n  custom:\n    url: https://example.invalid/mcp\nactive_profile: custom\nunified_skills_dir: ~/custom-skills\n",
    )
    .unwrap();
    fs::write(
        paths.config_path(),
        format!(
            "schema_version: 1\nunified_skills_dir: ~/.skills\nprofile_sources:\n- {}\n",
            overlay.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let loaded = load_config(&paths.config_path(), paths.user_home()).unwrap();
    let store = ConfigStore::new(paths.clone());
    let loaded_from_store = store.load_config().unwrap();
    assert_eq!(loaded_from_store, loaded);
    assert_eq!(loaded["active_profile"], "custom");
    assert_eq!(loaded["unified_skills_dir"], "~/custom-skills");
    assert_eq!(
        loaded["profiles"]["custom"]["url"],
        "https://example.invalid/mcp"
    );
}

#[test]
fn config_store_load_for_paths_honors_config_and_profile_overrides() {
    let temp = tempdir().unwrap();
    let base = installed_paths(temp.path());
    let custom = temp.path().join("custom-config.yaml");
    fs::write(
        &custom,
        "schema_version: 1\nactive_profile: original\nprofiles:\n  original:\n    url: https://example.invalid/original\n  selected:\n    url: https://example.invalid/selected\n",
    )
    .unwrap();
    let overridden = base
        .with_config_override(Some(custom.clone()))
        .with_profile_override(Some("selected".to_string()));
    let store = ConfigStore::new(overridden);
    assert_eq!(store.config_path(), custom);
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded["active_profile"], "selected");
    assert_eq!(
        loaded["profiles"]["selected"]["url"],
        "https://example.invalid/selected"
    );
}

#[test]
fn missing_config_setting_keeps_local_overrides_and_defaults() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.local_overrides_path().parent().unwrap()).unwrap();
    let custom = temp.path().join("custom-skills");
    fs::write(
        paths.local_overrides_path(),
        format!(
            "unified_skills_dir: {}\n",
            serde_json::to_string(&custom.to_string_lossy().into_owned()).unwrap()
        ),
    )
    .unwrap();
    assert!(!paths.config_path().exists());

    let store = ConfigStore::new(paths.clone());
    store
        .set_setting("language", &serde_json::json!("en"), false)
        .unwrap();

    let raw = fs::read_to_string(paths.config_path()).unwrap();
    assert!(raw.contains("profile_sources"));
    assert!(raw.contains("local_overrides.yaml"));
    assert!(raw.contains("unified_skills_dir: ~/.skills"));
    let loaded = store.load_config().unwrap();
    assert_eq!(
        loaded["unified_skills_dir"],
        serde_json::Value::String(custom.to_string_lossy().into_owned())
    );
    assert_eq!(loaded["settings"]["language"], "en");
}

#[test]
fn missing_config_read_applies_local_overrides_without_creating_config() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.local_overrides_path().parent().unwrap()).unwrap();
    let custom = temp.path().join("custom-skills");
    fs::write(
        paths.local_overrides_path(),
        format!(
            "unified_skills_dir: {}\n",
            serde_json::to_string(&custom.to_string_lossy().into_owned()).unwrap()
        ),
    )
    .unwrap();

    let loaded = load_config_for_paths(&paths).unwrap();

    assert_eq!(
        loaded["unified_skills_dir"],
        serde_json::Value::String(custom.to_string_lossy().into_owned())
    );
    assert!(!paths.config_path().exists());
}

#[test]
fn set_setting_dry_run_does_not_write() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(paths.config_path(), "settings:\n  language: zh\n").unwrap();
    let store = ConfigStore::new(paths.clone());
    let receipt = store
        .set_setting("language", &serde_json::json!("en"), true)
        .unwrap();
    assert!(receipt.dry_run);
    assert_eq!(
        fs::read_to_string(paths.config_path()).unwrap(),
        "settings:\n  language: zh\n"
    );
    let receipt = store
        .set_setting("language", &serde_json::json!("en"), false)
        .unwrap();
    assert!(receipt.backup.is_some());
    assert!(fs::read_to_string(paths.config_path())
        .unwrap()
        .contains("language: en"));
}

#[test]
fn validate_config_text_accepts_supported_formats_and_rejects_bad_input() {
    assert!(validate_config_text("json", "{\"a\":1}").is_ok());
    assert!(validate_config_text("jsonc", "{ // x\n \"a\": 1\n}").is_ok());
    assert!(validate_config_text("toml", "a = 1\n").is_ok());
    assert!(validate_config_text("yaml", "a: 1\n").is_ok());
    assert!(validate_config_text("json", "{").is_err());
    assert!(validate_config_text("xml", "<x/>").is_err());
}

#[test]
fn merge_profiles_soft_deletes_and_sorts_disabled_tools() {
    let trunk = serde_json::json!({
        "profiles": {"a": {"url": "one"}, "b": {"url": "two"}},
        "disabled_tools": ["Zed"]
    });
    let overlay = serde_json::json!({
        "profiles": {"a": null, "c": {"url": "three"}},
        "disabled_tools": ["alpha", "zed"]
    });
    let merged = merge_profiles(&trunk, &[overlay]).unwrap();
    assert!(merged["profiles"].get("a").is_none());
    assert_eq!(merged["profiles"]["c"]["url"], "three");
    assert_eq!(
        merged["disabled_tools"],
        serde_json::json!(["alpha", "zed"])
    );
}

#[test]
fn market_sources_default_and_round_trip() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let (sources, fallback, invalid) = load_market_sources(&paths).unwrap();
    assert!(fallback);
    assert!(invalid.is_empty());
    assert_eq!(sources, default_market_sources());

    let (action, _) = set_market_source(
        &paths,
        MarketSource {
            id: "team".to_string(),
            label: "Team".to_string(),
            kind: "github-repo".to_string(),
            url: Some("https://example.invalid/repo".to_string()),
            enabled: true,
        },
        false,
    )
    .unwrap();
    assert_eq!(action, "added");
    let (loaded, _, invalid) = load_market_sources(&paths).unwrap();
    assert!(invalid.is_empty());
    assert!(loaded.iter().any(|source| source.id == "team"));
    let _ = save_market_sources(&paths, &loaded, true).unwrap();
}

#[test]
fn read_config_rejects_non_mapping_root() {
    let temp = tempdir().unwrap();
    let path: PathBuf = temp.path().join("config.yaml");
    fs::write(&path, "- a\n- b\n").unwrap();
    assert!(read_config(&path).is_err());
}
