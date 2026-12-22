use std::fs;

use sms_config::registry::ToolRegistryEntry;
use sms_config::rules::{
    apply_shared_rules_for_client, discover_rules, load_shared_settings, read_rules,
    read_shared_content, set_shared_client_enabled, shared_allocation, shared_apply_text,
    shared_audit, shared_block_for, shared_category_of, shared_extract, shared_lines_for_roles,
    write_rules, write_shared_content, MAX_PREVIEW_BYTES,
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

fn tool(name: &str, paths: Vec<String>) -> ToolRegistryEntry {
    ToolRegistryEntry {
        name: name.to_string(),
        client_type: "AI Agent".to_string(),
        install: Default::default(),
        skills_paths: Vec::new(),
        config_path: None,
        format: None,
        mcp_key_path: None,
        rules_paths: paths,
        rules_roles: Vec::new(),
        aliases: vec![name.to_lowercase()],
    }
}

#[test]
fn discover_read_write_backup_and_truncate() {
    let temp = tempdir().unwrap();
    let file = temp.path().join("AGENTS.md");
    let dir = temp.path().join("rules");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.mdc"), "x").unwrap();
    fs::write(dir.join("b.mdc"), "y").unwrap();
    fs::write(&file, "# rules\nline2\n").unwrap();
    let registry = vec![
        tool("Codex", vec![file.to_string_lossy().into_owned()]),
        tool("Cursor", vec![dir.to_string_lossy().into_owned()]),
        tool(
            "Missing",
            vec![temp.path().join("nope.md").to_string_lossy().into_owned()],
        ),
    ];
    let discovery = discover_rules(&registry, temp.path());
    assert_eq!(discovery.rows.len(), 3);
    assert_eq!(discovery.summary.declared, 3);
    assert_eq!(discovery.summary.configured, 2);
    assert_eq!(discovery.rows[0].paths[0].kind, "file");
    assert_eq!(discovery.rows[0].paths[0].lines, 2);
    assert_eq!(discovery.rows[1].paths[0].kind, "dir");
    assert_eq!(discovery.rows[1].paths[0].files, 2);

    let missing = read_rules("Missing", 0, &registry, temp.path());
    assert!(missing.ok);
    assert_eq!(missing.kind, "missing");
    let dir_read = read_rules("Cursor", 0, &registry, temp.path());
    assert_eq!(dir_read.kind, "dir");
    assert_eq!(dir_read.files, vec!["a.mdc", "b.mdc"]);

    let first = write_rules("Codex", "# v1\n", 0, &registry, temp.path(), false);
    assert!(first.ok);
    assert!(first.backup.is_some());
    let second = write_rules("Codex", "# v2\n", 0, &registry, temp.path(), false);
    assert!(second.ok);
    assert!(std::path::Path::new(second.backup.as_deref().unwrap()).is_file());
    assert_eq!(fs::read_to_string(&file).unwrap(), "# v2\n");

    let oversized = temp.path().join("large.md");
    fs::write(&oversized, "a".repeat(MAX_PREVIEW_BYTES + 10)).unwrap();
    let big_registry = vec![tool("Big", vec![oversized.to_string_lossy().into_owned()])];
    let read = read_rules("Big", 0, &big_registry, temp.path());
    assert!(read.truncated);
    assert_eq!(read.content.len(), MAX_PREVIEW_BYTES);
}

#[test]
fn read_write_reject_directory_and_unknown_client() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("rules");
    fs::create_dir_all(&dir).unwrap();
    let registry = vec![tool("Cursor", vec![dir.to_string_lossy().into_owned()])];
    assert!(!write_rules("Cursor", "x", 0, &registry, temp.path(), false).ok);
    assert!(!read_rules("Nope", 0, &registry, temp.path()).ok);
}

#[test]
fn shared_block_apply_is_idempotent_and_preserves_outer_content() {
    let block = shared_block_for("hello");
    let original = "# mine\n";
    let once = shared_apply_text(original, &block, "hello");
    assert!(once.starts_with("# mine"));
    assert_eq!(shared_extract(&once).as_deref(), Some("hello"));
    let twice = shared_apply_text(&once, &block, "hello");
    assert_eq!(once, twice);
    let doc = format!("# 前\n\n{block}\n# 后\n");
    let replaced = shared_apply_text(&doc, &shared_block_for("world"), "world");
    assert!(replaced.contains("# 前"));
    assert!(replaced.contains("# 后"));
    assert_eq!(shared_extract(&replaced).as_deref(), Some("world"));
}

#[test]
fn shared_audit_apply_toggle_and_dry_run() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let file = temp.path().join("AGENTS.md");
    let registry = vec![tool("Test", vec![file.to_string_lossy().into_owned()])];
    write_shared_content(&paths, "# shared\n", false).unwrap();
    assert_eq!(read_shared_content(&paths).unwrap(), "# shared\n");
    let dry = apply_shared_rules_for_client(&paths, "Test", None, &registry, true).unwrap();
    assert!(dry.ok);
    assert_eq!(dry.changed, 1);
    assert!(!file.exists());
    let applied = apply_shared_rules_for_client(&paths, "Test", None, &registry, false).unwrap();
    assert!(applied.ok);
    assert_eq!(applied.changed, 1);
    assert_eq!(
        shared_extract(&fs::read_to_string(&file).unwrap()).as_deref(),
        Some("# shared")
    );
    let audit = shared_audit(&paths, None, &registry).unwrap();
    assert_eq!(audit.rows[0].state, "current");
    let again = apply_shared_rules_for_client(&paths, "Test", None, &registry, false).unwrap();
    assert_eq!(again.changed, 0);

    set_shared_client_enabled(&paths, "Test", false, false).unwrap();
    assert_eq!(load_shared_settings(&paths).get("Test"), Some(&false));
    let refused =
        apply_shared_rules_for_client(&paths, "Test", Some("x"), &registry, false).unwrap();
    assert!(!refused.ok);
}

#[test]
fn role_routing_filters_content_by_category() {
    let content = "- 必须使用中文回答\n- 我的名字是示例用户\n";
    assert_eq!(shared_category_of("必须使用中文回答"), Some("behavior"));
    assert_eq!(shared_category_of("我的名字是示例用户"), Some("profile"));
    let behavior = shared_lines_for_roles(content, &["behavior".to_string()]);
    assert!(behavior.contains("必须使用中文回答"));
    assert!(!behavior.contains("我的名字"));
    let mut routed = tool("Routed", vec!["a".to_string(), "b".to_string()]);
    routed.rules_roles = vec![vec!["behavior".to_string()], vec!["profile".to_string()]];
    let allocation = shared_allocation(&routed, content);
    assert_eq!(allocation.len(), 2);
    assert_eq!(allocation[0].lines.len(), 1);
    assert_eq!(allocation[1].lines.len(), 1);
}
