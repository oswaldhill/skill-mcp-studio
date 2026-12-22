use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use sms_config::codec_toml::parse_mcp_servers_toml;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{AllowedRoots, FakeSecretStore, PathPolicy, SymlinkPolicy};
use sms_mcp::endpoint_store::EndpointWriteContext;
use sms_mcp::removal::{
    plan_removal, remove_class, remove_class_by_client, remove_entries, remove_entries_by_client,
};
use sms_mcp::render::parse_yaml_document;

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn context(root: &Path) -> EndpointWriteContext {
    EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy_for(root),
        Arc::new(FakeSecretStore::new()),
    )
}

fn paths_for(home: &Path) -> AppPaths {
    let repo = home.join("repo");
    AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::current(),
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: Some(home.join("local-app-data")),
            skill_home_root: Some(home.to_path_buf()),
        },
        home.to_path_buf(),
    )
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .collect()
}

fn tool_for(path: &Path, name: &str, extra: Value) -> Value {
    let mut tool = json!({
        "name": name,
        "config_path": path,
        "format": "toml",
        "mcp_key_path": ["mcp_servers"],
        "fix_supported": true
    });
    if let (Some(target), Some(extra)) = (tool.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    tool
}

#[test]
fn remove_entries_handles_attach_mapping_high_risk_and_empty_declaration() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let bundle = root.join("Synthetic.app");
    let overlay = root.join("profiles.local.yaml");
    fs::write(&overlay, "profiles: {}\n").unwrap();
    let client = root.join("client.toml");
    let original = format!(
        concat!(
            "[mcp_servers.hermes]\n",
            "url = \"https://hermes.example.invalid/mcp\"\n\n",
            "[mcp_servers.K8s-uat]\n",
            "url = \"https://k8s.example.invalid/mcp\"\n\n",
            "[mcp_servers.my-mcp]\n",
            "url = \"https://unmanaged.example.invalid/mcp\"\n\n",
            "[mcp_servers.bundled]\n",
            "command = \"{}\"\n"
        ),
        bundle.join("Contents/Resources/helper").display()
    );
    fs::write(&client, &original).unwrap();
    let tool = tool_for(
        &client,
        "Codex",
        json!({
            "aliases": ["codex"],
            "app_bundles": [bundle],
            "mcp_attach": ["K8s-uat", "hermes-home"]
        }),
    );
    let config = json!({
        "active_profile": "hermes-home",
        "profile_sources": [overlay],
        "profiles": {
            "hermes-home": {"name": "hermes", "url": "https://hermes.example.invalid/mcp"},
            "K8s-uat": {"name": "K8s-uat", "url": "https://k8s.example.invalid/mcp"}
        },
        "mcp_tools": [tool.clone()]
    });
    let ctx = context(root);

    let dry = remove_entries(&ctx, &config, &tool, &["my-mcp".to_string()], false, true);
    assert_eq!(dry.status, "dry-run");
    assert_eq!(dry.removed, vec!["my-mcp"]);
    assert_eq!(fs::read_to_string(&client).unwrap(), original);
    assert!(backups(root).is_empty());

    let unmanaged = remove_entries(&ctx, &config, &tool, &["my-mcp".to_string()], false, false);
    assert_eq!(unmanaged.status, "updated", "{}", unmanaged.message);
    assert_eq!(unmanaged.removed, vec!["my-mcp"]);
    assert!(unmanaged.attach_updated.is_empty());
    let parsed =
        parse_mcp_servers_toml(&fs::read_to_string(&client).unwrap(), "mcp_servers").unwrap();
    assert!(!parsed.contains_key("my-mcp"));
    assert!(parsed.contains_key("hermes"));

    let attached = remove_entries(&ctx, &config, &tool, &["hermes".to_string()], false, false);
    assert_eq!(attached.status, "updated", "{}", attached.message);
    assert_eq!(attached.attach_updated, vec!["hermes-home"]);
    let stored = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(stored["client_mcp_attach"]["Codex"], json!(["K8s-uat"]));

    let blocked = remove_entries(&ctx, &config, &tool, &["bundled".to_string()], false, false);
    assert_eq!(blocked.status, "refused");
    assert_eq!(blocked.high_risk.len(), 1);
    assert_eq!(blocked.high_risk[0].key, "bundled");
    assert!(fs::read_to_string(&client)
        .unwrap()
        .contains("[mcp_servers.bundled]"));

    let forced = remove_entries(&ctx, &config, &tool, &["bundled".to_string()], true, false);
    assert_eq!(forced.status, "updated", "{}", forced.message);
    assert_eq!(forced.removed, vec!["bundled"]);
    assert!(!fs::read_to_string(&client)
        .unwrap()
        .contains("[mcp_servers.bundled]"));

    let missing = remove_entries(&ctx, &config, &tool, &["nope".to_string()], false, false);
    assert_eq!(missing.status, "unchanged");
    assert_eq!(missing.missing, vec!["nope"]);

    let only_path = root.join("only.toml");
    let only_original = "[mcp_servers.hermes]\nurl = \"https://hermes.example.invalid/mcp\"\n";
    fs::write(&only_path, only_original).unwrap();
    let only_tool = tool_for(&only_path, "Codex", json!({"mcp_attach": ["hermes-home"]}));
    let only_config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "hermes-home": {"name": "hermes", "url": "https://hermes.example.invalid/mcp"}
        },
        "mcp_tools": [only_tool.clone()]
    });
    let overlay_before = fs::read_to_string(&overlay).unwrap();
    let empty = remove_entries(
        &ctx,
        &only_config,
        &only_tool,
        &["hermes".to_string()],
        false,
        false,
    );
    assert_eq!(empty.status, "refused");
    assert!(empty.message.contains("空"));
    assert_eq!(fs::read_to_string(&only_path).unwrap(), only_original);
    assert_eq!(fs::read_to_string(&overlay).unwrap(), overlay_before);
}

#[test]
fn attached_name_matching_client_is_exempt_from_r3_and_duplicate_groups_are_reported() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.yaml");
    fs::write(&overlay, "profiles: {}\n").unwrap();
    let client = root.join("client.toml");
    let original = concat!(
        "[mcp_servers.Codex]\n",
        "url = \"https://codex.example.invalid/mcp\"\n\n",
        "[mcp_servers.other]\n",
        "url = \"https://other.example.invalid/mcp\"\n\n",
        "[mcp_servers.hermes-unified]\n",
        "url = \"https://codex.example.invalid/mcp\"\n"
    );
    fs::write(&client, original).unwrap();
    let tool = tool_for(
        &client,
        "Codex",
        json!({"aliases": ["codex"], "mcp_attach": ["codex", "other"]}),
    );
    let config = json!({
        "active_profile": "codex",
        "profile_sources": [overlay],
        "profiles": {
            "codex": {"name": "Codex", "url": "https://codex.example.invalid/mcp"},
            "other": {"name": "other", "url": "https://other.example.invalid/mcp"}
        },
        "mcp_tools": [tool.clone()]
    });
    let plan =
        plan_removal(&config, &tool, &["hermes-unified".to_string()], false).expect("plan removal");
    assert_eq!(plan.duplicate_groups.len(), 1);
    assert_eq!(plan.duplicate_groups[0].keep, "Codex");
    assert_eq!(plan.duplicate_groups[0].remove, vec!["hermes-unified"]);

    let removed = remove_entries(
        &context(root),
        &config,
        &tool,
        &["Codex".to_string()],
        false,
        false,
    );
    assert_eq!(removed.status, "updated", "{}", removed.message);
    assert_eq!(removed.attach_updated, vec!["codex"]);
    assert!(removed.high_risk.is_empty());
}

#[test]
fn remove_class_filters_by_class_skips_high_risk_and_supports_include_flag() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let bundle = root.join("Synthetic.app");
    let overlay = root.join("profiles.yaml");
    fs::write(&overlay, "profiles: {}\n").unwrap();
    let client = root.join("client.toml");
    let config_text = format!(
        concat!(
            "[mcp_servers.hermes]\n",
            "url = \"https://hermes.example.invalid/mcp\"\n\n",
            "[mcp_servers.old]\n",
            "url = \"https://old.example.invalid/mcp\"\n\n",
            "[mcp_servers.my-mcp]\n",
            "url = \"https://unmanaged.example.invalid/mcp\"\n\n",
            "[mcp_servers.bundled]\n",
            "command = \"{}\"\n"
        ),
        bundle.join("Contents/Resources/helper").display()
    );
    fs::write(&client, &config_text).unwrap();
    let tool = tool_for(
        &client,
        "Codex",
        json!({
            "aliases": ["codex"],
            "app_bundles": [bundle],
            "legacy_names": ["old"]
        }),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "hermes-home": {"name": "hermes", "url": "https://hermes.example.invalid/mcp"}
        },
        "mcp_tools": [tool.clone()]
    });
    let ctx = context(root);

    let dry = remove_class(&ctx, &config, &tool, "unmanaged", false, true);
    assert_eq!(dry.status, "dry-run");
    assert_eq!(fs::read_to_string(&client).unwrap(), config_text);
    assert!(backups(root).is_empty());

    let unmanaged = remove_class(&ctx, &config, &tool, "unmanaged", false, false);
    assert_eq!(unmanaged.status, "updated", "{}", unmanaged.message);
    assert_eq!(unmanaged.removed, vec!["my-mcp"]);
    assert_eq!(unmanaged.skipped_high_risk.len(), 1);
    assert_eq!(unmanaged.skipped_high_risk[0].key, "bundled");
    let parsed =
        parse_mcp_servers_toml(&fs::read_to_string(&client).unwrap(), "mcp_servers").unwrap();
    assert!(!parsed.contains_key("my-mcp"));
    assert!(parsed.contains_key("bundled"));

    let legacy = remove_class(&ctx, &config, &tool, "legacy", false, false);
    assert_eq!(legacy.status, "updated", "{}", legacy.message);
    assert_eq!(legacy.removed, vec!["old"]);

    let included = remove_class(&ctx, &config, &tool, "unmanaged", true, false);
    assert_eq!(included.status, "updated", "{}", included.message);
    assert_eq!(included.removed, vec!["bundled"]);
    let parsed =
        parse_mcp_servers_toml(&fs::read_to_string(&client).unwrap(), "mcp_servers").unwrap();
    assert!(!parsed.contains_key("bundled"));

    let invalid = remove_class(&ctx, &config, &tool, "unknown", false, false);
    assert_eq!(invalid.status, "error");
}

#[test]
fn removal_reports_partial_failure_and_client_wrappers_work() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let client = root.join("client.toml");
    fs::write(
        &client,
        "[mcp_servers.hermes]\nurl = \"https://hermes.example.invalid/mcp\"\n",
    )
    .unwrap();
    let tool = tool_for(
        &client,
        "Codex",
        json!({"mcp_attach": ["hermes-home", "other"]}),
    );
    let config = json!({
        "profiles": {
            "hermes-home": {"name": "hermes", "url": "https://hermes.example.invalid/mcp"},
            "other": {"name": "other", "url": "https://other.example.invalid/mcp"}
        },
        "mcp_tools": [tool.clone()]
    });
    let ctx = context(root);
    let partial = remove_entries(&ctx, &config, &tool, &["hermes".to_string()], false, false);
    assert_eq!(partial.status, "partial");
    assert_eq!(partial.removed, vec!["hermes"]);
    assert!(!partial.errors.is_empty());
    assert!(partial.message.contains("挂载声明更新失败"));
    assert!(!fs::read_to_string(&client)
        .unwrap()
        .contains("[mcp_servers.hermes]"));

    let paths = paths_for(root);
    let wrapper_client = root.join("wrapper.toml");
    fs::write(
        &wrapper_client,
        "[mcp_servers.keep]\nurl = \"https://keep.example.invalid/mcp\"\n",
    )
    .unwrap();
    let wrapper_overlay = root.join("wrapper-overlay.yaml");
    fs::write(&wrapper_overlay, "profiles: {}\n").unwrap();
    let wrapper_tool = tool_for(&wrapper_client, "Codex", json!({}));
    let wrapper_config = json!({
        "profile_sources": [wrapper_overlay],
        "profiles": {
            "hermes-home": {"name": "keep", "url": "https://keep.example.invalid/mcp"},
            "other": {"name": "other", "url": "https://other.example.invalid/mcp"}
        },
        "mcp_tools": [wrapper_tool]
    });
    let missing_client = remove_entries_by_client(
        &ctx,
        &paths,
        &wrapper_config,
        "No Such Client",
        &["keep".to_string()],
        false,
        false,
    )
    .expect("missing client wrapper");
    assert_eq!(missing_client.status, "error");
    let missing_class = remove_class_by_client(
        &ctx,
        &paths,
        &wrapper_config,
        "No Such Client",
        "unmanaged",
        false,
        false,
    )
    .expect("missing class wrapper");
    assert_eq!(missing_class.status, "error");
    let wrapper = remove_entries_by_client(
        &ctx,
        &paths,
        &wrapper_config,
        "Codex",
        &["keep".to_string()],
        false,
        true,
    )
    .expect("dry wrapper");
    assert_eq!(wrapper.status, "dry-run");
}
