use std::time::{Duration, Instant};

use bytes::Bytes;
use chrono::Utc;
use http::{header, HeaderMap, HeaderName, HeaderValue, Method};
use serde_json::{json, Value};
use sms_contracts::diagnostics::{EndpointProbeResult, ProbeSummary};
use sms_contracts::snapshot::EndpointRecord;
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::{CancellationToken, HttpRequest, HttpResponse};
use url::Url;

use crate::transport::{
    HttpTransport, ProbeContext, ProbeResult, ProbeSpec, StdioTransport, Transport, UrlPolicy,
    MCP_CLIENT_NAME, MCP_CLIENT_VERSION, MCP_PROTOCOL_VERSION,
};

pub const PROBE_STATE_OK: &str = "probed_ok";
pub const PROBE_STATE_FAILED: &str = "probed_failed";
pub const PROBE_STATE_NOT_PROBED: &str = "not_probed";
pub const ENDPOINT_OK: &str = "ok";
pub const ENDPOINT_FAILED: &str = "failed";
pub const ENDPOINT_NOT_RUN: &str = "not_run";

const DEFAULT_AUTH_ENV: &str = "HERMES_MCP_AUTH_TOKEN";
const MAX_ERROR_MESSAGE_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ProbeStatus {
    #[default]
    Ok,
    Failed,
    NotProbed,
}

static HTTP_TRANSPORT: HttpTransport = HttpTransport;
static STDIO_TRANSPORT: StdioTransport = StdioTransport;

pub fn get_transport(name: &str) -> Result<&'static dyn Transport, AppError> {
    match name {
        "streamable-http" => Ok(&HTTP_TRANSPORT),
        "stdio" => Ok(&STDIO_TRANSPORT),
        other => Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!(
                "unsupported transport {other:?}; expected one of [\"stdio\", \"streamable-http\"]"
            ),
        )),
    }
}

pub async fn dispatch_probe(
    spec: &ProbeSpec,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> Result<ProbeResult, AppError> {
    get_transport(&spec.transport)?
        .probe(spec, context, cancel, deadline)
        .await
}

pub async fn probe_mcp(
    spec: &ProbeSpec,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> ProbeResult {
    match dispatch_probe(spec, context, cancel, deadline).await {
        Ok(result) => result,
        Err(error) => ProbeResult::failed(error.message),
    }
}

pub fn probe_state(result: &ProbeResult) -> &'static str {
    if result.error.is_empty() {
        PROBE_STATE_OK
    } else if result.error == "not probed" {
        PROBE_STATE_NOT_PROBED
    } else {
        PROBE_STATE_FAILED
    }
}

pub fn classify_endpoint_probe(result: &ProbeResult) -> &'static str {
    endpoint_state_for_status(probe_status(result))
}

fn probe_status(result: &ProbeResult) -> ProbeStatus {
    if result.error.is_empty() {
        ProbeStatus::Ok
    } else if result.error == "not probed" {
        ProbeStatus::NotProbed
    } else {
        ProbeStatus::Failed
    }
}

fn endpoint_state_for_status(status: ProbeStatus) -> &'static str {
    match status {
        ProbeStatus::Ok => ENDPOINT_OK,
        ProbeStatus::Failed => ENDPOINT_FAILED,
        ProbeStatus::NotProbed => ENDPOINT_NOT_RUN,
    }
}

pub fn classify_endpoint_result(result: &EndpointProbeResult) -> &'static str {
    match result.state.as_str() {
        ENDPOINT_OK => ENDPOINT_OK,
        ENDPOINT_FAILED => ENDPOINT_FAILED,
        _ => ENDPOINT_NOT_RUN,
    }
}

pub fn endpoint_exit_code(result: &EndpointProbeResult) -> i32 {
    if classify_endpoint_result(result) == ENDPOINT_FAILED {
        1
    } else {
        0
    }
}

pub fn probe_summary(results: &[EndpointProbeResult]) -> ProbeSummary {
    let failed = results
        .iter()
        .filter(|result| classify_endpoint_result(result) == ENDPOINT_FAILED)
        .count();
    let not_run = results
        .iter()
        .filter(|result| classify_endpoint_result(result) == ENDPOINT_NOT_RUN)
        .count();
    ProbeSummary {
        total: results.len(),
        ok: results.len().saturating_sub(failed).saturating_sub(not_run),
        failed,
        not_run,
    }
}

pub fn not_run_endpoint_result(key: &str, name: &str) -> EndpointProbeResult {
    EndpointProbeResult {
        checked_at: None,
        error: Some("not probed".to_string()),
        http_status: None,
        key: key.to_string(),
        latency_ms: None,
        name: name.to_string(),
        state: ENDPOINT_NOT_RUN.to_string(),
    }
}

pub fn token_needs_resolution(auth_mode: &str) -> bool {
    matches!(
        auth_mode.trim().to_ascii_lowercase().as_str(),
        "env" | "keychain" | "file"
    )
}

pub fn is_probeable_url(raw: &str, policy: UrlPolicy) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.host_str().is_none() || url.cannot_be_a_base() {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match policy {
        UrlPolicy::Relaxed => matches!(url.scheme(), "http" | "https"),
        UrlPolicy::Strict => {
            url.scheme() == "https" && url.path().trim_end_matches('/').ends_with("/mcp")
        }
    }
}

fn remaining_until(deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    (now < deadline).then(|| deadline.saturating_duration_since(now))
}

fn redact(text: &str, secret: Option<&str>) -> String {
    match secret.filter(|value| !value.is_empty()) {
        Some(secret) => text.replace(secret, "[REDACTED]"),
        None => text.to_string(),
    }
}

fn bounded_message(text: String, secret: Option<&str>) -> String {
    let sanitized = redact(&text, secret);
    sanitized.chars().take(MAX_ERROR_MESSAGE_CHARS).collect()
}

fn resolve_token(spec: &ProbeSpec) -> Option<String> {
    if let Some(token) = &spec.token {
        return (!token.is_empty()).then(|| token.clone());
    }
    let variable = spec.token_env.as_deref().unwrap_or(DEFAULT_AUTH_ENV);
    std::env::var(variable)
        .ok()
        .filter(|value| !value.is_empty())
}

fn session_header_name() -> HeaderName {
    HeaderName::from_static("mcp-session-id")
}

#[derive(Debug)]
struct HttpProbeFailure {
    message: String,
    retryable: bool,
    output_truncated: bool,
}

impl HttpProbeFailure {
    fn non_retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            output_truncated: false,
        }
    }

    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            output_truncated: false,
        }
    }
}

struct RpcReply {
    value: Value,
    session_id: Option<String>,
}

struct PostContext<'a> {
    url: &'a Url,
    token: Option<&'a str>,
    session_id: Option<&'a str>,
    spec: &'a ProbeSpec,
    context: &'a ProbeContext,
    cancel: &'a CancellationToken,
    deadline: Instant,
}

impl PostContext<'_> {
    async fn rpc_with_retries(
        &self,
        payload: &Value,
        result: &mut ProbeResult,
    ) -> Result<RpcReply, HttpProbeFailure> {
        let attempts = self.spec.retries.saturating_add(1);
        let mut last_failure: Option<HttpProbeFailure> = None;
        for attempt in 0..attempts {
            if self.cancel.is_cancelled() {
                return Err(HttpProbeFailure::non_retryable("probe cancelled"));
            }
            let Some(remaining) = remaining_until(self.deadline) else {
                let message = last_failure.map_or_else(
                    || "probe timed out".to_string(),
                    |failure| format!("probe timed out (last error: {})", failure.message),
                );
                return Err(HttpProbeFailure::retryable(message));
            };
            let request = build_post_request(
                self.url,
                payload,
                self.token,
                self.session_id,
                remaining,
                self.spec.max_response_bytes,
            )?;
            let response = match send_request(self.context, request, self.cancel, self.deadline)
                .await
            {
                Ok(response) => response,
                Err(failure) => {
                    result.output_truncated |= failure.output_truncated;
                    if failure.retryable && attempt + 1 < attempts && Instant::now() < self.deadline
                    {
                        last_failure = Some(failure);
                        continue;
                    }
                    return Err(failure);
                }
            };
            result.http_status = Some(response.status);
            if !(200..300).contains(&response.status) {
                let failure = status_failure(response.status);
                if failure.retryable && attempt + 1 < attempts && Instant::now() < self.deadline {
                    last_failure = Some(failure);
                    continue;
                }
                return Err(failure);
            }
            let value = decode_response_body(&response.body).map_err(|message| {
                HttpProbeFailure::non_retryable(format!("protocol error: {message}"))
            })?;
            let session_id = response
                .headers
                .get(session_header_name())
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            return Ok(RpcReply { value, session_id });
        }
        Err(last_failure.unwrap_or_else(|| HttpProbeFailure::retryable("probe timed out")))
    }

    async fn notification(
        &self,
        payload: &Value,
        result: &mut ProbeResult,
    ) -> Result<(), HttpProbeFailure> {
        if self.cancel.is_cancelled() {
            return Err(HttpProbeFailure::non_retryable("probe cancelled"));
        }
        let Some(remaining) = remaining_until(self.deadline) else {
            return Err(HttpProbeFailure::retryable("probe timed out"));
        };
        let request = build_post_request(
            self.url,
            payload,
            self.token,
            self.session_id,
            remaining,
            self.spec.max_response_bytes,
        )?;
        let response = match send_request(self.context, request, self.cancel, self.deadline).await {
            Ok(response) => response,
            Err(failure) => {
                result.output_truncated |= failure.output_truncated;
                return Err(failure);
            }
        };
        result.http_status = Some(response.status);
        // JSON-RPC notifications do not require a response; non-2xx responses are
        // ignored as long as transport, timeout and cancellation succeeded.
        Ok(())
    }
}

fn build_post_request(
    url: &Url,
    payload: &Value,
    token: Option<&str>,
    session_id: Option<&str>,
    remaining: Duration,
    max_bytes: usize,
) -> Result<HttpRequest, HttpProbeFailure> {
    if remaining.is_zero() {
        return Err(HttpProbeFailure::retryable("probe timed out"));
    }
    let mut request = HttpRequest::new(Method::POST, url.clone());
    request.timeout = remaining;
    request.max_bytes = max_bytes;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    if let Some(token) = token {
        let value = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| HttpProbeFailure::non_retryable("authorization token is invalid"))?;
        headers.insert(header::AUTHORIZATION, value);
    }
    if let Some(session_id) = session_id.filter(|value| !value.is_empty()) {
        let value = HeaderValue::from_str(session_id).map_err(|_| {
            HttpProbeFailure::non_retryable("MCP session header contains invalid characters")
        })?;
        headers.insert(session_header_name(), value);
    }
    request.headers = headers;
    request.body = Some(Bytes::from(serde_json::to_vec(payload).map_err(
        |error| HttpProbeFailure::non_retryable(format!("JSON encoding failed: {error}")),
    )?));
    Ok(request)
}

async fn send_request(
    context: &ProbeContext,
    request: HttpRequest,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<HttpResponse, HttpProbeFailure> {
    if cancel.is_cancelled() {
        return Err(HttpProbeFailure::non_retryable("probe cancelled"));
    }
    if Instant::now() >= deadline {
        return Err(HttpProbeFailure::retryable("probe timed out"));
    }
    let outcome = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(HttpProbeFailure::non_retryable("probe cancelled")),
        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
            return Err(HttpProbeFailure::retryable("probe timed out"));
        }
        result = context.http.send(request, cancel.clone()) => result,
    };
    match outcome {
        Ok(response) => Ok(response),
        Err(error) => {
            let lowered = error.message.to_ascii_lowercase();
            let truncated = lowered.contains("size limit") || lowered.contains("exceeds");
            let retryable = !lowered.contains("cancel")
                && !lowered.contains("blocked")
                && !lowered.contains("invalid")
                && !truncated;
            Err(HttpProbeFailure {
                message: error.message,
                retryable,
                output_truncated: truncated,
            })
        }
    }
}

fn status_failure(status: u16) -> HttpProbeFailure {
    if status == 401 || status == 403 {
        HttpProbeFailure::non_retryable(format!("authentication required: HTTP {status}"))
    } else if status == 408 || status == 429 || status >= 500 {
        HttpProbeFailure::retryable(format!("MCP endpoint returned transient HTTP {status}"))
    } else {
        HttpProbeFailure::non_retryable(format!("MCP endpoint returned HTTP {status}"))
    }
}

pub(crate) fn decode_response_body(body: &[u8]) -> Result<Value, String> {
    let trimmed = trim_ascii_bytes(body);
    if trimmed.is_empty() {
        return Ok(json!({}));
    }
    if let Ok(value) = serde_json::from_slice::<Value>(trimmed) {
        return Ok(value);
    }
    let text = String::from_utf8_lossy(trimmed);
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(candidate) = line.strip_prefix("data:") {
            let candidate = candidate.trim();
            if candidate.is_empty() || candidate == "[DONE]" {
                continue;
            }
            return serde_json::from_str(candidate)
                .map_err(|_| "invalid JSON in event-stream response".to_string());
        }
    }
    Err("invalid JSON response".to_string())
}

fn trim_ascii_bytes(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

fn jsonrpc_error_message(value: &Value, token: Option<&str>) -> Option<String> {
    let error = value.get("error")?;
    if error.is_null() {
        return None;
    }
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| error.to_string());
    Some(bounded_message(message, token))
}

pub async fn probe_http(
    spec: &ProbeSpec,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> ProbeResult {
    let mut result = ProbeResult::default();
    if cancel.is_cancelled() {
        result.error = "probe cancelled".to_string();
        return result;
    }
    if Instant::now() >= deadline {
        result.error = "probe timed out".to_string();
        return result;
    }
    if spec.max_response_bytes == 0 {
        result.error = "response size limit must be greater than zero".to_string();
        return result;
    }
    if !is_probeable_url(&spec.url, spec.url_policy) {
        result.error = match spec.url_policy {
            UrlPolicy::Strict => "MCP URL must use HTTPS and end in /mcp".to_string(),
            UrlPolicy::Relaxed => "MCP URL must use HTTP or HTTPS with a host".to_string(),
        };
        return result;
    }
    let Ok(url) = Url::parse(&spec.url) else {
        result.error = "MCP URL is invalid".to_string();
        return result;
    };
    let token = resolve_token(spec);
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": MCP_CLIENT_NAME,
                "version": MCP_CLIENT_VERSION
            }
        }
    });
    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    });
    let tools_list = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });

    let mut rpc = PostContext {
        url: &url,
        token: token.as_deref(),
        session_id: None,
        spec,
        context,
        cancel: &cancel,
        deadline,
    };
    let reply = match rpc.rpc_with_retries(&initialize, &mut result).await {
        Ok(reply) => reply,
        Err(failure) => {
            result.error = bounded_message(failure.message, token.as_deref());
            return result;
        }
    };
    if let Some(message) = jsonrpc_error_message(&reply.value, token.as_deref()) {
        result.error = format!("protocol error: initialize failed: {message}");
        return result;
    }
    if !reply.value.get("result").is_some_and(is_truthy) {
        result.error = "protocol error: initialize returned no result".to_string();
        return result;
    }
    result.initialize_ok = true;
    let session_id = reply.session_id;
    rpc.session_id = session_id.as_deref();

    if let Err(failure) = rpc.notification(&initialized, &mut result).await {
        result.error = bounded_message(failure.message, token.as_deref());
        return result;
    }

    let listed = match rpc.rpc_with_retries(&tools_list, &mut result).await {
        Ok(reply) => reply,
        Err(failure) => {
            result.error = bounded_message(failure.message, token.as_deref());
            return result;
        }
    };
    if let Some(message) = jsonrpc_error_message(&listed.value, token.as_deref()) {
        result.error = format!("protocol error: tools/list failed: {message}");
        return result;
    }
    let tools = listed
        .value
        .get("result")
        .and_then(|value| value.get("tools"))
        .and_then(Value::as_array);
    let Some(tools) = tools else {
        result.error = "protocol error: tools/list returned no tools array".to_string();
        return result;
    };
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    result.tools_list_ok = !names.is_empty();
    result.tool_names = names;
    if !result.tools_list_ok {
        result.error = "tools/list returned no tools".to_string();
    }
    result
}

pub async fn probe_endpoint(
    key: &str,
    name: &str,
    spec: &ProbeSpec,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> EndpointProbeResult {
    let started = Instant::now();
    let outcome = probe_mcp(spec, context, cancel, deadline).await;
    let state = classify_endpoint_probe(&outcome).to_string();
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    EndpointProbeResult {
        checked_at: Some(Utc::now()),
        error: (!outcome.error.is_empty()).then_some(outcome.error),
        http_status: outcome.http_status,
        key: key.to_string(),
        latency_ms: Some(latency_ms),
        name: name.to_string(),
        state,
    }
}

pub async fn probe_endpoint_record(
    record: &EndpointRecord,
    token: Option<&str>,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> EndpointProbeResult {
    let spec = ProbeSpec {
        transport: record.transport.clone(),
        url: record.url.clone().unwrap_or_default(),
        command: record.command.clone().unwrap_or_default(),
        args: record.args.clone(),
        token: token.map(str::to_string),
        ..ProbeSpec::default()
    };
    probe_endpoint(&record.key, &record.name, &spec, context, cancel, deadline).await
}
