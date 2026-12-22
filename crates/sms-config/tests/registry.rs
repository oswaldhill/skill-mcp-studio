use std::fs;

use sms_config::registry::{
    apply_tool_path_overrides, builtin_registry, expand_registry_path, find_tool,
    load_capability_templates, normalized_name, resolve_capabilities, RegistryPlatform,
};
use tempfile::tempdir;

#[test]
fn embedded_registry_covers_all_platforms_and_aliases() {
    for platform in [
        RegistryPlatform::MacOs,
        RegistryPlatform::Windows,
        RegistryPlatform::Linux,
    ] {
        let registry = builtin_registry(platform).unwrap();
        assert_eq!(registry.len(), 39);
        assert!(find_tool(&registry, "dsh").is_some());
        assert!(find_tool(&registry, "DeepSeek Harness").is_some());
        assert!(registry.iter().any(|entry| !entry.rules_paths.is_empty()));
    }
}

#[test]
fn path_expansion_handles_home_and_windows_environment_aliases() {
    let home = std::path::Path::new("/synthetic/home");
    assert_eq!(
        expand_registry_path("~/.codex/AGENTS.md", home),
        home.join(".codex/AGENTS.md")
    );
    assert_eq!(
        expand_registry_path("%APPDATA%\\Example\\mcp.json", home),
        home.join("AppData/Roaming/Example/mcp.json")
    );
    assert_eq!(
        expand_registry_path("%LOCALAPPDATA%\\Programs\\App", home),
        home.join("AppData/Local/Programs/App")
    );
}

#[test]
fn overrides_replace_tool_paths_without_touching_other_entries() {
    let mut registry = builtin_registry(RegistryPlatform::Linux).unwrap();
    let overrides = serde_json::json!({
        "tool_paths": {
            "codex": {
                "rules_paths": ["~/custom/AGENTS.md"],
                "commands": ["codex"]
            }
        }
    });
    apply_tool_path_overrides(&mut registry, &overrides).unwrap();
    let codex = find_tool(&registry, "Codex").unwrap();
    assert_eq!(codex.rules_paths, vec!["~/custom/AGENTS.md"]);
    assert_eq!(codex.install.commands, vec!["codex"]);
    assert!(find_tool(&registry, "Claude Code").is_some());
}

#[test]
fn normalized_names_are_case_and_punctuation_insensitive() {
    assert_eq!(normalized_name("DeepSeek Harness"), "deepseekharness");
    assert_eq!(normalized_name("deep-seek harness"), "deepseekharness");
}

#[test]
fn templates_load_and_merge_capabilities() {
    let temp = tempdir().unwrap();
    let project = temp.path().join("templates");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("base.yaml"),
        "tags: [memory]\ncapabilities:\n  memory: [search]\n",
    )
    .unwrap();
    let config = serde_json::json!({
        "templates": {
            "inline": {
                "capabilities": {"tools": ["read"]}
            }
        }
    });
    let templates = load_capability_templates(&config, Some(&project), None).unwrap();
    assert!(templates.contains_key("inline"));
    assert!(templates.contains_key("base"));
    let profile = serde_json::json!({
        "required_capabilities": {
            "extends": "base",
            "memory": ["write"]
        }
    });
    let resolved = resolve_capabilities(&profile, &templates).unwrap();
    assert_eq!(resolved["memory"], vec!["write"]);
}
