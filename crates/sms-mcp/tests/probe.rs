use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http::{header, HeaderName};
use serde_json::{json, Value};
use sms_contracts::snapshot::EndpointRecord;
use sms_foundation::process::SystemProcessRunner;
use sms_foundation::{CancellationToken, FakeHttpClient, FakeSecretStore, ReqwestHttpClient};
use sms_mcp::probe::{
    classify_endpoint_probe, classify_endpoint_result, endpoint_exit_code, not_run_endpoint_result,
    probe_endpoint, probe_endpoint_record, probe_http, probe_mcp, probe_state, probe_summary,
    ENDPOINT_FAILED, ENDPOINT_NOT_RUN, ENDPOINT_OK, PROBE_STATE_FAILED, PROBE_STATE_NOT_PROBED,
    PROBE_STATE_OK,
};
use sms_mcp::probe_endpoint_profile;
use sms_mcp::transport::{ProbeContext, ProbeResult, ProbeSpec, UrlPolicy};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SYNTHETIC_TOKEN: &str = "synthetic-test-token";
const SYNTHETIC_SESSION: &str = "synthetic-session-1";

fn request_json(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

fn header_is(request: &Request, name: HeaderName, expected: &str) -> bool {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        == Some(expected)
}

fn initialize_response(session: Option<&str>) -> ResponseTemplate {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "serverInfo": {"name": "synthetic-server"}
        }
    })
    .to_string();
    let mut response = ResponseTemplate::new(200).set_body_string(body);
    if let Some(session) = session {
        response = response.insert_header("Mcp-Session-Id", session);
    }
    response
}

fn tools_response(names: &[&str]) -> ResponseTemplate {
    let tools: Vec<Value> = names.iter().map(|name| json!({"name": name})).collect();
    let body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {"tools": tools}
    })
    .to_string();
    ResponseTemplate::new(200).set_body_string(body)
}

fn relaxed_spec(server: &MockServer) -> ProbeSpec {
    ProbeSpec::http(format!("{}/mcp", server.uri()))
        .with_url_policy(UrlPolicy::Relaxed)
        .with_token(SYNTHETIC_TOKEN)
}

#[test]
fn probe_state_and_endpoint_contract_helpers() {
    let ok = ProbeResult::default();
    assert_eq!(probe_state(&ok), PROBE_STATE_OK);
    assert_eq!(classify_endpoint_probe(&ok), ENDPOINT_OK);

    let failed = ProbeResult::failed("connect failed");
    assert_eq!(probe_state(&failed), PROBE_STATE_FAILED);
    assert_eq!(classify_endpoint_probe(&failed), ENDPOINT_FAILED);

    let not_run = ProbeResult::not_probed();
    assert_eq!(probe_state(&not_run), PROBE_STATE_NOT_PROBED);
    assert_eq!(classify_endpoint_probe(&not_run), ENDPOINT_NOT_RUN);

    let not_run_result = not_run_endpoint_result("synthetic", "Synthetic");
    assert_eq!(classify_endpoint_result(&not_run_result), ENDPOINT_NOT_RUN);
    assert_eq!(endpoint_exit_code(&not_run_result), 0);

    let failed_result = sms_contracts::diagnostics::EndpointProbeResult {
        checked_at: None,
        error: Some("failed".to_string()),
        http_status: Some(503),
        key: "synthetic".to_string(),
        latency_ms: Some(10),
        name: "Synthetic".to_string(),
        state: ENDPOINT_FAILED.to_string(),
    };
    assert_eq!(endpoint_exit_code(&failed_result), 1);
    let ok_result = sms_contracts::diagnostics::EndpointProbeResult {
        state: ENDPOINT_OK.to_string(),
        error: None,
        ..failed_result.clone()
    };
    let summary = probe_summary(&[ok_result, failed_result, not_run_result]);
    assert_eq!(summary.total, 3);
    assert_eq!(summary.ok, 1);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.not_run, 1);
}

#[tokio::test]
async fn http_probe_full_handshake_uses_session_and_bearer() {
    let server = MockServer::start().await;
    let methods = Arc::new(Mutex::new(Vec::new()));
    let seen = methods.clone();
    Mock::given(any())
        .respond_with(move |request: &Request| {
            if request.url.path() != "/mcp" {
                return ResponseTemplate::new(404);
            }
            let expected_auth = format!("Bearer {SYNTHETIC_TOKEN}");
            if !header_is(request, header::AUTHORIZATION, &expected_auth) {
                return ResponseTemplate::new(401);
            }
            let payload = request_json(request);
            let method = payload
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            seen.lock().unwrap().push(method.clone());
            match method.as_str() {
                "initialize" => initialize_response(Some(SYNTHETIC_SESSION)),
                "notifications/initialized" => {
                    if header_is(
                        request,
                        HeaderName::from_static("mcp-session-id"),
                        SYNTHETIC_SESSION,
                    ) {
                        ResponseTemplate::new(202)
                    } else {
                        ResponseTemplate::new(400)
                    }
                }
                "tools/list" => {
                    if !header_is(
                        request,
                        HeaderName::from_static("mcp-session-id"),
                        SYNTHETIC_SESSION,
                    ) {
                        return ResponseTemplate::new(400);
                    }
                    tools_response(&["beta", "alpha"])
                }
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;

    let result = probe_endpoint(
        "synthetic-key",
        "Synthetic Endpoint",
        &relaxed_spec(&server),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert_eq!(result.state, ENDPOINT_OK, "{:?}", result.error);
    assert_eq!(result.key, "synthetic-key");
    assert_eq!(result.name, "Synthetic Endpoint");
    assert_eq!(result.http_status, Some(200));
    assert!(result.error.is_none());
    assert!(result.checked_at.is_some());
    assert!(result.latency_ms.is_some());
    assert_eq!(
        *methods.lock().unwrap(),
        vec!["initialize", "notifications/initialized", "tools/list"]
    );
    let summary = probe_summary(std::slice::from_ref(&result));
    assert_eq!(summary.ok, 1);
    assert_eq!(summary.failed, 0);
}

#[tokio::test]
async fn http_probe_maps_auth_required_without_retry() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    Mock::given(any())
        .respond_with(move |_request: &Request| {
            seen.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(401).set_body_string("unauthorized")
        })
        .mount(&server)
        .await;
    let mut spec = relaxed_spec(&server).with_retries(3);
    spec.token = Some("synthetic-wrong-token".to_string());
    let result = probe_endpoint(
        "auth-key",
        "Auth Endpoint",
        &spec,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert_eq!(result.state, ENDPOINT_FAILED);
    assert_eq!(result.http_status, Some(401));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let error = result.error.as_ref().unwrap();
    assert!(error.contains("authentication required"));
    assert!(error.contains("401"));
    assert_eq!(endpoint_exit_code(&result), 1);
}

#[tokio::test]
async fn http_probe_retries_transient_503_within_shared_deadline() {
    let server = MockServer::start().await;
    let initialize_calls = Arc::new(AtomicUsize::new(0));
    let seen = initialize_calls.clone();
    Mock::given(any())
        .respond_with(move |request: &Request| {
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => {
                    let call = seen.fetch_add(1, Ordering::SeqCst);
                    if call == 0 {
                        ResponseTemplate::new(503).set_body_string("busy")
                    } else {
                        initialize_response(None)
                    }
                }
                Some("notifications/initialized") => ResponseTemplate::new(202),
                Some("tools/list") => tools_response(&["ping"]),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let result = probe_http(
        &relaxed_spec(&server).with_retries(1),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(4),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert_eq!(result.tool_names, vec!["ping"]);
    assert_eq!(initialize_calls.load(Ordering::SeqCst), 2);

    initialize_calls.store(0, Ordering::SeqCst);
    let profile = json!({
        "name": "Profile Retry",
        "url": format!("{}/mcp", server.uri()),
        "transport": "streamable-http",
        "url_policy": "relaxed",
        "auth_mode": "none",
        "probe_timeout": 4,
        "probe_retries": 1
    });
    let secrets = FakeSecretStore::new();
    let result = probe_endpoint_profile(
        &profile,
        &secrets,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(4),
    )
    .await;
    assert_eq!(result.state, ENDPOINT_OK, "{:?}", result.error);
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(initialize_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn http_probe_shared_deadline_caps_slow_retries() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    Mock::given(any())
        .respond_with(move |_request: &Request| {
            seen.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(503)
                .set_delay(Duration::from_millis(80))
                .set_body_string("busy")
        })
        .mount(&server)
        .await;
    let started = Instant::now();
    let result = probe_http(
        &relaxed_spec(&server).with_retries(5),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(150),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(result.error.contains("timed out"), "{}", result.error);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(calls.load(Ordering::SeqCst) <= 2);
}

#[tokio::test]
async fn http_probe_maps_jsonrpc_protocol_error_without_retry() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    Mock::given(any())
        .respond_with(move |_request: &Request| {
            seen.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_string(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "error": {"code": -32600, "message": "bad request"}
                })
                .to_string(),
            )
        })
        .mount(&server)
        .await;
    let result = probe_http(
        &relaxed_spec(&server).with_retries(3),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(result.error.contains("protocol error"));
    assert!(result.error.contains("bad request"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn http_probe_decodes_sse_responses() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => ResponseTemplate::new(200)
                    .insert_header("Content-Type", "text/event-stream")
                    .set_body_string(
                        "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n\n",
                    ),
                Some("notifications/initialized") => ResponseTemplate::new(202),
                Some("tools/list") => ResponseTemplate::new(200)
                    .insert_header("Content-Type", "text/event-stream")
                    .set_body_string(
                        "data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"sse_tool\"}]}}\n\n",
                    ),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let result = probe_http(
        &relaxed_spec(&server),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert_eq!(result.tool_names, vec!["sse_tool"]);
}

#[tokio::test]
async fn http_probe_enforces_strict_url_policy() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => initialize_response(None),
                Some("notifications/initialized") => ResponseTemplate::new(202),
                Some("tools/list") => tools_response(&["strict_tool"]),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let strict = ProbeSpec::http(format!("{}/mcp", server.uri()));
    let rejected = probe_http(
        &strict,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(!rejected.initialize_ok);
    assert!(rejected.error.contains("HTTPS"));
    assert!(server.received_requests().await.unwrap().is_empty());

    let relaxed = probe_http(
        &strict.with_url_policy(UrlPolicy::Relaxed),
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(relaxed.initialize_ok, "{}", relaxed.error);
    assert!(relaxed.tools_list_ok, "{}", relaxed.error);
}

#[tokio::test]
async fn http_probe_reports_response_size_limit() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => initialize_response(None),
                Some("notifications/initialized") => ResponseTemplate::new(202),
                Some("tools/list") => ResponseTemplate::new(200).set_body_string(format!(
                    "{}{}",
                    "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"",
                    "x".repeat(2_000)
                )),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let mut spec = relaxed_spec(&server);
    spec.max_response_bytes = 256;
    let result = probe_http(
        &spec,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(!result.tools_list_ok);
    assert!(result.output_truncated);
    assert!(result.error.contains("size limit"), "{}", result.error);
}

#[tokio::test]
async fn http_probe_maps_network_errors_and_unknown_transport() {
    let http = Arc::new(FakeHttpClient::new());
    http.push_error(sms_contracts::AppError::new(
        sms_contracts::ErrorCode::NetworkError,
        "connection failed",
    ));
    let context = ProbeContext::new(http, Arc::new(SystemProcessRunner::new()));
    let mut spec = ProbeSpec::http("http://127.0.0.1:9/mcp");
    spec.url_policy = UrlPolicy::Relaxed;
    let result = probe_http(
        &spec,
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(result.error.contains("connection failed"));

    let mut unknown = ProbeSpec::http("http://127.0.0.1:9/mcp");
    unknown.transport = "carrier-pigeon".to_string();
    let result = probe_mcp(
        &unknown,
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(result.error.contains("unsupported transport"));
}

#[tokio::test]
async fn probe_endpoint_record_uses_contract_dto() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            let expected_auth = format!("Bearer {SYNTHETIC_TOKEN}");
            if !header_is(request, header::AUTHORIZATION, &expected_auth) {
                return ResponseTemplate::new(401);
            }
            let payload = request_json(request);
            match payload.get("method").and_then(Value::as_str) {
                Some("initialize") => initialize_response(None),
                Some("notifications/initialized") => ResponseTemplate::new(202),
                Some("tools/list") => tools_response(&["record_tool"]),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let record = EndpointRecord {
        args: Vec::new(),
        auth_mode: "token".to_string(),
        auth_ref: None,
        command: None,
        key: "record-key".to_string(),
        legacy_names: Vec::new(),
        mcp_attach: Vec::new(),
        name: "Record Endpoint".to_string(),
        required_yaml: None,
        transport: "streamable-http".to_string(),
        url: Some(format!("{}/mcp", server.uri())),
    };
    let record_probe = probe_endpoint_record(
        &record,
        Some(SYNTHETIC_TOKEN),
        &ProbeContext::new(
            Arc::new(ReqwestHttpClient::trusted()),
            Arc::new(SystemProcessRunner::new()),
        ),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(6),
    )
    .await;
    // Record probing follows the strict production URL policy; local test
    // endpoints use the explicit relaxed ProbeSpec below.
    assert_eq!(record_probe.state, ENDPOINT_FAILED);
    assert!(record_probe
        .error
        .as_deref()
        .unwrap_or("")
        .contains("HTTPS"));

    let mut local = relaxed_spec(&server);
    local.url = record.url.clone().unwrap_or_default();
    let result = probe_endpoint(
        &record.key,
        &record.name,
        &local,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(6),
    )
    .await;
    assert_eq!(result.state, ENDPOINT_OK, "{:?}", result.error);
    assert_eq!(result.http_status, Some(200));
    assert_eq!(classify_endpoint_result(&result), ENDPOINT_OK);
    assert_eq!(endpoint_exit_code(&result), 0);
}
