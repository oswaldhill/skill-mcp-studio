use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_mcp::inventory::{
    attachment_consistency, classify_entries, duplicate_endpoint_entries, duplicate_url_groups,
    inventory_all, list_client_mcp_entries_with_home, observed_endpoint_keys, McpEntry,
};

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

#[test]
fn classify_entries_handles_url_agreement_legacy_alias_and_consistency() {
    let endpoint_entries = vec![
        json!({
            "key": "hermes-home",
            "name": "hermes",
            "url": "https://hermes.example.invalid/mcp"
        }),
        json!({
            "key": "other",
            "name": "other",
            "url": "https://other.example.invalid/mcp"
        }),
    ];
    let legacy = vec!["hermes-nas".to_string()];
    let entries = vec![
        McpEntry::from_url("hermes", "https://hermes.example.invalid/mcp"),
        McpEntry::from_url("other", "https://wrong.example.invalid/mcp"),
        McpEntry::from_url("hermes-nas", "https://old.example.invalid/mcp"),
        McpEntry::from_url("unified", "https://other.example.invalid/mcp"),
        McpEntry::from_url("random", "https://random.example.invalid/mcp"),
    ];
    let original_second = entries[1].clone();
    let classified = classify_entries(
        &entries,
        &endpoint_entries,
        &legacy,
        Some("unified"),
        Some("other"),
    );
    assert_eq!(entries[1], original_second);
    assert_eq!(classified[0].classification, "attached");
    assert_eq!(classified[0].endpoint_key.as_deref(), Some("hermes-home"));
    assert_eq!(classified[1].classification, "unmanaged");
    assert!(classified[1].endpoint_key.is_none());
    assert_eq!(classified[2].classification, "legacy");
    assert_eq!(classified[3].classification, "attached");
    assert_eq!(classified[3].endpoint_key.as_deref(), Some("other"));
    assert_eq!(classified[4].classification, "unmanaged");

    let observed = observed_endpoint_keys(&[
        classified[0].clone(),
        classified[3].clone(),
        McpEntry {
            classification: "attached".to_string(),
            endpoint_key: Some("hermes-home".to_string()),
            ..McpEntry::new("duplicate")
        },
    ]);
    assert_eq!(observed, vec!["hermes-home", "other"]);

    let consistency = attachment_consistency(
        &[classified[0].clone()],
        &[
            "other".to_string(),
            "hermes-home".to_string(),
            "other".to_string(),
        ],
    );
    assert_eq!(consistency.expected, vec!["other", "hermes-home"]);
    assert_eq!(consistency.observed, vec!["hermes-home"]);
    assert_eq!(consistency.missing, vec!["other"]);
    assert!(consistency.undeclared.is_empty());

    let reversed = attachment_consistency(&[classified[3].clone()], &["hermes-home".to_string()]);
    assert_eq!(reversed.missing, vec!["hermes-home"]);
    assert_eq!(reversed.undeclared, vec!["other"]);

    let empty = attachment_consistency(&[], &[]);
    assert!(empty.missing.is_empty());
    assert!(empty.undeclared.is_empty());
}

#[test]
fn inventory_merges_candidates_and_redacts_credentials_in_entries_and_views() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let primary = home.join("cordis.patch.yml");
    let legacy = home.join("mcp.json");
    fs::write(
        &primary,
        concat!(
            "- id: mcp-hermes\n",
            "  config:\n",
            "    serverName: hermes\n",
            "    url: https://hermes.example.invalid/mcp\n",
        ),
    )
    .unwrap();
    fs::write(
        &legacy,
        json!({"mcpServers": {"hermes": {"command": concat!("py", "thon"), "args": ["bridge.py"]}}})
            .to_string(),
    )
    .unwrap();
    let client = json!({
        "name": "DeepSeek Harness",
        "config_path": primary,
        "format": "cordis_yaml",
        "mcp_key_path": ["hermes"],
        "config_candidates": [{
            "path": legacy,
            "format": "json",
            "key_path": ["mcpServers"]
        }]
    });
    let entries = list_client_mcp_entries_with_home(&client, home);
    let hermes = entries
        .iter()
        .find(|entry| entry.key == "hermes")
        .expect("hermes entry");
    assert_eq!(hermes.url, "https://hermes.example.invalid/mcp");
    assert!(hermes.command.is_empty());

    let reverse_primary = home.join("primary.json");
    let reverse_candidate = home.join("candidate.yml");
    fs::write(
        &reverse_primary,
        json!({"mcpServers": {"demo": {"command": concat!("py", "thon"), "args": ["bridge.py"]}}})
            .to_string(),
    )
    .unwrap();
    fs::write(
        &reverse_candidate,
        "- id: mcp-demo\n  config:\n    serverName: demo\n    url: https://demo.example.invalid/mcp\n",
    )
    .unwrap();
    let reverse_client = json!({
        "name": "Reverse",
        "config_path": reverse_primary,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
        "config_candidates": [{
            "path": reverse_candidate,
            "format": "cordis_yaml",
            "key_path": ["hermes"]
        }]
    });
    let reverse_entries = list_client_mcp_entries_with_home(&reverse_client, home);
    let demo = reverse_entries
        .iter()
        .find(|entry| entry.key == "demo")
        .unwrap();
    assert_eq!(demo.url, "https://demo.example.invalid/mcp");
    assert!(demo.command.is_empty());

    let secret_url = home.join("secret.json");
    let url_secret = "synthetic--url-secret";
    let query_secret = "synthetic-query-secret-query";
    let arg_secret = "synthetic-gateway-password";
    fs::write(
        &secret_url,
        json!({
            "mcpServers": {
                "secret-entry": {
                    "url": format!(
                        "https://synthetic-user:{url_secret}@example.invalid/mcp?token={query_secret}#fragment"
                    ),
                    "headers": {"Authorization": format!("Bearer {arg_secret}")}
                },
                "secret-stdio": {
                    "command": "node",
                    "args": [
                        "--token", arg_secret,
                        format!("--api-key={arg_secret}"),
                        format!("Authorization: Bearer {url_secret}"),
                        format!("https://user:{url_secret}@example.invalid/mcp?x={query_secret}")
                    ],
                    "env": {"SYNTHETIC_API_KEY": arg_secret}
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let secret_tool = json!({
        "name": "Secret Tool",
        "config_path": secret_url,
        "format": "json",
        "mcp_key_path": ["mcpServers"]
    });
    let secret_entries = list_client_mcp_entries_with_home(&secret_tool, home);
    let serialized = serde_json::to_string(&secret_entries).unwrap();
    let debug = format!("{secret_entries:?}");
    for value in [&serialized, &debug] {
        for forbidden in [
            url_secret,
            query_secret,
            arg_secret,
            "synthetic-user",
            "#fragment",
        ] {
            assert!(
                !value.contains(forbidden),
                "inventory leaked {forbidden}: {value}"
            );
        }
    }
    let http = secret_entries
        .iter()
        .find(|entry| entry.key == "secret-entry")
        .unwrap();
    assert!(http.has_credential);
    assert_eq!(http.url, "https://example.invalid/mcp");
    let stdio = secret_entries
        .iter()
        .find(|entry| entry.key == "secret-stdio")
        .unwrap();
    assert!(stdio.has_credential);
    assert!(stdio.args.iter().any(|arg| arg == "<REDACTED>"));
    assert!(stdio
        .args
        .iter()
        .any(|arg| arg.contains("Authorization: <REDACTED>")));
    assert!(stdio
        .args
        .iter()
        .any(|arg| arg == "https://example.invalid/mcp"));
}

#[test]
fn duplicate_detection_is_conservative_and_keeps_one_attached_entry() {
    let url = "https://duplicate.example.invalid/mcp";
    let entries = vec![
        McpEntry {
            classification: "attached".to_string(),
            endpoint_key: Some("hermes-home".to_string()),
            ..McpEntry::from_url("hermes", url)
        },
        McpEntry::from_url("hermes-unified", url),
        McpEntry {
            classification: "legacy".to_string(),
            ..McpEntry::from_url("hermes-old", url)
        },
        McpEntry::from_url("other", url),
        McpEntry {
            command: "node".to_string(),
            ..McpEntry::from_url("stdio", url)
        },
    ];
    let url_groups = duplicate_url_groups(&entries);
    assert_eq!(url_groups.len(), 1);
    assert_eq!(
        url_groups[0].keys,
        vec!["hermes", "hermes-unified", "hermes-old", "other"]
    );
    assert_eq!(url_groups[0].url, url);

    let endpoint_groups = duplicate_endpoint_entries(&entries, Some("hermes-home"));
    assert_eq!(endpoint_groups.len(), 1);
    assert_eq!(endpoint_groups[0].keep, "hermes");
    assert_eq!(endpoint_groups[0].remove, vec!["hermes-unified", "other"]);

    let no_attached = vec![McpEntry::from_url("a", url), McpEntry::from_url("b", url)];
    assert!(duplicate_endpoint_entries(&no_attached, None).is_empty());
    let two_attached = vec![
        McpEntry {
            classification: "attached".to_string(),
            ..McpEntry::from_url("a", url)
        },
        McpEntry {
            classification: "attached".to_string(),
            ..McpEntry::from_url("b", url)
        },
    ];
    assert!(duplicate_endpoint_entries(&two_attached, None).is_empty());
    let stdio_only = vec![
        McpEntry {
            command: "node".to_string(),
            ..McpEntry::from_url("a", "")
        },
        McpEntry {
            command: "node".to_string(),
            ..McpEntry::from_url("b", "")
        },
    ];
    assert!(duplicate_url_groups(&stdio_only).is_empty());
}

#[test]
fn inventory_all_reports_workbuddy_alias_consistency_and_risk_without_secrets() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let workbuddy_path = home.join("workbuddy.json");
    let cursor_path = home.join("cursor.json");
    let secret = "synthetic-gateway-password";
    fs::write(
        &workbuddy_path,
        json!({
            "mcpServers": {
                "WorkBuddy": {"url": "https://hermes.example.invalid/mcp"},
                "legacy-channel": {"url": "https://legacy.example.invalid/mcp"}
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        &cursor_path,
        json!({
            "mcpServers": {
                "hermes": {
                    "url": "https://hermes.example.invalid/mcp",
                    "headers": {"Authorization": format!("Bearer {secret}")}
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let config = json!({
        "profiles": {
            "hermes-home": {
                "name": "hermes",
                "url": "https://hermes.example.invalid/mcp",
                "legacy_names": ["legacy-channel"]
            },
            "other": {"name": "other", "url": "https://other.example.invalid/mcp"}
        },
        "mcp_tools": [
            {
                "name": "WorkBuddy",
                "config_path": workbuddy_path,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true,
                "mcp_attach": ["hermes-home"]
            },
            {
                "name": "Cursor",
                "config_path": cursor_path,
                "format": "json",
                "mcp_key_path": ["mcpServers"],
                "fix_supported": true
            }
        ]
    });
    let inventory = inventory_all(&paths_for(home), &config).expect("inventory all");
    assert_eq!(inventory.clients.len(), 2);
    let workbuddy = inventory
        .clients
        .iter()
        .find(|client| client.name == "WorkBuddy")
        .unwrap();
    assert!(workbuddy.missing_attach.is_empty());
    assert!(workbuddy.undeclared_attach.is_empty());
    let alias = workbuddy
        .entries
        .iter()
        .find(|entry| entry.name == "WorkBuddy")
        .unwrap();
    assert_eq!(alias.classification, "attached");
    assert_eq!(alias.endpoint_key.as_deref(), Some("hermes-home"));
    assert!(!alias.high_risk, "attached entries skip R3");
    let legacy = workbuddy
        .entries
        .iter()
        .find(|entry| entry.name == "legacy-channel")
        .unwrap();
    assert_eq!(legacy.classification, "legacy");

    let cursor = inventory
        .clients
        .iter()
        .find(|client| client.name == "Cursor")
        .unwrap();
    assert_eq!(cursor.missing_attach, vec!["other"]);
    let hermes = cursor
        .entries
        .iter()
        .find(|entry| entry.name == "hermes")
        .unwrap();
    assert!(hermes.has_credential);
    assert_eq!(hermes.classification, "attached");

    let serialized = serde_json::to_string(&inventory).unwrap();
    assert!(!serialized.contains(secret));
    assert!(!serialized.contains("Authorization"));
}

#[test]
fn inventory_client_public_helpers_match_config_snapshot() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let client_path = home.join("client.json");
    fs::write(
        &client_path,
        r#"{"mcpServers":{"hermes":{"url":"https://hermes.example.invalid/mcp"}}}"#,
    )
    .unwrap();
    let tool = json!({
        "name": "Cursor",
        "config_path": client_path,
        "format": "json",
        "mcp_key_path": ["mcpServers"]
    });
    let entries = list_client_mcp_entries_with_home(&tool, home);
    let classified = classify_entries(
        &entries,
        &[
            json!({"key": "hermes-home", "name": "hermes", "url": "https://hermes.example.invalid/mcp"}),
        ],
        &[],
        None,
        None,
    );
    assert_eq!(classified[0].classification, "attached");
    assert_eq!(classified[0].endpoint_key.as_deref(), Some("hermes-home"));
    let value: Value = serde_json::to_value(&classified[0]).unwrap();
    assert_eq!(value["key"], "hermes");
    assert!(value.get("raw_url").is_none());
}

#[test]
fn inventory_marks_and_redacts_unparsed_urls_and_command_credentials() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let client = home.join("inventory.json");
    let unparsed_url = "https://synthetic-user:synthetic-pass@[bad/mcp?token=query-synthetic";
    let parsed_url =
        "https://synthetic-user:synthetic-pass@api.example.invalid/mcp?token=query-synthetic";
    let command_key = "cmd-synthetic-key";
    let inline_secret = "inline-synthetic-secret";
    let arg_secret = "arg-file-secret";
    let raw_command = format!("node --api-key {command_key} --token={inline_secret}");
    fs::write(
        &client,
        json!({
            "mcpServers": {
                "unparsed": {"url": unparsed_url},
                "parsed": {"url": parsed_url},
                "literal-redacted": {
                    "command": "node",
                    "args": ["--token", "<REDACTED>"]
                },
                "command-secret": {
                    "command": raw_command,
                    "args": [format!("--api-key={arg_secret}")]
                }
            }
        })
        .to_string(),
    )
    .expect("write client");
    let tool = json!({
        "name": "Synthetic",
        "config_path": client,
        "format": "json",
        "mcp_key_path": ["mcpServers"]
    });
    let entries = list_client_mcp_entries_with_home(&tool, home);
    let find = |key: &str| {
        entries
            .iter()
            .find(|entry| entry.key == key)
            .unwrap_or_else(|| panic!("missing entry {key}"))
    };
    let unparsed = find("unparsed");
    assert!(unparsed.has_credential);
    assert_eq!(unparsed.url, "<REDACTED-url>");
    let parsed = find("parsed");
    assert!(parsed.has_credential);
    assert_eq!(parsed.url, "https://api.example.invalid/mcp");
    let literal = find("literal-redacted");
    assert!(!literal.has_credential);
    let command_secret = find("command-secret");
    assert!(command_secret.has_credential);
    assert!(!command_secret.command.contains(command_key));
    assert!(!command_secret.command.contains(inline_secret));
    assert!(command_secret
        .args
        .iter()
        .all(|arg| !arg.contains(arg_secret)));

    let serialized = serde_json::to_string(&entries).expect("serialize entries");
    let debug = format!("{entries:?}");
    for forbidden in [
        "synthetic-user",
        "synthetic-pass",
        "query-synthetic",
        command_key,
        inline_secret,
        arg_secret,
    ] {
        assert!(!serialized.contains(forbidden), "{serialized}");
        assert!(!debug.contains(forbidden), "{debug}");
    }
}
