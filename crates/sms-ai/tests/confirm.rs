use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use serde_json::json;
use sms_ai::{
    hash_canonical_arguments, pending_history_from_tool, AiConfig, AiPrefsStore, CallerContext,
    ConfirmationIssue, ConfirmationStore, EgressConfirmState, EgressEchoState, EgressPendingStore,
    ModelCommand,
};
use sms_contracts::{
    AiChatTurn, AiEgressKind, AiPendingTool, AiPermissionPolicy, AiPrefs, ErrorCode,
    GetAiModelsRequest, ToolConfirmationReceipt,
};
use sms_foundation::{Clock, FakeClock, SecretValue, TestEnvironment};

fn args_with_names(names: &[&str]) -> BTreeMap<String, serde_json::Value> {
    BTreeMap::from([(
        "names".to_string(),
        json!(names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()),
    )])
}

fn issue_remove(store: &ConfirmationStore, caller: &CallerContext) -> ToolConfirmationReceipt {
    store
        .issue(ConfirmationIssue {
            tool: "remove_skills".to_string(),
            arguments: args_with_names(&["demo"]),
            caller: caller.clone(),
            conversation_id: Some("conv-1".to_string()),
            preview_version: Some("preview-v1".to_string()),
            egress_consent_id: None,
            requires_high_risk_ack: true,
            summary: Some("delete demo".to_string()),
            preview: Some(json!({"would_delete": ["demo"]})),
            ttl: None,
        })
        .unwrap()
}

#[test]
fn tool_confirmation_is_bound_single_use_and_cleared_on_restart() {
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ));
    let store = ConfirmationStore::new(clock.clone());
    let caller = CallerContext::new("client-a", "main", "session-1");
    let receipt = issue_remove(&store, &caller);
    assert!(receipt.requires_high_risk_ack);
    assert_eq!(receipt.summary.as_deref(), Some("delete demo"));
    assert!(receipt.confirmation_id.len() > 24);

    let wrong_client = CallerContext::new("client-b", "main", "session-1");
    let wrong_window = CallerContext::new("client-a", "other-window", "session-1");
    let wrong_session = CallerContext::new("client-a", "main", "session-2");
    assert_eq!(
        store
            .preview(&receipt.confirmation_id, &wrong_client)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        store
            .preview(&receipt.confirmation_id, &wrong_window)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        store
            .preview(&receipt.confirmation_id, &wrong_session)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let preview = store.preview(&receipt.confirmation_id, &caller).unwrap();
    assert_eq!(preview.preview_version, "preview-v1");
    assert_eq!(preview.arguments, args_with_names(&["demo"]));
    assert_eq!(
        store
            .validate_preview_version(&receipt.confirmation_id, &caller, "other-preview")
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        store
            .validate_arguments(
                &receipt.confirmation_id,
                &caller,
                "remove_skills",
                &args_with_names(&["other"])
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    store
        .validate_arguments(
            &receipt.confirmation_id,
            &caller,
            "remove_skills",
            &args_with_names(&["demo"]),
        )
        .unwrap();
    assert_eq!(
        store
            .consume("forged-token", &caller, None)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        store
            .consume(
                &receipt.confirmation_id,
                &caller,
                Some("unexpected-consent")
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let consumed = store
        .consume(&receipt.confirmation_id, &caller, None)
        .unwrap();
    assert_eq!(consumed.tool, "remove_skills");
    assert_eq!(consumed.arguments, args_with_names(&["demo"]));
    assert_eq!(consumed.preview_version, "preview-v1");
    assert_eq!(
        store
            .consume(&receipt.confirmation_id, &caller, None)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let cancelled = issue_remove(&store, &caller);
    assert!(!store.cancel(&cancelled.confirmation_id, &wrong_client));
    assert!(store.preview(&cancelled.confirmation_id, &caller).is_ok());
    assert!(store.cancel(&cancelled.confirmation_id, &caller));
    assert_eq!(
        store
            .preview(&cancelled.confirmation_id, &caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let expiring = issue_remove(&store, &caller);
    clock.advance(ChronoDuration::seconds(601));
    assert!(store
        .preview(&expiring.confirmation_id, &caller)
        .unwrap_err()
        .message
        .contains("expired"));

    let active = issue_remove(&store, &caller);
    let restarted = ConfirmationStore::new(clock.clone());
    assert_eq!(
        restarted
            .preview(&active.confirmation_id, &caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    let audit = store.audit_digest();
    assert!(audit
        .iter()
        .all(|entry| entry.confirmation_id_sha256.len() == 64));
}

#[test]
fn rejects_forged_replayed_cross_session_and_restart() {
    tool_confirmation_is_bound_single_use_and_cleared_on_restart();
}

fn sample_config(base_url: &str, model: &str) -> AiConfig {
    AiConfig {
        enabled: true,
        base_url: base_url.to_string(),
        api_key: SecretValue::from_utf8("dummy-token"),
        model: model.to_string(),
        max_tokens: 8_192,
        temperature: 0.3,
        context_window: None,
        max_output_tokens: None,
        permissions: AiPermissionPolicy {
            allow_local_reads: true,
            allow_modifications: true,
            allow_network_tools: true,
            allowed_read_roots: Vec::new(),
        },
    }
}

#[test]
fn model_and_tool_egress_pending_are_single_use_and_bound() {
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ));
    let store = EgressPendingStore::new(clock.clone());
    let config = sample_config("https://api.example.invalid/v1", "deepseek-chat");
    let command = ModelCommand::ListModels(GetAiModelsRequest {
        consent_id: None,
        dry_run: false,
        refresh: true,
        session_id: Some("session-1".to_string()),
    });
    let consent = store
        .register_model(
            command.clone(),
            &config,
            "session-1",
            ChronoDuration::seconds(600),
        )
        .unwrap();
    assert_eq!(consent.kind, sms_contracts::AiEgressKind::Model);
    assert_eq!(consent.model_endpoint, "https://api.example.invalid");
    assert!(consent.confirmed_at.is_none());
    assert_eq!(consent.request_hash.len(), 64);
    let audits = store.audit_digest();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].kind, AiEgressKind::Model);
    assert_eq!(audits[0].target, "list_ai_models");
    assert_eq!(audits[0].consent_id_sha256.len(), 64);
    assert_eq!(audits[0].session_id_sha256.len(), 64);
    assert!(!serde_json::to_string(&audits)
        .unwrap()
        .contains(&consent.consent_id));

    let same = store
        .register_model(command, &config, "session-1", ChronoDuration::seconds(600))
        .unwrap();
    assert_eq!(same.consent_id, consent.consent_id);
    match store
        .echo_model(&consent.consent_id, "session-1", &consent.request_hash)
        .unwrap()
    {
        EgressEchoState::Pending(echo) => assert_eq!(echo.consent_id, consent.consent_id),
        EgressEchoState::Expired(_) => panic!("consent must still be pending"),
    }
    assert_eq!(
        store
            .echo_model(&consent.consent_id, "session-2", &consent.request_hash)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    match store
        .confirm_model(&consent.consent_id, &config, true)
        .unwrap()
    {
        EgressConfirmState::DryRun(checked) => {
            assert_eq!(checked.consent_id, consent.consent_id);
            assert!(checked.confirmed_at.is_none());
        }
        _ => panic!("dry-run must not consume"),
    }
    assert_eq!(store.pending_counts().0, 1);
    match store
        .confirm_model(&consent.consent_id, &config, false)
        .unwrap()
    {
        EgressConfirmState::Consumed(consumed) => {
            assert!(consumed.consent().confirmed_at.is_some());
            assert_eq!(consumed.command().command_name(), "list_ai_models");
        }
        _ => panic!("real confirmation must consume"),
    }
    assert!(store
        .confirm_model(&consent.consent_id, &config, false)
        .is_err());

    let expiring = store
        .register_model(
            ModelCommand::ListModels(GetAiModelsRequest {
                consent_id: None,
                dry_run: false,
                refresh: true,
                session_id: Some("session-1".to_string()),
            }),
            &config,
            "session-1",
            ChronoDuration::seconds(600),
        )
        .unwrap();
    clock.advance(ChronoDuration::seconds(601));
    assert!(matches!(
        store
            .echo_model(&expiring.consent_id, "session-1", &expiring.request_hash)
            .unwrap(),
        EgressEchoState::Expired(_)
    ));
    assert_eq!(store.pending_counts().0, 0);

    let changed = sample_config("https://api2.example.invalid/v1", "deepseek-chat");
    let config_pending = store
        .register_model(
            ModelCommand::TestConnection(sms_contracts::AiTestRequest {
                consent_id: None,
                dry_run: false,
                session_id: Some("session-1".to_string()),
            }),
            &config,
            "session-1",
            ChronoDuration::seconds(600),
        )
        .unwrap();
    assert_eq!(
        store
            .confirm_model(&config_pending.consent_id, &changed, false)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(store.pending_counts().0, 0);

    let mut changed_context = config.clone();
    changed_context.context_window = Some(64_000);
    let context_pending = store
        .register_model(
            ModelCommand::TestConnection(sms_contracts::AiTestRequest {
                consent_id: None,
                dry_run: false,
                session_id: Some("session-1".to_string()),
            }),
            &config,
            "session-1",
            ChronoDuration::seconds(600),
        )
        .unwrap();
    assert_eq!(
        store
            .confirm_model(&context_pending.consent_id, &changed_context, false)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(store.pending_counts().0, 0);

    let args_hash = hash_canonical_arguments(&args_with_names(&["demo"]));
    let tool_consent = store
        .register_tool_consent(
            "fetch_url",
            &args_hash,
            vec!["https://example.invalid/doc?token=param-secret".to_string()],
            "session-1",
            ChronoDuration::seconds(600),
        )
        .unwrap();
    assert_eq!(tool_consent.kind, sms_contracts::AiEgressKind::Tool);
    assert_eq!(
        tool_consent.network_targets,
        vec!["https://example.invalid/doc".to_string()]
    );
    assert!(store.audit_digest().iter().any(|audit| {
        audit.kind == AiEgressKind::Tool
            && audit.target == "fetch_url"
            && audit.state == sms_contracts::AiConfirmationState::Pending
    }));
    assert_eq!(
        store
            .validate_tool_consent(
                &tool_consent.consent_id,
                "fetch_url",
                &args_hash,
                "other-session"
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    let dry = store
        .consume_tool_consent(
            &tool_consent.consent_id,
            "fetch_url",
            &args_hash,
            "session-1",
            true,
        )
        .unwrap();
    assert!(dry.confirmed_at.is_none());
    assert_eq!(store.pending_counts().1, 1);
    let consumed = store
        .consume_tool_consent(
            &tool_consent.consent_id,
            "fetch_url",
            &args_hash,
            "session-1",
            false,
        )
        .unwrap();
    assert!(consumed.confirmed_at.is_some());
    assert_eq!(store.pending_counts().1, 0);
    assert!(store
        .consume_tool_consent(
            &tool_consent.consent_id,
            "fetch_url",
            &args_hash,
            "session-1",
            false
        )
        .is_err());
}

#[test]
fn persisted_pending_history_is_never_confirmable_or_executable() {
    let env = TestEnvironment::new().unwrap();
    let clock: Arc<dyn Clock> = env.clock.clone();
    let prefs_store = AiPrefsStore::new(env.paths.clone(), clock.clone());
    let pending_tool = AiPendingTool {
        args: args_with_names(&["demo"]),
        confirmation: ToolConfirmationReceipt {
            confirmation_id: "cfr_executable".to_string(),
            expires_at: env.clock.now(),
            requires_high_risk_ack: true,
            summary: Some("delete demo".to_string()),
        },
        egress_consent: None,
        preview: Some(json!({"would_delete": ["demo"]})),
        tool: "remove_skills".to_string(),
    };
    let history = pending_history_from_tool(&pending_tool);
    assert!(!history.confirmable);
    let serialized = serde_json::to_string(&history).unwrap();
    assert!(!serialized.contains("confirmation_id"));
    assert!(!serialized.contains("cfr_executable"));

    let mut turn = AiChatTurn {
        advice: None,
        at: None,
        error: None,
        has_images: None,
        images: Vec::new(),
        organize: None,
        pending: Some(history),
        reasoning: None,
        role: "assistant".to_string(),
        text: "proposed".to_string(),
        tokens: None,
        tools: None,
    };
    turn.pending.as_mut().unwrap().confirmable = true;
    let prefs = AiPrefs {
        exclude: Vec::new(),
        history: vec![turn],
        include: Vec::new(),
        notes: String::new(),
        updated_at: None,
    };
    let path = prefs_store.prefs_path();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, serde_json::to_vec(&prefs).unwrap()).unwrap();
    let loaded = prefs_store.load().unwrap();
    let pending = loaded.history[0].pending.as_ref().unwrap();
    assert!(!pending.confirmable);
    assert!(!serde_json::to_string(&loaded)
        .unwrap()
        .contains("cfr_executable"));

    prefs_store.save(loaded, false).unwrap();
    let reloaded = prefs_store.load().unwrap();
    assert!(!reloaded.history[0].pending.as_ref().unwrap().confirmable);

    let receipt = prefs_store
        .attach_extra(
            "pending",
            json!({
                "tool": "remove_skills",
                "args": {"names": ["demo"]},
                "summary": "delete demo",
                "confirmable": true,
                "confirmation_id": "cfr_from_extra"
            }),
            false,
        )
        .unwrap();
    assert_eq!(receipt.status, sms_contracts::ReceiptStatus::Succeeded);
    let after = prefs_store.load().unwrap();
    assert!(!after.history[0].pending.as_ref().unwrap().confirmable);
    assert!(!serde_json::to_string(&after)
        .unwrap()
        .contains("cfr_from_extra"));

    // Confirm that a fresh process cannot resurrect a persisted pending item.
    let restarted = ConfirmationStore::new(clock);
    let caller = CallerContext::new("client-a", "main", "session-1");
    assert_eq!(
        restarted
            .preview("cfr_executable", &caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
}
