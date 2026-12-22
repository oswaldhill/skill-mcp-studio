use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{TimeZone, Utc};
use futures_util::StreamExt;
use serde_json::Value;
use sms_ai::AiConfig;
use sms_ai::{client_for_endpoint, AiClient, AiClientProfile, ChatOptions, StreamOptions};
use sms_contracts::AiChatMessage;
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::{
    CancellationToken, Clock, FakeClock, HttpClient, HttpRequest, HttpStreamResponse,
    ReqwestHttpClient, SecretValue,
};
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TEST_KEY: &str = "dummy-api-token-for-tests";

fn config_for(base_url: String) -> AiConfig {
    AiConfig {
        enabled: true,
        base_url,
        api_key: SecretValue::from_utf8(TEST_KEY),
        model: "deepseek-chat".to_string(),
        max_tokens: 123,
        temperature: 0.2,
        context_window: None,
        max_output_tokens: None,
        permissions: Default::default(),
    }
}

fn fake_clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
    ))
}

fn messages() -> Vec<AiChatMessage> {
    vec![AiChatMessage {
        content: "hello".to_string(),
        images: Vec::new(),
        role: "user".to_string(),
    }]
}

#[tokio::test]
async fn openai_chat_parses_reasoning_tool_calls_and_payload() {
    let server = MockServer::start().await;
    let body = r#"{
      "choices": [{
        "message": {
          "content": "<think>plan</think>Hello",
          "reasoning_content": "explicit",
          "tool_calls": [{
            "id": "c1",
            "type": "function",
            "function": {"name": "list_skills", "arguments": "{\"keyword\":\"x\"}"}
          }]
        },
        "finish_reason": "tool_calls"
      }],
      "usage": {
        "prompt_tokens": 10,
        "completion_tokens": 5,
        "total_tokens": 15,
        "completion_tokens_details": {"reasoning_tokens": 3}
      }
    }"#;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", format!("Bearer {TEST_KEY}")))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .expect(1)
        .mount(&server)
        .await;
    let clock = fake_clock();
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), clock.clone());
    let config = config_for(format!("{}/v1", server.uri()));
    let completion = client
        .send_chat(
            &config,
            &messages(),
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(completion.text, "Hello");
    assert!(completion.reasoning.contains("explicit"));
    assert!(completion.reasoning.contains("plan"));
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].name, "list_skills");
    assert_eq!(
        completion.tool_calls[0].parse_arguments().unwrap()["keyword"],
        Value::String("x".to_string())
    );
    assert_eq!(completion.tokens["in"], Value::from(10));
    assert_eq!(completion.tokens["reasoning"], Value::from(3));
    assert_eq!(completion.finish_reason.as_deref(), Some("tool_calls"));

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let payload: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(payload["stream"], Value::Bool(false));
    assert_eq!(payload["max_tokens"], Value::from(123));
    assert_eq!(payload["model"], Value::from("deepseek-chat"));
    assert!(!String::from_utf8_lossy(&requests[0].body).contains(TEST_KEY));
}

#[tokio::test]
async fn stream_chat_emits_ordered_sse_events_and_accumulates_tools() {
    let server = MockServer::start().await;
    let body = concat!(
        ": keepalive\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"<thi\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"nk>think</think>answer\"}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",",
        "\"function\":{\"name\":\"list_skills\",\"arguments\":\"{\\\"keyword\\\":\"}}]}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
        "\"function\":{\"arguments\":\"\\\"pdf\\\"}\"}}]}}]}\r\n\r\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],",
        "\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2,\"total_tokens\":6}}\r\n\r\n",
        "data: [DONE]\r\n\r\n"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("accept", "text/event-stream"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), fake_clock());
    let config = config_for(format!("{}/v1", server.uri()));
    let mut seen = Vec::new();
    let result = client
        .stream_chat(
            &config,
            &messages(),
            StreamOptions::default(),
            CancellationToken::new(),
            |event| seen.push(event),
        )
        .await
        .unwrap();
    assert!(result.done);
    assert_eq!(result.reasoning, "think");
    assert_eq!(result.text, "answer");
    assert_eq!(result.tool_calls.len(), 1);
    assert_eq!(result.tool_calls[0].id, "c1");
    assert_eq!(result.tool_calls[0].name, "list_skills");
    assert_eq!(
        result.tool_calls[0].parse_arguments().unwrap()["keyword"],
        Value::String("pdf".to_string())
    );
    assert_eq!(result.tokens["total"], Value::from(6));
    let kinds: Vec<&str> = seen.iter().map(|event| event.kind.as_str()).collect();
    assert_eq!(kinds, vec!["reasoning", "content", "done"]);
    assert!(seen.windows(2).all(|pair| pair[0].offset <= pair[1].offset));
}

#[tokio::test]
async fn upstream_and_non_json_errors_never_leak_api_key() {
    let server = MockServer::start().await;
    let fragment = &TEST_KEY[..8];
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!(
            "{{\"error\":{{\"message\":\"invalid key {TEST_KEY} partial {fragment} Bearer leaked-token\"}}}}"
        )))
        .mount(&server)
        .await;
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), fake_clock());
    let config = config_for(format!("{}/v1", server.uri()));
    let error = client
        .send_chat(
            &config,
            &messages(),
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    let text = error.to_string();
    assert!(!text.contains(TEST_KEY));
    assert!(!text.contains(fragment));
    assert!(!text.contains("leaked-token"));
    assert!(text.contains("[REDACTED]"));

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>not-json-body</html>"))
        .mount(&server)
        .await;
    let config = config_for(format!("{}/v1", server.uri()));
    let error = client
        .send_chat(
            &config,
            &messages(),
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("non-JSON"));
    assert!(!error.message.contains("not-json-body"));
}

#[derive(Clone)]
struct StallingSseClient;

#[async_trait]
impl HttpClient for StallingSseClient {
    async fn send(
        &self,
        _request: HttpRequest,
        _cancel: CancellationToken,
    ) -> Result<sms_foundation::HttpResponse, AppError> {
        unreachable!("stream cancellation test only uses send_stream")
    }

    async fn send_stream(
        &self,
        _request: HttpRequest,
        _cancel: CancellationToken,
    ) -> Result<HttpStreamResponse, AppError> {
        let first =
            Bytes::from_static(b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n");
        let body = futures_util::stream::once(async move { Ok(first) })
            .chain(futures_util::stream::pending::<Result<Bytes, AppError>>());
        Ok(HttpStreamResponse {
            status: 200,
            headers: http::HeaderMap::new(),
            body: Box::pin(body),
        })
    }
}

#[tokio::test]
async fn stream_chat_cancellation_stops_the_body_task() {
    let client = AiClient::new(Arc::new(StallingSseClient), fake_clock());
    let config = config_for("https://api.example.invalid/v1".to_string());
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let result = client
            .stream_chat(
                &config,
                &messages(),
                StreamOptions::default(),
                task_cancel,
                move |event| {
                    let _ = sender.send(event);
                },
            )
            .await;
        result
    });
    let first = tokio::time::timeout(Duration::from_secs(1), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.kind, "content");
    assert_eq!(first.text, "hello");
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .unwrap()
        .unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("cancelled"));
}

#[tokio::test]
async fn stream_error_events_redact_key_fragments() {
    let server = MockServer::start().await;
    let fragment = &TEST_KEY[..8];
    let body = format!("data: {{\"error\":{{\"message\":\"stream failed {fragment}\"}}}}\n\n");
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), fake_clock());
    let config = config_for(format!("{}/v1", server.uri()));
    let mut seen = Vec::new();
    let error = client
        .stream_chat(
            &config,
            &messages(),
            StreamOptions::default(),
            CancellationToken::new(),
            |event| seen.push(event),
        )
        .await
        .unwrap_err();
    assert!(!error.message.contains(fragment));
    assert!(error.message.contains("[REDACTED]"));
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].kind, "error");
    assert!(!seen[0].text.contains(fragment));
    assert!(seen[0].text.contains("[REDACTED]"));
}

#[tokio::test]
async fn list_models_sorts_dedupes_and_reports_clock() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"data":[{"id":"zeta"},{"id":"alpha"},{"id":"zeta"}]}"#),
        )
        .expect(1)
        .mount(&server)
        .await;
    let clock = fake_clock();
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), clock.clone());
    let config = config_for(format!("{}/v1", server.uri()));
    let list = client
        .list_models(&config, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(list.models, vec!["alpha", "zeta"]);
    assert_eq!(list.source, "remote");
    assert_eq!(list.refreshed_at, clock.now());
}

#[tokio::test]
async fn timeout_cancel_and_connection_failure_are_sanitized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(250))
                .set_body_string("{}"),
        )
        .mount(&server)
        .await;
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), fake_clock());
    let config = config_for(format!("{}/v1", server.uri()));
    let slow = ChatOptions {
        timeout: Duration::from_millis(40),
        ..ChatOptions::default()
    };
    let error = client
        .send_chat(&config, &messages(), slow, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("timed out"));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = client
        .send_chat(&config, &messages(), ChatOptions::default(), cancelled)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("cancelled"));

    let dead = MockServer::start().await;
    let dead_uri = dead.uri();
    drop(dead);
    let dead_config = config_for(format!("{dead_uri}/v1"));
    let error = client
        .send_chat(
            &dead_config,
            &messages(),
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(!error.to_string().contains(TEST_KEY));
}

#[tokio::test]
async fn local_model_profile_routes_loopback_and_works_with_wiremock() {
    let clock = fake_clock();
    let local = client_for_endpoint(
        Arc::new(ReqwestHttpClient::trusted()),
        Arc::new(ReqwestHttpClient::local_model()),
        clock.clone(),
        "http://127.0.0.1:9000/v1",
    )
    .unwrap();
    assert_eq!(local.profile(), AiClientProfile::LocalModel);
    let remote = client_for_endpoint(
        Arc::new(ReqwestHttpClient::trusted()),
        Arc::new(ReqwestHttpClient::local_model()),
        clock.clone(),
        "https://api.example.invalid/v1",
    )
    .unwrap();
    assert_eq!(remote.profile(), AiClientProfile::Trusted);

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"choices":[{"message":{"content":"local ok"},"finish_reason":"stop"}]}"#,
        ))
        .expect(1)
        .mount(&server)
        .await;
    let config = config_for(format!("{}/v1", server.uri()));
    let result = local
        .send_chat(
            &config,
            &messages(),
            ChatOptions::default(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(result.text, "local ok");
}

#[tokio::test]
async fn test_connection_reports_failure_without_leaking_key() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(500).set_body_string(format!("not-json {TEST_KEY}")))
        .mount(&server)
        .await;
    let client = AiClient::new(Arc::new(ReqwestHttpClient::trusted()), fake_clock());
    let config = config_for(format!("{}/v1", server.uri()));
    let result = client
        .test_connection(&config, CancellationToken::new())
        .await
        .unwrap();
    assert!(!result.ok);
    assert!(!result.error.unwrap_or_default().contains(TEST_KEY));
    assert!(result.latency_ms.is_some());
}
