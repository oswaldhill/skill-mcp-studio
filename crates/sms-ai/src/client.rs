use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use http::{HeaderMap, HeaderValue, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sms_contracts::{
    AiChatMessage, AiModelList, AiModelProbeResult, AiModelSpec, AiStreamEvent, AiTestResult,
    AppError, ErrorCode,
};
use sms_foundation::{
    CancellationToken, Clock, HttpClient, HttpRequest, HttpResponse, ReqwestHttpClient,
};
use url::Url;
use zeroize::Zeroizing;

use crate::config::{host_is_loopback, parse_base_url, AiConfig};
use crate::sse::{SseParser, StreamKind, ThinkSplitter, ToolCallAccumulator};

pub use crate::sse::ToolCall;

const MAX_MODEL_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_CHAT_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_STREAM_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_PROBE_STEPS: &[u64] = &[32_000, 64_000, 128_000, 256_000, 512_000, 900_000];
const MAX_PROBE_STEP_CHARS: u64 = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiClientProfile {
    Trusted,
    LocalModel,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub total: u64,
    pub reasoning: u64,
}

impl TokenUsage {
    pub fn from_value(usage: &Value) -> Self {
        let input = usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let output = usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total = usage
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(input.saturating_add(output));
        let reasoning = usage
            .get("completion_tokens_details")
            .and_then(Value::as_object)
            .and_then(|details| details.get("reasoning_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        Self {
            input,
            output,
            total,
            reasoning,
        }
    }

    pub fn to_map(&self) -> BTreeMap<String, Value> {
        let mut map = BTreeMap::new();
        map.insert("in".to_string(), Value::from(self.input));
        map.insert("out".to_string(), Value::from(self.output));
        map.insert("total".to_string(), Value::from(self.total));
        map.insert("reasoning".to_string(), Value::from(self.reasoning));
        map
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatCompletion {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub tokens: BTreeMap<String, Value>,
    pub usage: Value,
    pub raw_message: Value,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AiChatStreamResult {
    pub done: bool,
    pub events: Vec<AiStreamEvent>,
    pub finish_reason: Option<String>,
    pub reasoning: String,
    pub text: String,
    pub tokens: BTreeMap<String, Value>,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct ChatOptions {
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub timeout: Duration,
    pub tools: Option<Vec<Value>>,
}

impl Default for ChatOptions {
    fn default() -> Self {
        Self {
            max_tokens: None,
            temperature: None,
            timeout: DEFAULT_CHAT_TIMEOUT,
            tools: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StreamOptions {
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    pub timeout: Duration,
    pub tools: Option<Vec<Value>>,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self {
            max_tokens: None,
            temperature: None,
            timeout: DEFAULT_STREAM_TIMEOUT,
            tools: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProbeOptions {
    pub steps: Vec<u64>,
    pub timeout: Duration,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            steps: DEFAULT_PROBE_STEPS.to_vec(),
            timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

impl ProbeOptions {
    pub fn with_steps(steps: Vec<u64>) -> Self {
        Self {
            steps,
            timeout: DEFAULT_PROBE_TIMEOUT,
        }
    }
}

#[derive(Clone)]
pub struct AiClient {
    http: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
    profile: AiClientProfile,
}

impl AiClient {
    pub fn new(http: Arc<dyn HttpClient>, clock: Arc<dyn Clock>) -> Self {
        Self {
            http,
            clock,
            profile: AiClientProfile::Trusted,
        }
    }

    pub fn local(http: Arc<dyn HttpClient>, clock: Arc<dyn Clock>) -> Self {
        Self {
            http,
            clock,
            profile: AiClientProfile::LocalModel,
        }
    }

    pub fn with_profile(
        http: Arc<dyn HttpClient>,
        clock: Arc<dyn Clock>,
        profile: AiClientProfile,
    ) -> Self {
        Self {
            http,
            clock,
            profile,
        }
    }

    pub fn profile(&self) -> AiClientProfile {
        self.profile
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    pub fn reqwest(local_model: bool, clock: Arc<dyn Clock>) -> Self {
        if local_model {
            Self::local(Arc::new(ReqwestHttpClient::local_model()), clock)
        } else {
            Self::new(Arc::new(ReqwestHttpClient::trusted()), clock)
        }
    }

    pub async fn send_chat(
        &self,
        config: &AiConfig,
        messages: &[AiChatMessage],
        options: ChatOptions,
        cancel: CancellationToken,
    ) -> Result<ChatCompletion, AppError> {
        let url = build_endpoint_url(&config.base_url, "/chat/completions")?;
        let mut payload = build_chat_payload(
            config,
            messages,
            options.max_tokens,
            options.temperature,
            options.tools.as_deref(),
        )?;
        if let Some(object) = payload.as_object_mut() {
            object.insert("stream".to_string(), Value::Bool(false));
        }
        let headers = build_headers(config, false)?;
        let request = self.build_request(
            Method::POST,
            url,
            headers,
            Some(payload.to_string().into_bytes()),
            options.timeout,
        );
        let response = self
            .http
            .send(request, cancel)
            .await
            .map_err(|error| sanitize_app_error(error, &config.api_key))?;
        self.parse_chat_response(response, config)
    }

    pub async fn stream_chat<F>(
        &self,
        config: &AiConfig,
        messages: &[AiChatMessage],
        options: StreamOptions,
        cancel: CancellationToken,
        mut on_event: F,
    ) -> Result<AiChatStreamResult, AppError>
    where
        F: FnMut(AiStreamEvent),
    {
        let url = build_endpoint_url(&config.base_url, "/chat/completions")?;
        let mut payload = build_chat_payload(
            config,
            messages,
            options.max_tokens,
            options.temperature,
            options.tools.as_deref(),
        )?;
        if let Some(object) = payload.as_object_mut() {
            object.insert("stream".to_string(), Value::Bool(true));
        }
        let headers = build_headers(config, true)?;
        let request = self.build_request(
            Method::POST,
            url,
            headers,
            Some(payload.to_string().into_bytes()),
            options.timeout,
        );
        let response = self
            .http
            .send_stream(request, cancel.clone())
            .await
            .map_err(|error| sanitize_app_error(error, &config.api_key))?;
        if !(200..300).contains(&response.status) {
            let body = collect_stream_body(response.body, &cancel).await;
            return Err(http_status_error(response.status, &body, &config.api_key));
        }
        let mut body = response.body;
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        loop {
            let next = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    return Err(network_error("request cancelled"));
                }
                next = body.next() => next,
            };
            let Some(item) = next else {
                break;
            };
            let bytes = item.map_err(|error| sanitize_app_error(error, &config.api_key))?;
            let produced = parser.push_bytes(&bytes);
            for event in produced {
                let event = sanitize_stream_event(event, &config.api_key);
                on_event(event.clone());
                events.push(event);
            }
            if parser.is_done() {
                break;
            }
        }
        let tail = parser.finish();
        for event in tail {
            let event = sanitize_stream_event(event, &config.api_key);
            on_event(event.clone());
            events.push(event);
        }
        if let Some(error) = parser.error_message() {
            return Err(AppError::new(
                ErrorCode::NetworkError,
                sanitize_remote_text(error, &config.api_key),
            ));
        }
        let text = events
            .iter()
            .filter(|event| event.kind == StreamKind::Content.as_str())
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>()
            .join("");
        let reasoning = events
            .iter()
            .filter(|event| event.kind == StreamKind::Reasoning.as_str())
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>()
            .join("");
        Ok(AiChatStreamResult {
            done: parser.is_done(),
            events,
            finish_reason: parser.finish_reason().map(str::to_string),
            reasoning,
            text,
            tokens: parser.token_map(),
            tool_calls: parser.take_tool_calls(),
            usage: parser.usage().cloned(),
        })
    }

    pub async fn list_models(
        &self,
        config: &AiConfig,
        cancel: CancellationToken,
    ) -> Result<AiModelList, AppError> {
        let url = build_endpoint_url(&config.base_url, "/models")?;
        let headers = build_headers(config, false)?;
        let request = self.build_request(Method::GET, url, headers, None, Duration::from_secs(30));
        let response = self
            .http
            .send(request, cancel)
            .await
            .map_err(|error| sanitize_app_error(error, &config.api_key))?;
        if !(200..300).contains(&response.status) {
            return Err(http_status_error(
                response.status,
                &response.body,
                &config.api_key,
            ));
        }
        let parsed: Value = serde_json::from_slice(&response.body)
            .map_err(|_| network_error("AI endpoint returned a non-JSON models response"))?;
        if let Some(error) = parsed.get("error") {
            return Err(upstream_error(error, &config.api_key));
        }
        let items = parsed
            .get("data")
            .and_then(Value::as_array)
            .ok_or_else(|| network_error("AI models response is missing the data array"))?;
        let mut seen = HashSet::new();
        let mut models = Vec::new();
        for item in items {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                let id = redact_secret_text(id.trim(), &config.api_key, false);
                if !id.is_empty() && seen.insert(id.clone()) {
                    models.push(id);
                }
            }
        }
        models.sort();
        Ok(AiModelList {
            models,
            refreshed_at: self.clock.now(),
            source: "remote".to_string(),
        })
    }

    pub async fn test_connection(
        &self,
        config: &AiConfig,
        cancel: CancellationToken,
    ) -> Result<AiTestResult, AppError> {
        if config.model.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "AI model is not configured",
            ));
        }
        let started = Instant::now();
        let messages = vec![AiChatMessage {
            content: "Reply OK".to_string(),
            images: Vec::new(),
            role: "user".to_string(),
        }];
        let options = ChatOptions {
            max_tokens: Some(200),
            temperature: Some(0.0),
            timeout: Duration::from_secs(30),
            tools: None,
        };
        let result = self.send_chat(config, &messages, options, cancel).await;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(match result {
            Ok(_) => AiTestResult {
                egress_receipt: None,
                error: None,
                latency_ms: Some(latency_ms),
                model: Some(config.model.clone()),
                ok: true,
            },
            Err(error) => AiTestResult {
                egress_receipt: None,
                error: Some(sanitize_remote_text(&error.to_string(), &config.api_key)),
                latency_ms: Some(latency_ms),
                model: Some(config.model.clone()),
                ok: false,
            },
        })
    }

    pub async fn probe_model(
        &self,
        config: &AiConfig,
        model: &str,
        cancel: CancellationToken,
    ) -> Result<AiModelProbeResult, AppError> {
        self.probe_model_with_options(config, model, ProbeOptions::default(), cancel)
            .await
    }

    pub async fn probe_model_with_options(
        &self,
        config: &AiConfig,
        model: &str,
        options: ProbeOptions,
        cancel: CancellationToken,
    ) -> Result<AiModelProbeResult, AppError> {
        let model = if model.trim().is_empty() {
            config.model.trim().to_string()
        } else {
            model.trim().to_string()
        };
        if model.is_empty() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "AI model is not configured",
            ));
        }
        let mut tried = Vec::new();
        let mut best = 0_u64;
        let mut from_error = false;
        let mut last_error: Option<String> = None;
        for step in options.steps {
            if step == 0 {
                continue;
            }
            if step > MAX_PROBE_STEP_CHARS {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "model probe step exceeds the supported limit",
                ));
            }
            let content = "测".repeat(usize::try_from(step).unwrap_or(usize::MAX));
            let messages = vec![AiChatMessage {
                content,
                images: Vec::new(),
                role: "user".to_string(),
            }];
            let chat_options = ChatOptions {
                max_tokens: Some(8),
                temperature: Some(0.0),
                timeout: options.timeout,
                tools: None,
            };
            match self
                .send_chat(config, &messages, chat_options, cancel.clone())
                .await
            {
                Ok(completion) => {
                    let used = completion
                        .usage
                        .get("prompt_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(step);
                    best = best.max(used);
                    tried.push(json!({"want": step, "ok": true, "used": used}));
                }
                Err(error) => {
                    let sanitized = sanitize_remote_text(&error.to_string(), &config.api_key);
                    let status = extract_http_status(&error);
                    tried.push(json!({
                        "want": step,
                        "ok": false,
                        "status": status,
                        "error": sanitized,
                    }));
                    last_error = Some(sanitized.clone());
                    if let Some(limit) = extract_context_limit(&sanitized) {
                        best = best.max(limit);
                        from_error = true;
                    }
                    break;
                }
            }
        }
        let now = self.clock.now();
        if best == 0 {
            return Ok(AiModelProbeResult {
                egress_receipt: None,
                error: Some(
                    last_error
                        .unwrap_or_else(|| "model probe returned no usable result".to_string()),
                ),
                model,
                ok: false,
                probe: Some(json!({
                    "steps": tried,
                    "context_window": 0,
                    "from_error": from_error,
                })),
                spec: None,
            });
        }
        let spec = AiModelSpec {
            context_window: best,
            max_output: 32_768_u64.min(best.div_euclid(8).max(4_096)),
            model: model.clone(),
            source: "probe_lower_bound".to_string(),
            updated_at: Some(now),
        };
        Ok(AiModelProbeResult {
            egress_receipt: None,
            error: None,
            model,
            ok: true,
            probe: Some(json!({
                "steps": tried,
                "context_window": best,
                "from_error": from_error,
            })),
            spec: Some(spec),
        })
    }

    fn build_request(
        &self,
        method: Method,
        url: Url,
        headers: HeaderMap,
        body: Option<Vec<u8>>,
        timeout: Duration,
    ) -> HttpRequest {
        let mut request = match self.profile {
            AiClientProfile::Trusted => HttpRequest::new(method, url),
            AiClientProfile::LocalModel => HttpRequest::for_local_model(method, url),
        };
        request.headers = headers;
        request.body = body.map(Bytes::from);
        request.timeout = timeout;
        request.max_bytes = MAX_MODEL_RESPONSE_BYTES;
        request
    }

    fn parse_chat_response(
        &self,
        response: HttpResponse,
        config: &AiConfig,
    ) -> Result<ChatCompletion, AppError> {
        if !(200..300).contains(&response.status) {
            return Err(http_status_error(
                response.status,
                &response.body,
                &config.api_key,
            ));
        }
        let parsed: Value = serde_json::from_slice(&response.body)
            .map_err(|_| network_error("AI endpoint returned a non-JSON response"))?;
        if let Some(error) = parsed.get("error") {
            return Err(upstream_error(error, &config.api_key));
        }
        let choice = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|choices| choices.first())
            .ok_or_else(|| network_error("AI response is missing choices"))?;
        let mut message = choice
            .get("message")
            .cloned()
            .ok_or_else(|| network_error("AI response is missing the assistant message"))?;
        redact_value_strings(&mut message, &config.api_key);
        let content = message
            .get("content")
            .map(extract_content_text)
            .unwrap_or_default();
        let mut splitter = ThinkSplitter::new();
        let mut text = String::new();
        let mut reasoning = String::new();
        if let Some(explicit) = message.get("reasoning_content").and_then(Value::as_str) {
            reasoning.push_str(explicit);
        }
        for (kind, piece) in splitter.feed(&content) {
            if kind == StreamKind::Reasoning {
                reasoning.push_str(&piece);
            } else {
                text.push_str(&piece);
            }
        }
        for (kind, piece) in splitter.finish() {
            if kind == StreamKind::Reasoning {
                reasoning.push_str(&piece);
            } else {
                text.push_str(&piece);
            }
        }
        let mut accumulator = ToolCallAccumulator::new();
        if let Some(tool_calls) = message.get("tool_calls") {
            accumulator.apply_delta(tool_calls);
        }
        let mut usage = parsed.get("usage").cloned().unwrap_or(Value::Null);
        redact_value_strings(&mut usage, &config.api_key);
        let token_usage = TokenUsage::from_value(&usage);
        let finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(|reason| redact_secret_text(reason, &config.api_key, false));
        Ok(ChatCompletion {
            text,
            reasoning,
            tool_calls: accumulator.finish(),
            tokens: token_usage.to_map(),
            usage,
            raw_message: message,
            finish_reason,
        })
    }
}

pub fn client_for_endpoint(
    remote: Arc<dyn HttpClient>,
    local: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
    base_url: &str,
) -> Result<AiClient, AppError> {
    let url = parse_base_url(base_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "AI endpoint has no host"))?;
    if host_is_loopback(host) {
        Ok(AiClient::local(local, clock))
    } else {
        Ok(AiClient::new(remote, clock))
    }
}

fn build_endpoint_url(base_url: &str, suffix: &str) -> Result<Url, AppError> {
    let base = parse_base_url(base_url)?;
    let mut base_text = base.to_string();
    while base_text.ends_with('/') {
        base_text.pop();
    }
    let full = if base_text.ends_with(suffix) {
        base_text
    } else {
        format!("{base_text}{suffix}")
    };
    Url::parse(&full)
        .map_err(|_| AppError::new(ErrorCode::ConfigError, "AI endpoint URL is invalid"))
}

fn build_chat_payload(
    config: &AiConfig,
    messages: &[AiChatMessage],
    max_tokens: Option<u64>,
    temperature: Option<f64>,
    tools: Option<&[Value]>,
) -> Result<Value, AppError> {
    let model = config.model.trim();
    if model.is_empty() {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "AI model is not configured",
        ));
    }
    if messages.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "AI messages cannot be empty",
        ));
    }
    let mut converted = Vec::with_capacity(messages.len());
    for message in messages {
        converted.push(openai_message(message)?);
    }
    let max_tokens = max_tokens.unwrap_or(config.max_tokens).max(1);
    let temperature = temperature.unwrap_or(config.temperature);
    let temperature = if temperature.is_finite() {
        temperature.clamp(0.0, 2.0)
    } else {
        0.3
    };
    let mut payload = json!({
        "model": model,
        "messages": converted,
        "max_tokens": max_tokens,
        "temperature": temperature,
    });
    if let Some(tools) = tools.filter(|tools| !tools.is_empty()) {
        if let Some(object) = payload.as_object_mut() {
            object.insert("tools".to_string(), Value::Array(tools.to_vec()));
            object.insert("tool_choice".to_string(), Value::String("auto".to_string()));
        }
    }
    Ok(payload)
}

fn openai_message(message: &AiChatMessage) -> Result<Value, AppError> {
    let role = message.role.trim().to_ascii_lowercase();
    if !matches!(role.as_str(), "system" | "user" | "assistant" | "tool") {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "unsupported AI message role",
        ));
    }
    let images: Vec<&String> = message
        .images
        .iter()
        .filter(|image| image.starts_with("data:image/"))
        .collect();
    let content = if images.is_empty() {
        Value::String(message.content.clone())
    } else {
        let mut parts = Vec::new();
        if !message.content.is_empty() {
            parts.push(json!({"type": "text", "text": message.content}));
        }
        for image in images {
            parts.push(json!({"type": "image_url", "image_url": {"url": image}}));
        }
        Value::Array(parts)
    };
    Ok(json!({"role": role, "content": content}))
}

fn build_headers(config: &AiConfig, stream: bool) -> Result<HeaderMap, AppError> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        ACCEPT,
        HeaderValue::from_static(if stream {
            "text/event-stream"
        } else {
            "application/json"
        }),
    );
    headers.insert(USER_AGENT, HeaderValue::from_static("skill-mcp-studio/1.0"));
    if !config.api_key.is_empty() {
        let token = Zeroizing::new(
            config
                .api_key
                .with_secret(|bytes| String::from_utf8_lossy(bytes).into_owned()),
        );
        let value = Zeroizing::new(format!("Bearer {}", token.as_str()));
        let header = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| {
            AppError::new(
                ErrorCode::BlockedPolicy,
                "API key contains characters that cannot be sent in an HTTP header",
            )
        })?;
        headers.insert(AUTHORIZATION, header);
    }
    Ok(headers)
}

fn extract_content_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join(""),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

async fn collect_stream_body(
    mut body: std::pin::Pin<Box<dyn futures_core::Stream<Item = Result<Bytes, AppError>> + Send>>,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut collected = Vec::new();
    while collected.len() < 128 * 1024 {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => break,
            next = body.next() => next,
        };
        let Some(item) = next else {
            break;
        };
        match item {
            Ok(chunk) => collected.extend_from_slice(&chunk),
            Err(_) => break,
        }
    }
    collected
}

fn http_status_error(status: u16, body: &[u8], secret: &sms_foundation::SecretValue) -> AppError {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let upstream = parsed
        .as_ref()
        .and_then(|value| value.get("error"))
        .map(extract_upstream_error);
    let message = match upstream {
        Some(detail) if !detail.trim().is_empty() => format!(
            "AI endpoint returned HTTP {status}: {}",
            sanitize_remote_text(&detail, secret)
        ),
        _ => format!("AI endpoint returned HTTP {status}"),
    };
    AppError::new(ErrorCode::NetworkError, message)
}

fn upstream_error(error: &Value, secret: &sms_foundation::SecretValue) -> AppError {
    let detail = sanitize_remote_text(&extract_upstream_error(error), secret);
    if detail.is_empty() {
        network_error("AI endpoint reported an error")
    } else {
        AppError::new(
            ErrorCode::NetworkError,
            format!("AI endpoint error: {detail}"),
        )
    }
}

fn extract_upstream_error(error: &Value) -> String {
    error
        .as_str()
        .or_else(|| error.get("message").and_then(Value::as_str))
        .unwrap_or("upstream error")
        .to_string()
}

fn sanitize_app_error(mut error: AppError, secret: &sms_foundation::SecretValue) -> AppError {
    error.message = sanitize_remote_text(&error.message, secret);
    error.details = error
        .details
        .into_iter()
        .map(|detail| sanitize_remote_text(&detail, secret))
        .collect();
    error
}

pub fn sanitize_remote_text(text: &str, secret: &sms_foundation::SecretValue) -> String {
    let sanitized = redact_secret_text(text, secret, true);
    let cleaned: String = sanitized
        .chars()
        .map(|character| {
            if character.is_control() && character != '\n' && character != '\t' {
                ' '
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= 300 {
        trimmed.to_string()
    } else {
        let mut clipped: String = trimmed.chars().take(299).collect();
        clipped.push('…');
        clipped
    }
}

fn sanitize_stream_event(
    mut event: AiStreamEvent,
    secret: &sms_foundation::SecretValue,
) -> AiStreamEvent {
    let redact_fragments = event.kind == StreamKind::Error.as_str();
    event.text = redact_secret_text(&event.text, secret, redact_fragments);
    event
}

fn redact_secret_text(
    text: &str,
    secret: &sms_foundation::SecretValue,
    redact_fragments: bool,
) -> String {
    let mut sanitized = text.to_string();
    if !secret.is_empty() {
        let key =
            Zeroizing::new(secret.with_secret(|bytes| String::from_utf8_lossy(bytes).into_owned()));
        if !key.is_empty() {
            sanitized = sanitized.replace(key.as_str(), "[REDACTED]");
            if redact_fragments {
                sanitized = redact_key_fragments(&sanitized, key.as_str());
            }
        }
    }
    redact_bearer_tokens(&sanitized)
}

fn redact_value_strings(value: &mut Value, secret: &sms_foundation::SecretValue) {
    match value {
        Value::String(text) => {
            *text = redact_secret_text(text, secret, false);
        }
        Value::Array(items) => {
            for item in items {
                redact_value_strings(item, secret);
            }
        }
        Value::Object(object) => {
            for item in object.values_mut() {
                redact_value_strings(item, secret);
            }
        }
        _ => {}
    }
}

fn redact_key_fragments(text: &str, key: &str) -> String {
    const MIN_FRAGMENT_CHARS: usize = 4;
    const MARKER: &str = "[REDACTED]";
    let key_chars: Vec<char> = key.chars().collect();
    if key_chars.len() < MIN_FRAGMENT_CHARS {
        return text.to_string();
    }
    let text_chars: Vec<char> = text.chars().collect();
    let marker_chars: Vec<char> = MARKER.chars().collect();
    let mut output = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < text_chars.len() {
        if text_chars[index..].starts_with(&marker_chars) {
            output.push_str(MARKER);
            index += marker_chars.len();
            continue;
        }
        let max_len = (text_chars.len() - index).min(key_chars.len());
        let mut matched = 0usize;
        if max_len >= MIN_FRAGMENT_CHARS {
            for len in (MIN_FRAGMENT_CHARS..=max_len).rev() {
                let candidate = &text_chars[index..index + len];
                if key_chars.windows(len).any(|window| window == candidate) {
                    matched = len;
                    break;
                }
            }
        }
        if matched >= MIN_FRAGMENT_CHARS {
            if !output.ends_with(MARKER) {
                output.push_str(MARKER);
            }
            index += matched;
        } else {
            output.push(text_chars[index]);
            index += 1;
        }
    }
    output
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(relative) = lower[cursor..].find("bearer ") {
        let start = cursor + relative;
        output.push_str(&input[cursor..start]);
        let token_start = start + "bearer ".len();
        let token_end = input[token_start..]
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '"' | '\'' | ',' | ';')
            })
            .map(|offset| token_start + offset)
            .unwrap_or(input.len());
        output.push_str("[REDACTED]");
        cursor = token_end;
    }
    output.push_str(&input[cursor..]);
    output
}

fn extract_http_status(error: &AppError) -> Option<u16> {
    let marker = "HTTP ";
    let start = error.message.find(marker)? + marker.len();
    let digits: String = error.message[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    digits.parse::<u16>().ok()
}

fn extract_context_limit(text: &str) -> Option<u64> {
    let mut best: Option<u64> = None;
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_digit() || (character == ',' && !current.is_empty()) {
            if character != ',' {
                current.push(character);
            }
        } else {
            if let Ok(value) = current.replace(',', "").parse::<u64>() {
                if (4_000..=10_000_000).contains(&value) {
                    best = Some(best.map_or(value, |existing| existing.min(value)));
                }
            }
            current.clear();
        }
    }
    if let Ok(value) = current.replace(',', "").parse::<u64>() {
        if (4_000..=10_000_000).contains(&value) {
            best = Some(best.map_or(value, |existing| existing.min(value)));
        }
    }
    best
}

fn network_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::NetworkError, message)
}
