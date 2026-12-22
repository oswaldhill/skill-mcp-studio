use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use sms_config::bootstrap::{InstallDetection, InstallDetector};
use sms_config::codec_toml::parse_mcp_servers_toml;
use sms_contracts::{AppError, OperationJournal, OperationPage, OperationReceipt, SecretState};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{
    AllowedRoots, FakeSecretStore, PathPolicy, SecretKey, SecretValue, SymlinkPolicy,
};
use sms_mcp::checker::{
    audit_exit_code, inspect_mcp_configuration, is_valid_mcp_url, load_mcp_servers,
    load_tool_servers, prefer_url_entry, summarize_records,
};
use sms_mcp::endpoint_store::EndpointWriteContext;
use sms_mcp::fixer::{
    fix_mcp_clients, fix_mcp_tool, fix_result_exit_code, remove_legacy_mcp_tool,
    remove_mcp_entries_tool, sync_client_attach, FixClientsOptions,
};
use sms_mcp::render::parse_yaml_document;

#[derive(Default)]
struct RecordingJournal {
    receipts: Mutex<Vec<OperationReceipt>>,
}

impl OperationJournal for RecordingJournal {
    fn append(&self, receipt: &mut OperationReceipt) -> Result<(), AppError> {
        self.receipts.lock().unwrap().push(receipt.clone());
        Ok(())
    }

    fn get(&self, _id: &str) -> Result<Option<OperationReceipt>, AppError> {
        Ok(None)
    }

    fn list(&self, _cursor: Option<&str>, _limit: usize) -> Result<OperationPage, AppError> {
        Ok(OperationPage {
            has_more: false,
            items: Vec::new(),
            next_cursor: None,
        })
    }
}

struct InstalledDetector;

impl InstallDetector for InstalledDetector {
    fn detect(&self, _tool: &Value) -> InstallDetection {
        InstallDetection {
            installed: true,
            install_state: "installed".to_string(),
            ..InstallDetection::default()
        }
    }
}

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn context(root: &Path, secrets: Arc<dyn sms_foundation::SecretStore>) -> EndpointWriteContext {
    EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy_for(root),
        secrets,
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

fn tool_json(path: &Path, extra: Value) -> Value {
    let mut tool = json!({
        "name": "Synthetic",
        "config_path": path,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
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
fn checker_loads_all_formats_and_prefers_url_entries() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let json_path = root.join("client.json");
    let jsonc_path = root.join("client.jsonc");
    let toml_path = root.join("client.toml");
    let yaml_path = root.join("client.yaml");
    let reasonix_json = root.join("reasonix.json");
    let reasonix_toml = root.join("reasonix.toml");
    let cordis_yaml = root.join("cordis.patch.yml");

    fs::write(
        &json_path,
        r#"{"mcpServers":{"hermes":{"url":"https://mcp.example.invalid/mcp"}}}"#,
    )
    .unwrap();
    fs::write(
        &jsonc_path,
        "{\n  // keep\n  \"mcp\": {\"hermes\": {\"url\": \"https://jsonc.example.invalid/mcp\"}}\n}\n",
    )
    .unwrap();
    fs::write(
        &toml_path,
        "[mcp_servers.hermes]\nurl = \"https://mcp.example.invalid/mcp\"\n",
    )
    .unwrap();
    fs::write(
        &yaml_path,
        "mcp_servers:\n  hermes:\n    url: https://mcp.example.invalid/mcp\n",
    )
    .unwrap();
    fs::write(
        &reasonix_json,
        "{\"mcp\":[\"keep=keep --flag\",\"hermes=npx -y synthetic\"]}\n",
    )
    .unwrap();
    fs::write(
        &reasonix_toml,
        "plugins = [{ name = \"hermes\", command = \"npx\", args = [\"-y\", \"synthetic\"] }]\n",
    )
    .unwrap();
    fs::write(
        &cordis_yaml,
        concat!(
            "- id: other\n",
            "  config:\n",
            "    serverName: other\n",
            "    url: https://other.example.invalid/mcp\n",
            "- id: mcp-hermes\n",
            "  config:\n",
            "    serverName: hermes\n",
            "    url: https://mcp.example.invalid/mcp\n",
            "- id: disabled\n",
            "  disabled: true\n",
            "  config:\n",
            "    serverName: hermes-disabled\n",
            "    url: https://disabled.example.invalid/mcp\n",
            "  resolver: !!js process.env.X === '1'\n",
        ),
    )
    .unwrap();

    assert!(is_valid_mcp_url("https://mcp.example.invalid/mcp"));
    assert!(is_valid_mcp_url("https://mcp.example.invalid/mcp/"));
    assert!(!is_valid_mcp_url("http://mcp.example.invalid/mcp"));
    assert!(!is_valid_mcp_url("https:///mcp"));
    assert!(!is_valid_mcp_url("https://mcp.example.invalid/other"));
    assert!(!is_valid_mcp_url(
        "https://user:secret@mcp.example.invalid/mcp"
    ));

    let json = load_mcp_servers(&json_path, "json", &["mcpServers".to_string()]);
    assert_eq!(json["hermes"]["url"], "https://mcp.example.invalid/mcp");
    let jsonc = load_mcp_servers(&jsonc_path, "jsonc", &["mcp".to_string()]);
    assert_eq!(jsonc["hermes"]["url"], "https://jsonc.example.invalid/mcp");
    let toml = load_mcp_servers(&toml_path, "toml", &["mcp_servers".to_string()]);
    assert_eq!(toml["hermes"]["url"], "https://mcp.example.invalid/mcp");
    let yaml = load_mcp_servers(&yaml_path, "yaml", &["mcp_servers".to_string()]);
    assert_eq!(yaml["hermes"]["url"], "https://mcp.example.invalid/mcp");
    let rjson = load_mcp_servers(&reasonix_json, "reasonix", &["mcp".to_string()]);
    assert_eq!(rjson["hermes"]["command"], "npx");
    let rtoml = load_mcp_servers(&reasonix_toml, "reasonix_toml", &["plugins".to_string()]);
    assert_eq!(rtoml["hermes"]["command"], "npx");
    let cordis = load_mcp_servers(&cordis_yaml, "cordis_yaml", &["hermes".to_string()]);
    assert_eq!(cordis["hermes"]["url"], "https://mcp.example.invalid/mcp");
    assert!(!cordis.contains_key("hermes-disabled"));

    let script_runtime = concat!("py", "thon");
    let stdio = json!({"command": script_runtime, "args": ["bridge.py"]});
    let http = json!({"url": "https://mcp.example.invalid/mcp"});
    assert_eq!(
        prefer_url_entry(Some(&stdio), http.clone())["url"],
        "https://mcp.example.invalid/mcp"
    );
    assert_eq!(
        prefer_url_entry(Some(&http), stdio)["url"],
        "https://mcp.example.invalid/mcp"
    );

    let candidate = root.join("legacy.json");
    fs::write(
        &candidate,
        json!({"mcpServers": {"hermes": {"command": script_runtime, "args": ["bridge.py"]}}})
            .to_string(),
    )
    .unwrap();
    let tool = json!({
        "config_path": cordis_yaml,
        "format": "cordis_yaml",
        "mcp_key_path": ["hermes"],
        "config_candidates": [{
            "path": candidate,
            "format": "json",
            "key_path": ["mcpServers"]
        }]
    });
    let merged = load_tool_servers(&tool);
    assert_eq!(merged["hermes"]["url"], "https://mcp.example.invalid/mcp");
    assert!(merged["hermes"].get("command").is_none());

    let inspected = inspect_mcp_configuration(
        &merged,
        "hermes",
        "https://mcp.example.invalid/mcp",
        &["hermes-nas".to_string(), "hermes-memory".to_string()],
    );
    assert!(inspected.mcp_configured);
    assert_eq!(inspected.configured_url, "https://mcp.example.invalid/mcp");
    assert!(inspected.legacy_channels.is_empty());

    let records = json!([
        {
            "installed": true,
            "skills_compliant": true,
            "mcp_configured": true,
            "mcp_initialize_ok": true,
            "mcp_tools_list_ok": true,
            "capabilities": {"a": true, "b": true},
            "legacy_channels": ["old"]
        },
        {
            "installed": true,
            "skills_compliant": false,
            "mcp_configured": false,
            "mcp_initialize_ok": false,
            "mcp_tools_list_ok": false,
            "capabilities": {"a": false},
            "legacy_channels": []
        },
        {
            "installed": false,
            "skills_compliant": true,
            "mcp_configured": true
        }
    ]);
    let summary = summarize_records(records.as_array().unwrap());
    assert_eq!(summary.installed, 2);
    assert_eq!(summary.skills_compliant, 1);
    assert_eq!(summary.mcp_configured, 1);
    assert_eq!(summary.mcp_connected, 1);
    assert_eq!(summary.full_capabilities, 1);
    assert_eq!(summary.legacy_channels, 1);
    assert_eq!(audit_exit_code(0, 0), 0);
    assert_eq!(audit_exit_code(1, 0), 1);
    assert_eq!(audit_exit_code(0, 1), 2);
}

#[test]
fn fix_json_backup_mode_idempotency_and_dry_run() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let client = root.join("mcp.json");
    let original = concat!(
        "{\n",
        "  \"theme\": \"dark\",\n",
        "  \"mcpServers\": {\n",
        "    \"keep\": {\"url\": \"https://keep.example.invalid/mcp\"}\n",
        "  }\n",
        "}\n",
    );
    fs::write(&client, original).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&client, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let journal = Arc::new(RecordingJournal::default());
    let context = context(root, Arc::new(FakeSecretStore::new())).with_journal(journal.clone());
    let tool = tool_json(&client, json!({}));
    let expected = json!({
        "key": "ep1",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp"
    });

    let first = fix_mcp_tool(&context, &tool, &expected, false, true);
    assert_eq!(first.status, "updated", "{}", first.message);
    assert!(first.changed);
    let backup = first.backup.as_ref().expect("backup");
    assert_eq!(fs::read_to_string(&backup.path).unwrap(), original);
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&client).unwrap()).unwrap();
    assert_eq!(parsed["theme"], "dark");
    assert_eq!(
        parsed["mcpServers"]["hermes"]["url"],
        "https://mcp.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcpServers"]["keep"]["url"],
        "https://keep.example.invalid/mcp"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&client).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(
            fs::metadata(&backup.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(journal.receipts.lock().unwrap().len(), 1);
    assert_eq!(backups(root).len(), 1);

    let second = fix_mcp_tool(&context, &tool, &expected, false, true);
    assert_eq!(second.status, "unchanged");
    assert!(!second.changed);
    assert!(second.backup.is_none());
    assert_eq!(backups(root).len(), 1);

    let updated = json!({
        "key": "ep1",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp/v2"
    });
    let before_dry_run = fs::read(&client).unwrap();
    let dry = fix_mcp_tool(&context, &tool, &updated, true, true);
    assert_eq!(dry.status, "dry-run");
    assert!(dry.changed);
    assert!(dry.backup.is_none());
    assert_eq!(fs::read(&client).unwrap(), before_dry_run);
    assert_eq!(backups(root).len(), 1);

    let missing = root.join("new-dir").join("mcp.json");
    let missing_tool = tool_json(&missing, json!({}));
    let missing_dry = fix_mcp_tool(&context, &missing_tool, &expected, true, true);
    assert_eq!(missing_dry.status, "dry-run");
    assert!(!root.join("new-dir").exists());

    let created = fix_mcp_tool(&context, &missing_tool, &expected, false, true);
    assert_eq!(created.status, "created", "{}", created.message);
    assert!(missing.is_file());
    assert!(created.backup.is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&missing).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn fix_rejects_conflicts_and_invalid_configs_without_writes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let context = context(root, Arc::new(FakeSecretStore::new()));
    let client = root.join("mcp.json");
    let original = format!(
        "{}\n",
        json!({"mcpServers": {"hermes": {"command": concat!("py", "thon"), "args": ["bridge.py"]}}})
    );
    fs::write(&client, &original).unwrap();
    let tool = tool_json(&client, json!({}));
    let expected = json!({
        "key": "hermes",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp"
    });
    let conflict = fix_mcp_tool(&context, &tool, &expected, false, true);
    assert_eq!(conflict.status, "unsupported");
    assert_eq!(fs::read_to_string(&client).unwrap(), original);
    assert!(backups(root).is_empty());

    let stdio = json!({
        "key": "hermes",
        "name": "hermes",
        "command": "node",
        "args": ["server.js"],
        "transport": "stdio"
    });
    fs::write(
        &client,
        "{\"mcpServers\":{\"hermes\":{\"url\":\"https://mcp.example.invalid/mcp\"}}}\n",
    )
    .unwrap();
    let reverse = fix_mcp_tool(&context, &tool, &stdio, false, true);
    assert_eq!(reverse.status, "unsupported");
    assert!(fs::read_to_string(&client)
        .unwrap()
        .contains("https://mcp.example.invalid/mcp"));

    fs::write(&client, "{ not json").unwrap();
    let invalid = fix_mcp_tool(&context, &tool, &expected, false, true);
    assert_eq!(invalid.status, "error");
    assert_eq!(fs::read_to_string(&client).unwrap(), "{ not json");

    let unsupported_tool = tool_json(&client, json!({"fix_supported": false}));
    assert_eq!(
        fix_mcp_tool(&context, &unsupported_tool, &expected, false, true).status,
        "unsupported"
    );
    let missing_tool = json!({"name": "NoPath", "format": "json", "fix_supported": true});
    assert_eq!(
        fix_mcp_tool(&context, &missing_tool, &expected, false, true).status,
        "missing"
    );
    assert_eq!(
        fix_result_exit_code(&[fix_mcp_tool(&context, &tool, &expected, false, true)]),
        2
    );
    assert_eq!(fix_result_exit_code(&[conflict]), 1);
}

#[test]
fn fix_writes_auth_references_and_resolves_root_env_through_secret_store() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let secrets = Arc::new(FakeSecretStore::new());
    secrets.seed(
        SecretKey::new("synthetic-keychain-service", "default"),
        SecretValue::from_utf8("synthetic-resolved-secret"),
    );
    let context = context(root, secrets.clone());

    let json_path = root.join("root-env.json");
    fs::write(&json_path, "{\"mcpServers\": {}}\n").unwrap();
    let json_tool = tool_json(&json_path, json!({"mcp_root_env_style": "env"}));
    let keychain = json!({
        "key": "keychain-ep",
        "name": "keychain-ep",
        "url": "https://kc.example.invalid/mcp",
        "auth_mode": "keychain",
        "auth_keychain": "synthetic-keychain-service"
    });
    let result = fix_mcp_tool(&context, &json_tool, &keychain, false, true);
    assert_eq!(result.status, "updated", "{}", result.message);
    assert!(!result.message.contains("synthetic-resolved-secret"));
    assert!(result.message.contains("已注入客户端 env 块"));
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(
        parsed["mcpServers"]["keychain-ep"]["headers"]["Authorization"],
        "Bearer ${env.KEYCHAIN_EP_MCP_TOKEN}"
    );
    assert_eq!(
        parsed["env"]["KEYCHAIN_EP_MCP_TOKEN"],
        "synthetic-resolved-secret"
    );

    let toml_path = root.join("codex.toml");
    fs::write(&toml_path, "").unwrap();
    let toml_tool = tool_json(
        &toml_path,
        json!({"format": "toml", "mcp_key_path": ["mcp_servers"]}),
    );
    let env_profile = json!({
        "key": "hermes",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp",
        "auth_mode": "env",
        "auth_token_env": "SYNTHETIC_TOKEN"
    });
    let toml_result = fix_mcp_tool(&context, &toml_tool, &env_profile, false, true);
    assert_eq!(toml_result.status, "updated", "{}", toml_result.message);
    assert!(toml_result.message.contains("verified"));
    let toml_text = fs::read_to_string(&toml_path).unwrap();
    let servers = parse_mcp_servers_toml(&toml_text, "mcp_servers").unwrap();
    assert_eq!(servers["hermes"]["bearer_token_env_var"], "SYNTHETIC_TOKEN");
    assert!(servers["hermes"].get("http_headers").is_none());
    assert!(!toml_text.contains("synthetic-resolved-secret"));

    let plain_json = root.join("plain.json");
    fs::write(&plain_json, "{\"mcpServers\": {}}\n").unwrap();
    let plain_tool = tool_json(&plain_json, json!({}));
    let plain_result = fix_mcp_tool(&context, &plain_tool, &env_profile, false, true);
    assert_eq!(plain_result.status, "updated");
    assert!(plain_result.message.contains("不会解析占位符"));
    assert!(plain_result.message.contains("SYNTHETIC_TOKEN"));
    let plain_parsed: Value =
        serde_json::from_str(&fs::read_to_string(&plain_json).unwrap()).unwrap();
    assert_eq!(
        plain_parsed["mcpServers"]["hermes"]["headers"]["Authorization"],
        "Bearer ${env:SYNTHETIC_TOKEN}"
    );
    assert!(plain_parsed.get("env").is_none());

    let missing_source = json!({
        "key": "hermes",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp",
        "auth_mode": "keychain"
    });
    let before_missing = fs::read(&plain_json).unwrap();
    let missing_result = fix_mcp_tool(&context, &plain_tool, &missing_source, false, true);
    assert_eq!(missing_result.status, "unsupported");
    assert_eq!(fs::read(&plain_json).unwrap(), before_missing);

    secrets.fail_with(Some(SecretState::AccessDenied));
    let failed_path = root.join("failed-env.json");
    fs::write(&failed_path, "{\"mcpServers\": {}}\n").unwrap();
    let failed_tool = tool_json(&failed_path, json!({"mcp_root_env_style": "env"}));
    let failed = fix_mcp_tool(&context, &failed_tool, &keychain, false, true);
    assert_eq!(failed.status, "updated", "{}", failed.message);
    assert!(failed.message.contains("真值未取到"));
    assert!(!failed.message.contains("synthetic-resolved-secret"));
    let failed_parsed: Value =
        serde_json::from_str(&fs::read_to_string(&failed_path).unwrap()).unwrap();
    assert_eq!(
        failed_parsed["mcpServers"]["keychain-ep"]["headers"]["Authorization"],
        "Bearer ${env.KEYCHAIN_EP_MCP_TOKEN}"
    );
    assert!(failed_parsed.get("env").is_none());
}

#[test]
fn fix_clients_writes_every_endpoint_and_syncs_attach_only_by_addition() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let overlay = home.join("profiles.local.yaml");
    fs::write(&overlay, "{}").unwrap();
    let client_path = home.join("mcp.json");
    fs::write(&client_path, "{\"mcpServers\": {}}\n").unwrap();
    let paths = paths_for(home);
    let context = EndpointWriteContext::new(
        home.join("config.yaml"),
        home.to_path_buf(),
        home.to_path_buf(),
        policy_for(home),
        Arc::new(FakeSecretStore::new()),
    );
    let tool = tool_json(
        &client_path,
        json!({"name": "Codex", "mcp_attach": ["ep1"]}),
    );
    let config = json!({
        "active_profile": "ep1",
        "profile_sources": [overlay],
        "profiles": {
            "ep1": {"name": "ep1", "url": "https://one.example.invalid/mcp"},
            "ep2": {"name": "ep2", "url": "https://two.example.invalid/mcp"}
        },
        "mcp_tools": [tool.clone()]
    });
    let options = FixClientsOptions {
        dry_run: false,
        detector: Some(Arc::new(InstalledDetector)),
        ..FixClientsOptions::default()
    };

    let results = fix_mcp_clients(&context, &paths, &config, &options).expect("fix clients");
    assert_eq!(results.len(), 2, "{results:#?}");
    assert!(results.iter().all(|result| result.status == "updated"));
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&client_path).unwrap()).unwrap();
    assert_eq!(
        parsed["mcpServers"]["ep1"]["url"],
        "https://one.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcpServers"]["ep2"]["url"],
        "https://two.example.invalid/mcp"
    );
    let overlay_parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(
        overlay_parsed["client_mcp_attach"]["Codex"],
        json!(["ep1", "ep2"])
    );
    let backups_after_first = backups(home).len();
    assert!(backups_after_first >= 2);

    let second = fix_mcp_clients(&context, &paths, &config, &options).expect("fix again");
    assert_eq!(second.len(), 2);
    assert!(second.iter().all(|result| result.status == "unchanged"));
    assert_eq!(backups(home).len(), backups_after_first);

    let no_declaration_overlay = home.join("profiles.nodecl.yaml");
    fs::write(&no_declaration_overlay, "{}").unwrap();
    let no_declaration_client = home.join("nodecl.json");
    fs::write(&no_declaration_client, "{\"mcpServers\": {}}\n").unwrap();
    let no_declaration_tool = tool_json(&no_declaration_client, json!({"name": "Cursor"}));
    let no_declaration_config = json!({
        "active_profile": "ep1",
        "profile_sources": [no_declaration_overlay],
        "profiles": {
            "ep1": {"name": "ep1", "url": "https://one.example.invalid/mcp"},
            "ep2": {"name": "ep2", "url": "https://two.example.invalid/mcp"}
        },
        "mcp_tools": [no_declaration_tool]
    });
    fix_mcp_clients(&context, &paths, &no_declaration_config, &options)
        .expect("fix undeclared client");
    let overlay_text = fs::read_to_string(&no_declaration_overlay).unwrap();
    assert!(!overlay_text.contains("client_mcp_attach"));

    let sync_noop = sync_client_attach(
        &context,
        &config,
        &json!({"name": "Codex", "mcp_attach": ["ep1", "ep2"]}),
        &["ep1".to_string()],
        true,
    )
    .expect("sync noop");
    assert!(sync_noop.is_none());
    let sync_undeclared = sync_client_attach(
        &context,
        &config,
        &json!({"name": "Cursor"}),
        &["ep1".to_string()],
        true,
    )
    .expect("undeclared");
    assert!(sync_undeclared.is_none());
    let sync_empty = sync_client_attach(
        &context,
        &config,
        &json!({"name": "Codex", "mcp_attach": ["ep1"]}),
        &[],
        true,
    )
    .expect("empty ready");
    assert!(sync_empty.is_none());

    let preview = fix_mcp_clients(
        &context,
        &paths,
        &config,
        &FixClientsOptions {
            dry_run: true,
            profile: Some(json!({
                "name": "ep1",
                "url": "https://one-v2.example.invalid/mcp"
            })),
            profile_key: Some("ep1".to_string()),
            detector: Some(Arc::new(InstalledDetector)),
            ..FixClientsOptions::default()
        },
    )
    .expect("single profile preview");
    assert_eq!(preview.len(), 1);
    assert_eq!(preview[0].status, "dry-run");
}

#[test]
fn remove_entry_and_legacy_contracts_preserve_other_data() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let context = context(root, Arc::new(FakeSecretStore::new()));
    let client = root.join("mcp.json");
    let original = concat!(
        "{\n",
        "  \"theme\": \"dark\",\n",
        "  \"mcpServers\": {\n",
        "    \"hermes\": {\"url\": \"https://mcp.example.invalid/mcp\"},\n",
        "    \"my-mcp\": {\"url\": \"https://remove.example.invalid/mcp\"}\n",
        "  }\n",
        "}\n",
    );
    fs::write(&client, original).unwrap();
    let tool = tool_json(&client, json!({}));

    let removed = remove_mcp_entries_tool(&context, &tool, &["my-mcp".to_string()], false);
    assert_eq!(removed.status, "updated");
    assert_eq!(removed.message, "条目已移除并校验通过");
    assert_eq!(
        fs::read_to_string(&removed.backup.as_ref().unwrap().path).unwrap(),
        original
    );
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&client).unwrap()).unwrap();
    assert_eq!(parsed["theme"], "dark");
    assert!(parsed["mcpServers"].get("my-mcp").is_none());
    assert!(parsed["mcpServers"].get("hermes").is_some());

    let unknown = remove_mcp_entries_tool(&context, &tool, &["missing".to_string()], false);
    assert_eq!(unknown.status, "unchanged");
    assert_eq!(unknown.message, "没有匹配到要移除的条目");

    fs::write(&client, "{\"mcpServers\":{\"my-mcp\":{}}}\n").unwrap();
    let before_dry = fs::read(&client).unwrap();
    let dry = remove_mcp_entries_tool(&context, &tool, &["my-mcp".to_string()], true);
    assert_eq!(dry.status, "dry-run");
    assert_eq!(dry.message, "将移除匹配到的条目");
    assert_eq!(fs::read(&client).unwrap(), before_dry);

    fs::write(&client, "{ broken").unwrap();
    let broken = remove_mcp_entries_tool(&context, &tool, &["my-mcp".to_string()], false);
    assert_eq!(broken.status, "error");
    assert_eq!(fs::read_to_string(&client).unwrap(), "{ broken");

    let missing = remove_mcp_entries_tool(
        &context,
        &tool_json(&root.join("absent.json"), json!({})),
        &["x".to_string()],
        false,
    );
    assert_eq!(missing.status, "missing");
    let unsupported = remove_mcp_entries_tool(
        &context,
        &tool_json(&client, json!({"fix_supported": false})),
        &["x".to_string()],
        false,
    );
    assert_eq!(unsupported.status, "unsupported");

    fs::write(
        &client,
        concat!(
            "{\"mcpServers\":{\"hermes\":{\"url\":\"https://mcp.example.invalid/mcp\"},",
            "\"ai-memory\":{\"command\":\"legacy\"},\"tool-legacy\":{}}}\n"
        ),
    )
    .unwrap();
    let legacy_tool = tool_json(&client, json!({"legacy_names": ["tool-legacy"]}));
    let legacy = remove_legacy_mcp_tool(
        &context,
        &legacy_tool,
        &json!({"legacy_names": ["ai-memory"]}),
        false,
    );
    assert_eq!(legacy.status, "updated");
    assert_eq!(legacy.message, "旧通道条目已移除并校验通过");
    let parsed_legacy: Value = serde_json::from_str(&fs::read_to_string(&client).unwrap()).unwrap();
    assert!(parsed_legacy["mcpServers"].get("ai-memory").is_none());
    assert!(parsed_legacy["mcpServers"].get("tool-legacy").is_none());
    assert!(parsed_legacy["mcpServers"].get("hermes").is_some());

    let no_legacy = remove_legacy_mcp_tool(
        &context,
        &legacy_tool,
        &json!({"legacy_names": ["ai-memory"]}),
        false,
    );
    assert_eq!(no_legacy.status, "unchanged");
    assert_eq!(no_legacy.message, "没有残留的旧通道条目");

    fs::write(&client, "{\"mcpServers\":{\"ai-memory\":{}}}\n").unwrap();
    let legacy_dry = remove_legacy_mcp_tool(
        &context,
        &legacy_tool,
        &json!({"legacy_names": ["ai-memory"]}),
        true,
    );
    assert_eq!(legacy_dry.status, "dry-run");
    assert_eq!(legacy_dry.message, "将移除旧通道条目");

    let toml_path = root.join("config.toml");
    fs::write(
        &toml_path,
        "# keep comment\n[mcp_servers.hermes]\nurl = \"https://mcp.example.invalid/mcp\"\n\n[mcp_servers.my-mcp]\nurl = \"https://remove.example.invalid/mcp\"\n",
    )
    .unwrap();
    let toml_tool = tool_json(
        &toml_path,
        json!({"format": "toml", "mcp_key_path": ["mcp_servers"]}),
    );
    let toml_removed =
        remove_mcp_entries_tool(&context, &toml_tool, &["my-mcp".to_string()], false);
    assert_eq!(toml_removed.status, "updated");
    let toml_text = fs::read_to_string(&toml_path).unwrap();
    assert!(toml_text.contains("# keep comment"));
    assert!(toml_text.contains("[mcp_servers.hermes]"));
    assert!(!toml_text.contains("[mcp_servers.my-mcp]"));
}

#[cfg(unix)]
#[test]
fn write_failure_leaves_original_content_and_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let client = root.join("mcp.json");
    let original = "{\"mcpServers\": {}}\n";
    fs::write(&client, original).unwrap();
    fs::set_permissions(&client, fs::Permissions::from_mode(0o640)).unwrap();
    let context = context(root, Arc::new(FakeSecretStore::new()));
    let tool = tool_json(&client, json!({}));
    let expected = json!({
        "key": "ep1",
        "name": "hermes",
        "url": "https://mcp.example.invalid/mcp"
    });

    fs::set_permissions(root, fs::Permissions::from_mode(0o500)).unwrap();
    let result = fix_mcp_tool(&context, &tool, &expected, false, true);
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.status, "error");
    assert_eq!(fs::read_to_string(&client).unwrap(), original);
    assert_eq!(
        fs::metadata(&client).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(backups(root).is_empty());
}

#[test]
fn fix_clients_resolves_overlay_only_active_endpoints_and_syncs_attach_by_addition() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let overlay = home.join("profiles.local.yaml");
    fs::write(
        &overlay,
        concat!(
            "active_profile: ep1\n",
            "profiles:\n",
            "  ep1:\n",
            "    name: ep1\n",
            "    url: https://one.example.invalid/mcp\n",
            "  ep2:\n",
            "    name: ep2\n",
            "    url: https://two.example.invalid/mcp\n",
        ),
    )
    .unwrap();
    let client_path = home.join("mcp.json");
    fs::write(&client_path, "{\"mcpServers\": {}}\n").unwrap();
    let paths = paths_for(home);
    let context = context(home, Arc::new(FakeSecretStore::new()));
    let tool = tool_json(
        &client_path,
        json!({
            "name": "Codex",
            "mcp_attach": ["ep1"],
            "unified_name": "overlay-unified"
        }),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {},
        "mcp_tools": [tool]
    });
    let options = FixClientsOptions {
        detector: Some(Arc::new(InstalledDetector)),
        ..FixClientsOptions::default()
    };

    let results = fix_mcp_clients(&context, &paths, &config, &options).expect("fix clients");
    assert_eq!(results.len(), 2, "{results:#?}");
    assert!(results.iter().all(|result| result.status == "updated"));
    let parsed: Value = serde_json::from_str(&fs::read_to_string(&client_path).unwrap()).unwrap();
    assert_eq!(
        parsed["mcpServers"]["overlay-unified"]["url"],
        "https://one.example.invalid/mcp"
    );
    assert_eq!(
        parsed["mcpServers"]["ep2"]["url"],
        "https://two.example.invalid/mcp"
    );
    let overlay_parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(
        overlay_parsed["client_mcp_attach"]["Codex"],
        json!(["ep1", "ep2"])
    );

    let no_active_overlay = home.join("profiles.no-active.yaml");
    fs::write(
        &no_active_overlay,
        concat!(
            "profiles:\n",
            "  ep-solo:\n",
            "    name: canonical-name\n",
            "    url: https://solo.example.invalid/mcp\n",
        ),
    )
    .unwrap();
    let no_active_client = home.join("no-active.json");
    fs::write(&no_active_client, "{\"mcpServers\": {}}\n").unwrap();
    let no_active_tool = tool_json(
        &no_active_client,
        json!({
            "name": "Codex",
            "mcp_attach": ["ep-solo"],
            "unified_name": "unexpected-alias"
        }),
    );
    let no_active_config = json!({
        "profile_sources": [no_active_overlay],
        "profiles": {},
        "mcp_tools": [no_active_tool]
    });
    let no_active_results =
        fix_mcp_clients(&context, &paths, &no_active_config, &options).expect("fix no active");
    assert_eq!(no_active_results.len(), 1);
    assert_eq!(no_active_results[0].status, "updated");
    let no_active_parsed: Value =
        serde_json::from_str(&fs::read_to_string(&no_active_client).unwrap()).unwrap();
    assert_eq!(
        no_active_parsed["mcpServers"]["canonical-name"]["url"],
        "https://solo.example.invalid/mcp"
    );
    assert!(no_active_parsed["mcpServers"]
        .get("unexpected-alias")
        .is_none());
}
