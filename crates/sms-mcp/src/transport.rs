use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Value};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::http::{HttpClient, ReqwestHttpClient};
use sms_foundation::process::{
    EnvPolicy, ProcessHandle, ProcessRunner, ProcessSpec, SystemProcessRunner,
};
use sms_foundation::CancellationToken;

pub use crate::probe::{dispatch_probe, get_transport};
pub use sms_contracts::AppError as StdioProbeError;

pub const DEFAULT_MAX_LINE_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_CLIENT_NAME: &str = "skill-mcp-studio";
pub const MCP_CLIENT_VERSION: &str = "1.0";

const STDIO_MAX_STDERR_BYTES: usize = 64 * 1024;
const STDIO_STDERR_TAIL_BYTES: usize = 2_000;
const STDIO_CLEANUP_GRACE: Duration = Duration::from_millis(500);
const STDIO_EOF_GRACE: Duration = Duration::from_millis(120);
const STDIO_STDERR_WARMUP: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UrlPolicy {
    #[default]
    Strict,
    Relaxed,
}

impl UrlPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Relaxed => "relaxed",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProbeSpec {
    pub transport: String,
    pub url: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub token: Option<String>,
    pub token_env: Option<String>,
    pub url_policy: UrlPolicy,
    pub retries: u32,
    pub max_line_bytes: usize,
    pub max_response_bytes: usize,
}

impl Default for ProbeSpec {
    fn default() -> Self {
        Self {
            transport: "streamable-http".to_string(),
            url: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
            token: None,
            token_env: None,
            url_policy: UrlPolicy::Strict,
            retries: 0,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

impl fmt::Debug for ProbeSpec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProbeSpec")
            .field("transport", &self.transport)
            .field("url", &debug_url(&self.url))
            .field("command", &self.command)
            .field("args_count", &self.args.len())
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("token_env", &self.token_env)
            .field("url_policy", &self.url_policy)
            .field("retries", &self.retries)
            .field("max_line_bytes", &self.max_line_bytes)
            .field("max_response_bytes", &self.max_response_bytes)
            .finish()
    }
}

fn debug_url(raw: &str) -> String {
    let Ok(mut url) = url::Url::parse(raw) else {
        return "<invalid-url>".to_string();
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    url.to_string()
}

impl ProbeSpec {
    pub fn http(url: impl Into<String>) -> Self {
        Self {
            transport: "streamable-http".to_string(),
            url: url.into(),
            ..Self::default()
        }
    }

    pub fn stdio<I, S>(command: impl Into<String>, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            transport: "stdio".to_string(),
            command: command.into(),
            args: args.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    pub fn with_url_policy(mut self, policy: UrlPolicy) -> Self {
        self.url_policy = policy;
        self
    }

    pub fn with_retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeResult {
    pub initialize_ok: bool,
    pub tools_list_ok: bool,
    pub tool_names: Vec<String>,
    pub error: String,
    pub http_status: Option<u16>,
    pub output_truncated: bool,
}

impl ProbeResult {
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            error: message.into(),
            ..Self::default()
        }
    }

    pub fn not_probed() -> Self {
        Self::failed("not probed")
    }
}

#[derive(Clone)]
pub struct ProbeContext {
    pub http: Arc<dyn HttpClient>,
    pub process: Arc<dyn ProcessRunner>,
}

impl ProbeContext {
    pub fn new(http: Arc<dyn HttpClient>, process: Arc<dyn ProcessRunner>) -> Self {
        Self { http, process }
    }

    pub fn system() -> Self {
        Self::new(
            Arc::new(ReqwestHttpClient::trusted()),
            Arc::new(SystemProcessRunner::new()),
        )
    }
}

impl Default for ProbeContext {
    fn default() -> Self {
        Self::system()
    }
}

impl fmt::Debug for ProbeContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProbeContext")
            .field("http", &"<HttpClient>")
            .field("process", &"<ProcessRunner>")
            .finish()
    }
}

#[async_trait]
pub trait Transport: Send + Sync {
    fn name(&self) -> &'static str;

    async fn probe(
        &self,
        spec: &ProbeSpec,
        context: &ProbeContext,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<ProbeResult, AppError>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HttpTransport;

#[async_trait]
impl Transport for HttpTransport {
    fn name(&self) -> &'static str {
        "streamable-http"
    }

    async fn probe(
        &self,
        spec: &ProbeSpec,
        context: &ProbeContext,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<ProbeResult, AppError> {
        Ok(crate::probe::probe_http(spec, context, cancel, deadline).await)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StdioTransport;

#[async_trait]
impl Transport for StdioTransport {
    fn name(&self) -> &'static str {
        "stdio"
    }

    async fn probe(
        &self,
        spec: &ProbeSpec,
        context: &ProbeContext,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<ProbeResult, AppError> {
        if spec.command.trim().is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "stdio transport requires a non-empty command",
            ));
        }
        Ok(probe_stdio(spec, context, cancel, deadline).await)
    }
}

pub fn expand_env(
    value: &str,
    environ: &BTreeMap<String, String>,
) -> Result<String, StdioProbeError> {
    expand_env_with(value, |name| environ.get(name).cloned())
}

pub fn expand_env_with<F>(value: &str, lookup: F) -> Result<String, StdioProbeError>
where
    F: Fn(&str) -> Option<String>,
{
    let mut output = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "unterminated environment reference",
            ));
        };
        let name = &after[..end];
        if name.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "empty environment reference",
            ));
        }
        let Some(replacement) = lookup(name) else {
            return Err(AppError::new(
                ErrorCode::CredentialDenied,
                format!("required environment variable {name} is not set"),
            ));
        };
        if replacement.contains('\0') {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("environment variable {name} contains NUL"),
            ));
        }
        output.push_str(&replacement);
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    if output.contains('\0') {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "expanded environment value contains NUL",
        ));
    }
    Ok(output)
}

fn build_process_env(spec_env: &BTreeMap<String, String>) -> Result<EnvPolicy, AppError> {
    let mut policy = EnvPolicy::minimal();
    for (key, value) in spec_env {
        let expanded = expand_env_with(value, |name| std::env::var(name).ok())?;
        policy.set.insert(key.clone(), expanded);
    }
    policy.validate()?;
    Ok(policy)
}

fn collect_redaction_values(
    spec_env: &BTreeMap<String, String>,
    token: Option<&str>,
) -> Vec<String> {
    let mut values = Vec::new();
    if let Some(token) = token.filter(|value| !value.is_empty()) {
        values.push(token.to_string());
    }
    for (key, value) in spec_env {
        let upper = key.to_ascii_uppercase();
        let sensitive = ["TOKEN", "SECRET", "PASSWORD", "API_KEY", "AUTH"]
            .iter()
            .any(|marker| upper.contains(marker));
        let expanded = expand_env_with(value, |name| std::env::var(name).ok())
            .unwrap_or_else(|_| value.clone());
        if sensitive && expanded.len() >= 4 {
            values.push(expanded);
        }
    }
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    values.dedup();
    values
}

fn redact(text: &str, secrets: &[String]) -> String {
    let mut sanitized = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            sanitized = sanitized.replace(secret, "[REDACTED]");
        }
    }
    sanitized
}

fn attach_stderr(mut message: String, capture: &StderrCapture, secrets: &[String]) -> String {
    let tail = String::from_utf8_lossy(&capture.bytes);
    let tail = tail.trim();
    if !tail.is_empty() {
        message.push_str("\n--- server stderr (tail) ---\n");
        message.push_str(&redact(tail, secrets));
    }
    message
}

fn remaining_until(deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    (now < deadline).then(|| deadline.saturating_duration_since(now))
}

#[derive(Default)]
struct StderrCapture {
    bytes: Vec<u8>,
    truncated: bool,
}

impl StderrCapture {
    fn push(&mut self, bytes: &[u8]) {
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() > STDIO_STDERR_TAIL_BYTES {
            let excess = self.bytes.len() - STDIO_STDERR_TAIL_BYTES;
            self.bytes.drain(..excess);
            self.truncated = true;
        }
    }
}

enum Bounded<T> {
    Done(Result<T, AppError>),
    Cancelled,
    TimedOut,
}

async fn bounded<F, T>(future: F, cancel: &CancellationToken, deadline: Instant) -> Bounded<T>
where
    F: Future<Output = Result<T, AppError>>,
{
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Bounded::Cancelled,
        _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => Bounded::TimedOut,
        result = future => Bounded::Done(result),
    }
}

enum StdioFailure {
    Cancelled,
    TimedOut,
    Eof,
    OutputLimit(String),
    Io(String),
    Protocol(String),
}

fn initialize_payload() -> Value {
    json!({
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
    })
}

fn initialized_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
        "params": {}
    })
}

fn tools_list_payload() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    })
}

async fn write_json_line(
    handle: &mut ProcessHandle,
    payload: &Value,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<(), StdioFailure> {
    if Instant::now() >= deadline {
        return Err(StdioFailure::TimedOut);
    }
    let mut bytes = serde_json::to_vec(payload)
        .map_err(|error| StdioFailure::Io(format!("cannot encode JSON-RPC request: {error}")))?;
    bytes.push(b'\n');
    match bounded(handle.write_stdin(&bytes), cancel, deadline).await {
        Bounded::Done(Ok(())) => Ok(()),
        Bounded::Done(Err(error)) => Err(StdioFailure::Io(error.message)),
        Bounded::Cancelled => Err(StdioFailure::Cancelled),
        Bounded::TimedOut => Err(StdioFailure::TimedOut),
    }
}

async fn poll_stderr_once(
    handle: &mut ProcessHandle,
    capture: &mut StderrCapture,
    cancel: &CancellationToken,
    deadline: Instant,
    step_deadline: Instant,
) -> Result<bool, StdioFailure> {
    match bounded(handle.read_stderr_line(16 * 1024), cancel, step_deadline).await {
        Bounded::Done(Ok(Some(line))) => {
            capture.push(&line);
            Ok(true)
        }
        Bounded::Done(Ok(None)) => Ok(false),
        Bounded::Done(Err(error)) => {
            if error.message.contains("exceeds") {
                capture.truncated = true;
            }
            Ok(false)
        }
        Bounded::Cancelled => Err(StdioFailure::Cancelled),
        Bounded::TimedOut => {
            if Instant::now() >= deadline {
                Err(StdioFailure::TimedOut)
            } else {
                Ok(false)
            }
        }
    }
}

async fn drain_startup_stderr(
    handle: &mut ProcessHandle,
    capture: &mut StderrCapture,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<(), StdioFailure> {
    let now = Instant::now();
    let warmup = STDIO_STDERR_WARMUP.min(deadline.saturating_duration_since(now) / 4);
    let warmup_end = now + warmup;
    // A bounded window drains both newline-delimited and oversized line-shaped
    // stderr streams without stopping while data is still flowing. The
    // ProcessHandle API owns both pipes and cannot be borrowed concurrently, so
    // this startup window is the safe point to free stderr capacity before
    // blocking on the stdout handshake.
    while Instant::now() < warmup_end {
        if !poll_stderr_once(handle, capture, cancel, deadline, warmup_end).await? {
            break;
        }
    }
    if Instant::now() >= deadline {
        return Err(StdioFailure::TimedOut);
    }
    Ok(())
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while bytes.first().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[1..];
    }
    while bytes.last().is_some_and(u8::is_ascii_whitespace) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

async fn read_response(
    handle: &mut ProcessHandle,
    expected_id: u64,
    max_line_bytes: usize,
    max_response_bytes: usize,
    bytes_read: &mut usize,
    cancel: &CancellationToken,
    deadline: Instant,
) -> Result<Value, StdioFailure> {
    loop {
        match bounded(handle.read_stdout_line(max_line_bytes), cancel, deadline).await {
            Bounded::Cancelled => return Err(StdioFailure::Cancelled),
            Bounded::TimedOut => return Err(StdioFailure::TimedOut),
            Bounded::Done(Err(error)) if error.message.contains("exceeds") => {
                return Err(StdioFailure::OutputLimit(format!(
                    "stdio stdout line exceeds {max_line_bytes} bytes"
                )));
            }
            Bounded::Done(Err(error)) => return Err(StdioFailure::Io(error.message)),
            Bounded::Done(Ok(None)) => return Err(StdioFailure::Eof),
            Bounded::Done(Ok(Some(line))) => {
                *bytes_read = bytes_read.saturating_add(line.len());
                if *bytes_read > max_response_bytes {
                    return Err(StdioFailure::OutputLimit(format!(
                        "stdio stdout response exceeds {max_response_bytes} bytes"
                    )));
                }
                let line = trim_ascii(&line);
                if line.is_empty() {
                    continue;
                }
                let value: Value = match serde_json::from_slice(line) {
                    Ok(value) => value,
                    Err(_) => continue,
                };
                let Some(object) = value.as_object() else {
                    return Err(StdioFailure::Protocol(
                        "JSON-RPC message must be an object".to_string(),
                    ));
                };
                if let Some(version) = object.get("jsonrpc").and_then(Value::as_str) {
                    if version != "2.0" {
                        return Err(StdioFailure::Protocol(format!(
                            "unsupported JSON-RPC version {version:?}"
                        )));
                    }
                }
                match object.get("id") {
                    Some(id) if id.as_u64() == Some(expected_id) => return Ok(value),
                    Some(_) => continue,
                    None if object.contains_key("method") => continue,
                    None => {
                        return Err(StdioFailure::Protocol(
                            "JSON-RPC response is missing id".to_string(),
                        ));
                    }
                }
            }
        }
    }
}

fn jsonrpc_error_message(value: &Value, secrets: &[String]) -> Option<String> {
    let error = value.get("error")?;
    if error.is_null() {
        return None;
    }
    if let Some(message) = error.get("message").and_then(Value::as_str) {
        let message = redact(message, secrets);
        let mut chars = message.chars();
        let bounded: String = chars.by_ref().take(256).collect();
        Some(bounded)
    } else {
        let message = redact(&error.to_string(), secrets);
        let mut chars = message.chars();
        Some(chars.by_ref().take(256).collect())
    }
}

async fn run_stdio_handshake(
    handle: &mut ProcessHandle,
    spec: &ProbeSpec,
    capture: &mut StderrCapture,
    result: &mut ProbeResult,
    cancel: &CancellationToken,
    deadline: Instant,
    secrets: &[String],
) -> Result<Vec<String>, StdioFailure> {
    let mut stdout_bytes = 0_usize;
    write_json_line(handle, &initialize_payload(), cancel, deadline).await?;
    drain_startup_stderr(handle, capture, cancel, deadline).await?;
    let initialize = read_response(
        handle,
        1,
        spec.max_line_bytes,
        spec.max_response_bytes,
        &mut stdout_bytes,
        cancel,
        deadline,
    )
    .await?;
    if let Some(message) = jsonrpc_error_message(&initialize, secrets) {
        return Err(StdioFailure::Protocol(format!(
            "initialize failed: {message}"
        )));
    }
    if initialize.get("result").is_none_or(Value::is_null) {
        return Err(StdioFailure::Protocol(
            "initialize returned no result".to_string(),
        ));
    }
    result.initialize_ok = true;

    write_json_line(handle, &initialized_notification(), cancel, deadline).await?;
    write_json_line(handle, &tools_list_payload(), cancel, deadline).await?;
    let listed = read_response(
        handle,
        2,
        spec.max_line_bytes,
        spec.max_response_bytes,
        &mut stdout_bytes,
        cancel,
        deadline,
    )
    .await?;
    if let Some(message) = jsonrpc_error_message(&listed, secrets) {
        return Err(StdioFailure::Protocol(format!(
            "tools/list failed: {message}"
        )));
    }
    let tools = listed
        .get("result")
        .and_then(|result| result.get("tools"))
        .and_then(Value::as_array);
    let Some(tools) = tools else {
        return Err(StdioFailure::Protocol(
            "tools/list returned no tools array".to_string(),
        ));
    };
    let mut tool_names: Vec<String> = tools
        .iter()
        .filter_map(|tool| tool.get("name").and_then(Value::as_str))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    if tool_names.is_empty() {
        return Err(StdioFailure::Protocol(
            "tools/list returned no tools".to_string(),
        ));
    }
    tool_names.sort();
    Ok(tool_names)
}

pub async fn probe_stdio(
    spec: &ProbeSpec,
    context: &ProbeContext,
    cancel: CancellationToken,
    deadline: Instant,
) -> ProbeResult {
    let mut result = ProbeResult::default();
    if spec.command.trim().is_empty() {
        result.error = "stdio transport requires a non-empty command".to_string();
        return result;
    }
    if spec.max_line_bytes == 0 || spec.max_response_bytes == 0 {
        result.error = "stdio output limits must be greater than zero".to_string();
        return result;
    }
    if cancel.is_cancelled() {
        result.error = "stdio probe cancelled".to_string();
        return result;
    }
    let Some(remaining) = remaining_until(deadline) else {
        result.error = "stdio probe timed out".to_string();
        return result;
    };
    let env = match build_process_env(&spec.env) {
        Ok(env) => env,
        Err(error) => {
            result.error = error.message;
            return result;
        }
    };
    let secrets = collect_redaction_values(&spec.env, spec.token.as_deref());
    let mut process_spec = ProcessSpec::new(spec.command.clone());
    process_spec.args = spec.args.clone();
    process_spec.env = env;
    process_spec.timeout = remaining;
    process_spec.max_stdout = spec.max_response_bytes.max(spec.max_line_bytes);
    process_spec.max_stderr = STDIO_MAX_STDERR_BYTES;

    // ProcessHandle::cancel_and_reap cancels the token it owns. Give the child
    // a child token so cleaning up one probe never cancels the caller's batch
    // cancellation token.
    let child_cancel = cancel.child_token();
    let mut handle = match context.process.spawn(process_spec, child_cancel).await {
        Ok(handle) => handle,
        Err(error) => {
            result.error = if cancel.is_cancelled() {
                "stdio probe cancelled".to_string()
            } else {
                format!("failed to start stdio server: {}", error.message)
            };
            return result;
        }
    };
    let mut capture = StderrCapture::default();
    let outcome = run_stdio_handshake(
        &mut handle,
        spec,
        &mut capture,
        &mut result,
        &cancel,
        deadline,
        &secrets,
    )
    .await;

    match outcome {
        Ok(tool_names) => {
            result.tools_list_ok = true;
            result.tool_names = tool_names;
            result.output_truncated |= capture.truncated;
            let _ = handle.cancel_and_reap(STDIO_CLEANUP_GRACE).await;
        }
        Err(StdioFailure::Eof) => {
            let wait_deadline = Instant::now() + STDIO_EOF_GRACE;
            let message = match handle.wait(wait_deadline).await {
                Ok(output) => {
                    if !output.stderr.is_empty() {
                        capture.push(&output.stderr);
                    }
                    result.output_truncated |= output.truncated;
                    match output.status {
                        Some(code) => format!(
                            "stdio subprocess exited with code {code} before completing the handshake (EOF)"
                        ),
                        None => "stdio subprocess exited before completing the handshake (EOF)"
                            .to_string(),
                    }
                }
                Err(error) => {
                    let _ = handle.cancel_and_reap(STDIO_CLEANUP_GRACE).await;
                    if error.message.contains("timed out") {
                        "stdio subprocess closed stdout before completing the handshake (EOF)"
                            .to_string()
                    } else {
                        format!(
                            "stdio subprocess closed stdout before the handshake completed: {}",
                            error.message
                        )
                    }
                }
            };
            result.error = attach_stderr(message, &capture, &secrets);
        }
        Err(failure) => {
            let _ = handle.cancel_and_reap(STDIO_CLEANUP_GRACE).await;
            let message = match failure {
                StdioFailure::Cancelled => "stdio probe cancelled".to_string(),
                StdioFailure::TimedOut => "stdio probe timed out".to_string(),
                StdioFailure::Eof => unreachable!("handled above"),
                StdioFailure::OutputLimit(message) => {
                    result.output_truncated = true;
                    message
                }
                StdioFailure::Io(message) => format!("stdio I/O failed: {message}"),
                StdioFailure::Protocol(message) => format!("protocol error: {message}"),
            };
            result.output_truncated |= capture.truncated;
            result.error = attach_stderr(message, &capture, &secrets);
        }
    }
    result
}
