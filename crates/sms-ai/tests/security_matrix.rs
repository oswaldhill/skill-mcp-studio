use std::collections::BTreeMap;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use http::Method;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use sms_ai::{
    fetch_url, pending_history_from_tool, read_local_file, validate_fetch_url, AiClient, AiConfig,
    AiConfigStore, AiPrefsStore, CallerContext, EgressReceiptBuilder, ModelCommand,
    ModelSpecCatalog, NetworkGate, ToolRegistry,
};
use sms_contracts::{
    AiChatMessage, AiChatTurn, AiConfirmationState, AiEgressKind, AiFeedbackRequest,
    AiModelProbeRequest, AiPendingTool, AiPermissionPolicy, AiRemoteStatus, AiRunKind,
    AiRunRequest, AiTestRequest, AiToolRisk, AiToolRunState, AppError, ConfirmAiEgressRequest,
    ConfirmAiToolRequest, ErrorCode, GetAiModelSpecRequest, GetAiModelsRequest,
    SendAiMessageRequest, ToolConfirmationReceipt,
};
use sms_foundation::http::{HttpClient, HttpRequest, ReqwestHttpClient};
use sms_foundation::ssrf::{DnsPolicy, DnsResolver, ProxyPolicy, SsrfPolicy};
use sms_foundation::{Clock, SecretValue, TestEnvironment};
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

struct AiFixture {
    env: TestEnvironment,
    configs: Arc<AiConfigStore>,
    prefs: Arc<AiPrefsStore>,
    specs: Arc<ModelSpecCatalog>,
    clock: Arc<dyn Clock>,
    gate: NetworkGate,
}

fn ai_fixture(network: bool, modifications: bool) -> AiFixture {
    let env = TestEnvironment::new().unwrap();
    let clock: Arc<dyn Clock> = env.clock.clone();
    let configs = Arc::new(AiConfigStore::new(env.paths.clone()));
    let prefs = Arc::new(AiPrefsStore::new(env.paths.clone(), clock.clone()));
    let specs = Arc::new(ModelSpecCatalog::new(env.paths.clone()));
    let config = AiConfig {
        enabled: true,
        base_url: "https://api.example.invalid/v1".to_string(),
        api_key: SecretValue::from_utf8("unit-test-key".to_string()),
        model: "deepseek-chat".to_string(),
        max_tokens: 1024,
        temperature: 0.2,
        context_window: None,
        max_output_tokens: None,
        permissions: AiPermissionPolicy {
            allow_local_reads: false,
            allow_modifications: modifications,
            allow_network_tools: network,
            allowed_read_roots: Vec::new(),
        },
    };
    configs.save(&config, false).unwrap();
    let client = AiClient::new(env.http.clone(), clock.clone());
    let gate = NetworkGate::new(
        configs.clone(),
        prefs.clone(),
        specs.clone(),
        client,
        clock.clone(),
    );
    AiFixture {
        env,
        configs,
        prefs,
        specs,
        clock,
        gate,
    }
}

fn sample_model_commands() -> Vec<ModelCommand> {
    vec![
        ModelCommand::SendMessage(SendAiMessageRequest {
            consent_id: None,
            dry_run: false,
            messages: vec![AiChatMessage {
                content: "hello".to_string(),
                images: Vec::new(),
                role: "user".to_string(),
            }],
            session_id: "session-1".to_string(),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Advise(AiRunRequest {
            consent_id: None,
            dry_run: false,
            inventory: None,
            kind: AiRunKind::Advise,
            prompt: None,
            session_id: Some("session-1".to_string()),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Organize(AiRunRequest {
            consent_id: None,
            dry_run: false,
            inventory: None,
            kind: AiRunKind::Organize,
            prompt: None,
            session_id: Some("session-1".to_string()),
            turn_extras: BTreeMap::new(),
        }),
        ModelCommand::Feedback(AiFeedbackRequest {
            allow_tools: false,
            consent_id: None,
            dry_run: false,
            images: Vec::new(),
            inventory: None,
            message: "hello".to_string(),
            session_id: Some("session-1".to_string()),
        }),
        ModelCommand::ListModels(GetAiModelsRequest {
            consent_id: None,
            dry_run: false,
            refresh: true,
            session_id: Some("session-1".to_string()),
        }),
        ModelCommand::TestConnection(AiTestRequest {
            consent_id: None,
            dry_run: false,
            session_id: Some("session-1".to_string()),
        }),
        ModelCommand::ProbeModel(AiModelProbeRequest {
            consent_id: None,
            dry_run: false,
            model: Some("deepseek-chat".to_string()),
            session_id: Some("session-1".to_string()),
        }),
        ModelCommand::ModelSpec(GetAiModelSpecRequest {
            consent_id: None,
            dry_run: false,
            model: Some("deepseek-chat".to_string()),
            refresh: true,
            session_id: Some("session-1".to_string()),
        }),
    ]
}

fn set_dry_run(command: ModelCommand) -> ModelCommand {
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

#[test]
fn tool_registry_matches_31_tool_contract_and_default_permissions_off() {
    let fixture_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/parity/ai/ai_cases.json");
    let fixture: Value = serde_json::from_slice(&fs::read(fixture_path).unwrap()).unwrap();
    let fixture_tools = fixture["tools"].as_object().unwrap();
    assert_eq!(fixture["tool_count"], Value::from(31));
    assert_eq!(fixture_tools.len(), 31);
    assert_eq!(ToolRegistry::all().len(), 31);

    let mut names = std::collections::BTreeSet::new();
    for tool in ToolRegistry::all() {
        assert!(names.insert(tool.name), "duplicate tool {}", tool.name);
        let expected: AiToolRisk =
            serde_json::from_value(fixture_tools[tool.name].clone()).unwrap();
        assert_eq!(tool.risk, expected, "risk mismatch for {}", tool.name);
        assert_eq!(ToolRegistry::classify(tool.name), Some(expected));
    }

    let counts = [
        AiToolRisk::ReadOnly,
        AiToolRisk::Write,
        AiToolRisk::Destructive,
    ]
    .map(|risk| {
        ToolRegistry::all()
            .iter()
            .filter(|tool| tool.risk == risk)
            .count()
    });
    assert_eq!(counts, [14, 12, 5]);
    assert_eq!(
        ToolRegistry::all()
            .iter()
            .filter(|tool| ToolRegistry::is_destructive(tool.name))
            .count(),
        5
    );

    let policy = AiPermissionPolicy::default();
    assert!(!policy.allow_local_reads);
    assert!(!policy.allow_network_tools);
    assert!(!policy.allow_modifications);
    assert!(policy.allowed_read_roots.is_empty());

    let default_visible = ToolRegistry::openai_tools_filtered(&policy);
    assert_eq!(default_visible.len(), 9);
    assert_eq!(
        default_visible.len(),
        ToolRegistry::all()
            .iter()
            .filter(|tool| {
                !tool.requires_local_reads && !tool.requires_network && !tool.requires_modifications
            })
            .count()
    );
    for tool in ToolRegistry::all() {
        if tool.requires_local_reads || tool.requires_network || tool.requires_modifications {
            assert!(ToolRegistry::openai_tools_filtered(&policy)
                .iter()
                .all(|visible| visible["function"]["name"] != tool.name));
        }
    }
}

#[test]
fn local_read_policy_denies_credentials_and_symlink_escape() {
    let env = TestEnvironment::new().unwrap();
    let allowed = env.tmp_dir().join("read-root");
    let outside = env.tmp_dir().join("outside-root");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let allowed_canonical = fs::canonicalize(&allowed).unwrap();
    let readable = allowed.join("notes.txt");
    fs::write(&readable, b"readable text").unwrap();
    for name in [
        "github_token",
        "webdav_credential",
        "ai_config.json",
        "cordis.patch.yml",
        ".env.local",
    ] {
        fs::write(allowed.join(name), b"test fixture content").unwrap();
    }
    let ssh_dir = allowed.join(".ssh");
    fs::create_dir_all(&ssh_dir).unwrap();
    fs::write(ssh_dir.join("id_rsa"), b"fixture key material").unwrap();
    let outside_file = outside.join("outside.txt");
    fs::write(&outside_file, b"outside").unwrap();

    let policy = AiPermissionPolicy {
        allow_local_reads: true,
        allow_modifications: false,
        allow_network_tools: false,
        allowed_read_roots: vec![allowed_canonical.to_string_lossy().into_owned()],
    };
    let readable_path = fs::canonicalize(&readable).unwrap();
    assert_eq!(
        read_local_file(&readable_path.to_string_lossy(), None, &policy, &env.paths)
            .unwrap()
            .text,
        "readable text"
    );
    for name in [
        "github_token",
        "webdav_credential",
        "ai_config.json",
        "cordis.patch.yml",
        ".env.local",
        ".ssh/id_rsa",
    ] {
        let path = allowed.join(name);
        assert_eq!(
            read_local_file(&path.to_string_lossy(), None, &policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy,
            "{name} must be denied"
        );
    }
    assert_eq!(
        read_local_file(
            &format!("{}/../outside-root/outside.txt", allowed.display()),
            None,
            &policy,
            &env.paths
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let escape = allowed.join("escape-link.txt");
        symlink(&outside_file, &escape).unwrap();
        assert_eq!(
            read_local_file(&escape.to_string_lossy(), None, &policy, &env.paths)
                .unwrap_err()
                .code,
            ErrorCode::BlockedPolicy
        );
    }

    let args = BTreeMap::from([(
        "path".to_string(),
        Value::String(allowed.join("github_token").to_string_lossy().into_owned()),
    )]);
    assert_eq!(
        ToolRegistry::authorize_invocation("read_file", &args, &policy, &env.paths)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
}

struct StaticDnsResolver {
    addresses: Vec<IpAddr>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DnsResolver for StaticDnsResolver {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.addresses.clone())
    }
}

struct RebindingDnsResolver {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DnsResolver for RebindingDnsResolver {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AppError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))])
        } else {
            Ok(vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))])
        }
    }
}

#[tokio::test]
async fn ssrf_blocks_private_dns_rebinding_redirects_proxy_and_tls_failures() {
    for raw in [
        "file:///etc/passwd",
        "http://127.0.0.1:8080/admin",
        "http://169.254.169.254/latest/meta-data",
        "http://[::1]:8080/admin",
        "http://192.168.1.1/admin",
        "https://user:test-password@example.invalid/",
    ] {
        assert_eq!(
            validate_fetch_url(raw).unwrap_err().code,
            ErrorCode::BlockedPolicy,
            "URL {raw} must be blocked"
        );
    }

    let dns_calls = Arc::new(AtomicUsize::new(0));
    let mut dns_request = HttpRequest::for_fetch_url(
        Url::parse("https://private.example.invalid/doc?token=query-secret").unwrap(),
    );
    dns_request.dns = DnsPolicy::custom(StaticDnsResolver {
        addresses: vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))],
        calls: dns_calls.clone(),
    });
    let dns_error = ReqwestHttpClient::fetch_url()
        .send(dns_request, sms_foundation::CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(dns_error.code, ErrorCode::BlockedPolicy);
    assert_eq!(dns_calls.load(Ordering::SeqCst), 1);
    assert!(!dns_error.to_string().contains("query-secret"));

    let mut proxy_request =
        HttpRequest::for_fetch_url(Url::parse("https://example.invalid/public").unwrap());
    proxy_request.proxy = ProxyPolicy::System;
    assert_eq!(
        ReqwestHttpClient::fetch_url()
            .send(proxy_request, sms_foundation::CancellationToken::new())
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let server = MockServer::start().await;
    let port = Url::parse(&server.uri()).unwrap().port().unwrap();
    Mock::given(any())
        .respond_with(|request: &wiremock::Request| {
            if request.url.path() == "/redirect" {
                ResponseTemplate::new(302)
                    .insert_header("Location", "http://169.254.169.254/latest/meta-data")
            } else {
                ResponseTemplate::new(200).set_body_string("pinned")
            }
        })
        .mount(&server)
        .await;

    let rebind_calls = Arc::new(AtomicUsize::new(0));
    let mut rebinding = HttpRequest::for_local_model(
        Method::GET,
        Url::parse(&format!("http://rebind.example.invalid:{port}/ok")).unwrap(),
    );
    rebinding.dns = DnsPolicy::custom(RebindingDnsResolver {
        calls: rebind_calls.clone(),
    });
    let response = ReqwestHttpClient::local_model()
        .send(rebinding, sms_foundation::CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, bytes::Bytes::from_static(b"pinned"));
    assert_eq!(
        rebind_calls.load(Ordering::SeqCst),
        1,
        "validated DNS answers must stay pinned for the request"
    );

    let redirect_error = ReqwestHttpClient::local_model()
        .send(
            HttpRequest::for_local_model(
                Method::GET,
                Url::parse(&format!("http://127.0.0.1:{port}/redirect")).unwrap(),
            ),
            sms_foundation::CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(redirect_error.code, ErrorCode::BlockedPolicy);
    assert!(!redirect_error.to_string().contains("meta-data"));

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let tls_port = listener.local_addr().unwrap().port();
    let plain_server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await;
        }
    });
    let mut tls_request = HttpRequest::for_local_model(
        Method::GET,
        Url::parse(&format!("https://127.0.0.1:{tls_port}/")).unwrap(),
    );
    tls_request.timeout = Duration::from_secs(5);
    let tls_error = ReqwestHttpClient::local_model()
        .send(tls_request, sms_foundation::CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(tls_error.code, ErrorCode::NetworkError);
    let _ = plain_server.await;

    let fetch_error = fetch_url(
        "http://169.254.169.254/latest/meta-data",
        sms_ai::FetchOptions::default(),
        sms_foundation::CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(fetch_error.code, ErrorCode::BlockedPolicy);
    assert_eq!(
        sms_foundation::ssrf::validate_ip(
            "169.254.169.254".parse().unwrap(),
            SsrfPolicy::PublicOnly
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
}

#[test]
fn every_model_command_only_registers_pending_and_never_consumes_or_sends() {
    let fixture = ai_fixture(true, false);
    for command in sample_model_commands() {
        let http_before = fixture.env.http.requests().len();
        let pending_before = fixture.gate.pending().pending_counts();
        let first = fixture
            .gate
            .prepare_model_command(command.clone(), None)
            .unwrap();
        assert_eq!(first.status, AiRemoteStatus::ConsentRequired);
        assert!(first.result.is_none());
        let consent = first.consent.expect("pending model consent");
        assert!(consent.confirmed_at.is_none());
        assert_eq!(consent.kind, AiEgressKind::Model);
        assert_eq!(fixture.env.http.requests().len(), http_before);
        assert_eq!(
            fixture.gate.pending().pending_counts().0,
            pending_before.0 + 1
        );

        let echo = fixture
            .gate
            .prepare_model_command(command.clone(), Some(&consent.consent_id))
            .unwrap();
        assert_eq!(echo.status, AiRemoteStatus::ConsentRequired);
        assert_eq!(
            echo.consent.as_ref().unwrap().consent_id,
            consent.consent_id
        );
        assert_eq!(
            fixture.gate.pending().pending_counts().0,
            pending_before.0 + 1,
            "echoing a valid consent must never consume it"
        );
        assert_eq!(fixture.env.http.requests().len(), http_before);
        assert!(fixture.gate.pending().cancel_model(&consent.consent_id));

        let dry = fixture
            .gate
            .prepare_model_command(set_dry_run(command), None)
            .unwrap();
        assert_eq!(dry.status, AiRemoteStatus::ConsentRequired);
        assert!(dry.consent.is_none());
        assert_eq!(fixture.gate.pending().pending_counts(), pending_before);
        assert_eq!(fixture.env.http.requests().len(), http_before);
    }
}

#[tokio::test]
async fn confirm_ai_egress_dry_run_rejects_tool_consent_and_is_single_use() {
    let fixture = ai_fixture(true, true);
    fixture
        .env
        .http
        .push_response(200, r#"{"data":[{"id":"deepseek-chat"}]}"#);

    let consent = fixture
        .gate
        .prepare_model_command(sample_model_commands().remove(4), None)
        .unwrap()
        .consent
        .unwrap();
    let dry = fixture
        .gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert_eq!(dry.status, AiRemoteStatus::ConsentRequired);
    assert!(dry.consent.as_ref().unwrap().confirmed_at.is_none());
    assert_eq!(fixture.gate.pending().pending_counts(), (1, 0));
    assert_eq!(fixture.env.http.requests().len(), 0);

    let real = fixture
        .gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: consent.consent_id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(real.status, AiRemoteStatus::Completed);
    assert!(real.consent.as_ref().unwrap().confirmed_at.is_some());
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 0));
    assert_eq!(fixture.env.http.requests().len(), 1);
    let receipt = serde_json::to_string(&real.egress_receipt.unwrap()).unwrap();
    assert!(!receipt.contains("unit-test-key"));
    assert!(!receipt.contains("confirmation_id"));

    assert_eq!(
        fixture
            .gate
            .confirm_ai_egress(ConfirmAiEgressRequest {
                consent_id: consent.consent_id,
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.env.http.requests().len(), 1);

    let expired = fixture
        .gate
        .prepare_model_command(sample_model_commands().remove(5), None)
        .unwrap()
        .consent
        .unwrap();
    fixture.env.clock.advance(ChronoDuration::seconds(601));
    let expired_outcome = fixture
        .gate
        .confirm_ai_egress(ConfirmAiEgressRequest {
            consent_id: expired.consent_id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(expired_outcome.status, AiRemoteStatus::Expired);
    assert_eq!(fixture.gate.pending().pending_counts().0, 0);
    assert_eq!(fixture.env.http.requests().len(), 1);

    let restarted_consent = fixture
        .gate
        .prepare_model_command(sample_model_commands().remove(4), None)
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
                consent_id: restarted_consent.consent_id.clone(),
                dry_run: false,
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.pending().pending_counts().0, 1);
    assert_eq!(fixture.env.http.requests().len(), 1);

    let wrong_session = CallerContext::new("client-1", "main", "session-other");
    assert_eq!(
        fixture
            .gate
            .confirm_ai_egress_for(
                ConfirmAiEgressRequest {
                    consent_id: restarted_consent.consent_id.clone(),
                    dry_run: false,
                },
                Some(&wrong_session),
            )
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.pending().pending_counts().0, 1);
    assert_eq!(fixture.env.http.requests().len(), 1);

    fixture.gate.pending().cancel_all();
    let caller = CallerContext::new("client-1", "main", "session-1");
    let pending_tool = fixture
        .gate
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
    assert_eq!(tool_consent.kind, AiEgressKind::Tool);
    for dry_run in [true, false] {
        assert_eq!(
            fixture
                .gate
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
    assert_eq!(fixture.gate.pending().pending_counts(), (0, 1));
    assert_eq!(fixture.env.http.requests().len(), 1);
}

#[test]
fn tool_confirmation_is_single_use_expiring_and_process_bound() {
    let fixture = ai_fixture(false, true);
    let caller = CallerContext::new("client-1", "main", "session-1");
    let names = BTreeMap::from([("names".to_string(), json!(["demo"]))]);
    let pending = fixture
        .gate
        .propose_tool(
            "remove_skills",
            names.clone(),
            &caller,
            Some(json!({"would_delete": ["demo"]})),
            None,
            None,
        )
        .unwrap();
    let id = pending.confirmation.confirmation_id.clone();
    let wrong_session = CallerContext::new("client-1", "main", "session-2");
    let request = ConfirmAiToolRequest {
        confirmation_id: id.clone(),
        consent_id: None,
        dry_run: false,
    };
    assert_eq!(
        fixture
            .gate
            .confirm_tool(&request, &wrong_session)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);

    let dry = fixture
        .gate
        .confirm_tool(
            &ConfirmAiToolRequest {
                dry_run: true,
                ..request.clone()
            },
            &caller,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(fixture.gate.confirmations().pending_count(), 1);

    let executed = fixture.gate.confirm_tool(&request, &caller).unwrap();
    assert!(!executed.dry_run);
    assert_eq!(executed.tool, "remove_skills");
    assert_eq!(executed.arguments, names);
    assert_eq!(fixture.gate.confirmations().pending_count(), 0);
    assert_eq!(
        fixture
            .gate
            .confirm_tool(&request, &caller)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let expired = fixture
        .gate
        .propose_tool("remove_skills", names.clone(), &caller, None, None, None)
        .unwrap();
    fixture.env.clock.advance(ChronoDuration::seconds(601));
    assert_eq!(
        fixture
            .gate
            .confirm_tool(
                &ConfirmAiToolRequest {
                    confirmation_id: expired.confirmation.confirmation_id,
                    consent_id: None,
                    dry_run: false,
                },
                &caller,
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fixture.gate.confirmations().pending_count(), 0);

    let restart_pending = fixture
        .gate
        .propose_tool("remove_skills", names, &caller, None, None, None)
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
            .confirm_tool(
                &ConfirmAiToolRequest {
                    confirmation_id: restart_pending.confirmation.confirmation_id,
                    consent_id: None,
                    dry_run: false,
                },
                &caller,
            )
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert!(fixture.env.http.requests().is_empty());
}

#[test]
fn persisted_pending_and_egress_receipts_strip_executable_and_secret_data() {
    let env = TestEnvironment::new().unwrap();
    let pending = AiPendingTool {
        args: BTreeMap::from([("names".to_string(), json!(["demo"]))]),
        confirmation: ToolConfirmationReceipt {
            confirmation_id: "cfr_matrix_secret".to_string(),
            expires_at: env.clock.now(),
            requires_high_risk_ack: true,
            summary: Some("delete demo".to_string()),
        },
        egress_consent: None,
        preview: Some(json!({"would_delete": ["demo"]})),
        tool: "remove_skills".to_string(),
    };
    let history = pending_history_from_tool(&pending);
    assert!(!history.confirmable);
    let history_json = serde_json::to_string(&history).unwrap();
    assert!(!history_json.contains("confirmation_id"));
    assert!(!history_json.contains("cfr_matrix_secret"));

    let store = AiPrefsStore::new(env.paths.clone(), env.clock.clone());
    store
        .append_turn(
            AiChatTurn {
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
            },
            false,
        )
        .unwrap();
    store
        .attach_extra(
            "pending",
            json!({
                "tool": "remove_skills",
                "args": {"names": ["demo"]},
                "summary": "delete demo",
                "confirmable": true,
                "confirmation_id": "cfr_extra_secret"
            }),
            false,
        )
        .unwrap();
    let prefs_bytes = fs::read_to_string(store.prefs_path()).unwrap();
    assert!(!prefs_bytes.contains("confirmation_id"));
    assert!(!prefs_bytes.contains("cfr_extra_secret"));
    let loaded = store.load().unwrap();
    let persisted = loaded.history[0].pending.as_ref().unwrap();
    assert!(!persisted.confirmable);
    assert!(!serde_json::to_string(&loaded)
        .unwrap()
        .contains("confirmation_id"));

    let mut builder = EgressReceiptBuilder::new(
        "https://user:test-password@api.example.invalid/v1?token=query-secret",
        "deepseek-chat",
        vec!["user_prompt".to_string()],
        vec![
            "https://user:test-password@example.invalid/doc?token=query-secret".to_string(),
            "file:///etc/passwd".to_string(),
        ],
    );
    builder
        .add_local_read("notes.txt", 12)
        .add_tool_proposed("fetch_url")
        .add_tool_executed("fetch_url")
        .add_confirmation(
            "fetch_url",
            AiConfirmationState::Consumed,
            Some(env.clock.now()),
        );
    let receipt = builder.build();
    let receipt_json = serde_json::to_string(&receipt).unwrap();
    assert_eq!(receipt.model_endpoint, "https://api.example.invalid");
    assert_eq!(
        receipt.network_targets,
        vec!["https://example.invalid/doc".to_string()]
    );
    for forbidden in [
        "test-password",
        "query-secret",
        "/etc/passwd",
        "confirmation_id",
    ] {
        assert!(
            !receipt_json.contains(forbidden),
            "receipt leaked {forbidden}"
        );
    }
}

fn assert_request_has_no_confirmation_id<T>(request: T)
where
    T: Serialize + DeserializeOwned,
{
    let mut value = serde_json::to_value(&request).unwrap();
    assert!(!value.as_object().unwrap().contains_key("confirmation_id"));
    value
        .as_object_mut()
        .unwrap()
        .insert("confirmation_id".to_string(), json!("cfr_forged"));
    assert!(
        serde_json::from_value::<T>(value).is_err(),
        "confirmation_id must be rejected as an unknown request field"
    );
}

fn parse_wire<T: DeserializeOwned>(value: &str) -> Option<T> {
    serde_json::from_value(Value::String(value.to_string())).ok()
}

fn remote_status_is_terminal(status: AiRemoteStatus) -> bool {
    match status {
        AiRemoteStatus::ConsentRequired | AiRemoteStatus::Running => false,
        AiRemoteStatus::Completed
        | AiRemoteStatus::Cancelled
        | AiRemoteStatus::Expired
        | AiRemoteStatus::Failed => true,
    }
}

fn tool_run_state_is_terminal(state: AiToolRunState) -> bool {
    match state {
        AiToolRunState::Queued
        | AiToolRunState::AwaitingEgressConsent
        | AiToolRunState::Running => false,
        AiToolRunState::Succeeded
        | AiToolRunState::Failed
        | AiToolRunState::Cancelled
        | AiToolRunState::Expired
        | AiToolRunState::Blocked => true,
    }
}

fn confirmation_state_is_closed(state: AiConfirmationState) -> bool {
    match state {
        AiConfirmationState::Pending | AiConfirmationState::Confirmed => false,
        AiConfirmationState::NotRequired
        | AiConfirmationState::Rejected
        | AiConfirmationState::Expired
        | AiConfirmationState::Consumed
        | AiConfirmationState::Cancelled => true,
    }
}

#[test]
fn request_contracts_and_state_enums_are_closed() {
    assert_request_has_no_confirmation_id(AiFeedbackRequest {
        allow_tools: false,
        consent_id: None,
        dry_run: false,
        images: Vec::new(),
        inventory: None,
        message: "hello".to_string(),
        session_id: Some("session-1".to_string()),
    });
    assert_request_has_no_confirmation_id(AiRunRequest {
        consent_id: None,
        dry_run: false,
        inventory: None,
        kind: AiRunKind::Advise,
        prompt: None,
        session_id: Some("session-1".to_string()),
        turn_extras: BTreeMap::new(),
    });
    assert_request_has_no_confirmation_id(SendAiMessageRequest {
        consent_id: None,
        dry_run: false,
        messages: vec![AiChatMessage {
            content: "hello".to_string(),
            images: Vec::new(),
            role: "user".to_string(),
        }],
        session_id: "session-1".to_string(),
        turn_extras: BTreeMap::new(),
    });

    let remote_wires = [
        ("consent_required", false),
        ("running", false),
        ("completed", true),
        ("cancelled", true),
        ("expired", true),
        ("failed", true),
    ];
    for (wire, terminal) in remote_wires {
        let state: AiRemoteStatus = parse_wire(wire).unwrap();
        assert_eq!(remote_status_is_terminal(state), terminal, "{wire}");
    }
    assert!(parse_wire::<AiRemoteStatus>("done").is_none());

    let tool_wires = [
        ("queued", false),
        ("awaiting_egress_consent", false),
        ("running", false),
        ("succeeded", true),
        ("failed", true),
        ("cancelled", true),
        ("expired", true),
        ("blocked", true),
    ];
    for (wire, terminal) in tool_wires {
        let state: AiToolRunState = parse_wire(wire).unwrap();
        assert_eq!(tool_run_state_is_terminal(state), terminal, "{wire}");
    }
    assert!(parse_wire::<AiToolRunState>("completed").is_none());

    let confirmation_wires = [
        ("not_required", true),
        ("pending", false),
        ("confirmed", false),
        ("rejected", true),
        ("expired", true),
        ("consumed", true),
        ("cancelled", true),
    ];
    for (wire, closed) in confirmation_wires {
        let state: AiConfirmationState = parse_wire(wire).unwrap();
        assert_eq!(confirmation_state_is_closed(state), closed, "{wire}");
    }
    assert!(parse_wire::<AiConfirmationState>("unknown").is_none());
    assert!(parse_wire::<AiEgressKind>("unknown").is_none());
    assert!(parse_wire::<AiToolRisk>("unknown").is_none());
}
