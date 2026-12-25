use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use serde_json::{json, Value};
use sms_ai::{AdvisorContextSource, AdvisorMarketSource, AiConfigStore, AiToolHost, ToolRegistry};
use sms_contracts::*;
use sms_engine::{AppServices, CallerContext, JobId, JobStatus};
use sms_foundation::paths::FakePathDialog;
use sms_foundation::process::ScriptedProcessSpec;
use sms_foundation::{sha256_file, Clock, TestEnvironment};
use walkdir::WalkDir;

const AI_CASES: &str = include_str!("../../../fixtures/parity/ai/ai_cases.json");
const CURSOR_TOOLS_YAML: &str = "tools:
  - name: Cursor
    type: AI IDE
    skills_paths:
      - \"~/.cursor/skills\"
    config_path: \"~/.cursor/mcp.json\"
    format: json
    fix_supported: true
";

fn write_config(env: &TestEnvironment, unified: &Path, extra: &str) {
    let path = env.paths.config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let unified = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &path,
        format!("schema_version: 1\nunified_skills_dir: {unified}\n{extra}"),
    )
    .unwrap();
}

fn write_skill(unified: &Path, name: &str, description: &str) {
    let directory = unified.join(name);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n"),
    )
    .unwrap();
}

fn tree_fingerprint(root: &Path) -> Vec<(String, String)> {
    if !root.exists() {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap();
        if entry.path() == root {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = fs::symlink_metadata(entry.path()).unwrap();
        let value = if metadata.file_type().is_symlink() {
            format!("link:{}", fs::read_link(entry.path()).unwrap().display())
        } else if metadata.is_dir() {
            "dir".to_string()
        } else {
            format!(
                "file:{}:{}",
                sha256_file(entry.path()).unwrap(),
                metadata.len()
            )
        };
        rows.push((relative, value));
    }
    rows.sort();
    rows
}

fn configure_ai(
    services: &AppServices,
    allow_local_reads: bool,
    allow_network_tools: bool,
    allow_modifications: bool,
    read_roots: Vec<PathGrantToken>,
) {
    services
        .set_ai_config(&SetAiConfigRequest {
            dry_run: false,
            patch: AiConfigPatch {
                api_key: Some("test-only-key".to_string()),
                base_url: Some("https://ai.example.invalid/v1".to_string()),
                enabled: Some(true),
                model: Some("demo-model".to_string()),
            },
        })
        .unwrap();
    services
        .set_ai_permissions(&SetAiPermissionsRequest {
            allow_local_reads,
            allow_modifications,
            allow_network_tools,
            added_read_roots: read_roots,
            removed_read_roots: Vec::new(),
            dry_run: false,
        })
        .unwrap();
}

fn grant_directory(services: &AppServices, path: &Path) -> PathGrantToken {
    let dialog = FakePathDialog::new();
    dialog.push_path(path.to_path_buf());
    services
        .select_path(
            &dialog,
            &SelectPathRequest {
                mode: PathGrantMode::Directory,
                scope: PathScope::UserSelectedRoot,
                title: Some("synthetic directory".to_string()),
            },
        )
        .unwrap()
        .selected
        .expect("selected directory")
        .token
}

fn minimal_tool_arguments(tool: &str, read_file: &Path) -> BTreeMap<String, Value> {
    let mut args = BTreeMap::new();
    match tool {
        "read_file" => {
            args.insert(
                "path".to_string(),
                json!(read_file.to_string_lossy().into_owned()),
            );
        }
        "fetch_url" => {
            args.insert("url".to_string(), json!("https://example.invalid/doc"));
        }
        "search_market" => {
            args.insert("query".to_string(), json!("demo"));
        }
        "test_endpoint" => {
            args.insert("key".to_string(), json!("demo"));
        }
        "upgrade_skills" => {
            args.insert("names".to_string(), json!(["demo"]));
        }
        "install_skill" => {
            args.insert("package".to_string(), json!("demo-skill"));
        }
        "add_client" => {
            args.insert("name".to_string(), json!("Synthetic Client"));
        }
        "add_endpoint" => {
            args.insert("key".to_string(), json!("demo"));
            args.insert(
                "url".to_string(),
                json!("https://mcp.example.invalid/server"),
            );
        }
        "attach_endpoints" => {
            args.insert("keys".to_string(), json!(["demo"]));
        }
        "install_dsh_plugin" => {
            args.insert("name".to_string(), json!("demo-plugin"));
        }
        "clone_git_source" => {
            args.insert(
                "url".to_string(),
                json!("https://github.com/example/skills"),
            );
        }
        "backup_skill" | "restore_skill" | "remove_client" => {
            args.insert(
                "name".to_string(),
                json!(if tool == "remove_client" {
                    "Cursor"
                } else {
                    "demo"
                }),
            );
        }
        "set_setting" => {
            args.insert("key".to_string(), json!("language"));
            args.insert("value".to_string(), json!("en"));
        }
        "remove_skills" => {
            args.insert("names".to_string(), json!(["demo"]));
        }
        "remove_endpoint" => {
            args.insert("key".to_string(), json!("demo"));
        }
        "uninstall_dsh_plugin" => {
            args.insert("name".to_string(), json!("demo-plugin"));
            args.insert("profile".to_string(), json!("synthetic"));
        }
        _ => {}
    }
    args
}

fn args_map(value: Value) -> BTreeMap<String, Value> {
    value
        .as_object()
        .expect("argument object")
        .clone()
        .into_iter()
        .collect()
}

#[test]
fn tool_registry_contract_matches_fixture() {
    let fixture: Value = serde_json::from_str(AI_CASES).unwrap();
    assert_eq!(fixture["tool_count"], json!(31));
    let expected = fixture["tools"].as_object().unwrap();
    assert_eq!(expected.len(), 31);

    let tools = ToolRegistry::all();
    assert_eq!(tools.len(), 31);
    let mut names = BTreeSet::new();
    for tool in tools {
        assert!(names.insert(tool.name), "duplicate tool {}", tool.name);
        let risk = match tool.risk {
            AiToolRisk::ReadOnly => "read_only",
            AiToolRisk::Write => "write",
            AiToolRisk::Destructive => "destructive",
        };
        assert_eq!(
            expected.get(tool.name).and_then(Value::as_str),
            Some(risk),
            "risk mismatch for {}",
            tool.name
        );
        if tool.requires_network || tool.requires_modifications {
            assert!(
                tool.requires_confirmation,
                "{} must require confirmation",
                tool.name
            );
        } else {
            assert!(
                !tool.requires_confirmation,
                "{} must remain read-only",
                tool.name
            );
        }
        if tool.risk == AiToolRisk::Destructive {
            assert!(
                tool.requires_high_risk_ack,
                "{} must require high risk ack",
                tool.name
            );
        }
    }
    for name in fixture["v1_confirmation_required"].as_array().unwrap() {
        let name = name.as_str().unwrap();
        assert!(ToolRegistry::get(name).is_some_and(|tool| tool.requires_confirmation));
    }
    assert_eq!(fixture["v1_egress_receipt"].as_array().unwrap().len(), 8);
}

#[tokio::test]
async fn all_31_tools_enforce_default_policy_and_confirmation_gates() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    fs::create_dir_all(&unified).unwrap();
    let read_root = env.root_path().join("read-root");
    fs::create_dir_all(&read_root).unwrap();
    let read_file = read_root.join("note.txt");
    fs::write(&read_file, b"synthetic readable content").unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let host = services.ai_host();

    for spec in ToolRegistry::all() {
        let request = AiToolRequest {
            arguments: BTreeMap::new(),
            confirmation_id: None,
            consent_id: None,
            session_id: "session-policy".to_string(),
            tool: spec.name.to_string(),
        };
        let result = host.execute(request).await;
        if spec.requires_local_reads || spec.requires_network || spec.requires_modifications {
            let error = result.unwrap_err();
            assert_eq!(
                error.code,
                ErrorCode::BlockedPolicy,
                "default policy should block {}",
                spec.name
            );
        } else {
            assert!(
                result.is_ok(),
                "default read-only tool {} failed: {result:?}",
                spec.name
            );
        }
    }

    let unknown = host
        .execute(AiToolRequest {
            arguments: BTreeMap::new(),
            confirmation_id: None,
            consent_id: None,
            session_id: "session-policy".to_string(),
            tool: "shell".to_string(),
        })
        .await
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::BlockedPolicy);

    let read_token = grant_directory(&services, &read_root);
    configure_ai(&services, true, true, true, vec![read_token]);
    for spec in ToolRegistry::all() {
        let arguments = minimal_tool_arguments(spec.name, &read_file);
        let request = AiToolRequest {
            arguments,
            confirmation_id: None,
            consent_id: None,
            session_id: "session-policy".to_string(),
            tool: spec.name.to_string(),
        };
        if spec.requires_confirmation {
            let error = host.execute(request).await.unwrap_err();
            assert_eq!(
                error.code,
                ErrorCode::BlockedPolicy,
                "{} must require backend confirmation",
                spec.name
            );
        } else {
            let result = host.execute(request).await;
            assert!(
                result.is_ok(),
                "allowed local tool {} failed: {result:?}",
                spec.name
            );
        }
    }
    assert!(env.http.requests().is_empty());
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn write_and_destructive_confirmation_is_single_use_and_owner_isolated() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "demo", "synthetic demo skill");
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ai(&services, false, false, true, Vec::new());

    let owner = CallerContext::new("client-owner", "main-window", "session-owner");
    let wrong_session = CallerContext::new("client-owner", "main-window", "session-other");
    let wrong_client = CallerContext::new("client-other", "main-window", "session-owner");
    let wrong_window = CallerContext::new("client-owner", "other-window", "session-owner");

    let backup_args = args_map(json!({"name": "demo"}));
    let pending = services
        .propose_ai_tool("backup_skill", backup_args, &owner)
        .unwrap();
    assert_eq!(pending.tool, "backup_skill");
    assert!(!pending.confirmation.requires_high_risk_ack);
    assert!(pending.egress_consent.is_none());
    let confirmation_id = pending.confirmation.confirmation_id.clone();
    assert!(!confirmation_id.is_empty());

    for wrong in [&wrong_session, &wrong_client, &wrong_window] {
        let error = services
            .confirm_ai_tool(
                ConfirmAiToolRequest {
                    confirmation_id: confirmation_id.clone(),
                    consent_id: None,
                    dry_run: false,
                },
                wrong,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }

    let before_dry = tree_fingerprint(env.root_path());
    let dry = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: true,
            },
            &owner,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert!(dry.job_id.is_none());
    assert_eq!(before_dry, tree_fingerprint(env.root_path()));

    let accepted = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap();
    assert!(!accepted.dry_run);
    let job_id = accepted.job_id.expect("tool job id");

    let unknown = services
        .get_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: "job-unknown".to_string(),
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(unknown.code, ErrorCode::BlockedPolicy);
    for wrong in [&wrong_session, &wrong_client, &wrong_window] {
        let error = services
            .get_ai_tool_run(
                &GetAiToolRunRequest {
                    job_id: job_id.clone(),
                },
                wrong,
            )
            .unwrap_err();
        assert_eq!(error.code, unknown.code);
        assert_eq!(error.message, unknown.message);
        assert_eq!(
            services
                .wait_ai_tool_run(
                    &GetAiToolRunRequest {
                        job_id: job_id.clone(),
                    },
                    wrong,
                    Duration::from_millis(20),
                )
                .await
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
    }

    let status = services
        .wait_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: job_id.clone(),
            },
            &owner,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert_eq!(status.state, AiToolRunState::Succeeded);
    let run = status.run.expect("tool run record");
    assert!(run.confirmed);
    assert_eq!(run.tool, "backup_skill");
    let result = run.result.expect("tool run result");
    assert!(result.ok);
    let receipt = result.receipt.expect("real operation receipt");
    assert_eq!(receipt.action, "backup_skill");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert!(!receipt.id.is_empty());
    assert!(receipt.backup.is_some());
    assert_eq!(
        services
            .jobs()
            .get(&JobId::new(job_id.clone()))
            .expect("job record")
            .status,
        JobStatus::Succeeded
    );
    assert!(services
        .list_operations(&ListOperationsRequest {
            cursor: None,
            limit: 100,
        })
        .unwrap()
        .items
        .iter()
        .any(|entry| entry.id == receipt.id));

    let replay = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id,
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(replay.code, ErrorCode::BlockedPolicy);

    let destructive_pending = services
        .propose_ai_tool(
            "remove_skills",
            args_map(json!({"names": ["demo"]})),
            &owner,
        )
        .unwrap();
    assert!(destructive_pending.confirmation.requires_high_risk_ack);
    assert!(destructive_pending.egress_consent.is_none());
    let destructive_confirmation = destructive_pending.confirmation.confirmation_id;
    let destructive_dry = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: destructive_confirmation.clone(),
                consent_id: None,
                dry_run: true,
            },
            &owner,
        )
        .unwrap();
    assert!(destructive_dry.dry_run);
    assert!(destructive_dry.job_id.is_none());
    assert!(unified.join("demo").is_dir());
    let destructive_accepted = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: destructive_confirmation.clone(),
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap();
    let destructive_job = destructive_accepted.job_id.expect("destructive job id");
    let destructive_status = services
        .wait_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: destructive_job,
            },
            &owner,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert_eq!(destructive_status.state, AiToolRunState::Succeeded);
    let destructive_result = destructive_status
        .run
        .unwrap()
        .result
        .expect("destructive result");
    assert!(destructive_result.ok);
    let destructive_receipt = destructive_result.receipt.expect("destructive receipt");
    assert_eq!(destructive_receipt.status, ReceiptStatus::Succeeded);
    assert!(destructive_receipt.backup.is_some());
    assert!(destructive_receipt.recovery.is_some());
    assert!(!unified.join("demo").exists());
    assert_eq!(
        services
            .confirm_ai_tool(
                ConfirmAiToolRequest {
                    confirmation_id: destructive_confirmation,
                    consent_id: None,
                    dry_run: false,
                },
                &owner,
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn model_commands_never_consume_or_network_and_egress_confirmation_is_single_use() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ai(&services, false, true, false, Vec::new());
    env.http
        .push_response(200, r#"{"data":[{"id":"zeta-model"},{"id":"demo-model"}]}"#);

    let request = GetAiModelsRequest {
        consent_id: None,
        dry_run: false,
        refresh: true,
        session_id: Some("model-session".to_string()),
    };
    let first = services.list_ai_models(request.clone()).await.unwrap();
    assert_eq!(first.status, AiRemoteStatus::ConsentRequired);
    let consent = first.consent.expect("model egress consent");
    assert_eq!(consent.kind, AiEgressKind::Model);
    assert!(consent.confirmed_at.is_none());
    assert!(consent.tools.is_empty());
    assert_eq!(consent.session_id, "model-session");
    assert!(!consent.request_hash.is_empty());
    assert!(env.http.requests().is_empty());

    let echo_request = GetAiModelsRequest {
        consent_id: Some(consent.consent_id.clone()),
        ..request.clone()
    };
    let echoed = services.list_ai_models(echo_request.clone()).await.unwrap();
    assert_eq!(echoed.status, AiRemoteStatus::ConsentRequired);
    assert_eq!(
        echoed
            .consent
            .as_ref()
            .map(|value| value.consent_id.as_str()),
        Some(consent.consent_id.as_str())
    );
    assert!(env.http.requests().is_empty());

    assert_eq!(
        services
            .list_ai_models(GetAiModelsRequest {
                consent_id: Some("forged-consent".to_string()),
                ..request.clone()
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    let dry_command = services
        .list_ai_models(GetAiModelsRequest {
            consent_id: None,
            dry_run: true,
            refresh: true,
            session_id: Some("model-session".to_string()),
        })
        .await
        .unwrap();
    assert_eq!(dry_command.status, AiRemoteStatus::ConsentRequired);
    assert!(dry_command.consent.is_none());
    assert!(env.http.requests().is_empty());

    let dry_confirm = services
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert_eq!(dry_confirm.status, AiRemoteStatus::ConsentRequired);
    assert!(dry_confirm
        .consent
        .as_ref()
        .is_some_and(|value| value.confirmed_at.is_none()));
    assert!(env.http.requests().is_empty());
    assert_eq!(
        services
            .list_ai_models(echo_request.clone())
            .await
            .unwrap()
            .status,
        AiRemoteStatus::ConsentRequired
    );
    assert!(env.http.requests().is_empty());

    let confirmed = services
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(confirmed.status, AiRemoteStatus::Completed);
    assert!(confirmed
        .consent
        .as_ref()
        .is_some_and(|value| value.confirmed_at.is_some()));
    let receipt = confirmed.egress_receipt.expect("model egress receipt");
    assert_eq!(receipt.confirmation_states.len(), 1);
    assert_eq!(receipt.confirmation_states[0].tool, "list_ai_models");
    assert_eq!(
        receipt.confirmation_states[0].state,
        AiConfirmationState::Consumed
    );
    let receipt_json = serde_json::to_string(&receipt).unwrap();
    assert!(!receipt_json.contains("test-only-key"));
    assert!(!receipt_json.contains("confirmation_id"));
    match confirmed.result.expect("model list result") {
        AiRemoteResult::ModelList(list) => {
            assert_eq!(list.models, vec!["demo-model", "zeta-model"]);
        }
        other => panic!("unexpected result: {other:?}"),
    }
    assert_eq!(env.http.requests().len(), 1);
    let sent = &env.http.requests()[0];
    assert_eq!(sent.method.as_str(), "GET");
    assert_eq!(sent.url.path(), "/v1/models");

    assert_eq!(
        services
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: consent.consent_id.clone(),
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        services
            .list_ai_models(echo_request)
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);

    let expiring = services
        .list_ai_models(GetAiModelsRequest {
            consent_id: None,
            dry_run: false,
            refresh: true,
            session_id: Some("expire-session".to_string()),
        })
        .await
        .unwrap()
        .consent
        .unwrap();
    env.clock.advance(ChronoDuration::seconds(601));
    let expired = services
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: expiring.consent_id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert_eq!(expired.status, AiRemoteStatus::Expired);
    assert_eq!(
        services
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: expiring.consent_id,
                dry_run: true,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);

    let before_config_change = services
        .list_ai_models(GetAiModelsRequest {
            consent_id: None,
            dry_run: false,
            refresh: true,
            session_id: Some("config-session".to_string()),
        })
        .await
        .unwrap()
        .consent
        .unwrap();
    services
        .set_ai_config(&SetAiConfigRequest {
            dry_run: false,
            patch: AiConfigPatch {
                api_key: None,
                base_url: None,
                enabled: Some(true),
                model: Some("changed-model".to_string()),
            },
        })
        .unwrap();
    assert_eq!(
        services
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: before_config_change.consent_id,
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);

    let restart_consent = services
        .list_ai_models(GetAiModelsRequest {
            consent_id: None,
            dry_run: false,
            refresh: true,
            session_id: Some("restart-session".to_string()),
        })
        .await
        .unwrap()
        .consent
        .unwrap();
    let restarted = AppServices::from_test_environment(&env).unwrap();
    assert_eq!(
        restarted
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: restart_consent.consent_id,
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);

    let caller = CallerContext::new("client-model", "main", "tool-session");
    let pending_tool = restarted
        .propose_ai_tool(
            "fetch_url",
            args_map(json!({"url": "https://example.invalid/doc"})),
            &caller,
        )
        .unwrap();
    let tool_consent = pending_tool.egress_consent.expect("tool egress consent");
    assert_eq!(tool_consent.kind, AiEgressKind::Tool);
    for dry_run in [true, false] {
        assert_eq!(
            restarted
                .confirm_ai_egress(ConfirmAiEgressRequest {
                    consent_id: tool_consent.consent_id.clone(),
                    dry_run,
                })
                .await
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
    }
    assert_eq!(env.http.requests().len(), 1);
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn network_tool_confirmation_consumes_matching_consent_and_returns_receipt() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ai(&services, false, true, false, Vec::new());
    env.http.push_response(
        200,
        "<html><head><title>Synthetic Page</title></head><body>demo body</body></html>",
    );

    let owner = CallerContext::new("client-network", "main", "network-session");
    let pending = services
        .propose_ai_tool(
            "fetch_url",
            args_map(json!({"url": "https://example.invalid/doc"})),
            &owner,
        )
        .unwrap();
    let consent = pending.egress_consent.expect("tool egress consent");
    assert_eq!(consent.kind, AiEgressKind::Tool);
    assert_eq!(consent.tools, vec!["fetch_url"]);
    assert!(!consent.network_targets.is_empty());
    assert!(consent.confirmed_at.is_none());
    let confirmation_id = pending.confirmation.confirmation_id;
    assert!(env.http.requests().is_empty());

    let missing_consent = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(missing_consent.code, ErrorCode::BlockedPolicy);
    let forged_consent = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: Some("forged-tool-consent".to_string()),
                dry_run: false,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(forged_consent.code, ErrorCode::BlockedPolicy);
    assert!(env.http.requests().is_empty());

    let other = services
        .propose_ai_tool(
            "fetch_url",
            args_map(json!({"url": "https://example.invalid/other"})),
            &owner,
        )
        .unwrap();
    let other_consent = other.egress_consent.expect("other consent");
    let mismatched = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: Some(other_consent.consent_id),
                dry_run: true,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(mismatched.code, ErrorCode::BlockedPolicy);
    assert!(env.http.requests().is_empty());

    let dry = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: Some(consent.consent_id.clone()),
                dry_run: true,
            },
            &owner,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert!(dry.job_id.is_none());
    assert!(env.http.requests().is_empty());

    let accepted = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: Some(consent.consent_id.clone()),
                dry_run: false,
            },
            &owner,
        )
        .unwrap();
    let job_id = accepted.job_id.expect("network tool job id");
    let status = services
        .wait_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: job_id.clone(),
            },
            &owner,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert_eq!(status.state, AiToolRunState::Succeeded);
    let result = status.run.unwrap().result.expect("network tool result");
    assert!(result.ok);
    assert!(result.receipt.is_none());
    let receipt = result.egress_receipt.expect("tool egress receipt");
    assert!(receipt.tools_proposed.contains(&"fetch_url".to_string()));
    assert!(receipt.tools_executed.contains(&"fetch_url".to_string()));
    assert!(receipt
        .confirmation_states
        .iter()
        .any(|state| state.tool == "fetch_url" && state.state == AiConfirmationState::Consumed));
    assert!(!receipt.network_targets.is_empty());
    let output = result.results.first().expect("fetch output");
    assert!(output["title"]
        .as_str()
        .is_some_and(|text| text.contains("Synthetic Page")));
    assert!(output["text"]
        .as_str()
        .is_some_and(|text| text.contains("demo body")));
    assert_eq!(env.http.requests().len(), 1);
    assert_eq!(env.http.requests()[0].method.as_str(), "GET");
    assert_eq!(
        env.http.requests()[0].url.as_str(),
        "https://example.invalid/doc"
    );

    assert_eq!(
        services
            .confirm_ai_tool(
                ConfirmAiToolRequest {
                    confirmation_id,
                    consent_id: Some(consent.consent_id.clone()),
                    dry_run: false,
                },
                &owner,
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        services
            .list_ai_models(GetAiModelsRequest {
                consent_id: Some(consent.consent_id),
                dry_run: false,
                refresh: true,
                session_id: Some("network-session".to_string()),
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);

    let expiring = services
        .propose_ai_tool(
            "fetch_url",
            args_map(json!({"url": "https://example.invalid/expiring"})),
            &owner,
        )
        .unwrap();
    let expiring_consent = expiring.egress_consent.expect("expiring consent");
    env.clock.advance(ChronoDuration::seconds(601));
    assert_eq!(
        services
            .confirm_ai_tool(
                ConfirmAiToolRequest {
                    confirmation_id: expiring.confirmation.confirmation_id,
                    consent_id: Some(expiring_consent.consent_id),
                    dry_run: false,
                },
                &owner,
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(env.http.requests().len(), 1);
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn network_tool_job_can_be_cancelled() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, "");
    fs::create_dir_all(&unified).unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    configure_ai(&services, false, true, false, Vec::new());
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"example/skills@demo 12 installs\n".to_vec()],
        exit_delay: Duration::from_secs(5),
        ..ScriptedProcessSpec::default()
    });

    let owner = CallerContext::new("client-cancel", "main", "cancel-session");
    let pending = services
        .propose_ai_tool("search_market", args_map(json!({"query": "demo"})), &owner)
        .unwrap();
    let consent = pending.egress_consent.expect("network consent");
    let accepted = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: pending.confirmation.confirmation_id,
                consent_id: Some(consent.consent_id),
                dry_run: false,
            },
            &owner,
        )
        .unwrap();
    let job_id = accepted.job_id.expect("job id");
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = services
                .get_ai_tool_run(
                    &GetAiToolRunRequest {
                        job_id: job_id.clone(),
                    },
                    &owner,
                )
                .unwrap();
            if status.state == AiToolRunState::Running && !env.process.records().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    assert!(services
        .cancel_job(&CancelJobRequest {
            job_id: job_id.clone(),
        })
        .unwrap());
    let status = services
        .wait_ai_tool_run(
            &GetAiToolRunRequest {
                job_id: job_id.clone(),
            },
            &owner,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
    assert_eq!(status.state, AiToolRunState::Cancelled);
    assert_eq!(
        services
            .jobs()
            .get(&JobId::new(job_id.clone()))
            .expect("job record")
            .status,
        JobStatus::Cancelled
    );
    assert!(services.cancel_job(&CancelJobRequest { job_id }).unwrap());
    assert!(!services
        .cancel_job(&CancelJobRequest {
            job_id: "job-unknown".to_string(),
        })
        .unwrap());
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if env.process.records().iter().any(|record| record.cancelled) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(env.http.requests().is_empty());
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn advisor_sources_use_real_inventory_and_fake_market_process() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(
        &env,
        &unified,
        "tools:
  - name: Cursor
    type: AI IDE
    skills_paths:
      - \"~/.cursor/skills\"
    config_path: \"~/.cursor/mcp.json\"
    format: json
    fix_supported: true
  - name: Ghost
    type: AI Agent
    skills_paths:
      - \"~/.ghost/skills\"
    config_path: \"~/.ghost/mcp.json\"
    format: json
    fix_supported: true
mcp_tools:
  - name: MCP Only
    type: AI Agent
    config_path: \"~/.mcp-only/mcp.json\"
    format: json
",
    );
    fs::create_dir_all(env.home_dir().join(".cursor").join("skills")).unwrap();
    write_skill(&unified, "demo", "synthetic demo skill");
    let services = AppServices::from_test_environment(&env).unwrap();

    let snapshot = services
        .get_snapshot(&GetSnapshotRequest {
            only: Vec::new(),
            profile: None,
        })
        .unwrap();
    let skill_capable_clients = snapshot.skills.clients_states.len();
    assert_eq!(skill_capable_clients, 1);
    assert_eq!(
        services
            .list_skills(&ListSkillsRequest {
                client: None,
                profile: None,
            })
            .unwrap()
            .clients
            .len(),
        3
    );

    let inventory: &dyn AdvisorContextSource = services.ai_host().as_ref();
    let collected = inventory.collect_inventory().await.unwrap();
    assert_eq!(collected.generated_at, env.clock.now());
    let demo = collected
        .skills
        .iter()
        .find(|skill| skill.name == "demo")
        .expect("demo skill");
    assert_eq!(demo.total_clients, skill_capable_clients);
    assert!(collected
        .clients
        .iter()
        .any(|client| client.name == "Cursor"));
    assert_eq!(
        demo.total_clients,
        snapshot.skills.clients_states.len(),
        "AI inventory must use the same skill-capable client denominator as Skills"
    );

    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"example/skills@demo 1.2K installs\n\xe2\x94\x94 https://skills.example.invalid/example/demo\n".to_vec()],
        exit_delay: Duration::from_millis(25),
        ..ScriptedProcessSpec::default()
    });
    let market: &dyn AdvisorMarketSource = services.ai_host().as_ref();
    let candidates = market.search_market("demo").await.unwrap();
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.name == "demo")
        .expect("market candidate");
    assert_eq!(candidate.source, "skills.sh");
    assert!(candidate.installed);
    assert!(candidate
        .url
        .contains("skills.example.invalid/example/demo"));
    assert!(env.http.requests().is_empty());
    assert_eq!(env.process.records().len(), 1);
    env.assert_unchanged().unwrap();
}

#[tokio::test]
async fn recovery_failure_blocks_ai_write_confirmation_without_consuming() {
    let env = TestEnvironment::new().unwrap();
    let unified = env.home_dir().join(".skills-manager").join("skills");
    write_config(&env, &unified, CURSOR_TOOLS_YAML);
    write_skill(&unified, "demo", "synthetic demo skill");

    let store = AiConfigStore::new(env.paths.clone());
    store
        .apply_patch(
            &AiConfigPatch {
                api_key: Some("test-only-key".to_string()),
                base_url: Some("https://ai.example.invalid/v1".to_string()),
                enabled: Some(true),
                model: Some("demo-model".to_string()),
            },
            false,
        )
        .unwrap();
    let resolver = |_token: &PathGrantToken| -> Result<PathBuf, AppError> {
        Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "unexpected test grant token",
        ))
    };
    store
        .set_permissions(
            &SetAiPermissionsRequest {
                added_read_roots: Vec::new(),
                allow_local_reads: false,
                allow_modifications: true,
                allow_network_tools: false,
                dry_run: false,
                removed_read_roots: Vec::new(),
            },
            &resolver,
        )
        .unwrap();
    let log_dir = env.paths.transaction_log_dir();
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(log_dir.join("broken.json"), b"{not-json").unwrap();

    let services = AppServices::from_test_environment(&env).unwrap();
    assert!(services.writes_blocked());
    let owner = CallerContext::new("client-recovery", "main", "recovery-session");
    let pending = services
        .propose_ai_tool("backup_skill", args_map(json!({"name": "demo"})), &owner)
        .unwrap();
    let confirmation_id = pending.confirmation.confirmation_id;
    let before = tree_fingerprint(env.root_path());

    let error = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: confirmation_id.clone(),
                consent_id: None,
                dry_run: false,
            },
            &owner,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(error.message.contains("recovery"));
    let dry = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id,
                consent_id: None,
                dry_run: true,
            },
            &owner,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert!(dry.job_id.is_none());
    assert!(!env.paths.last_snapshot_path().exists());
    assert!(!env.paths.operations_log_path().exists());
    assert_eq!(before, tree_fingerprint(env.root_path()));
    env.assert_unchanged().unwrap();
}
