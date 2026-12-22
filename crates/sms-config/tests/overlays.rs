use std::fs;

use sms_config::overlays::{
    append_disabled_tool, apply_profile_sources, resolve_profile_sources, set_active_profile,
    set_unified_dir,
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
fn unified_dir_writes_overlay_and_registers_profile_source() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    let trunk =
        "schema_version: 1\n# trunk comment\nunified_skills_dir: ~/.skills\nprofile_sources: []\n";
    fs::write(paths.config_path(), trunk).unwrap();
    let result = set_unified_dir(
        &paths.config_path(),
        "~/custom-skills",
        paths.user_home(),
        &paths.local_overrides_path(),
        false,
    )
    .unwrap();
    assert_eq!(result.status, "ok");
    assert_eq!(result.path, paths.local_overrides_path());
    let overlay = fs::read_to_string(paths.local_overrides_path()).unwrap();
    assert!(overlay.contains("~/custom-skills"));
    let updated_trunk = fs::read_to_string(paths.config_path()).unwrap();
    assert!(updated_trunk.contains("# trunk comment"));
    assert!(updated_trunk.contains("profile_sources"));
    assert!(updated_trunk.contains("local_overrides.yaml"));
}

#[test]
fn unified_dir_dry_run_and_unchanged_are_idempotent() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(paths.config_path(), "unified_skills_dir: ~/.skills\n").unwrap();
    let dry = set_unified_dir(
        &paths.config_path(),
        "~/new",
        paths.user_home(),
        &paths.local_overrides_path(),
        true,
    )
    .unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!paths.local_overrides_path().exists());
    set_unified_dir(
        &paths.config_path(),
        "~/new",
        paths.user_home(),
        &paths.local_overrides_path(),
        false,
    )
    .unwrap();
    let second = set_unified_dir(
        &paths.config_path(),
        "~/new",
        paths.user_home(),
        &paths.local_overrides_path(),
        false,
    )
    .unwrap();
    assert_eq!(second.status, "unchanged");
}

#[test]
fn active_profile_validates_against_trunk_and_overlay_profiles() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(
        paths.config_path(),
        "profiles:\n  generic:\n    url: https://example.invalid/generic\nprofile_sources: []\n",
    )
    .unwrap();
    let result = set_active_profile(
        &paths.config_path(),
        "generic",
        paths.user_home(),
        &paths.local_overrides_path(),
        false,
    )
    .unwrap();
    assert_eq!(result.status, "ok");
    assert!(fs::read_to_string(paths.local_overrides_path())
        .unwrap()
        .contains("active_profile: generic"));
    assert!(set_active_profile(
        &paths.config_path(),
        "missing",
        paths.user_home(),
        &paths.local_overrides_path(),
        false,
    )
    .is_err());
}

#[test]
fn disabled_tool_append_is_normalized_and_idempotent() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(paths.config_path(), "profile_sources: []\n").unwrap();
    let first = append_disabled_tool(
        &paths.config_path(),
        paths.user_home(),
        &paths.local_overrides_path(),
        "Gemini CLI",
        false,
    )
    .unwrap();
    assert_eq!(first.status, "ok");
    let second = append_disabled_tool(
        &paths.config_path(),
        paths.user_home(),
        &paths.local_overrides_path(),
        "gemini-cli",
        false,
    )
    .unwrap();
    assert_eq!(second.status, "unchanged");
}

#[test]
fn relative_profile_sources_resolve_from_config_directory_and_later_wins() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let config_dir = paths.config_path().parent().unwrap().to_path_buf();
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("base.yaml"),
        "profiles:\n  p:\n    url: https://example.invalid/base\n",
    )
    .unwrap();
    fs::write(
        config_dir.join("override.yaml"),
        "profiles:\n  p:\n    url: https://example.invalid/override\n",
    )
    .unwrap();
    fs::write(
        paths.config_path(),
        "profile_sources: [base.yaml, override.yaml]\nprofiles:\n  p:\n    url: https://example.invalid/trunk\n",
    )
    .unwrap();
    let mut config = serde_json::json!({
        "profile_sources": ["base.yaml", "override.yaml"],
        "profiles": {"p": {"url": "https://example.invalid/trunk"}}
    });
    let sources =
        resolve_profile_sources(&paths.config_path(), &config, paths.user_home()).unwrap();
    assert_eq!(sources.len(), 2);
    apply_profile_sources(&mut config, &paths.config_path(), paths.user_home()).unwrap();
    assert_eq!(
        config["profiles"]["p"]["url"],
        "https://example.invalid/override"
    );
}
