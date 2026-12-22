use std::fs;

use serde_json::json;
use sms_mcp::risk::{check_legacy_channels_with_home, format_legacy_report, is_high_risk_entry};

#[test]
fn high_risk_rules_cover_bundle_same_name_and_attached_exemption() {
    let temp = tempfile::tempdir().expect("tempdir");
    let bundle = temp.path().join("Synthetic.app");
    let client = json!({
        "name": "SyntheticClient",
        "aliases": ["synthetic-alias"],
        "app_bundles": [bundle]
    });
    let command = bundle.join("Contents/Resources/helper");
    let arg = bundle.join("Contents/SharedSupport/tool.js");

    let (high, reason) = is_high_risk_entry(
        &json!({"key": "helper", "command": command, "args": []}),
        &client,
        false,
    );
    assert!(high);
    assert!(reason.contains("客户端自带"));

    let (high, reason) = is_high_risk_entry(
        &json!({"key": "helper", "command": "node", "args": [arg]}),
        &client,
        false,
    );
    assert!(high);
    assert!(reason.contains("Synthetic.app"));

    let (high, reason) = is_high_risk_entry(
        &json!({
            "key": "computer-use",
            "command": "./Synthetic Computer Use.app/Contents/SharedSupport/client",
            "args": []
        }),
        &client,
        false,
    );
    assert!(high);
    assert!(reason.contains("应用包"));

    let (high, reason) = is_high_risk_entry(
        &json!({"key": "SyntheticClient", "command": "", "args": []}),
        &client,
        false,
    );
    assert!(high);
    assert!(reason.contains("同名"));
    let (high, _) = is_high_risk_entry(
        &json!({"key": "synthetic-alias", "command": "", "args": []}),
        &client,
        false,
    );
    assert!(high);

    let (high, reason) = is_high_risk_entry(
        &json!({
            "key": "SyntheticClient",
            "url": "https://mcp.example.invalid/mcp",
            "command": "",
            "args": []
        }),
        &client,
        true,
    );
    assert!(!high, "attached entries must skip R3: {reason}");
    assert!(reason.is_empty());

    let (high, _) = is_high_risk_entry(
        &json!({"key": "SyntheticClient", "command": command, "args": []}),
        &client,
        true,
    );
    assert!(high, "attached entries must not skip R1");

    let mut near_miss = bundle.to_string_lossy().into_owned();
    near_miss.push_str("-evil/bin/tool");
    let (high, _) = is_high_risk_entry(
        &json!({"key": "near-miss", "command": near_miss, "args": []}),
        &client,
        false,
    );
    assert!(!high);
    let (high, _) = is_high_risk_entry(
        &json!({"key": "user-entry", "command": "npx", "args": ["-y", "demo"]}),
        &client,
        false,
    );
    assert!(!high);
}

#[test]
fn legacy_checker_detects_channels_redacts_gateway_and_marks_placeholders() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let config_path = home.join("legacy.json");
    let gateway_secret = "synthetic-gateway-password";
    let query_secret = "synthetic-query-secret";
    let gateway = format!(
        "https://synthetic-user:{gateway_secret}@gateway.example.invalid:8642/mcp?token={query_secret}"
    );
    fs::write(
        &config_path,
        json!({
            "mcpServers": {
                "legacy-nas": {
                    "command": concat!("py", "thon3"),
                    "args": ["bridge.py"],
                    "env": {
                        "SYNTHETIC_GATEWAY_URL": gateway,
                        "SYNTHETIC_API_TOKEN": "REPLACE_ME"
                    }
                },
                "weather": {"command": "npx", "args": ["-y", "weather"]}
            }
        })
        .to_string(),
    )
    .unwrap();
    let profile = json!({
        "name": "hermes",
        "legacy_detection": {
            "label": "acme",
            "server_name_keywords": ["legacy"],
            "command_patterns": ["acme-bridge"],
            "env_keys": ["SYNTHETIC_GATEWAY_URL", "SYNTHETIC_API_TOKEN"],
            "url_pattern": "gateway\\.example\\.invalid:\\d+",
            "gateway_url_env": "SYNTHETIC_GATEWAY_URL",
            "api_key_env": "SYNTHETIC_API_TOKEN",
            "placeholder_keys": ["REPLACE_ME"],
            "verify_script": false,
            "channels": [
                {"label": "nas", "canonical": "acme-nas", "match_keywords": ["nas"]},
                {"label": "memory", "canonical": "acme-memory", "match_keywords": ["memory"]}
            ]
        }
    });
    let tools = vec![json!({
        "name": "Synthetic Tool",
        "config_path": config_path,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
        "is_installed": true
    })];

    let report = check_legacy_channels_with_home(&tools, None, Some(&profile), home);
    let tool = report
        .tools
        .iter()
        .find(|tool| tool.name == "Synthetic Tool")
        .expect("synthetic tool");
    assert!(tool.installed);
    assert!(tool.has_mcp_config);
    assert!(tool.connected);
    assert_eq!(tool.servers.len(), 1);
    let server = &tool.servers[0];
    assert_eq!(server.name, "legacy-nas");
    assert_eq!(server.kind, "acme");
    assert!(server.match_reason.contains("服务名"));
    assert_eq!(
        server.gateway_url,
        "https://gateway.example.invalid:8642/mcp"
    );
    assert!(server.has_env);
    assert_eq!(server.key_valid, Some(false));
    assert!(server.deep_check_note.contains("占位值"));
    assert!(!tool.channel_complete);
    assert_eq!(tool.missing_channels, vec!["memory"]);
    assert_eq!(
        report.gateway_url,
        "https://gateway.example.invalid:8642/mcp"
    );

    let serialized = serde_json::to_string(&report).unwrap();
    for forbidden in [gateway_secret, query_secret, "synthetic-user", "token="] {
        assert!(
            !serialized.contains(forbidden),
            "legacy report leaked {forbidden}: {serialized}"
        );
    }
    let text = format_legacy_report(&report);
    assert!(text.contains("Synthetic Tool"));
    assert!(text.contains("acme"));
    assert!(text.contains("占位值"));
    assert!(!text.contains(gateway_secret));
    assert!(!text.contains(query_secret));
}

#[test]
fn legacy_checker_handles_default_builtins_scripts_and_non_legacy_servers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path();
    let script = home.join("synthetic-bridge.sh");
    let live_token = "synthetic-live-token";
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    let config_path = home.join("tool.json");
    fs::write(
        &config_path,
        json!({
            "mcpServers": {
                "legacy-custom": {
                    "command": "sh",
                    "args": [script],
                    "env": {
                        "SYNTHETIC_GATEWAY_URL": "https://gateway.example.invalid/mcp",
                        "SYNTHETIC_API_TOKEN": live_token
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let profile = json!({
        "name": "hermes",
        "legacy_detection": {
            "label": "custom",
            "server_name_keywords": ["legacy"],
            "env_keys": ["SYNTHETIC_GATEWAY_URL", "SYNTHETIC_API_TOKEN"],
            "gateway_url_env": "SYNTHETIC_GATEWAY_URL",
            "api_key_env": "SYNTHETIC_API_TOKEN",
            "verify_script": true,
            "channels": []
        }
    });
    let tools = vec![json!({
        "name": "Synthetic Script Tool",
        "config_path": config_path,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
        "is_installed": true
    })];
    let report = check_legacy_channels_with_home(&tools, None, Some(&profile), home);
    let tool = report
        .tools
        .iter()
        .find(|tool| tool.name == "Synthetic Script Tool")
        .unwrap();
    assert!(tool.connected);
    let server = &tool.servers[0];
    assert_eq!(server.script_exists, Some(true));
    assert_eq!(server.key_valid, Some(true));
    assert!(server.deep_check_note.is_empty());
    let serialized = serde_json::to_string(&report).unwrap();
    assert!(!serialized.contains(live_token));

    let missing_script = home.join("missing-bridge.sh");
    fs::write(
        home.join("tool.json"),
        json!({
            "mcpServers": {
                "legacy-custom": {
                    "command": "sh",
                    "args": [missing_script],
                    "env": {
                        "SYNTHETIC_GATEWAY_URL": "https://gateway.example.invalid/mcp",
                        "SYNTHETIC_API_TOKEN": live_token
                    }
                }
            }
        })
        .to_string(),
    )
    .unwrap();
    let missing_report = check_legacy_channels_with_home(&tools, None, Some(&profile), home);
    let missing_tool = missing_report
        .tools
        .iter()
        .find(|tool| tool.name == "Synthetic Script Tool")
        .unwrap();
    assert_eq!(missing_tool.servers[0].script_exists, Some(false));
    assert!(missing_tool.servers[0]
        .deep_check_note
        .contains("脚本不存在"));

    let no_legacy = home.join("plain.json");
    fs::write(
        &no_legacy,
        json!({"mcpServers": {"weather": {"command": "npx"}}}).to_string(),
    )
    .unwrap();
    let plain_tools = vec![json!({
        "name": "Plain Tool",
        "config_path": no_legacy,
        "format": "json",
        "mcp_key_path": ["mcpServers"],
        "is_installed": true
    })];
    let plain_report = check_legacy_channels_with_home(&plain_tools, None, Some(&profile), home);
    let plain = plain_report
        .tools
        .iter()
        .find(|tool| tool.name == "Plain Tool")
        .unwrap();
    assert!(plain.has_mcp_config);
    assert!(!plain.connected);
    assert!(plain.note.contains("未接入 legacy"));

    let builtin_report = check_legacy_channels_with_home(&[], None, Some(&profile), home);
    for expected in ["Claude Code", "Cursor", "Codex", "Reasonix"] {
        assert!(
            builtin_report
                .tools
                .iter()
                .any(|tool| tool.name == expected),
            "missing built-in client {expected}"
        );
    }
    assert!(builtin_report.capable_total >= 10);
}
