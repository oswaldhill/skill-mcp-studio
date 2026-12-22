use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use http::{header, HeaderName};
use serde_json::{json, Value};
use sms_contracts::diagnostics::EndpointProbeResult;
use sms_contracts::receipt::{ReceiptStatus, VerificationState};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{
    AllowedRoots, CancellationToken, FakeSecretStore, PathPolicy, SecretKey, SecretValue,
    SymlinkPolicy,
};
use sms_mcp::checker::{audit_exit_code, inspect_mcp_configuration, load_mcp_servers};
use sms_mcp::credentials::REDACTED;
use sms_mcp::endpoint_store::EndpointWriteContext;
use sms_mcp::mounts::{
    attach_endpoints, build_mcp_workspace, build_mcp_workspace_with_status,
    endpoint_status_summary, probe_endpoint_status, EndpointLibraryMarketInstaller,
};
use sms_mcp::probe::{
    endpoint_exit_code, not_run_endpoint_result, ENDPOINT_FAILED, ENDPOINT_NOT_RUN, ENDPOINT_OK,
};
use sms_mcp::render::parse_yaml_document;
use sms_mcp::AttachRequest;
use sms_mcp::McpMarketInstallPlan;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn paths_for(home: &Path) -> AppPaths {
    let repo = home.join("repo");
    fs::create_dir_all(repo.join("data")).expect("data dir");
    fs::create_dir_all(repo.join("resources")).expect("resources dir");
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

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn context_for(paths: &AppPaths, root: &Path) -> EndpointWriteContext {
    EndpointWriteContext::from_paths(paths, policy_for(root), Arc::new(FakeSecretStore::new()))
}

fn backup_paths(root: &Path) -> Vec<PathBuf> {
    fn visit(dir: &Path, output: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                visit(&path, output);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
            {
                output.push(path);
            }
        }
    }
    let mut output = Vec::new();
    visit(root, &mut output);
    output.sort();
    output
}

fn file_snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(base: &Path, dir: &Path, output: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                visit(base, &path, output);
            } else {
                let relative = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
                output.insert(relative, fs::read(&path).unwrap_or_default());
            }
        }
    }
    let mut output = BTreeMap::new();
    visit(root, root, &mut output);
    output
}

fn request_json(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

fn header_is(request: &Request, name: HeaderName, expected: &str) -> bool {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        == Some(expected)
}

#[test]
fn attach_endpoints_updates_client_and_overlay_and_is_idempotent() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let overlay = paths
        .config_path()
        .parent()
        .expect("config parent")
        .join("profiles.local.yaml");
    let original_overlay = "# endpoint overlay comment\nprofiles: {}\n";
    fs::write(&overlay, original_overlay).expect("write overlay");
    let client = home.join("mcp.json");
    let original_client = concat!(
        "{\n",
        "  \"theme\": \"dark\",\n",
        "  \"mcpServers\": {\n",
        "    \"existing\": {\"url\": \"https://existing.example.invalid/mcp\"}\n",
        "  }\n",
        "}\n",
    );
    fs::write(&client, original_client).expect("write client");

    let token = "synthetic-token-ep1";
    let config = json!({
        "active_profile": "ep1",
        "profile_sources": ["profiles.local.yaml"],
        "profiles": {
            "ep1": {
                "name": "ep1",
                "url": "https://one.example.invalid/mcp",
                "auth_mode": "token",
                "auth_token": token
            },
            "ep2": {"name": "ep2", "url": "https://two.example.invalid/mcp"}
        },
        "mcp_tools": [{
            "name": "Synthetic Client",
            "config_path": client,
            "format": "json",
            "mcp_key_path": ["mcpServers"],
            "fix_supported": true,
            "mcp_attach": ["ep1"]
        }]
    });
    let context = context_for(&paths, home);
    let request = AttachRequest {
        client: "Synthetic Client".to_string(),
        dry_run: false,
        endpoint_keys: vec!["ep1".to_string(), "ep2".to_string()],
    };

    let first = attach_endpoints(&context, &paths, &config, &request).expect("attach");
    assert_eq!(first.client, "Synthetic Client");
    assert_eq!(first.attached, vec!["ep1", "ep2"]);
    assert!(first.skipped.is_empty());
    assert_eq!(first.endpoint_keys, vec!["ep1", "ep2"]);
    assert_eq!(first.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(first.receipt.verification, VerificationState::Verified);
    assert_eq!(
        first.config_path.as_deref(),
        Some(client.to_string_lossy().as_ref())
    );
    let serialized = serde_json::to_string(&first).expect("serialize receipt");
    assert!(!serialized.contains(token), "secret leaked: {serialized}");
    assert!(!format!("{first:?}").contains(token));

    let parsed_client: Value =
        serde_json::from_str(&fs::read_to_string(&client).expect("read client")).expect("parse");
    assert_eq!(parsed_client["theme"], "dark");
    assert_eq!(
        parsed_client["mcpServers"]["existing"]["url"],
        "https://existing.example.invalid/mcp"
    );
    assert_eq!(
        parsed_client["mcpServers"]["ep1"]["url"],
        "https://one.example.invalid/mcp"
    );
    assert_eq!(
        parsed_client["mcpServers"]["ep1"]["headers"]["Authorization"],
        format!("Bearer {token}")
    );
    assert_eq!(
        parsed_client["mcpServers"]["ep2"]["url"],
        "https://two.example.invalid/mcp"
    );
    let overlay_text = fs::read_to_string(&overlay).expect("read overlay");
    assert!(overlay_text.contains("# endpoint overlay comment"));
    let parsed_overlay = parse_yaml_document(&overlay_text).expect("parse overlay");
    assert_eq!(
        parsed_overlay["client_mcp_attach"]["Synthetic Client"],
        json!(["ep1", "ep2"])
    );
    assert!(parsed_overlay["profiles"].as_object().is_some());

    let backups = backup_paths(home);
    assert!(backups
        .iter()
        .any(|path| path.to_string_lossy().contains("profiles.local.yaml.bak-")));
    assert!(backups
        .iter()
        .any(|path| path.to_string_lossy().contains("mcp.json.bak-")));
    let overlay_backup = backups
        .iter()
        .find(|path| path.to_string_lossy().contains("profiles.local.yaml.bak-"))
        .expect("overlay backup");
    assert_eq!(
        fs::read_to_string(overlay_backup).expect("backup contents"),
        original_overlay
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(overlay_backup)
                .expect("backup metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    let backup_count = backups.len();
    let second = attach_endpoints(&context, &paths, &config, &request).expect("attach again");
    assert_eq!(second.attached, vec!["ep1", "ep2"]);
    assert_eq!(second.receipt.status, ReceiptStatus::Unchanged);
    assert!(second.receipt.backup.is_none());
    assert_eq!(backup_paths(home).len(), backup_count);
    assert_eq!(
        parse_yaml_document(&fs::read_to_string(&overlay).expect("read overlay"))
            .expect("parse overlay")["client_mcp_attach"]["Synthetic Client"],
        json!(["ep1", "ep2"])
    );
}

#[test]
fn attach_dry_run_is_zero_write_and_unsupported_clients_are_skipped() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let overlay = paths
        .config_path()
        .parent()
        .expect("config parent")
        .join("profiles.local.yaml");
    fs::write(&overlay, "profiles: {}\n").expect("write overlay");
    let client = home.join("existing.json");
    fs::write(&client, "{\"mcpServers\":{}}\n").expect("write client");
    let missing = home.join("missing-parent").join("nested").join("mcp.json");
    let unsupported_path = home.join("unsupported.json");

    let config = json!({
        "active_profile": "ep1",
        "profile_sources": ["profiles.local.yaml"],
        "profiles": {
            "ep1": {"name": "ep1", "url": "https://one.example.invalid/mcp"},
            "ep2": {"name": "ep2", "url": "https://two.example.invalid/mcp"}
        },
        "mcp_tools": [
            {
                "name": "Existing",
                "config_path": client,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true,
                "mcp_attach": ["ep1"]
            },
            {
                "name": "MissingParent",
                "config_path": missing,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true,
                "mcp_attach": ["ep1"]
            },
            {
                "name": "Unsupported",
                "config_path": unsupported_path,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": false,
                "mcp_attach": ["ep1"]
            }
        ]
    });
    let context = context_for(&paths, home);
    let before = file_snapshot(home);
    let dry_request = AttachRequest {
        client: "Existing".to_string(),
        dry_run: true,
        endpoint_keys: vec!["ep1".to_string(), "ep2".to_string()],
    };
    let preview =
        attach_endpoints(&context, &paths, &config, &dry_request).expect("dry-run attach");
    assert_eq!(preview.attached, vec!["ep1", "ep2"]);
    assert!(preview.skipped.is_empty());
    assert_eq!(preview.receipt.status, ReceiptStatus::Planned);
    assert_eq!(preview.receipt.verification, VerificationState::Planned);
    assert_eq!(file_snapshot(home), before);
    assert!(backup_paths(home).is_empty());

    let missing_request = AttachRequest {
        client: "MissingParent".to_string(),
        dry_run: true,
        endpoint_keys: vec!["ep1".to_string()],
    };
    let missing_preview =
        attach_endpoints(&context, &paths, &config, &missing_request).expect("missing dry-run");
    assert_eq!(missing_preview.attached, vec!["ep1"]);
    assert_eq!(missing_preview.receipt.status, ReceiptStatus::Planned);
    assert!(!home.join("missing-parent").exists());
    assert_eq!(file_snapshot(home), before);

    let unsupported_request = AttachRequest {
        client: "Unsupported".to_string(),
        dry_run: false,
        endpoint_keys: vec!["ep1".to_string()],
    };
    let skipped = attach_endpoints(&context, &paths, &config, &unsupported_request)
        .expect("unsupported attach");
    assert!(skipped.attached.is_empty());
    assert_eq!(skipped.skipped, vec!["ep1"]);
    assert_eq!(skipped.receipt.status, ReceiptStatus::Failed);
    assert!(!unsupported_path.exists());
    assert_eq!(file_snapshot(home), before);
    assert!(backup_paths(home).is_empty());
}

#[test]
fn workspace_reports_expected_observed_missing_and_undeclared_with_overlay() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let repo = paths.config_path().parent().expect("repo").to_path_buf();
    let overlay = repo.join("profiles.local.yaml");
    fs::write(
        &overlay,
        "client_mcp_attach:\n  DiscoveredClient:\n    - ep2\n",
    )
    .expect("write overlay");

    let declared_path = home.join("declared.json");
    let full_path = home.join("full.json");
    let discovered_path = home.join("discovered.json");
    let raw_ep1 = "https://synthetic-user:pass@api.example.invalid/mcp?token=query-456#frag";
    fs::write(
        &declared_path,
        json!({
            "mcpServers": {
                "ep1": {"url": raw_ep1},
                "ep2": {"url": "https://two.example.invalid/mcp"}
            }
        })
        .to_string(),
    )
    .expect("declared client");
    fs::write(
        &full_path,
        json!({"mcpServers": {"ep1": {"url": raw_ep1}}}).to_string(),
    )
    .expect("full client");
    fs::write(
        &discovered_path,
        json!({"mcpServers": {"ep2": {"url": "https://two.example.invalid/mcp"}}}).to_string(),
    )
    .expect("discovered client");
    fs::write(
        paths.discovered_tools_path(),
        serde_json::to_string(&json!([{
            "name": "DiscoveredClient",
            "config_path": discovered_path,
            "format": "json",
            "mcp_key_path": ["mcpServers"],
            "fix_supported": true
        }]))
        .expect("discovered json"),
    )
    .expect("write discovered");

    let config = json!({
        "profile_sources": ["profiles.local.yaml"],
        "profiles": {
            "ep1": {
                "name": "ep1",
                "url": raw_ep1,
                "auth_mode": "token",
                "auth_token": "synthetic-token-ep1"
            },
            "ep2": {"name": "ep2", "url": "https://two.example.invalid/mcp"}
        },
        "mcp_tools": [
            {
                "name": "Declared",
                "config_path": declared_path,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true,
                "mcp_attach": ["ep1"]
            },
            {
                "name": "FullLibrary",
                "config_path": full_path,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true
            },
            {
                "name": "NoMcp",
                "fix_supported": false
            }
        ]
    });

    let workspace = build_mcp_workspace(&paths, &config).expect("workspace");
    assert_eq!(workspace.endpoint_keys, vec!["ep1", "ep2"]);
    assert_eq!(workspace.endpoints.len(), 2);
    assert_eq!(
        workspace.endpoints[0].url.as_deref(),
        Some("https://api.example.invalid/mcp")
    );
    assert!(workspace.endpoints[0].auth_ref.is_none());
    assert_eq!(workspace.endpoint_status.len(), 2);
    assert!(workspace
        .endpoint_status
        .iter()
        .all(|status| status.state == ENDPOINT_NOT_RUN));

    let declared = workspace
        .clients
        .iter()
        .find(|client| client.name == "Declared")
        .expect("declared state");
    assert_eq!(declared.expected_attach, vec!["ep1"]);
    assert_eq!(declared.observed_attach, vec!["ep1", "ep2"]);
    assert!(declared.missing_attach.is_empty());
    assert_eq!(declared.undeclared_attach, vec!["ep2"]);
    assert!(declared.auto_configurable);
    assert!(declared.supports_mcp);

    let full = workspace
        .clients
        .iter()
        .find(|client| client.name == "FullLibrary")
        .expect("full state");
    assert_eq!(full.expected_attach, vec!["ep1", "ep2"]);
    assert_eq!(full.observed_attach, vec!["ep1"]);
    assert_eq!(full.missing_attach, vec!["ep2"]);
    assert!(full.undeclared_attach.is_empty());

    let discovered = workspace
        .clients
        .iter()
        .find(|client| client.name == "DiscoveredClient")
        .expect("discovered state");
    assert_eq!(discovered.expected_attach, vec!["ep2"]);
    assert_eq!(discovered.observed_attach, vec!["ep2"]);
    assert!(discovered.missing_attach.is_empty());
    assert!(discovered.undeclared_attach.is_empty());

    let no_mcp = workspace
        .clients
        .iter()
        .find(|client| client.name == "NoMcp")
        .expect("no mcp state");
    assert!(!no_mcp.supports_mcp);
    assert!(!no_mcp.auto_configurable);
    assert!(no_mcp.expected_attach.is_empty());
    assert!(no_mcp.observed_attach.is_empty());

    let serialized = serde_json::to_string(&workspace).expect("serialize workspace");
    for forbidden in [
        "synthetic-user",
        "pass",
        "query-456",
        "synthetic-token-ep1",
        "#frag",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "leaked {forbidden}: {serialized}"
        );
    }

    let status = vec![
        EndpointProbeResult {
            checked_at: None,
            error: None,
            http_status: Some(200),
            key: "ep1".to_string(),
            latency_ms: Some(12),
            name: "ep1".to_string(),
            state: ENDPOINT_OK.to_string(),
        },
        not_run_endpoint_result("ep2", "ep2"),
    ];
    let workspace = build_mcp_workspace_with_status(&paths, &config, status).expect("with status");
    assert_eq!(workspace.endpoint_status[0].state, ENDPOINT_OK);
    assert_eq!(workspace.endpoint_status[1].state, ENDPOINT_NOT_RUN);
}

#[test]
fn overlay_only_endpoint_is_visible_in_workspace_and_mounts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let repo = paths.config_path().parent().expect("repo").to_path_buf();
    let overlay = repo.join("profiles.local.yaml");
    fs::write(
        &overlay,
        concat!(
            "profiles:\n",
            "  overlay-only:\n",
            "    name: overlay-only\n",
            "    url: https://overlay.example.invalid/mcp\n",
        ),
    )
    .expect("write overlay");
    let client_path = home.join("overlay-client.json");
    fs::write(&client_path, "{\"mcpServers\": {}}\n").expect("write client");
    let config = json!({
        "profile_sources": ["profiles.local.yaml"],
        "profiles": {},
        "mcp_tools": [{
            "name": "OverlayClient",
            "config_path": client_path,
            "format": "json",
            "mcp_key_path": ["mcpServers"],
            "fix_supported": true
        }]
    });

    let workspace = build_mcp_workspace(&paths, &config).expect("workspace");
    assert_eq!(workspace.endpoint_keys, vec!["overlay-only"]);
    let client = workspace
        .clients
        .iter()
        .find(|client| client.name == "OverlayClient")
        .expect("overlay client");
    assert_eq!(client.expected_attach, vec!["overlay-only"]);
    assert_eq!(client.missing_attach, vec!["overlay-only"]);

    let ctx = context_for(&paths, home);
    let request = AttachRequest {
        client: "OverlayClient".to_string(),
        endpoint_keys: vec!["overlay-only".to_string()],
        dry_run: false,
    };
    let receipt =
        attach_endpoints(&ctx, &paths, &config, &request).expect("attach overlay endpoint");
    assert_eq!(receipt.attached, vec!["overlay-only"]);
    assert_eq!(receipt.receipt.status, ReceiptStatus::Succeeded);
    let written: Value =
        serde_json::from_str(&fs::read_to_string(&client_path).expect("client")).expect("json");
    assert_eq!(
        written["mcpServers"]["overlay-only"]["url"],
        "https://overlay.example.invalid/mcp"
    );
    let overlay_parsed =
        parse_yaml_document(&fs::read_to_string(&overlay).expect("overlay")).expect("yaml");
    assert_eq!(
        overlay_parsed["client_mcp_attach"]["OverlayClient"],
        json!(["overlay-only"])
    );
}

#[tokio::test]
async fn endpoint_status_uses_task10_probe_and_does_not_change_audit_exit_code() {
    let server = MockServer::start().await;
    let token = "synthetic-token-ep1";
    Mock::given(any())
        .respond_with(move |request: &Request| {
            if request.url.path() == "/fail/mcp" {
                return ResponseTemplate::new(500).set_body_string("synthetic failure");
            }
            if request.url.path() != "/mcp" {
                return ResponseTemplate::new(404);
            }
            let expected = format!("Bearer {token}");
            if !header_is(request, header::AUTHORIZATION, &expected) {
                return ResponseTemplate::new(401);
            }
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => ResponseTemplate::new(200)
                    .insert_header("Mcp-Session-Id", "synthetic-session")
                    .set_body_string(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 1,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "capabilities": {},
                                "serverInfo": {"name": "synthetic"}
                            }
                        })
                        .to_string(),
                    ),
                Some("notifications/initialized") => {
                    if header_is(
                        request,
                        HeaderName::from_static("mcp-session-id"),
                        "synthetic-session",
                    ) {
                        ResponseTemplate::new(202)
                    } else {
                        ResponseTemplate::new(400)
                    }
                }
                Some("tools/list") => ResponseTemplate::new(200).set_body_string(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "result": {"tools": [{"name": "synthetic_tool"}]}
                    })
                    .to_string(),
                ),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;

    let secrets = Arc::new(FakeSecretStore::new());
    secrets.seed(
        SecretKey::new("synthetic-service", "default"),
        SecretValue::from_utf8(token),
    );
    let ok_url = format!("{}/mcp", server.uri());
    let fail_url = format!("{}/fail/mcp", server.uri());
    let config = json!({
        "profiles": {
            "ep-ok": {
                "name": "OK Endpoint",
                "url": ok_url,
                "url_policy": "relaxed",
                "auth_mode": "keychain",
                "auth_keychain": "synthetic-service",
                "auth_keychain_account": "default"
            },
            "ep-fail": {
                "name": "Failed Endpoint",
                "url": fail_url,
                "url_policy": "relaxed"
            },
            "ep-missing": {
                "name": "Missing Credential",
                "url": ok_url,
                "url_policy": "relaxed",
                "auth_mode": "keychain",
                "auth_keychain": "missing-service"
            }
        }
    });
    let records = sms_mcp::endpoint_library::endpoint_records(&config).expect("records");
    let results = probe_endpoint_status(
        &records,
        &config,
        secrets.as_ref(),
        &sms_mcp::transport::ProbeContext::system(),
        CancellationToken::new(),
        Some(Duration::from_secs(5)),
    )
    .await;
    assert_eq!(results.len(), 3);
    let by_key: BTreeMap<_, _> = results
        .iter()
        .map(|result| (result.key.as_str(), result))
        .collect();
    assert_eq!(by_key["ep-ok"].state, ENDPOINT_OK, "{:?}", by_key["ep-ok"]);
    assert_eq!(
        by_key["ep-fail"].state, ENDPOINT_FAILED,
        "{:?}",
        by_key["ep-fail"]
    );
    assert_eq!(
        by_key["ep-missing"].state, ENDPOINT_FAILED,
        "{:?}",
        by_key["ep-missing"]
    );
    assert!(by_key["ep-missing"]
        .error
        .as_deref()
        .is_some_and(|error| error.contains("credential unavailable")));
    let serialized = serde_json::to_string(&results).expect("serialize results");
    assert!(!serialized.contains(token));
    assert!(!serialized.contains("synthetic-service"));

    let summary = endpoint_status_summary(&results);
    assert_eq!(summary.total, 3);
    assert_eq!(summary.ok, 1);
    assert_eq!(summary.failed, 2);
    assert_eq!(endpoint_exit_code(by_key["ep-fail"]), 1);

    let audit_temp = tempfile::tempdir().expect("audit tempdir");
    let audit_client = audit_temp.path().join("audit-mcp.json");
    let audit_url = "https://audit.example.invalid/mcp";
    fs::write(
        &audit_client,
        json!({"mcpServers": {"ep-ok": {"url": audit_url}}}).to_string(),
    )
    .expect("write audit client");
    let servers = load_mcp_servers(&audit_client, "json", &["mcpServers".to_string()]);
    assert!(servers.contains_key("ep-ok"));
    let configured = inspect_mcp_configuration(&servers, "ep-ok", audit_url, &[]);
    assert!(configured.mcp_configured);
    let audit_findings = usize::from(!configured.mcp_configured);
    let audit_before = audit_exit_code(audit_findings, 0);
    assert_eq!(audit_before, 0);
    assert_eq!(audit_exit_code(audit_findings, 0), audit_before);
}

#[test]
fn market_installer_plans_records_redacts_and_guides_attachment() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let paths = paths_for(home);
    let repo = paths.config_path().parent().expect("repo").to_path_buf();
    let overlay = repo.join("profiles.local.yaml");
    let original_overlay = "# market overlay\n";
    fs::write(&overlay, original_overlay).expect("write overlay");
    let client = home.join("market-client.json");
    fs::write(&client, "{\"mcpServers\":{}}\n").expect("write client");
    let tool = json!({
        "name": "Synthetic",
        "config_path": client,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
        "fix_supported": true,
        "mcp_attach": ["market-demo"]
    });
    let config_doc = json!({
        "profile_sources": ["profiles.local.yaml"],
        "mcp_tools": [tool]
    });
    fs::write(
        paths.config_path(),
        sms_config::yaml_doc::emit_yaml_deterministic(&config_doc).expect("emit config"),
    )
    .expect("write config");

    let context = context_for(&paths, home);
    let installer = EndpointLibraryMarketInstaller::new(context.clone());
    let dry_plan = McpMarketInstallPlan {
        dry_run: true,
        registry_name: "io.synthetic/demo".to_string(),
        key: "market-demo".to_string(),
        name: "Market Demo".to_string(),
        transport: "streamable-http".to_string(),
        url: Some("https://market.example.invalid/mcp".to_string()),
        command: None,
        args: Vec::new(),
        env_required: Vec::new(),
    };
    let dry = installer.install_plan(&dry_plan).expect("dry install");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert!(dry.endpoint.is_none());
    assert!(dry.next_step.contains("dry-run"));
    assert!(dry.next_step.contains("attach_endpoints") || dry.next_step.contains("挂载"));
    assert_eq!(
        fs::read_to_string(&overlay).expect("overlay"),
        original_overlay
    );
    assert!(backup_paths(home).is_empty());

    let mut real_plan = dry_plan.clone();
    real_plan.dry_run = false;
    let installed = installer.install_plan(&real_plan).expect("real install");
    assert!(!installed.dry_run);
    assert!(installed.applied);
    let endpoint = installed.endpoint.as_ref().expect("endpoint");
    assert_eq!(endpoint.key, "market-demo");
    assert_eq!(
        endpoint.url.as_deref(),
        Some("https://market.example.invalid/mcp")
    );
    assert!(installed.next_step.contains("attach_endpoints"));
    let parsed_overlay =
        parse_yaml_document(&fs::read_to_string(&overlay).expect("overlay")).expect("parse");
    assert_eq!(
        parsed_overlay["profiles"]["market-demo"]["url"],
        "https://market.example.invalid/mcp"
    );
    assert!(parsed_overlay["profiles"]["market-demo"]
        .get("auth_token")
        .is_none());
    let backup_count = backup_paths(home).len();
    assert!(backup_count >= 1);
    let backup = backup_paths(home)
        .into_iter()
        .find(|path| path.to_string_lossy().contains("profiles.local.yaml.bak-"))
        .expect("overlay backup");
    assert_eq!(
        fs::read_to_string(backup).expect("backup content"),
        original_overlay
    );

    let before_duplicate = fs::read(&overlay).expect("overlay bytes");
    let duplicate = installer
        .install_plan(&real_plan)
        .expect("duplicate install");
    assert!(!duplicate.applied);
    assert_eq!(
        duplicate.endpoint.expect("existing endpoint").key,
        "market-demo"
    );
    assert_eq!(fs::read(&overlay).expect("overlay bytes"), before_duplicate);
    assert_eq!(backup_paths(home).len(), backup_count);

    let mut conflicting = real_plan.clone();
    conflicting.url = Some("https://market-v2.example.invalid/mcp".to_string());
    let alternate = installer
        .install_plan(&conflicting)
        .expect("conflicting install");
    assert!(alternate.applied);
    assert_eq!(
        alternate.endpoint.expect("alternate endpoint").key,
        "market-demo-2"
    );

    let mut sensitive = dry_plan.clone();
    sensitive.url = Some(
        "https://synthetic-user:synthetic-secret@market.example.invalid/mcp?token=query-secret#frag"
            .to_string(),
    );
    sensitive.command = Some("synthetic-cmd --token synthetic-cmd-secret".to_string());
    sensitive.args = vec![
        "--token".to_string(),
        "synthetic-arg-secret".to_string(),
        "--api-key=synthetic-key-secret".to_string(),
    ];
    let safe = installer
        .install_plan(&sensitive)
        .expect("sanitized dry plan");
    assert_eq!(
        safe.plan.url.as_deref(),
        Some("https://market.example.invalid/mcp")
    );
    let safe_json = serde_json::to_string(&safe).expect("serialize plan");
    for forbidden in [
        "synthetic-user",
        "synthetic-secret",
        "query-secret",
        "synthetic-cmd-secret",
        "synthetic-arg-secret",
        "synthetic-key-secret",
    ] {
        assert!(
            !safe_json.contains(forbidden),
            "leaked {forbidden}: {safe_json}"
        );
    }
    assert!(safe.plan.args.iter().any(|arg| arg.contains(REDACTED)));

    let config =
        sms_config::load_config(&paths.config_path(), paths.user_home()).expect("load config");
    let attach = AttachRequest {
        client: "Synthetic".to_string(),
        dry_run: false,
        endpoint_keys: vec!["market-demo".to_string()],
    };
    let mounted = attach_endpoints(&context, &paths, &config, &attach).expect("mount market");
    assert_eq!(mounted.attached, vec!["market-demo"]);
    let client_parsed: Value =
        serde_json::from_str(&fs::read_to_string(&client).expect("client")).expect("parse client");
    assert_eq!(
        client_parsed["mcpServers"]["Market Demo"]["url"],
        "https://market.example.invalid/mcp"
    );
}
