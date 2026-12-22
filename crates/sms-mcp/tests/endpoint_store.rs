use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use sms_config::yaml_doc::parse_yaml_tolerant;
use sms_contracts::ErrorCode;
use sms_foundation::{AllowedRoots, FakeSecretStore, PathPolicy, SecretStore, SymlinkPolicy};
use sms_mcp::endpoint_library::{
    endpoint_entries, endpoint_records, list_endpoints, list_profiles, load_config_compatible,
    resolve_client_attach,
};
use sms_mcp::endpoint_store::{
    add_endpoint, remove_endpoint, set_client_attach, update_endpoint, AddEndpointOptions,
    EndpointWriteContext, RemoveEndpointOptions, UpdateEndpointOptions,
};

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn context(root: &Path, secrets: Arc<dyn SecretStore>) -> EndpointWriteContext {
    EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy_for(root),
        secrets,
    )
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(".bak-"))
        })
        .collect();
    paths.sort();
    paths
}

fn yaml(path: &Path) -> Value {
    parse_yaml_tolerant(&fs::read_to_string(path).expect("read yaml")).expect("parse yaml")
}

fn profile(key: &str, name: &str, url: &str) -> Value {
    json!({"name": name, "url": url, "key": key})
}

#[test]
fn add_update_remove_and_attach_write_last_profile_source() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let first = root.join("profiles.first.yaml");
    let second = root.join("profiles.local.yaml");
    let first_original = "# first layer\nprofiles:\n  base:\n    name: base\n    url: https://base.example.invalid/mcp\n";
    let second_original = "# second layer\r\nprofiles:\r\n  keep:\r\n    name: keep\r\n    url: https://keep.example.invalid/mcp\r\n";
    fs::write(&first, first_original).expect("write first");
    fs::write(&second, second_original).expect("write second");
    let secrets = Arc::new(FakeSecretStore::new());
    let ctx = context(root, secrets.clone());
    let mut config = json!({
        "active_profile": "base",
        "profile_sources": [first, second],
        "profiles": {
            "base": {"name": "base", "url": "https://base.example.invalid/mcp"},
            "keep": {"name": "keep", "url": "https://keep.example.invalid/mcp"}
        },
        "mcp_tools": [{"name": "Cursor"}]
    });

    let added = add_endpoint(
        &ctx,
        &config,
        "ep2",
        &profile("ep2", "ep2", "https://ep2.example.invalid/mcp"),
        &AddEndpointOptions {
            active: true,
            ..AddEndpointOptions::default()
        },
    )
    .expect("add endpoint");
    assert_eq!(added.status, "ok");
    assert_eq!(added.path, second);
    assert_eq!(fs::read_to_string(&first).unwrap(), first_original);
    let second_after = fs::read_to_string(&second).unwrap();
    assert!(second_after.starts_with("# second layer\r\n"));
    let parsed = yaml(&second);
    assert_eq!(
        parsed["profiles"]["ep2"]["url"],
        "https://ep2.example.invalid/mcp"
    );
    assert_eq!(parsed["active_profile"], "ep2");
    let backup_files = backups(root);
    assert_eq!(backup_files.len(), 1);
    assert_eq!(
        fs::read_to_string(&backup_files[0]).unwrap(),
        second_original
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&second).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&backup_files[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    config["profiles"]["ep2"] = profile("ep2", "ep2", "https://ep2.example.invalid/mcp");

    let updated = update_endpoint(
        &ctx,
        &config,
        "ep2",
        &UpdateEndpointOptions {
            url: Some("https://ep2-new.example.invalid/mcp".to_string()),
            name: Some("Endpoint Two".to_string()),
            auth_fields: Some(json!({
                "auth_mode": "env",
                "auth_token_env": "SYNTHETIC_ENDPOINT_TOKEN"
            })),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update endpoint");
    assert_eq!(updated.status, "ok");
    let parsed = yaml(&second);
    assert_eq!(parsed["profiles"]["ep2"]["name"], "Endpoint Two");
    assert_eq!(parsed["profiles"]["ep2"]["auth_mode"], "env");
    assert_eq!(
        parsed["profiles"]["ep2"]["auth_token_env"],
        "SYNTHETIC_ENDPOINT_TOKEN"
    );
    assert!(fs::read_to_string(&second)
        .unwrap()
        .starts_with("# second layer\r\n"));

    // Updating a non-auth field leaves the existing auth declaration intact.
    update_endpoint(
        &ctx,
        &config,
        "ep2",
        &UpdateEndpointOptions {
            name: Some("Endpoint Two Renamed".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update name only");
    let parsed = yaml(&second);
    assert_eq!(parsed["profiles"]["ep2"]["auth_mode"], "env");
    assert_eq!(
        parsed["profiles"]["ep2"]["auth_token_env"],
        "SYNTHETIC_ENDPOINT_TOKEN"
    );

    let attached = set_client_attach(
        &ctx,
        &config,
        "Cursor",
        &["ep2".to_string(), "ep2".to_string(), "keep".to_string()],
        false,
    )
    .expect("set attach");
    assert_eq!(attached.status, "ok");
    let parsed = yaml(&second);
    assert_eq!(
        parsed["client_mcp_attach"]["Cursor"],
        json!(["ep2", "keep"])
    );
    assert_eq!(fs::read_to_string(&first).unwrap(), first_original);

    let removed = remove_endpoint(&ctx, &config, "ep2", &RemoveEndpointOptions::default())
        .expect("remove endpoint");
    assert_eq!(removed.status, "ok");
    let parsed = yaml(&second);
    assert!(parsed["profiles"].get("ep2").is_none());
    assert!(parsed.get("active_profile").is_none() || parsed["active_profile"] == "");

    let mut trunk_only = config.clone();
    trunk_only["profile_sources"] = json!([second]);
    trunk_only["profiles"] = json!({
        "base": {"name": "base", "url": "https://base.example.invalid/mcp"}
    });
    let soft = remove_endpoint(&ctx, &trunk_only, "base", &RemoveEndpointOptions::default())
        .expect("soft delete trunk endpoint");
    assert_eq!(soft.status, "ok");
    let parsed = yaml(&second);
    assert!(parsed["profiles"].get("base").is_some_and(Value::is_null));
}

#[test]
fn dry_run_is_zero_write_and_does_not_create_parent_directories() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    fs::write(&overlay, "profiles:\n  keep:\n    name: keep\n").unwrap();
    let secrets = Arc::new(FakeSecretStore::new());
    let ctx = context(root, secrets);
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {"keep": {"name": "keep"}}
    });
    let before = fs::read(&overlay).unwrap();
    let before_entries: Vec<_> = fs::read_dir(root).unwrap().filter_map(Result::ok).collect();
    let result = add_endpoint(
        &ctx,
        &config,
        "dry",
        &profile("dry", "dry", "https://dry.example.invalid/mcp"),
        &AddEndpointOptions {
            dry_run: true,
            ..AddEndpointOptions::default()
        },
    )
    .expect("dry run add");
    assert_eq!(result.status, "dry-run");
    assert_eq!(fs::read(&overlay).unwrap(), before);
    assert!(backups(root).is_empty());
    assert_eq!(
        fs::read_dir(root).unwrap().filter_map(Result::ok).count(),
        before_entries.len()
    );

    let missing_overlay = root.join("missing-layer/profiles.local.yaml");
    let missing_config = json!({
        "profile_sources": [missing_overlay],
        "profiles": {}
    });
    let missing_result = add_endpoint(
        &ctx,
        &missing_config,
        "dry",
        &profile("dry", "dry", "https://dry.example.invalid/mcp"),
        &AddEndpointOptions {
            dry_run: true,
            ..AddEndpointOptions::default()
        },
    )
    .expect("dry run missing overlay");
    assert_eq!(missing_result.status, "dry-run");
    assert!(!root.join("missing-layer").exists());
    assert!(backups(root).is_empty());
}

#[test]
fn add_and_update_reject_mixed_token_and_reference_auth_modes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    fs::write(&overlay, "profiles: {}\n").unwrap();
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let config = json!({"profile_sources": [overlay], "profiles": {}});

    let mixed_add = add_endpoint(
        &ctx,
        &config,
        "bad-token",
        &json!({
            "name": "bad",
            "url": "https://bad.example.invalid/mcp",
            "auth_mode": "token",
            "auth_token_env": "SYNTHETIC_VAR"
        }),
        &AddEndpointOptions::default(),
    )
    .expect_err("token + env must be refused");
    assert_eq!(mixed_add.code, ErrorCode::InvalidArgument);

    let mixed_refs = add_endpoint(
        &ctx,
        &config,
        "bad-refs",
        &json!({
            "name": "bad",
            "url": "https://bad.example.invalid/mcp",
            "auth_mode": "keychain",
            "auth_keychain": "synthetic-service",
            "auth_file": "/tmp/synthetic-token"
        }),
        &AddEndpointOptions::default(),
    )
    .expect_err("different reference modes must be refused");
    assert_eq!(mixed_refs.code, ErrorCode::InvalidArgument);

    add_endpoint(
        &ctx,
        &config,
        "good",
        &json!({
            "name": "good",
            "url": "https://good.example.invalid/mcp"
        }),
        &AddEndpointOptions::default(),
    )
    .expect("add good endpoint");
    let good_config = json!({"profile_sources": [overlay], "profiles": {"good": {"name": "good"}}});
    let mixed_update = update_endpoint(
        &ctx,
        &good_config,
        "good",
        &UpdateEndpointOptions {
            auth_token: Some("synthetic-token-value".to_string()),
            auth_fields: Some(json!({
                "auth_mode": "env",
                "auth_token_env": "SYNTHETIC_VAR"
            })),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect_err("token + env update must be refused");
    assert_eq!(mixed_update.code, ErrorCode::InvalidArgument);

    let bad_env = update_endpoint(
        &ctx,
        &good_config,
        "good",
        &UpdateEndpointOptions {
            auth_fields: Some(json!({
                "auth_mode": "env",
                "auth_token_env": "not-a-valid-name!"
            })),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect_err("invalid env var name must be refused");
    assert_eq!(bad_env.code, ErrorCode::InvalidArgument);
}

#[test]
fn endpoint_listing_redacts_tokens_url_credentials_and_queries() {
    let inline_secret = "synthetic-inline-secret";
    let query_secret = "synthetic-query-token";
    let url_secret = "synthetic-url-secret";
    let keychain_secret = "synthetic-keychain-secret";
    let config = json!({
        "profiles": {
            "token": {
                "name": "Token Endpoint",
                "url": format!("https://synthetic-user:{url_secret}@example.invalid/mcp?token={query_secret}#fragment"),
                "auth_mode": "token",
                "auth_token": inline_secret,
                "args": ["--token", inline_secret, "--header", format!("Authorization: Bearer {url_secret}")]
            },
            "keychain": {
                "name": "Keychain Endpoint",
                "url": "https://example.invalid/keychain/mcp",
                "auth_mode": "keychain",
                "auth_keychain": format!("https://user:{keychain_secret}@example.invalid/key?token={query_secret}")
            }
        }
    });

    assert_eq!(list_profiles(&config), vec!["keychain", "token"]);
    let endpoints = list_endpoints(&config).expect("list endpoints");
    let keys: Vec<_> = endpoints
        .iter()
        .map(|endpoint| endpoint.key.as_str())
        .collect();
    assert_eq!(keys, vec!["keychain", "token"]);
    let entries = endpoint_entries(&config, true).expect("masked entries");
    let serialized = serde_json::to_string(&entries).expect("serialize");
    for forbidden in [
        url_secret,
        inline_secret,
        query_secret,
        keychain_secret,
        "synthetic-user",
        "#fragment",
    ] {
        assert!(
            !serialized.contains(forbidden),
            "sanitized endpoint listing leaked {forbidden}: {serialized}"
        );
    }
    let records = endpoint_records(&config).expect("records");
    let serialized_records = serde_json::to_string(&records).expect("serialize records");
    for forbidden in [
        url_secret,
        inline_secret,
        query_secret,
        keychain_secret,
        "synthetic-user",
        "#fragment",
    ] {
        assert!(!serialized_records.contains(forbidden));
    }
    let token_record = records.iter().find(|record| record.key == "token").unwrap();
    assert_eq!(
        token_record.url.as_deref(),
        Some("https://example.invalid/mcp")
    );
    assert_eq!(token_record.auth_mode, "token");
    assert!(token_record.auth_ref.is_none());
}

#[test]
fn attachment_semantics_default_to_all_and_explicit_list_wins() {
    let config = json!({
        "profiles": {
            "a": {"name": "a", "url": "https://a.example.invalid/mcp"},
            "b": {"name": "b", "url": "https://b.example.invalid/mcp"}
        },
        "mcp_tools": [
            {"name": "Default"},
            {"name": "Explicit", "mcp_attach": ["b"]}
        ]
    });
    let default_tool = &config["mcp_tools"][0];
    let explicit_tool = &config["mcp_tools"][1];
    assert_eq!(
        resolve_client_attach(default_tool, &config).unwrap(),
        vec!["a", "b"]
    );
    assert_eq!(
        resolve_client_attach(explicit_tool, &config).unwrap(),
        vec!["b"]
    );
    let invalid = json!({"name": "Broken", "mcp_attach": "a"});
    assert!(resolve_client_attach(&invalid, &config).is_err());
}

#[test]
fn path_policy_blocks_writes_outside_allowed_roots() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let allowed = root.join("allowed");
    let outside = root.join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let outside_overlay = outside.join("profiles.yaml");
    fs::write(&outside_overlay, "profiles: {}\n").unwrap();
    let before = fs::read(&outside_overlay).unwrap();
    let policy = PathPolicy::new(
        AllowedRoots::new(vec![allowed.clone()]),
        SymlinkPolicy::RejectSymlink,
    );
    let ctx = EndpointWriteContext::new(
        allowed.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy,
        Arc::new(FakeSecretStore::new()),
    );
    let config = json!({
        "profile_sources": [outside_overlay],
        "profiles": {}
    });
    let err = add_endpoint(
        &ctx,
        &config,
        "blocked",
        &profile("blocked", "blocked", "https://blocked.example.invalid/mcp"),
        &AddEndpointOptions::default(),
    )
    .expect_err("outside root must be blocked");
    assert_eq!(err.code, ErrorCode::BlockedPolicy);
    assert_eq!(fs::read(&outside_overlay).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn failed_write_keeps_original_content_and_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    let original = "profiles:\n  keep:\n    name: keep\n";
    fs::write(&overlay, original).unwrap();
    fs::set_permissions(&overlay, fs::Permissions::from_mode(0o640)).unwrap();
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {"keep": {"name": "keep"}}
    });
    fs::set_permissions(root, fs::Permissions::from_mode(0o500)).unwrap();
    let result = add_endpoint(
        &ctx,
        &config,
        "blocked",
        &profile("blocked", "blocked", "https://blocked.example.invalid/mcp"),
        &AddEndpointOptions::default(),
    );
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(&overlay).unwrap(), original);
    assert_eq!(
        fs::metadata(&overlay).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn overlay_compatibility_accepts_empty_profiles_and_applies_active_and_auto_discover() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let config_path = root.join("config.yaml");
    let overlay = root.join("profiles.local.yaml");
    fs::write(
        &config_path,
        concat!(
            "profiles:\n",
            "  base:\n",
            "    name: base\n",
            "    url: https://base.example.invalid/mcp\n",
            "profile_sources:\n",
            "  - profiles.local.yaml\n",
        ),
    )
    .expect("write config");
    fs::write(
        &overlay,
        concat!(
            "profiles: []\n",
            "active_profile: base\n",
            "auto_discover:\n",
            "  enabled: true\n",
            "  scan_paths:\n",
            "    - ~/.synthetic-clients\n",
        ),
    )
    .expect("write empty overlay");
    let loaded = load_config_compatible(&config_path, root).expect("compatible config");
    assert_eq!(loaded["active_profile"], "base");
    assert_eq!(loaded["auto_discover"]["enabled"], true);
    assert_eq!(
        loaded["profiles"]["base"]["url"],
        "https://base.example.invalid/mcp"
    );

    let endpoint_overlay = root.join("profiles.extra.yaml");
    fs::write(
        &endpoint_overlay,
        concat!(
            "profiles:\n",
            "  overlay-only:\n",
            "    name: overlay-only\n",
            "    url: https://overlay.example.invalid/mcp\n",
        ),
    )
    .expect("write endpoint overlay");
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let raw_config = json!({
        "profile_sources": [endpoint_overlay],
        "profiles": []
    });
    let attached = set_client_attach(
        &ctx,
        &raw_config,
        "Cursor",
        &["overlay-only".to_string()],
        false,
    )
    .expect("overlay endpoint must be attachable");
    assert_eq!(attached.status, "ok");
    let parsed = yaml(&endpoint_overlay);
    assert_eq!(
        parsed["client_mcp_attach"]["Cursor"],
        json!(["overlay-only"])
    );
}

#[test]
fn removal_is_idempotent_for_soft_deleted_keys_and_keeps_empty_profiles_comments() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    fs::write(
        &overlay,
        concat!(
            "# overlay header\r\n",
            "profiles: # keep map comment\r\n",
            "  demo:\r\n",
            "    name: demo\r\n",
            "    url: https://demo.example.invalid/mcp\r\n",
            "other: keep\r\n",
        ),
    )
    .expect("write overlay");
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "demo": {"name": "demo", "url": "https://demo.example.invalid/mcp"},
            "base": {"name": "base", "url": "https://base.example.invalid/mcp"}
        }
    });
    remove_endpoint(&ctx, &config, "demo", &RemoveEndpointOptions::default())
        .expect("remove last local endpoint");
    let removed = fs::read_to_string(&overlay).expect("read removed overlay");
    assert!(removed.contains("# overlay header\r\n"));
    assert!(removed.contains("keep map comment"));
    assert!(removed.contains("other: keep\r\n"));
    let parsed = yaml(&overlay);
    assert!(parsed["profiles"]
        .as_object()
        .is_some_and(|profiles| profiles.is_empty()));

    remove_endpoint(&ctx, &config, "base", &RemoveEndpointOptions::default())
        .expect("soft delete trunk endpoint");
    let soft_deleted = fs::read_to_string(&overlay).expect("read soft delete");
    assert!(yaml(&overlay)["profiles"]["base"].is_null());
    let mut merged = config.clone();
    merged["profiles"]
        .as_object_mut()
        .expect("profiles object")
        .remove("base");
    let again = remove_endpoint(&ctx, &merged, "base", &RemoveEndpointOptions::default())
        .expect("second remove");
    assert_eq!(again.status, "unchanged");
    assert_eq!(
        fs::read_to_string(&overlay).expect("unchanged overlay"),
        soft_deleted
    );
    let again_raw = remove_endpoint(&ctx, &config, "base", &RemoveEndpointOptions::default())
        .expect("raw config second remove");
    assert_eq!(again_raw.status, "unchanged");
    assert_eq!(
        fs::read_to_string(&overlay).expect("unchanged overlay"),
        soft_deleted
    );
}

#[test]
fn update_and_remove_resolve_endpoints_from_lower_overlay_layers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let lower = root.join("profiles.base.yaml");
    let upper = root.join("profiles.local.yaml");
    let lower_text = concat!(
        "active_profile: demo\n",
        "profiles:\n",
        "  demo:\n",
        "    name: demo\n",
        "    url: https://old.demo.example.invalid/mcp\n",
        "    auth_mode: env\n",
        "    auth_token_env: SYNTHETIC_DEMO_TOKEN\n",
        "    custom: keep\n",
        "  shared:\n",
        "    name: shared\n",
        "    url: https://shared.example.invalid/mcp\n",
    );
    fs::write(&lower, lower_text).unwrap();
    fs::write(&upper, "# upper header\r\nother: keep\r\nprofiles: {}\r\n").unwrap();
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let config = json!({
        "profile_sources": [lower, upper],
        "profiles": {}
    });

    let updated = update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            url: Some("https://new.demo.example.invalid/mcp".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update lower-layer endpoint");
    assert_eq!(updated.status, "ok");
    assert_eq!(fs::read_to_string(&lower).unwrap(), lower_text);
    let upper_text = fs::read_to_string(&upper).unwrap();
    assert!(upper_text.contains("# upper header\r\n"));
    assert!(upper_text.contains("other: keep\r\n"));
    let parsed = yaml(&upper);
    assert_eq!(
        parsed["profiles"]["demo"]["url"],
        "https://new.demo.example.invalid/mcp"
    );
    assert_eq!(parsed["profiles"]["demo"]["custom"], "keep");
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "env");
    assert_eq!(
        parsed["profiles"]["demo"]["auth_token_env"],
        "SYNTHETIC_DEMO_TOKEN"
    );

    remove_endpoint(&ctx, &config, "demo", &RemoveEndpointOptions::default())
        .expect("remove upper-layer endpoint");
    let after_demo = yaml(&upper);
    assert!(after_demo["profiles"].get("demo").is_none());
    assert_eq!(after_demo["active_profile"], "");
    assert_eq!(after_demo["other"], "keep");

    remove_endpoint(&ctx, &config, "shared", &RemoveEndpointOptions::default())
        .expect("soft delete lower-layer endpoint");
    let after_shared = yaml(&upper);
    assert!(after_shared["profiles"]["shared"].is_null());
    assert_eq!(after_shared["other"], "keep");
    assert_eq!(fs::read_to_string(&lower).unwrap(), lower_text);
}

#[test]
fn update_switches_auth_and_transport_without_mixing_or_losing_fields() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    let token = "synthetic-update-token";
    fs::write(
        &overlay,
        concat!(
            "# overlay\r\n",
            "profiles:\r\n",
            "  demo:\r\n",
            "    name: demo\r\n",
            "    url: https://demo.example.invalid/mcp\r\n",
            "    auth_token: \"synthetic-update-token\"\r\n",
            "    custom: keep\r\n",
        ),
    )
    .expect("write overlay");
    let ctx = context(root, Arc::new(FakeSecretStore::new()));
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {"demo": {"name": "demo"}}
    });
    let switched = update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            auth_fields: Some(json!({
                "auth_mode": "env",
                "auth_token_env": "SYNTHETIC_DEMO_TOKEN"
            })),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("switch token endpoint to env");
    assert_eq!(switched.status, "ok");
    let parsed = yaml(&overlay);
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "env");
    assert_eq!(
        parsed["profiles"]["demo"]["auth_token_env"],
        "SYNTHETIC_DEMO_TOKEN"
    );
    assert!(parsed["profiles"]["demo"].get("auth_token").is_none());
    assert_eq!(parsed["profiles"]["demo"]["custom"], "keep");
    assert!(fs::read_to_string(&overlay)
        .unwrap()
        .contains("# overlay\r\n"));

    let mixed = update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            auth_token: Some(token.to_string()),
            auth_fields: Some(json!({
                "auth_mode": "env",
                "auth_token_env": "SYNTHETIC_DEMO_TOKEN"
            })),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect_err("mixed token and env must fail");
    assert_eq!(mixed.code, ErrorCode::InvalidArgument);

    update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            url: Some("https://demo-v2.example.invalid/mcp".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("update url");
    let parsed = yaml(&overlay);
    assert_eq!(parsed["profiles"]["demo"]["transport"], "streamable-http");
    assert!(parsed["profiles"]["demo"].get("command").is_none());

    update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            command: Some("node".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect("switch to stdio");
    let parsed = yaml(&overlay);
    assert_eq!(parsed["profiles"]["demo"]["transport"], "stdio");
    assert_eq!(parsed["profiles"]["demo"]["command"], "node");
    assert!(parsed["profiles"]["demo"].get("url").is_none());

    let before = fs::read(&overlay).unwrap();
    let both = update_endpoint(
        &ctx,
        &config,
        "demo",
        &UpdateEndpointOptions {
            url: Some("https://bad.example.invalid/mcp".to_string()),
            command: Some("node".to_string()),
            ..UpdateEndpointOptions::default()
        },
    )
    .expect_err("url and command together must fail");
    assert_eq!(both.code, ErrorCode::InvalidArgument);
    assert_eq!(fs::read(&overlay).unwrap(), before);
}

#[test]
fn endpoint_option_debug_output_redacts_credentials_and_queries() {
    let inline = "synthetic-inline-token";
    let query = "synthetic-query-secret";
    let url = format!("https://synthetic-user:synthetic-secret@example.invalid/mcp?token={query}");
    let add = AddEndpointOptions {
        dry_run: false,
        active: true,
        auth_token: Some(inline.to_string()),
        auth_fields: Some(json!({
            "auth_mode": "token",
            "auth_token": inline,
            "auth_token_env": url
        })),
    };
    let update = UpdateEndpointOptions {
        url: Some(url.to_string()),
        name: Some("Demo".to_string()),
        auth_token: Some(inline.to_string()),
        command: Some(format!("node --token {inline}")),
        transport: Some("streamable-http".to_string()),
        auth_fields: Some(json!({"auth_mode": "token", "auth_token": inline})),
        dry_run: false,
    };
    for debug in [format!(" {add:?}"), format!(" {update:?}")] {
        for forbidden in [
            inline,
            query,
            "synthetic-user",
            "synthetic-secret",
            "token=",
        ] {
            assert!(
                !debug.contains(forbidden),
                "debug leaked {forbidden}: {debug}"
            );
        }
    }

    let quoted_command = format!(
        "node \"--api-key\" \"{} raw-secret-value\" \"--token=${{SYNTHETIC_TOKEN}}\" \"Authorization: Bearer ${{SYNTHETIC_ENV}}\"",
        inline
    );
    let command_options = UpdateEndpointOptions {
        command: Some(quoted_command),
        ..UpdateEndpointOptions::default()
    };
    let command_debug = format!("{command_options:?}");
    assert!(!command_debug.contains(inline), "{command_debug}");
    assert!(
        !command_debug.contains("raw-secret-value"),
        "{command_debug}"
    );
    assert!(
        command_debug.contains("${SYNTHETIC_TOKEN}"),
        "{command_debug}"
    );
    assert!(
        command_debug.contains("${SYNTHETIC_ENV}"),
        "{command_debug}"
    );
}
