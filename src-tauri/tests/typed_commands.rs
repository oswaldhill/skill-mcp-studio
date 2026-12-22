use std::fs;

use sms_contracts::{
    ConfirmAiToolRequest, EndpointInput, ErrorCode, ReceiptStatus, SetEndpointSecretRequest,
    UpsertEndpointRequest,
};
use sms_engine::services::AppServices;
use sms_engine::CallerContext;
use sms_foundation::test_env::TestEnvironment;

fn demo_endpoint() -> UpsertEndpointRequest {
    UpsertEndpointRequest {
        dry_run: false,
        input: EndpointInput {
            args: Vec::new(),
            auth_env: None,
            auth_file: None,
            auth_keychain: Some("demo-service".to_string()),
            auth_keychain_account: None,
            auth_mode: Some("keychain".to_string()),
            auth_token: None,
            command: None,
            key: "demo".to_string(),
            legacy_names: Vec::new(),
            mcp_attach: Vec::new(),
            name: "Demo".to_string(),
            required_yaml: None,
            transport: "http".to_string(),
            url: Some("http://127.0.0.1:9765/mcp".to_string()),
        },
    }
}

fn write_endpoint_config(env: &TestEnvironment) {
    let config = env.paths.config_path();
    let overlay = env.paths.local_overrides_path();
    if let Some(parent) = config.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    if let Some(parent) = overlay.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let overlay = serde_json::to_string(&overlay.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &config,
        format!(
            "schema_version: 1\nunified_skills_dir: ~/.agents/skills\nprofile_sources:\n- {overlay}\n"
        ),
    )
    .unwrap();
}

#[test]
fn confirm_ai_tool_requires_issued_confirmation() {
    let env = TestEnvironment::new().unwrap();
    let services = AppServices::from_test_environment(&env).unwrap();
    let caller = CallerContext::new("tauri", "main", "session-main");

    let error = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: "forged-confirmation-id".to_string(),
                consent_id: None,
                dry_run: false,
            },
            &caller,
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);

    let dry_run_error = services
        .confirm_ai_tool(
            ConfirmAiToolRequest {
                confirmation_id: "forged-dry-run-id".to_string(),
                consent_id: None,
                dry_run: true,
            },
            &caller,
        )
        .unwrap_err();
    assert_eq!(dry_run_error.code, ErrorCode::BlockedPolicy);
}

#[test]
fn set_endpoint_auth_secret_requires_explicit_payload() {
    let env = TestEnvironment::new().unwrap();
    write_endpoint_config(&env);
    let services = AppServices::from_test_environment(&env).unwrap();
    services.upsert_endpoint(&demo_endpoint()).unwrap();
    let before = fs::read(env.paths.config_path()).unwrap();

    for (mode, token) in [
        ("", "synthetic-token"),
        ("token", "synthetic-token"),
        ("keychain", ""),
        ("keychain", "   "),
        ("file", ""),
    ] {
        let error = services
            .set_endpoint_auth_secret(&SetEndpointSecretRequest {
                auth_file: None,
                dry_run: false,
                key: "demo".to_string(),
                keychain_account: None,
                keychain_service: Some("demo-service".to_string()),
                mode: mode.to_string(),
                token: token.to_string(),
            })
            .unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::InvalidArgument,
            "mode={mode:?} token={token:?}"
        );
        assert_eq!(fs::read(env.paths.config_path()).unwrap(), before);
    }

    let receipt = services
        .set_endpoint_auth_secret(&SetEndpointSecretRequest {
            auth_file: None,
            dry_run: false,
            key: "demo".to_string(),
            keychain_account: None,
            keychain_service: Some("demo-service".to_string()),
            mode: "keychain".to_string(),
            token: "synthetic-token".to_string(),
        })
        .unwrap();
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    let config = fs::read_to_string(env.paths.config_path()).unwrap();
    assert!(
        !config.contains("synthetic-token"),
        "credential value must never be written to the endpoint config"
    );
}
