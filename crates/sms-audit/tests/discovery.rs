use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use sms_audit::discovery::{
    client_candidates, effective_tools, filter_ghost_entries, infer_tool_type,
    load_effective_tools, merge_config_and_clients, parse_only, registry_effective_tools,
    save_discovered_tools, scan_for_new_tools, select_registry, ToolSource, AI_AGENT, AI_IDE,
    IDE_PLUGIN,
};
use sms_config::bootstrap::InstallDetection;
use sms_config::registry::RegistryPlatform;
use sms_contracts::snapshot::ClientCandidate;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn app_paths(root: &Path, mode: AppMode) -> AppPaths {
    AppPaths::detect(
        mode,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: Some(root.join("local")),
            skill_home_root: None,
        },
        root.join("home"),
    )
}

fn tree(root: &Path) -> Vec<(PathBuf, bool, u64)> {
    let mut entries = Vec::new();
    fn visit(root: &Path, current: &Path, out: &mut Vec<(PathBuf, bool, u64)>) {
        let Ok(read) = fs::read_dir(current) else {
            return;
        };
        let mut children: Vec<_> = read.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for path in children {
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            out.push((relative, metadata.is_dir(), metadata.len()));
            if metadata.is_dir() {
                visit(root, &path, out);
            }
        }
    }
    visit(root, root, &mut entries);
    entries
}

#[test]
fn registry_covers_39_records_on_all_three_platforms() {
    for platform in [
        RegistryPlatform::MacOs,
        RegistryPlatform::Windows,
        RegistryPlatform::Linux,
    ] {
        let entries = select_registry(platform).unwrap();
        assert_eq!(entries.len(), 39);
        let names: std::collections::BTreeSet<_> =
            entries.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names.len(), 39);
        let effective = registry_effective_tools(platform).unwrap();
        assert_eq!(effective.len(), 39);
        assert!(effective
            .iter()
            .all(|tool| tool.source == ToolSource::Declared));
    }

    let mac = select_registry(RegistryPlatform::MacOs).unwrap();
    let windows = select_registry(RegistryPlatform::Windows).unwrap();
    let linux = select_registry(RegistryPlatform::Linux).unwrap();
    let cursor = |entries: &[sms_config::registry::ToolRegistryEntry]| {
        entries
            .iter()
            .find(|entry| entry.name == "Cursor")
            .unwrap()
            .install
            .clone()
    };
    assert!(cursor(&mac)
        .app_bundles
        .iter()
        .any(|path| path.ends_with("Cursor.app")));
    assert!(cursor(&windows)
        .app_bundles
        .iter()
        .any(|path| path.contains("%LOCALAPPDATA%")));
    assert_ne!(cursor(&linux), cursor(&mac));
}

#[test]
fn declared_auto_and_manual_sources_merge_with_field_level_union() {
    let config = serde_json::json!({
        "mcp_tools": [{
            "name": "Demo Client",
            "config_path": "~/demo/mcp.json",
            "mcp_attach": ["p1"]
        }],
        "tools": [{
            "name": "Demo Client",
            "skills_paths": ["~/demo/skills"],
            "type": "AI Agent"
        }],
        "disabled_tools": []
    });
    let discovered = vec![
        serde_json::json!({
            "name": "demo-client",
            "skills_paths": ["~/demo/auto-skills"],
            "format": "json",
            "aliases": [],
            "auto_discovered": true
        }),
        serde_json::json!({
            "name": "Manual Client",
            "skills_paths": ["~/manual/skills"],
            "auto_discovered": false
        }),
        serde_json::json!({
            "name": "Auto Client",
            "skills_paths": ["~/auto/skills"],
            "auto_discovered": true
        }),
    ];
    let tools = effective_tools(&config, &discovered);
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["Demo Client", "Manual Client", "Auto Client"]);

    let demo = &tools[0];
    assert_eq!(demo.source, ToolSource::Declared);
    assert_eq!(
        demo.sources,
        vec![ToolSource::Declared, ToolSource::AutoDiscovered]
    );
    assert_eq!(
        demo.skills_paths,
        vec!["~/demo/skills", "~/demo/auto-skills"]
    );
    assert_eq!(demo.config_path.as_deref(), Some("~/demo/mcp.json"));
    assert_eq!(demo.format.as_deref(), Some("json"));
    assert!(!demo.raw.as_object().unwrap().contains_key("aliases"));
    assert_eq!(demo.client_type, "AI Agent");
    assert!(demo.has_explicit_attach);
    assert!(demo.supports_mcp());

    assert_eq!(tools[1].source, ToolSource::Manual);
    assert_eq!(tools[2].source, ToolSource::AutoDiscovered);
    assert_eq!(tools[2].client_type, "AI Agent");
}

#[test]
fn disabled_tools_filter_declared_and_rediscovered_entries() {
    let config = serde_json::json!({
        "mcp_tools": [{"name": "Demo Client"}],
        "tools": [{"name": "Manual Client"}],
        "disabled_tools": ["demo-client", "ManualClient"]
    });
    let discovered = vec![
        serde_json::json!({"name": "Demo Client", "auto_discovered": true}),
        serde_json::json!({"name": "Manual Client", "auto_discovered": false}),
        serde_json::json!({"name": "Visible Client", "auto_discovered": true}),
    ];
    let tools = effective_tools(&config, &discovered);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "Visible Client");
}

#[test]
fn ghost_entries_are_filtered_while_config_only_and_installed_remain() {
    let config = serde_json::json!({
        "mcp_tools": [
            {"name": "Installed Client"},
            {"name": "Config Client"},
            {"name": "Ghost Client"}
        ]
    });
    let tools = effective_tools(&config, &[]);
    let mut detections = BTreeMap::new();
    detections.insert(
        "installedclient".to_string(),
        InstallDetection {
            installed: true,
            install_state: "installed".to_string(),
            app_paths: vec!["/synthetic/Installed.app".to_string()],
            cli_paths: Vec::new(),
            config_paths: Vec::new(),
        },
    );
    detections.insert(
        "configclient".to_string(),
        InstallDetection {
            installed: false,
            install_state: "config_only".to_string(),
            app_paths: Vec::new(),
            cli_paths: Vec::new(),
            config_paths: vec!["/synthetic/config.json".to_string()],
        },
    );
    detections.insert("ghostclient".to_string(), InstallDetection::default());
    let kept = filter_ghost_entries(tools, &detections);
    let names: Vec<&str> = kept.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(names, ["Installed Client", "Config Client"]);
}

#[test]
fn infer_tool_type_classifies_ide_plugin_and_agent() {
    assert_eq!(infer_tool_type("Cursor Workstation"), AI_IDE);
    assert_eq!(infer_tool_type("Copilot Extension"), IDE_PLUGIN);
    assert_eq!(infer_tool_type("Reasonix CLI"), AI_AGENT);
    assert_eq!(infer_tool_type("DSH Desktop"), AI_AGENT);
    assert_eq!(infer_tool_type("Sample AI Agent"), AI_AGENT);
    assert_eq!(infer_tool_type("Unknown Product"), AI_AGENT);
}

#[test]
fn scan_for_new_tools_discovers_unregistered_directories_without_writing() {
    let temp = tempdir().unwrap();
    let home = temp.path();
    for relative in [
        ".config/new-agent/skills",
        ".config/known-agent/skills",
        ".config/excluded-agent/skills",
        "unified",
    ] {
        fs::create_dir_all(home.join(relative)).unwrap();
    }
    let before = tree(home);
    let config = serde_json::json!({
        "auto_discover": {
            "enabled": true,
            "scan_paths": ["~/.config/*/skills"],
            "exclude_paths": ["~/.config/excluded-agent/skills"]
        },
        "tools": [{
            "name": "Known Agent",
            "skills_paths": ["~/.config/known-agent/skills"]
        }],
        "unified_skills_dir": "~/unified"
    });
    let discovered = scan_for_new_tools(&config, &[], home);
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0]["name"], "new-agent");
    assert_eq!(discovered[0]["type"], AI_AGENT);
    assert_eq!(discovered[0]["auto_discovered"], true);
    assert!(discovered[0]["skills_paths"][0]
        .as_str()
        .unwrap()
        .ends_with(".config/new-agent/skills"));
    assert_eq!(tree(home), before);
}

#[test]
fn scan_for_new_tools_is_disabled_when_auto_discover_is_off() {
    let temp = tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".config/new-agent/skills")).unwrap();
    let config = serde_json::json!({
        "auto_discover": {"enabled": false, "scan_paths": ["~/.config/*/skills"]}
    });
    assert!(scan_for_new_tools(&config, &[], temp.path()).is_empty());
}

#[test]
fn scan_for_new_tools_supports_character_class_globs() {
    let temp = tempdir().unwrap();
    let home = temp.path();
    for relative in [
        ".config/alpha-agent/skills",
        ".config/beta-agent/skills",
        ".config/gamma-agent/skills",
    ] {
        fs::create_dir_all(home.join(relative)).unwrap();
    }
    let config = serde_json::json!({
        "auto_discover": {
            "enabled": true,
            "scan_paths": ["~/.config/[ab]*/skills"]
        }
    });
    let names: Vec<String> = scan_for_new_tools(&config, &[], home)
        .into_iter()
        .filter_map(|entry| entry["name"].as_str().map(str::to_string))
        .collect();
    assert_eq!(names, vec!["alpha-agent", "beta-agent"]);
}

#[test]
fn save_discovered_dry_run_writes_nothing_and_real_save_round_trips() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    fs::create_dir_all(paths.data_root()).unwrap();
    let entries = vec![serde_json::json!({
        "name": "Manual Client",
        "skills_paths": ["~/manual/skills"],
        "auto_discovered": false
    })];
    let before = tree(temp.path());
    save_discovered_tools(&paths, &entries, true).unwrap();
    assert_eq!(tree(temp.path()), before);
    assert!(!paths.discovered_tools_path().exists());

    save_discovered_tools(&paths, &entries, false).unwrap();
    assert!(paths.discovered_tools_path().is_file());
    let loaded =
        load_effective_tools(&paths, &serde_json::json!({"mcp_tools": [], "tools": []})).unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].source, ToolSource::Manual);
}

#[test]
fn merge_config_and_clients_preserves_declared_metadata() {
    let config = serde_json::json!({
        "mcp_tools": [{
            "name": "Sample Client",
            "config_path": "~/sample/mcp.json",
            "mcp_attach": ["p1"]
        }]
    });
    let clients = vec![ClientCandidate {
        config_path: None,
        name: "Sample Client".to_string(),
        skills_paths: vec!["~/sample/skills".to_string()],
        r#type: "AI Agent".to_string(),
    }];
    let tools = merge_config_and_clients(&config, &clients);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].config_path.as_deref(), Some("~/sample/mcp.json"));
    assert_eq!(tools[0].skills_paths, vec!["~/sample/skills"]);
    assert_eq!(tools[0].mcp_attach, vec!["p1"]);
    let candidates = client_candidates(&tools);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].name, "Sample Client");
}

#[test]
fn parse_only_validates_block_names() {
    assert_eq!(
        parse_only(&["mcp,agents".to_string()])
            .unwrap()
            .unwrap()
            .len(),
        2
    );
    assert!(parse_only(&[]).unwrap().is_none());
    let error = parse_only(&["unknown-block".to_string()]).unwrap_err();
    assert_eq!(error.code, sms_contracts::ErrorCode::InvalidArgument);
}
