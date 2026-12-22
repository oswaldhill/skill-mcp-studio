use std::fs;

use sms_config::bootstrap::{
    add_discovered_client, cleanup_config_only_client, load_discovered, remove_managed_client,
    restore_default_clients, seed_default_clients, seed_default_clients_for_platform,
    DiscoveredClientInput, FilesystemInstallDetector, InstallDetection, InstallDetector,
};
use sms_config::registry::{builtin_registry, RegistryPlatform};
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

struct FixedDetector {
    state: String,
    config_paths: Vec<String>,
}

impl sms_config::bootstrap::InstallDetector for FixedDetector {
    fn detect(&self, _tool: &serde_json::Value) -> InstallDetection {
        InstallDetection {
            installed: self.state == "installed",
            install_state: self.state.clone(),
            app_paths: Vec::new(),
            cli_paths: Vec::new(),
            config_paths: self.config_paths.clone(),
        }
    }
}

#[test]
fn deleted_mainstream_client_not_reseeded() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let first = seed_default_clients_for_platform(&paths, RegistryPlatform::MacOs, false).unwrap();
    assert!(first.default_config.deployed);
    assert_eq!(
        first.added,
        builtin_registry(RegistryPlatform::MacOs).unwrap().len()
    );
    assert!(paths.config_path().is_file());

    let removed =
        sms_config::bootstrap::remove_discovered_client(&paths, "Gemini CLI", false).unwrap();
    assert_eq!(removed.status, "ok");
    let second = seed_default_clients_for_platform(&paths, RegistryPlatform::MacOs, false).unwrap();
    assert_eq!(second.added, 0);
    assert!(second.tombstoned >= 1);
    let names: Vec<String> = load_discovered(&paths)
        .unwrap()
        .iter()
        .filter_map(|entry| {
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect();
    assert!(!names.iter().any(|name| name == "Gemini CLI"));

    let restored =
        restore_default_clients(&paths, Some(&["Gemini CLI".to_string()]), false).unwrap();
    assert!(restored.added >= 1);
    let names: Vec<String> = load_discovered(&paths)
        .unwrap()
        .iter()
        .filter_map(|entry| {
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect();
    assert!(names.iter().any(|name| name == "Gemini CLI"));
}

#[test]
fn add_update_remove_discovered_client_round_trip() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let input = DiscoveredClientInput {
        name: "Sample Agent".to_string(),
        skills_path: Some("~/sample/skills".to_string()),
        client_type: Some("AI Agent".to_string()),
        config_path: Some("~/sample/mcp.json".to_string()),
        mcp_format: Some("json".to_string()),
        mcp_key_path: vec!["mcpServers".to_string()],
        mcp_attach: vec!["hermes-home".to_string()],
        aliases: vec!["sample".to_string()],
        ..DiscoveredClientInput::default()
    };
    assert_eq!(
        add_discovered_client(&paths, &input, false, true)
            .unwrap()
            .status,
        "ok"
    );
    let dry = add_discovered_client(
        &paths,
        &DiscoveredClientInput {
            name: "sample-agent".to_string(),
            ..DiscoveredClientInput::default()
        },
        true,
        true,
    )
    .unwrap();
    assert_eq!(dry.status, "unchanged");
    let entries = load_discovered(&paths).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["config_path"], "~/sample/mcp.json");
    assert_eq!(entries[0]["mcp_attach"][0], "hermes-home");
    assert_eq!(
        sms_config::bootstrap::remove_discovered_client(&paths, "SAMPLE_AGENT", true)
            .unwrap()
            .status,
        "dry-run"
    );
    assert_eq!(load_discovered(&paths).unwrap().len(), 1);
    assert_eq!(
        sms_config::bootstrap::remove_discovered_client(&paths, "SAMPLE_AGENT", false)
            .unwrap()
            .status,
        "ok"
    );
    assert!(load_discovered(&paths).unwrap().is_empty());
}

#[test]
fn cleanup_config_only_backs_up_and_deletes_only_when_uninstalled() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let config_file = temp.path().join("sample.json");
    fs::write(&config_file, "{\"token\":\"synthetic\"}\n").unwrap();
    let config = serde_json::json!({
        "tools": [{"name": "Sample Agent", "config_path": config_file}]
    });
    let installed_detector = FixedDetector {
        state: "installed".to_string(),
        config_paths: vec![config_file.to_string_lossy().into_owned()],
    };
    let skipped =
        cleanup_config_only_client(&paths, &config, "Sample Agent", &installed_detector, false)
            .unwrap();
    assert_eq!(skipped.status, "skip");
    assert!(config_file.is_file());

    let config_only = FixedDetector {
        state: "config_only".to_string(),
        config_paths: vec![config_file.to_string_lossy().into_owned()],
    };
    let dry =
        cleanup_config_only_client(&paths, &config, "sample-agent", &config_only, true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(config_file.is_file());
    let deleted =
        cleanup_config_only_client(&paths, &config, "sample-agent", &config_only, false).unwrap();
    assert_eq!(deleted.status, "ok");
    assert!(!config_file.exists());
    assert!(std::path::Path::new(deleted.backup.as_deref().unwrap()).is_file());
}

#[cfg(unix)]
#[test]
fn remove_managed_client_keeps_trunk_deletes_symlink_only_and_disables_in_overlay() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.config_path().parent().unwrap()).unwrap();
    fs::write(
        paths.config_path(),
        "tools:\n- name: Sample Agent\n  config_path: ~/sample/mcp.json\nprofile_sources: []\n",
    )
    .unwrap();
    fs::create_dir_all(paths.data_root()).unwrap();
    let config_file = paths.user_home().join("sample/mcp.json");
    fs::create_dir_all(config_file.parent().unwrap()).unwrap();
    fs::write(&config_file, "{}\n").unwrap();
    let real_dir = temp.path().join("real-skills");
    fs::create_dir_all(&real_dir).unwrap();
    let link = temp.path().join("agent-skills");
    symlink(&real_dir, &link).unwrap();
    let config = serde_json::json!({
        "tools": [{
            "name": "Sample Agent",
            "config_path": "~/sample/mcp.json",
            "skills_paths": [link.to_string_lossy()]
        }]
    });
    let detector = FixedDetector {
        state: "config_only".to_string(),
        config_paths: vec![config_file.to_string_lossy().into_owned()],
    };
    let result = remove_managed_client(&paths, &config, "Sample Agent", &detector, false).unwrap();
    assert_eq!(result.status, "ok");
    assert!(!config_file.exists());
    assert!(!link.exists());
    assert!(real_dir.is_dir());
    assert!(fs::read_to_string(paths.config_path())
        .unwrap()
        .contains("Sample Agent"));
    let overlay = fs::read_to_string(paths.local_overrides_path()).unwrap();
    assert!(overlay.contains("Sample Agent"));
    assert!(result.steps.iter().any(|step| step.step == "disable"));
}

#[test]
fn filesystem_detector_returns_config_only_for_existing_config() {
    let temp = tempdir().unwrap();
    let config_file = temp.path().join("config.json");
    fs::write(&config_file, "{}\n").unwrap();
    let detector = FilesystemInstallDetector::new(temp.path().to_path_buf(), Vec::new());
    let tool = serde_json::json!({
        "config_path": config_file,
        "install": {"app_bundles": [], "commands": [], "config_paths": [config_file]}
    });
    let detection = detector.detect(&tool);
    assert_eq!(detection.install_state, "config_only");
}

#[test]
fn seed_is_idempotent_and_dry_run_has_no_side_effects() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let dry = seed_default_clients(&paths, true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!paths.config_path().exists());
    assert!(!paths.discovered_tools_path().exists());

    let first = seed_default_clients(&paths, false).unwrap();
    assert!(first.default_config.deployed);
    let second = seed_default_clients(&paths, false).unwrap();
    assert_eq!(second.added, 0);
    assert_eq!(second.unchanged, first.total);
}
