use std::path::{Path, PathBuf};

use chrono::{TimeZone, Utc};
use serde_json::json;
use sms_contracts::*;

#[test]
fn schema_type_inventory_matches_contract_crate() {
    let schema_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/tauri_commands.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&schema_path).unwrap()).unwrap();
    let mut expected: Vec<String> = schema["types"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    expected.sort();

    let actual = contract_type_names();
    assert_eq!(expected.len(), 343);
    assert_eq!(actual.len(), expected.len());
    assert_eq!(
        actual,
        expected.iter().map(String::as_str).collect::<Vec<_>>()
    );
    assert!(actual.windows(2).all(|pair| pair[0] < pair[1]));
    assert_all_contract_types_exist();
}

#[test]
fn error_and_exit_code_contract() {
    let error = AppError::new(ErrorCode::StalePreview, "stale preview").with_detail("state moved");
    assert_eq!(
        serde_json::to_value(&error).unwrap(),
        json!({
            "code": "stale_preview",
            "message": "stale preview",
            "details": ["state moved"],
        })
    );
    assert_eq!(ErrorCode::BlockedPolicy.as_str(), "blocked_policy");
    assert_eq!(ExitCode::Success.as_i32(), 0);
    assert_eq!(ExitCode::FindingsOrPartial.as_i32(), 1);
    assert_eq!(ExitCode::ExecutionError.as_i32(), 2);
    assert_eq!(i32::from(ExitCode::ExecutionError), 2);
}

#[test]
fn path_capabilities_and_external_tagged_sources() {
    let token = PathGrantToken::from_registry_value("tok-1".to_string());
    assert_eq!(serde_json::to_value(&token).unwrap(), json!("tok-1"));
    assert_eq!(token.as_str(), "tok-1");

    let backend_path = PathBuf::from("/tmp/skill-mcp-studio-example");
    let policy_path = PolicyPath::from_backend_path(backend_path.clone());
    assert_eq!(
        policy_path.as_path(),
        Path::new("/tmp/skill-mcp-studio-example")
    );
    assert_eq!(policy_path.as_str(), Some("/tmp/skill-mcp-studio-example"));

    assert_eq!(
        serde_json::to_value(ToolPathValue::Path(token.clone())).unwrap(),
        json!({"path": "tok-1"})
    );
    assert_eq!(
        serde_json::to_value(ToolPathValue::Command("git".to_string())).unwrap(),
        json!({"command": "git"})
    );
    assert_eq!(
        serde_json::to_value(RulesSource::Content("rules".to_string())).unwrap(),
        json!({"content": "rules"})
    );
    assert_eq!(
        serde_json::to_value(RulesSource::File(token.clone())).unwrap(),
        json!({"file": "tok-1"})
    );
    assert_eq!(
        serde_json::to_value(ExportConfigTarget::ICloud).unwrap(),
        json!("icloud")
    );
    assert_eq!(
        serde_json::to_value(ExportConfigTarget::Path(token.clone())).unwrap(),
        json!({"path": "tok-1"})
    );
    assert_eq!(
        serde_json::to_value(ImportConfigSource::ICloud).unwrap(),
        json!("icloud")
    );
}

#[test]
fn strict_request_dtos_reject_removed_or_unknown_fields() {
    let preview = PreviewRequest {
        filter: CleanupFilter::Days14,
        now: Utc.with_ymd_and_hms(2026, 12, 22, 0, 0, 0).unwrap(),
    };
    let preview_value = serde_json::to_value(&preview).unwrap();
    assert_eq!(preview_value.as_object().unwrap().len(), 2);
    assert_eq!(preview_value["filter"], "14");
    assert!(preview_value.get("snoozed").is_none());
    assert!(serde_json::from_str::<PreviewRequest>(
        r#"{"filter":"14","now":"2026-12-22T00:00:00Z","snoozed":true}"#
    )
    .is_err());

    let feedback = json!({
        "message": "hello",
        "inventory": null,
        "images": [],
        "allow_tools": false,
        "consent_id": null,
        "session_id": null,
        "dry_run": false,
    });
    assert!(serde_json::from_value::<AiFeedbackRequest>(feedback.clone()).is_ok());
    let mut with_confirmation = feedback.clone();
    with_confirmation["confirmation_id"] = json!("forged");
    assert!(serde_json::from_value::<AiFeedbackRequest>(with_confirmation).is_err());

    let mut run_request = json!({
        "kind": "advise",
        "prompt": null,
        "inventory": null,
        "turn_extras": {},
        "consent_id": null,
        "session_id": null,
        "dry_run": false,
    });
    assert!(serde_json::from_value::<AiRunRequest>(run_request.clone()).is_ok());
    run_request["confirmation_id"] = json!("forged");
    assert!(serde_json::from_value::<AiRunRequest>(run_request).is_err());

    let confirm = json!({"consent_id": "c-1", "dry_run": true});
    let parsed: ConfirmAiEgressRequest = serde_json::from_value(confirm).unwrap();
    assert!(parsed.dry_run);
    assert!(
        serde_json::from_value::<ConfirmAiEgressRequest>(json!({"consent_id": "c-1"})).is_err()
    );
}

#[test]
fn wire_enum_values_and_ai_defaults() {
    assert_eq!(serde_json::to_value(CleanupFilter::Days14).unwrap(), "14");
    assert_eq!(
        serde_json::to_value(SkillLinkForm::NotApplicable).unwrap(),
        "n/a"
    );
    assert_eq!(
        serde_json::to_value(BackupSourceKind::ICloud).unwrap(),
        "icloud"
    );
    assert_eq!(
        serde_json::to_value(AiToolRisk::ReadOnly).unwrap(),
        "read_only"
    );
    assert_eq!(
        serde_json::to_value(AiToolRunState::AwaitingEgressConsent).unwrap(),
        "awaiting_egress_consent"
    );

    let message_accepted = AiRemoteResult::MessageAccepted(AiMessageAccepted {
        job_id: "job-1".to_string(),
        session_id: "session-1".to_string(),
    });
    assert_eq!(
        serde_json::to_value(message_accepted).unwrap(),
        json!({
            "message_accepted": {
                "job_id": "job-1",
                "session_id": "session-1",
            }
        })
    );

    let policy = AiPermissionPolicy::default();
    assert!(!policy.allow_local_reads);
    assert!(!policy.allow_network_tools);
    assert!(!policy.allow_modifications);
    assert!(policy.allowed_read_roots.is_empty());
}

#[test]
fn ports_are_object_safe() {
    fn assert_object_safe<T: ?Sized>() {}
    assert_object_safe::<dyn OperationJournal>();
    assert_object_safe::<dyn DiagnosticProbe>();
    assert_object_safe::<dyn BackupSource>();
    assert_object_safe::<dyn StateValidator>();
    assert_object_safe::<dyn BackupRestorer>();
    assert_object_safe::<dyn RestoreExecutor>();
}
