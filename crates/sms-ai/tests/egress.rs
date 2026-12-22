use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use serde_json::{json, Value};
use sms_ai::advisor::{AdvisorContextSource, AiToolHost};
use sms_ai::{
    AiClient, AiConfigStore, AiPrefsStore, CallerContext, ModelCommand, ModelSpecCatalog,
    NetworkGate, ProbeOptions, ToolProposalOptions,
};
use sms_contracts::{
    AdvisorInventory, AdvisorSkillSummary, AiChatMessage, AiConfigPatch, AiFeedbackRequest,
    AiModelProbeRequest, AiRemoteResult, AiRemoteStatus, AiRunKind, AiRunRequest, AiTestRequest,
    AiToolRequest, AiToolResult, AppError, ConfirmAiEgressRequest, ConfirmAiToolRequest, ErrorCode,
    GetAiModelSpecRequest, GetAiModelsRequest, PathGrantToken, SendAiMessageRequest,
    SetAiPermissionsRequest,
};
use sms_foundation::{Clock, FakeHttpClient, TestEnvironment};

struct Fixture {
    env: TestEnvironment,
    configs: Arc<AiConfigStore>,
    prefs: Arc<AiPrefsStore>,
    specs: Arc<ModelSpecCatalog>,
    clock: Arc<dyn Clock>,
    gate: NetworkGate,
}

fn fixture() -> Fixture {
    let env = TestEnvironment::new().unwrap();
    let clock: Arc<dyn Clock> = env.clock.clone();
    let configs = Arc::new(AiConfigStore::new(env.paths.clone()));
    let prefs = Arc::new(AiPrefsStore::new(env.paths.clone(), clock.clone()));
    let specs = Arc::new(ModelSpecCatalog::new(env.paths.clone()));
    let client = AiClient::new(env.http.clone(), clock.clone());
    let gate = NetworkGate::new(
        configs.clone(),
        prefs.clone(),
        specs.clone(),
        client,
        clock.clone(),
    );
    Fixture {
        env,
        configs,
        prefs,
        specs,
        clock,
        gate,
    }
}

fn save_config(configs: &AiConfigStore, base_url: &str) {
    configs
        .apply_patch(
            &AiConfigPatch {
                api_key: Some("test-secret-token-123456".to_string()),
                base_url: Some(base_url.to_string()),
                enabled: None,
                model: Some("deepseek-chat".to_string()),
            },
            false,
        )
        .unwrap();
}

fn set_permissions(
    configs: &AiConfigStore,
    allow_local_reads: bool,
    allow_network_tools: bool,
    allow_modifications: bool,
) {
    let resolver = |_token: &PathGrantToken| -> Result<PathBuf, AppError> {
        Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "unexpected test token",
        ))
    };
    configs
        .set_permissions(
            &SetAiPermissionsRequest {
                added_read_roots: Vec::new(),
                allow_local_reads,
                allow_modifications,
                allow_network_tools,
                dry_run: false,
                removed_read_roots: Vec::new(),
            },
            &resolver,
        )
        .unwrap();
}

fn list_command(session: &str) -> ModelCommand {
    ModelCommand::ListModels(GetAiModelsRequest {
        consent_id: None,
        dry_run: false,
        refresh: true,
        session_id: Some(session.to_string()),
    })
}

fn test_command(session: &str) -> ModelCommand {
    ModelCommand::TestConnection(AiTestRequest {
        consent_id: None,
        dry_run: false,
        session_id: Some(session.to_string()),
    })
}

fn chat_json(content: &str, tool_calls: Option<Value>, usage: Option<Value>) -> String {
    let mut message = serde_json::Map::new();
    message.insert("content".to_string(), Value::String(content.to_string()));
    if let Some(tool_calls) = tool_calls {
        message.insert("tool_calls".to_string(), tool_calls);
    }
    let finish = if message.contains_key("tool_calls") {
        "tool_calls"
    } else {
        "stop"
    };
    let mut object = json!({
        "choices": [{
            "message": Value::Object(message),
            "finish_reason": finish
        }]
    });
    if let Some(usage) = usage {
        object
            .as_object_mut()
            .unwrap()
            .insert("usage".to_string(), usage);
    }
    object.to_string()
}

fn dry_run(command: ModelCommand) -> ModelCommand {
    match command {
        ModelCommand::SendMessage(mut request) => {
            request.dry_run = true;
            ModelCommand::SendMessage(request)
        }
        ModelCommand::Advise(mut request) => {
            request.dry_run = true;
            ModelCommand::Advise(request)
        }
        ModelCommand::Organize(mut request) => {
            request.dry_run = true;
            ModelCommand::Organize(request)
        }
        ModelCommand::Feedback(mut request) => {
            request.dry_run = true;
            ModelCommand::Feedback(request)
        }
        ModelCommand::ListModels(mut request) => {
            request.dry_run = true;
            ModelCommand::ListModels(request)
        }
        ModelCommand::TestConnection(mut request) => {
            request.dry_run = true;
            ModelCommand::TestConnection(request)
        }
        ModelCommand::ProbeModel(mut request) => {
            request.dry_run = true;
            ModelCommand::ProbeModel(request)
        }
        ModelCommand::ModelSpec(mut request) => {
            request.dry_run = true;
            ModelCommand::ModelSpec(request)
        }
    }
}

#[tokio::test]
async fn first_remote_call_requires_consent_and_confirm_executes_once() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    let gate = &fixture.gate;

    assert_eq!(
        gate.prepare_model_command(list_command("s1"), None)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 0);

    set_permissions(&fixture.configs, false, true, false);
    fixture
        .env
        .http
        .push_response(200, r#"{"data":[{"id":"zeta"},{"id":"deepseek-chat"}]}"#);

    let first = gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap();
    assert_eq!(first.status, AiRemoteStatus::ConsentRequired);
    assert!(first.result.is_none());
    let consent = first.consent.unwrap();
    assert_eq!(consent.kind, sms_contracts::AiEgressKind::Model);
    assert_eq!(consent.model_endpoint, "https://api.example.invalid");
    assert_eq!(consent.model_name, "deepseek-chat");
    assert!(!consent.data_categories.is_empty());
    assert_eq!(consent.network_targets, vec!["https://api.example.invalid"]);
    assert_eq!(consent.request_hash.len(), 64);
    assert_eq!(consent.session_id, "s1");
    assert!(consent.confirmed_at.is_none());
    assert_eq!(fixture.env.http.requests().len(), 0);

    let identical = gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap();
    assert_eq!(
        identical.consent.as_ref().unwrap().consent_id,
        consent.consent_id
    );
    let echo = gate
        .prepare_model_command(list_command("s1"), Some(&consent.consent_id))
        .unwrap();
    assert_eq!(echo.status, AiRemoteStatus::ConsentRequired);
    assert_eq!(echo.consent.unwrap().consent_id, consent.consent_id);
    assert_eq!(
        gate.prepare_model_command(list_command("s1"), Some("forged-consent"))
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 0);

    let dry = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert_eq!(dry.status, AiRemoteStatus::ConsentRequired);
    assert!(dry.consent.as_ref().unwrap().confirmed_at.is_none());
    assert_eq!(gate.pending().pending_counts(), (1, 0));
    assert_eq!(fixture.env.http.requests().len(), 0);

    let executed = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(executed.status, AiRemoteStatus::Completed);
    assert!(executed.consent.as_ref().unwrap().confirmed_at.is_some());
    let receipt = executed.egress_receipt.unwrap();
    assert_eq!(receipt.model_endpoint, "https://api.example.invalid");
    assert_eq!(receipt.model_name, "deepseek-chat");
    assert_eq!(receipt.confirmation_states.len(), 1);
    assert_eq!(receipt.confirmation_states[0].tool, "list_ai_models");
    assert_eq!(
        receipt.confirmation_states[0].state,
        sms_contracts::AiConfirmationState::Consumed
    );
    let receipt_text = serde_json::to_string(&receipt).unwrap();
    assert!(!receipt_text.contains("test-secret-token-123456"));
    assert!(!receipt_text.contains("confirmation_id"));
    match executed.result.unwrap() {
        AiRemoteResult::ModelList(list) => {
            assert_eq!(list.models, vec!["deepseek-chat", "zeta"]);
        }
        _ => panic!("expected model list result"),
    }
    assert_eq!(fixture.env.http.requests().len(), 1);
    let request = &fixture.env.http.requests()[0];
    assert_eq!(request.method, http::Method::GET);
    assert_eq!(request.url.path(), "/v1/models");
    assert_eq!(gate.pending().pending_counts(), (0, 0));

    assert_eq!(
        gate.confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: false,
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 1);
    assert!(gate
        .prepare_model_command(list_command("s1"), Some(&consent.consent_id))
        .is_err());

    let expiring = gate
        .prepare_model_command(test_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    fixture.env.clock.advance(ChronoDuration::seconds(601));
    let expired_echo = gate
        .prepare_model_command(test_command("s1"), Some(&expiring.consent_id))
        .unwrap();
    assert_eq!(expired_echo.status, AiRemoteStatus::Expired);
    assert_eq!(gate.pending().pending_counts(), (0, 0));
    assert_eq!(fixture.env.http.requests().len(), 1);

    let expiring = gate
        .prepare_model_command(test_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    fixture.env.clock.advance(ChronoDuration::seconds(601));
    let expired_confirm = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: expiring.consent_id,
            dry_run: true,
        })
        .await
        .unwrap();
    assert_eq!(expired_confirm.status, AiRemoteStatus::Expired);
    assert_eq!(gate.pending().pending_counts(), (0, 0));

    let config_pending = gate
        .prepare_model_command(test_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    save_config(&fixture.configs, "https://api2.example.invalid/v1");
    assert_eq!(
        gate.confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: config_pending.consent_id,
            dry_run: false,
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 1);

    let restart_pending = gate
        .prepare_model_command(test_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let restarted = NetworkGate::new(
        fixture.configs.clone(),
        fixture.prefs.clone(),
        fixture.specs.clone(),
        AiClient::new(fixture.env.http.clone(), fixture.clock.clone()),
        fixture.clock.clone(),
    );
    assert_eq!(
        restarted
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: restart_pending.consent_id,
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 1);

    gate.pending().cancel_all();
    set_permissions(&fixture.configs, false, true, true);
    let caller = CallerContext::new("client-1", "main", "s1");
    let pending_tool = gate
        .propose_tool(
            "fetch_url",
            BTreeMap::from([(
                "url".to_string(),
                Value::String("https://example.invalid/doc".to_string()),
            )]),
            &caller,
            None,
            None,
            None,
        )
        .unwrap();
    let tool_consent = pending_tool.egress_consent.unwrap();
    assert_eq!(
        gate.confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: tool_consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(gate.pending().pending_counts(), (0, 1));
}

#[test]
fn first_remote_call_requires_consent() {
    first_remote_call_requires_consent_and_confirm_executes_once();
}

fn all_model_commands() -> Vec<ModelCommand> {
    vec![
        ModelCommand::SendMessage(SendAiMessageRequest {
            consent_id: None,
            dry_run: false,
            messages: vec![AiChatMessage {
                content: "hi".to_string(),
                images: Vec::new(),
                role: "user".to_string(),
            }],
            session_id: "s1".to_string(),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Advise(AiRunRequest {
            consent_id: None,
            dry_run: false,
            inventory: None,
            kind: AiRunKind::Advise,
            prompt: None,
            session_id: Some("s1".to_string()),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Organize(AiRunRequest {
            consent_id: None,
            dry_run: false,
            inventory: None,
            kind: AiRunKind::Organize,
            prompt: None,
            session_id: Some("s1".to_string()),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Feedback(AiFeedbackRequest {
            allow_tools: false,
            consent_id: None,
            dry_run: false,
            images: Vec::new(),
            inventory: None,
            message: "hi".to_string(),
            session_id: Some("s1".to_string()),
        }),
        ModelCommand::ListModels(GetAiModelsRequest {
            consent_id: None,
            dry_run: false,
            refresh: true,
            session_id: Some("s1".to_string()),
        }),
        ModelCommand::TestConnection(AiTestRequest {
            consent_id: None,
            dry_run: false,
            session_id: Some("s1".to_string()),
        }),
        ModelCommand::ProbeModel(AiModelProbeRequest {
            consent_id: None,
            dry_run: false,
            model: None,
            session_id: Some("s1".to_string()),
        }),
        ModelCommand::ModelSpec(GetAiModelSpecRequest {
            consent_id: None,
            dry_run: false,
            model: None,
            refresh: true,
            session_id: Some("s1".to_string()),
        }),
    ]
}

#[tokio::test]
async fn every_model_command_only_registers_pending_and_never_consumes_or_sends() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);
    for command in all_model_commands() {
        let before = fixture.env.http.requests().len();
        let outcome = fixture
            .gate
            .prepare_model_command(command.clone(), None)
            .unwrap();
        assert_eq!(outcome.status, AiRemoteStatus::ConsentRequired);
        let consent = outcome.consent.unwrap();
        assert!(consent.confirmed_at.is_none());
        let count = fixture.gate.pending().pending_counts().0;
        assert!(count >= 1);

        let echo = fixture
            .gate
            .prepare_model_command(command.clone(), Some(&consent.consent_id))
            .unwrap();
        assert_eq!(echo.status, AiRemoteStatus::ConsentRequired);
        assert_eq!(echo.consent.unwrap().consent_id, consent.consent_id);
        assert_eq!(
            fixture.gate.pending().pending_counts().0,
            count,
            "valid consent_id must only echo, never consume"
        );
        assert_eq!(
            fixture
                .gate
                .prepare_model_command(command.clone(), Some("unknown-consent"))
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
        assert_eq!(fixture.env.http.requests().len(), before);
        fixture.gate.pending().cancel_model(&consent.consent_id);

        let dry = dry_run(command);
        let dry_outcome = fixture.gate.prepare_model_command(dry, None).unwrap();
        assert_eq!(dry_outcome.status, AiRemoteStatus::ConsentRequired);
        assert!(dry_outcome.consent.is_none());
        assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));
        assert_eq!(fixture.env.http.requests().len(), before);
    }
}

#[tokio::test]
async fn embedded_consent_ids_are_honored_without_creating_or_consuming_pending() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);

    let mut unknown = list_command("s1");
    if let ModelCommand::ListModels(request) = &mut unknown {
        request.consent_id = Some("unknown-consent".to_string());
    }
    assert_eq!(
        fixture
            .gate
            .prepare_model_command(unknown, None)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 0);
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));

    let consent = fixture
        .gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let mut echo_command = list_command("s1");
    if let ModelCommand::ListModels(request) = &mut echo_command {
        request.consent_id = Some(consent.consent_id.clone());
    }
    let echo = fixture
        .gate
        .prepare_model_command(echo_command, None)
        .unwrap();
    assert_eq!(echo.status, AiRemoteStatus::ConsentRequired);
    assert_eq!(echo.consent.unwrap().consent_id, consent.consent_id);
    assert_eq!(fixture.env.http.requests().len(), 0);

    let mut conflicting = list_command("s1");
    if let ModelCommand::ListModels(request) = &mut conflicting {
        request.consent_id = Some(consent.consent_id.clone());
    }
    assert_eq!(
        fixture
            .gate
            .prepare_model_command(conflicting, Some("different-consent"))
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    fixture.gate.pending().cancel_model(&consent.consent_id);

    fixture
        .env
        .http
        .push_response(200, r#"{"data":[{"id":"demo"}]}"#);
    let active = fixture
        .gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    fixture
        .gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: active.consent_id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(fixture.env.http.requests().len(), 1);

    let mut consumed = list_command("s1");
    if let ModelCommand::ListModels(request) = &mut consumed {
        request.consent_id = Some(active.consent_id);
    }
    assert_eq!(
        fixture
            .gate
            .prepare_model_command(consumed, None)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 1);
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));
}

#[tokio::test]
async fn confirm_ai_egress_for_rejects_wrong_session_without_consuming() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);
    let consent = fixture
        .gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let request = ConfirmAiEgressRequest {
        consent_id: consent.consent_id.clone(),
        dry_run: false,
    };
    let wrong_session = CallerContext::new("client-1", "main", "s2");
    assert_eq!(
        fixture
            .gate
            .confirm_ai_egress_for(request.clone(), Some(&wrong_session))
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.pending().pending_counts(), (1, 0));
    assert!(fixture.env.http.requests().is_empty());

    fixture.env.http.push_response(200, r#"{"data":[]}"#);
    let right_session = CallerContext::new("client-1", "main", "s1");
    let outcome = fixture
        .gate
        .confirm_ai_egress_for(request, Some(&right_session))
        .await
        .unwrap();
    assert_eq!(outcome.status, AiRemoteStatus::Completed);
    assert_eq!(fixture.env.http.requests().len(), 1);
}

#[tokio::test]
async fn loopback_endpoints_route_through_the_local_model_client() {
    let env = TestEnvironment::new().unwrap();
    let clock: Arc<dyn Clock> = env.clock.clone();
    let configs = Arc::new(AiConfigStore::new(env.paths.clone()));
    let prefs = Arc::new(AiPrefsStore::new(env.paths.clone(), clock.clone()));
    let specs = Arc::new(ModelSpecCatalog::new(env.paths.clone()));
    let local = Arc::new(FakeHttpClient::new());
    let remote = env.http.clone();
    let gate = NetworkGate::new(
        configs.clone(),
        prefs,
        specs,
        AiClient::new(remote.clone(), clock.clone()),
        clock.clone(),
    )
    .with_local_client(AiClient::local(local.clone(), clock));

    save_config(&configs, "http://127.0.0.1:11434/v1");
    set_permissions(&configs, false, true, false);
    local.push_response(200, r#"{"data":[{"id":"local-model"}]}"#);
    let consent = gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let outcome = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(outcome.status, AiRemoteStatus::Completed);
    assert_eq!(local.requests().len(), 1);
    assert_eq!(remote.requests().len(), 0);

    save_config(&configs, "https://api.example.invalid/v1");
    remote.push_response(200, r#"{"data":[{"id":"remote-model"}]}"#);
    let consent = gate
        .prepare_model_command(list_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let outcome = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(outcome.status, AiRemoteStatus::Completed);
    assert_eq!(local.requests().len(), 1);
    assert_eq!(remote.requests().len(), 1);
}

struct OfficeInventorySource;

#[async_trait]
impl AdvisorContextSource for OfficeInventorySource {
    async fn collect_inventory(&self) -> Result<AdvisorInventory, AppError> {
        Ok(AdvisorInventory {
            clients: Vec::new(),
            dsh_profiles: Vec::new(),
            endpoints: Vec::new(),
            generated_at: chrono::Utc::now(),
            skills: vec![AdvisorSkillSummary {
                description: "office documents".to_string(),
                enabled_clients: 1,
                name: "office-docs".to_string(),
                total_clients: 1,
            }],
        })
    }
}

#[tokio::test]
async fn offline_rule_advice_uses_inventory_context_source() {
    let fixture = fixture();
    let gate = fixture
        .gate
        .with_context_source(Arc::new(OfficeInventorySource));
    let outcome = gate
        .prepare_model_command_with_context(
            ModelCommand::Advise(AiRunRequest {
                consent_id: None,
                dry_run: false,
                inventory: None,
                kind: AiRunKind::Advise,
                prompt: None,
                session_id: Some("s1".to_string()),
                turn_extras: BTreeMap::new(),
            }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.status, AiRemoteStatus::Completed);
    assert!(outcome.consent.is_none());
    match outcome.result.unwrap() {
        AiRemoteResult::Advise(result) => {
            assert_eq!(result.inventory.skills.len(), 1);
            assert!(!result
                .recommendations
                .iter()
                .any(|recommendation| recommendation.domain == "office"));
        }
        _ => panic!("expected offline advice"),
    }
    assert!(fixture.env.http.requests().is_empty());
}

#[test]
fn invalid_send_message_role_fails_before_pending_registration() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);
    let error = fixture
        .gate
        .prepare_model_command(
            ModelCommand::SendMessage(SendAiMessageRequest {
                consent_id: None,
                dry_run: false,
                messages: vec![AiChatMessage {
                    content: "hello".to_string(),
                    images: Vec::new(),
                    role: "unexpected-role".to_string(),
                }],
                session_id: "s1".to_string(),
                turn_extras: BTreeMap::new(),
            }),
            None,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));
    assert!(fixture.env.http.requests().is_empty());
}

#[tokio::test]
async fn test_probe_and_model_spec_paths_share_the_gate() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);
    let gate = fixture
        .gate
        .with_probe_options(ProbeOptions::with_steps(vec![100, 200]));

    fixture.env.http.push_response(
        200,
        chat_json(
            "OK",
            None,
            Some(json!({"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2})),
        ),
    );
    let test_consent = gate
        .prepare_model_command(test_command("s1"), None)
        .unwrap()
        .consent
        .unwrap();
    let test_outcome = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: test_consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(test_outcome.status, AiRemoteStatus::Completed);
    assert!(test_outcome.egress_receipt.is_some());
    match test_outcome.result.unwrap() {
        AiRemoteResult::ConnectionTest(result) => assert!(result.ok),
        _ => panic!("expected connection test result"),
    }

    for tokens in [100, 200] {
        fixture.env.http.push_response(
            200,
            chat_json(
                "ok",
                None,
                Some(json!({"prompt_tokens": tokens, "completion_tokens": 1, "total_tokens": tokens + 1})),
            ),
        );
    }
    let probe_consent = gate
        .prepare_model_command(
            ModelCommand::ProbeModel(AiModelProbeRequest {
                consent_id: None,
                dry_run: false,
                model: Some("custom-model".to_string()),
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap()
        .consent
        .unwrap();
    let probe_outcome = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: probe_consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(probe_outcome.status, AiRemoteStatus::Completed);
    match probe_outcome.result.unwrap() {
        AiRemoteResult::ModelProbe(result) => {
            assert!(result.ok);
            assert_eq!(result.spec.unwrap().context_window, 200);
        }
        _ => panic!("expected model probe result"),
    }
    assert!(fixture.specs.cache_path().exists());

    let before_requests = fixture.env.http.requests().len();
    let local = gate
        .prepare_model_command(
            ModelCommand::ModelSpec(GetAiModelSpecRequest {
                consent_id: None,
                dry_run: false,
                model: Some("custom-model".to_string()),
                refresh: false,
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap();
    assert_eq!(local.status, AiRemoteStatus::Completed);
    assert!(local.consent.is_none());
    match local.result.unwrap() {
        AiRemoteResult::ModelSpec(spec) => assert_eq!(spec.context_window, 200),
        _ => panic!("expected local model spec"),
    }
    assert_eq!(fixture.env.http.requests().len(), before_requests);

    for tokens in [100, 200] {
        fixture.env.http.push_response(
            200,
            chat_json(
                "ok",
                None,
                Some(json!({"prompt_tokens": tokens, "completion_tokens": 1, "total_tokens": tokens + 1})),
            ),
        );
    }
    let refresh_consent = gate
        .prepare_model_command(
            ModelCommand::ModelSpec(GetAiModelSpecRequest {
                consent_id: None,
                dry_run: false,
                model: Some("custom-model".to_string()),
                refresh: true,
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap()
        .consent
        .unwrap();
    let refreshed = gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: refresh_consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(refreshed.status, AiRemoteStatus::Completed);
    match refreshed.result.unwrap() {
        AiRemoteResult::ModelSpec(spec) => assert_eq!(spec.context_window, 200),
        _ => panic!("expected refreshed spec"),
    }

    set_permissions(&fixture.configs, false, false, false);
    let before_offline = fixture.env.http.requests().len();
    let local_offline = gate
        .prepare_model_command(
            ModelCommand::ModelSpec(GetAiModelSpecRequest {
                consent_id: None,
                dry_run: false,
                model: Some("deepseek-chat".to_string()),
                refresh: false,
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap();
    assert_eq!(local_offline.status, AiRemoteStatus::Completed);
    assert_eq!(fixture.env.http.requests().len(), before_offline);
}

#[tokio::test]
async fn send_message_and_feedback_pending_tools_obey_all_confirmation_rules() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, true);

    fixture.env.http.push_response(
        200,
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n\
         data: [DONE]\n\n",
    );
    let send_consent = fixture
        .gate
        .prepare_model_command(
            ModelCommand::SendMessage(SendAiMessageRequest {
                consent_id: None,
                dry_run: false,
                messages: vec![AiChatMessage {
                    content: "hi".to_string(),
                    images: Vec::new(),
                    role: "user".to_string(),
                }],
                session_id: "s1".to_string(),
                turn_extras: BTreeMap::new(),
            }),
            None,
        )
        .unwrap()
        .consent
        .unwrap();
    let sent = fixture
        .gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: send_consent.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(sent.status, AiRemoteStatus::Running);
    assert!(sent.job_id.is_some());
    match sent.result.unwrap() {
        AiRemoteResult::MessageAccepted(accepted) => assert_eq!(accepted.session_id, "s1"),
        _ => panic!("expected accepted message"),
    }
    let chunk = fixture.gate.read_stream(0).unwrap();
    assert!(chunk.done);
    assert!(chunk.text.contains("\"k\":\"content\""));
    assert!(chunk.text.contains("\"k\":\"done\""));

    fixture.env.http.push_response(
        200,
        chat_json(
            "",
            Some(json!([{
                "id": "c1",
                "type": "function",
                "function": {
                    "name": "remove_skills",
                    "arguments": "{\"names\":[\"demo\"]}"
                }
            }])),
            None,
        ),
    );
    let feedback_consent = fixture
        .gate
        .prepare_model_command(
            ModelCommand::Feedback(AiFeedbackRequest {
                allow_tools: true,
                consent_id: None,
                dry_run: false,
                images: Vec::new(),
                inventory: None,
                message: "delete demo".to_string(),
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap()
        .consent
        .unwrap();
    let caller = CallerContext::new("client-1", "main", "s1");
    let feedback_outcome = fixture
        .gate
        .confirm_ai_egress_for(
            ConfirmAiEgressRequest {
                consent_id: feedback_consent.consent_id,
                dry_run: false,
            },
            Some(&caller),
        )
        .await
        .unwrap();
    assert_eq!(feedback_outcome.status, AiRemoteStatus::Completed);
    let receipt = feedback_outcome.egress_receipt.clone().unwrap();
    assert!(receipt
        .tools_proposed
        .contains(&"remove_skills".to_string()));
    assert!(receipt.confirmation_states.iter().any(|summary| {
        summary.tool == "remove_skills"
            && summary.state == sms_contracts::AiConfirmationState::Pending
    }));
    let feedback = match feedback_outcome.result.unwrap() {
        AiRemoteResult::Feedback(feedback) => feedback,
        _ => panic!("expected feedback"),
    };
    let pending = feedback.pending.unwrap();
    assert_eq!(pending.tool, "remove_skills");
    assert!(pending.confirmation.requires_high_risk_ack);
    assert!(pending.egress_consent.is_none());
    assert_eq!(feedback.tool_runs.len(), 1);
    assert!(!feedback.tool_runs[0].confirmed);

    let persisted = fixture.prefs.load().unwrap();
    let persisted_text = serde_json::to_string(&persisted).unwrap();
    assert!(!persisted_text.contains(&pending.confirmation.confirmation_id));
    assert!(persisted
        .history
        .iter()
        .filter_map(|turn| turn.pending.as_ref())
        .all(|history| !history.confirmable));

    let wrong_caller = CallerContext::new("client-2", "main", "s1");
    let confirm_request = ConfirmAiToolRequest {
        confirmation_id: pending.confirmation.confirmation_id.clone(),
        consent_id: None,
        dry_run: true,
    };
    assert_eq!(
        fixture
            .gate
            .confirm_tool(&confirm_request, &wrong_caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);
    let dry = fixture
        .gate
        .confirm_tool(&confirm_request, &caller)
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);
    let real = ConfirmAiToolRequest {
        dry_run: false,
        ..confirm_request.clone()
    };
    let confirmed = fixture.gate.confirm_tool(&real, &caller).unwrap();
    assert!(!confirmed.dry_run);
    assert_eq!(confirmed.tool, "remove_skills");
    assert_eq!(fixture.gate.confirmations().pending_count(), 0);
    assert_eq!(
        fixture.gate.confirm_tool(&real, &caller).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );

    fixture.env.http.push_response(
        200,
        chat_json(
            "",
            Some(json!([{
                "id": "c2",
                "type": "function",
                "function": {
                    "name": "fetch_url",
                    "arguments": "{\"url\":\"https://example.invalid/doc?token=query-secret\"}"
                }
            }])),
            None,
        ),
    );
    let network_consent = fixture
        .gate
        .prepare_model_command(
            ModelCommand::Feedback(AiFeedbackRequest {
                allow_tools: true,
                consent_id: None,
                dry_run: false,
                images: Vec::new(),
                inventory: None,
                message: "fetch".to_string(),
                session_id: Some("s1".to_string()),
            }),
            None,
        )
        .unwrap()
        .consent
        .unwrap();
    let network_outcome = fixture
        .gate
        .confirm_ai_egress_for(
            ConfirmAiEgressRequest {
                consent_id: network_consent.consent_id,
                dry_run: false,
            },
            Some(&caller),
        )
        .await
        .unwrap();
    let network_feedback = match network_outcome.result.as_ref().unwrap() {
        AiRemoteResult::Feedback(feedback) => feedback,
        _ => panic!("expected feedback"),
    };
    let network_pending = network_feedback.pending.as_ref().unwrap();
    assert_eq!(network_pending.tool, "fetch_url");
    let egress = network_pending.egress_consent.as_ref().unwrap();
    assert_eq!(egress.kind, sms_contracts::AiEgressKind::Tool);
    assert_eq!(
        egress.network_targets,
        vec!["https://example.invalid/doc".to_string()]
    );
    assert!(!network_pending.confirmation.requires_high_risk_ack);
    let receipt_text = serde_json::to_string(&network_outcome.egress_receipt.unwrap()).unwrap();
    assert!(!receipt_text.contains("query-secret"));
    assert!(!receipt_text.contains("confirmation_id"));

    assert_eq!(
        fixture
            .gate
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: egress.consent_id.clone(),
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.pending().pending_counts().1, 1);
    let network_confirm = ConfirmAiToolRequest {
        confirmation_id: network_pending.confirmation.confirmation_id.clone(),
        consent_id: Some(egress.consent_id.clone()),
        dry_run: true,
    };
    let dry_network = fixture
        .gate
        .confirm_tool(&network_confirm, &caller)
        .unwrap();
    assert!(dry_network.dry_run);
    assert_eq!(fixture.gate.pending().pending_counts().1, 1);
    let real_network = ConfirmAiToolRequest {
        dry_run: false,
        ..network_confirm
    };
    let confirmed_network = fixture.gate.confirm_tool(&real_network, &caller).unwrap();
    assert!(confirmed_network
        .egress_consent
        .unwrap()
        .confirmed_at
        .is_some());
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));
}

#[test]
fn tool_proposals_bind_and_revalidate_preview_versions() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, true);
    let caller = CallerContext::new("client-1", "main", "s1");
    let pending = fixture
        .gate
        .propose_tool_with_options(
            "remove_skills",
            BTreeMap::from([("names".to_string(), json!(["demo"]))]),
            &caller,
            ToolProposalOptions {
                conversation_id: Some("conv-1".to_string()),
                network_targets: None,
                preview: Some(json!({"would_delete": ["demo"]})),
                preview_version: Some("preview-v1".to_string()),
                summary: Some("delete demo".to_string()),
            },
        )
        .unwrap();
    let dry_request = ConfirmAiToolRequest {
        confirmation_id: pending.confirmation.confirmation_id.clone(),
        consent_id: None,
        dry_run: true,
    };
    assert_eq!(
        fixture
            .gate
            .confirm_tool_with_preview_version(&dry_request, &caller, "preview-v2")
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);
    assert!(
        fixture
            .gate
            .confirm_tool_with_preview_version(&dry_request, &caller, "preview-v1")
            .unwrap()
            .dry_run
    );
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);
    let real_request = ConfirmAiToolRequest {
        dry_run: false,
        ..dry_request
    };
    let confirmed = fixture
        .gate
        .confirm_tool_with_preview_version(&real_request, &caller, "preview-v1")
        .unwrap();
    assert!(!confirmed.dry_run);
    assert_eq!(fixture.gate.confirmations().pending_count(), 0);
}

#[derive(Default)]
struct RecordingHost {
    requests: Mutex<Vec<AiToolRequest>>,
}

#[async_trait]
impl AiToolHost for RecordingHost {
    async fn execute(&self, req: AiToolRequest) -> Result<AiToolResult, AppError> {
        self.requests.lock().unwrap().push(req.clone());
        Ok(AiToolResult {
            error: None,
            ok: true,
            output: json!({"count": 1, "skills": ["pdf-tool"]}),
            receipt: None,
        })
    }
}

#[tokio::test]
async fn feedback_executes_read_only_tools_loops_and_persists_preferences() {
    let fixture = fixture();
    save_config(&fixture.configs, "https://api.example.invalid/v1");
    set_permissions(&fixture.configs, false, true, false);
    let host = Arc::new(RecordingHost::default());
    let gate = fixture.gate.with_tool_host(host.clone());

    fixture.env.http.push_response(
        200,
        chat_json(
            "",
            Some(json!([{
                "id": "c1",
                "type": "function",
                "function": {
                    "name": "list_skills",
                    "arguments": "{\"keyword\":\"pdf\"}"
                }
            }])),
            None,
        ),
    );
    fixture.env.http.push_response(
        200,
        chat_json(
            r#"{"reply":"found","exclude":["pptx"],"include":["xlsx"],"action":"none","action_arg":"","notes":"local"}"#,
            None,
            Some(json!({"prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8})),
        ),
    );
    let feedback_command = ModelCommand::Feedback(AiFeedbackRequest {
        allow_tools: true,
        consent_id: None,
        dry_run: false,
        images: Vec::new(),
        inventory: None,
        message: "find a pdf skill".to_string(),
        session_id: Some("s1".to_string()),
    });
    let dry = gate
        .prepare_model_command(dry_run(feedback_command.clone()), None)
        .unwrap();
    assert!(dry.consent.is_none());
    assert_eq!(fixture.env.http.requests().len(), 0);

    let consent = gate
        .prepare_model_command(feedback_command, None)
        .unwrap()
        .consent
        .unwrap();
    let caller = CallerContext::new("client-1", "main", "s1");
    let outcome = gate
        .confirm_ai_egress_for(
            ConfirmAiEgressRequest {
                consent_id: consent.consent_id,
                dry_run: false,
            },
            Some(&caller),
        )
        .await
        .unwrap();
    assert_eq!(outcome.status, AiRemoteStatus::Completed);
    assert_eq!(fixture.env.http.requests().len(), 2);
    assert_eq!(host.requests.lock().unwrap().len(), 1);
    let receipt = outcome.egress_receipt.clone().unwrap();
    assert!(receipt.tools_proposed.contains(&"list_skills".to_string()));
    assert!(receipt.tools_executed.contains(&"list_skills".to_string()));
    let feedback = match outcome.result.unwrap() {
        AiRemoteResult::Feedback(feedback) => feedback,
        _ => panic!("expected feedback"),
    };
    assert_eq!(feedback.reply, "found");
    assert!(feedback.pending.is_none());
    assert_eq!(feedback.tool_runs.len(), 1);
    assert!(feedback.tool_runs[0].confirmed);
    assert!(feedback.tool_runs[0].result.as_ref().unwrap().ok);
    assert!(feedback.prefs.exclude.contains(&"pptx".to_string()));
    assert_eq!(feedback.prefs.include, vec!["xlsx"]);
    let loaded = gate.prefs().load().unwrap();
    assert_eq!(loaded.history.len(), 2);
    assert!(loaded.history.iter().all(|turn| turn.pending.is_none()));
}
