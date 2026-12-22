use std::fs;
use std::time::Duration;

use sms_ai::tools::FETCH_MAX_BYTES;
use sms_ai::{
    fetch_url, fetch_url_with_http, read_local_file, sanitize_url_target, validate_read_path,
    AiClient, AiConfig, AiConfigStore, AiPrefsStore, CallerContext, ChatOptions,
    EgressReceiptBuilder, FetchOptions, ModelSpecCatalog, NetworkGate,
};
use sms_contracts::{
    AiChatMessage, AiPermissionPolicy, AiToolRisk, AppError, ConfirmAiToolRequest, ErrorCode,
};
use sms_foundation::{CancellationToken, FakeHttpClient, SecretValue, TestEnvironment};
use url::Url;

fn read_policy(roots: Vec<String>) -> AiPermissionPolicy {
    AiPermissionPolicy {
        allow_local_reads: true,
        allow_modifications: false,
        allow_network_tools: false,
        allowed_read_roots: roots,
    }
}

#[test]
fn read_file_denies_credentials_symlink_escape_and_binary() {
    let env = TestEnvironment::new().unwrap();
    let allowed = env.tmp_dir().join("allowed");
    let outside = env.tmp_dir().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let ok_file = allowed.join("notes.txt");
    fs::write(&ok_file, b"hello world").unwrap();
    let large_file = allowed.join("large.txt");
    fs::write(&large_file, "a".repeat(200_100)).unwrap();
    let binary_file = allowed.join("binary.bin");
    fs::write(&binary_file, [0_u8, 1, 2, 3]).unwrap();
    for name in [
        "github_token",
        "github_token.bak",
        "webdav_credential",
        "ai_config.json",
        "ai_config.json.bak",
        "cordis.patch.yml",
        "cordis.patch.yml.bak",
        ".env.local",
    ] {
        fs::write(allowed.join(name), b"credential").unwrap();
    }
    let ssh_dir = allowed.join(".ssh");
    fs::create_dir_all(&ssh_dir).unwrap();
    fs::write(ssh_dir.join("id_rsa"), b"private-key").unwrap();
    let codex_dir = env.home_dir().join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(codex_dir.join("auth.json"), b"codex-auth").unwrap();
    let outside_file = outside.join("secret.txt");
    fs::write(&outside_file, b"outside secret").unwrap();

    let canonical_allowed = fs::canonicalize(&allowed).unwrap();
    let canonical_home = fs::canonicalize(env.home_dir()).unwrap();
    let policy = read_policy(vec![
        canonical_allowed.to_string_lossy().into_owned(),
        canonical_home.to_string_lossy().into_owned(),
    ]);

    let ok_path = fs::canonicalize(&ok_file).unwrap();
    let result =
        read_local_file(&ok_path.to_string_lossy(), Some(1_000), &policy, &env.paths).unwrap();
    assert_eq!(result.text, "hello world");
    assert!(!result.truncated);

    let large = read_local_file(
        &large_file.to_string_lossy(),
        Some(1_000),
        &policy,
        &env.paths,
    )
    .unwrap();
    assert!(large.truncated);
    assert_eq!(large.returned_bytes, 1_000);
    assert!(large.bytes > 200_000);

    assert_eq!(
        read_local_file("relative.txt", None, &policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        read_local_file(
            &format!("{}/../outside/secret.txt", allowed.display()),
            None,
            &policy,
            &env.paths
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        read_local_file(&outside_file.to_string_lossy(), None, &policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    for name in [
        "github_token",
        "github_token.bak",
        "webdav_credential",
        "ai_config.json",
        "ai_config.json.bak",
        "cordis.patch.yml",
        "cordis.patch.yml.bak",
        ".env.local",
        ".ssh/id_rsa",
    ] {
        let path = allowed.join(name);
        let error =
            read_local_file(&path.to_string_lossy(), None, &policy, &env.paths).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::BlockedPolicy,
            "{name} must be denied"
        );
    }
    assert_eq!(
        read_local_file("~/.codex/auth.json", None, &policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        read_local_file(&binary_file.to_string_lossy(), None, &policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert!(validate_read_path(
        &allowed.join("github_token").to_string_lossy(),
        &policy,
        &env.paths
    )
    .is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link_outside = allowed.join("link-outside.txt");
        symlink(&outside_file, &link_outside).unwrap();
        assert_eq!(
            read_local_file(&link_outside.to_string_lossy(), None, &policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
        let link_inside = allowed.join("link-inside.txt");
        symlink(&ok_file, &link_inside).unwrap();
        assert_eq!(
            read_local_file(&link_inside.to_string_lossy(), None, &policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
    }
}

#[test]
fn read_file_denies_credentials_and_symlink_escape() {
    read_file_denies_credentials_symlink_escape_and_binary();
}

#[tokio::test]
async fn no_api_key_fragment() {
    let env = TestEnvironment::new().unwrap();
    let secret = "synthetic-full-api-key-0123456789";
    let prefix = &secret[..8];
    let suffix = &secret[secret.len() - 6..];
    let config = AiConfig {
        enabled: true,
        base_url: "https://api.example.invalid/v1".to_string(),
        api_key: SecretValue::from_utf8(secret.to_string()),
        model: "deepseek-chat".to_string(),
        max_tokens: 123,
        temperature: 0.2,
        context_window: None,
        max_output_tokens: None,
        permissions: AiPermissionPolicy::default(),
    };
    env.http.push_error(AppError::new(
        ErrorCode::NetworkError,
        format!("upstream leaked {secret} prefix {prefix} suffix {suffix}"),
    ));
    let client = AiClient::new(env.http.clone(), env.clock.clone());
    let error = client
        .send_chat(
            &config,
            &[AiChatMessage {
                content: "hello".to_string(),
                images: Vec::new(),
                role: "user".to_string(),
            }],
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    let text = error.to_string();
    assert!(!text.contains(secret));
    assert!(!text.contains(prefix));
    assert!(!text.contains(suffix));
    assert!(text.contains("[REDACTED]"));

    let store = AiConfigStore::new(env.paths.clone());
    store.save(&config, false).unwrap();
    let status = store.status().unwrap();
    let serialized = serde_json::to_string(&status).unwrap();
    assert!(!serialized.contains(secret));
    assert!(!serialized.contains(prefix));
    assert!(!serialized.contains(suffix));
    assert_eq!(status.api_key.source, "ai_config.json");
    assert!(status.api_key.configured);
}

#[test]
fn network_tool_requires_egress_consent() {
    let env = TestEnvironment::new().unwrap();
    let configs = std::sync::Arc::new(AiConfigStore::new(env.paths.clone()));
    let prefs = std::sync::Arc::new(AiPrefsStore::new(env.paths.clone(), env.clock.clone()));
    let specs = std::sync::Arc::new(ModelSpecCatalog::new(env.paths.clone()));
    let config = AiConfig {
        enabled: true,
        base_url: "https://api.example.invalid/v1".to_string(),
        api_key: SecretValue::from_utf8("synthetic-key".to_string()),
        model: "deepseek-chat".to_string(),
        max_tokens: 1024,
        temperature: 0.2,
        context_window: None,
        max_output_tokens: None,
        permissions: AiPermissionPolicy {
            allow_local_reads: false,
            allow_modifications: true,
            allow_network_tools: true,
            allowed_read_roots: Vec::new(),
        },
    };
    configs.save(&config, false).unwrap();
    let gate = NetworkGate::new(
        configs,
        prefs,
        specs,
        AiClient::new(env.http.clone(), env.clock.clone()),
        env.clock.clone(),
    );
    let caller = CallerContext::new("client-1", "main", "session-1");
    let pending = gate
        .propose_tool(
            "fetch_url",
            std::collections::BTreeMap::from([(
                "url".to_string(),
                serde_json::json!("https://example.invalid/doc?token=query-secret"),
            )]),
            &caller,
            None,
            None,
            None,
        )
        .unwrap();
    let consent = pending.egress_consent.clone().expect("network consent");
    assert_eq!(consent.kind, sms_contracts::AiEgressKind::Tool);
    assert_eq!(
        consent.network_targets,
        vec!["https://example.invalid/doc".to_string()]
    );
    assert!(!consent.network_targets[0].contains("query-secret"));

    let missing_consent = ConfirmAiToolRequest {
        confirmation_id: pending.confirmation.confirmation_id.clone(),
        consent_id: None,
        dry_run: false,
    };
    assert_eq!(
        gate.confirm_tool(&missing_consent, &caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(gate.confirmations().pending_count(), 1);
    assert_eq!(gate.pending().pending_counts(), (0, 1));

    let wrong_consent = ConfirmAiToolRequest {
        confirmation_id: pending.confirmation.confirmation_id.clone(),
        consent_id: Some("forged-consent".to_string()),
        dry_run: true,
    };
    assert_eq!(
        gate.confirm_tool(&wrong_consent, &caller).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(gate.confirmations().pending_count(), 1);
    assert_eq!(gate.pending().pending_counts(), (0, 1));

    let dry = ConfirmAiToolRequest {
        confirmation_id: pending.confirmation.confirmation_id.clone(),
        consent_id: Some(consent.consent_id.clone()),
        dry_run: true,
    };
    assert!(gate.confirm_tool(&dry, &caller).unwrap().dry_run);
    assert_eq!(gate.confirmations().pending_count(), 1);
    assert_eq!(gate.pending().pending_counts(), (0, 1));

    let real = ConfirmAiToolRequest {
        dry_run: false,
        ..dry
    };
    let confirmed = gate.confirm_tool(&real, &caller).unwrap();
    assert!(!confirmed.dry_run);
    assert!(confirmed
        .egress_consent
        .as_ref()
        .and_then(|value| value.confirmed_at)
        .is_some());
    assert_eq!(gate.confirmations().pending_count(), 0);
    assert_eq!(gate.pending().pending_counts(), (0, 0));
    assert_eq!(
        gate.confirm_tool(&real, &caller).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert!(env.http.requests().is_empty());
}

#[tokio::test]
async fn fetch_url_rejects_private_and_file_targets_and_uses_restricted_client() {
    let cancel = CancellationToken::new();
    for url in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "http://127.0.0.1:8080/admin",
        "http://169.254.169.254/latest/meta-data",
        "http://[::1]:8080/admin",
        "http://192.168.1.1/admin",
        "https://user:param-secret@example.invalid/",
    ] {
        let error = fetch_url(url, FetchOptions::default(), cancel.clone())
            .await
            .unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::BlockedPolicy,
            "url {url} must be blocked before network access"
        );
    }
}

#[tokio::test]
async fn fetch_url_with_http_converts_html_and_respects_offsets() {
    let fake = FakeHttpClient::new();
    let html = concat!(
        "<!doctype html><html><head><title>Doc &amp; Title</title></head>",
        "<body><script>bad()</script><style>.x{}</style>",
        "<h1>Hello</h1><p>world &lt;x&gt;</p><ul><li>one</li></ul>",
        "<br>next</body></html>"
    );
    fake.push_response(200, html);
    let page = fetch_url_with_http(
        &fake,
        "https://example.invalid/docs?token=secret",
        FetchOptions::default(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(page.title, "Doc & Title");
    assert!(page.text.contains("Hello"));
    assert!(page.text.contains("world <x>"));
    assert!(page.text.contains("· one"));
    assert!(!page.text.contains("bad()"));
    assert!(!page.text.contains("<script>"));
    let recorded = fake.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, http::Method::GET);
    assert_eq!(recorded[0].max_bytes, FETCH_MAX_BYTES);
    assert_eq!(recorded[0].url.path(), "/docs");

    let fake = FakeHttpClient::new();
    fake.push_response(200, "0123456789");
    let page = fetch_url_with_http(
        &fake,
        "https://example.invalid/plain",
        FetchOptions {
            offset: 2,
            max_chars: 4,
            timeout: Duration::from_secs(5),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(page.text, "2345");
    assert_eq!(page.next_offset, Some(6));
    assert!(page.truncated);
    assert_eq!(page.total_chars, 10);
}

#[test]
fn receipts_and_url_targets_never_include_query_secrets_or_confirmation_ids() {
    let url = Url::parse("https://example.invalid/private/path?token=param-secret#frag").unwrap();
    let sanitized = sanitize_url_target(&url);
    assert_eq!(sanitized, "https://example.invalid/private/path");
    assert!(!sanitized.contains("param-secret"));
    assert!(!sanitized.contains('?'));

    let mut builder = EgressReceiptBuilder::new(
        "https://api.example.invalid",
        "deepseek-chat",
        vec!["user_prompt".to_string()],
        vec![sanitized],
    );
    builder
        .add_local_read("notes.txt", 42)
        .add_tool_proposed("fetch_url")
        .add_tool_executed("fetch_url")
        .add_confirmation(
            "fetch_url",
            sms_contracts::AiConfirmationState::Consumed,
            None,
        );
    let receipt = builder.build();
    let text = serde_json::to_string(&receipt).unwrap();
    assert!(!text.contains("param-secret"));
    assert!(!text.contains("confirmation_id"));
    assert!(text.contains("https://api.example.invalid"));
    assert_eq!(receipt.tools_proposed, vec!["fetch_url"]);
    assert_eq!(receipt.tools_executed, vec!["fetch_url"]);
    assert_eq!(receipt.local_reads, vec!["notes.txt (bytes=42)"]);

    let defensive = EgressReceiptBuilder::new(
        "https://user@api.example.invalid/v1?token=query-secret",
        "deepseek-chat",
        vec!["user_prompt".to_string()],
        vec![
            "https://user@example.invalid/doc?token=query-secret".to_string(),
            "docs.example.invalid/path?token=query-secret".to_string(),
            "user@docs.example.invalid/path".to_string(),
            "file:///etc/passwd".to_string(),
        ],
    )
    .build();
    let defensive_text = serde_json::to_string(&defensive).unwrap();
    assert_eq!(defensive.model_endpoint, "https://api.example.invalid");
    assert_eq!(
        defensive.network_targets,
        vec![
            "https://example.invalid/doc".to_string(),
            "docs.example.invalid/path".to_string(),
        ]
    );
    assert!(!defensive_text.contains("query-secret"));
    assert!(!defensive_text.contains("/etc/passwd"));
    assert!(!defensive_text.contains('?'));
    assert!(!defensive_text.contains('@'));
}

#[test]
fn fetch_url_accepts_schemeless_urls_when_query_contains_a_url() {
    let parsed =
        sms_ai::validate_fetch_url("example.invalid/search?q=http://other.example.invalid")
            .unwrap();
    assert_eq!(parsed.scheme(), "https");
    assert_eq!(parsed.host_str(), Some("example.invalid"));
    assert_eq!(parsed.path(), "/search");
}

#[test]
fn default_permission_switches_are_all_off_and_unknown_risk_is_rejected() {
    let policy = AiPermissionPolicy::default();
    assert!(!policy.allow_local_reads);
    assert!(!policy.allow_network_tools);
    assert!(!policy.allow_modifications);
    assert!(policy.allowed_read_roots.is_empty());
    assert!(
        serde_json::from_value::<AiToolRisk>(serde_json::Value::String("unknown".to_string()))
            .is_err()
    );
}
