use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sms_contracts::ErrorCode;
use sms_foundation::process::{ScriptedProcessSpec, SystemProcessRunner};
use sms_foundation::{CancellationToken, FakeProcessRunner};
use sms_mcp::probe::get_transport;
use sms_mcp::transport::{
    dispatch_probe, expand_env, probe_stdio, ProbeContext, ProbeSpec, StdioTransport, Transport,
    UrlPolicy,
};

fn helper_spec(mode: &str) -> ProbeSpec {
    let executable = std::env::current_exe().unwrap();
    let mut spec = ProbeSpec::stdio(
        executable.to_string_lossy().into_owned(),
        [
            "--exact".to_string(),
            "helper_entrypoint".to_string(),
            "--nocapture".to_string(),
        ],
    );
    spec.env
        .insert("SMS_MCP_HELPER".to_string(), mode.to_string());
    spec
}

#[test]
fn helper_entrypoint() {
    let Ok(mode) = std::env::var("SMS_MCP_HELPER") else {
        return;
    };
    if mode == "env_guard" {
        let expanded = std::env::var("PROBE_TOKEN").ok();
        let expected = std::env::var("EXPECTED_PROBE_TOKEN").ok();
        if expanded.as_deref().is_none_or(str::is_empty) || expanded != expected {
            std::process::exit(9);
        }
    }
    if mode == "stderr_eof" {
        let _ = writeln!(std::io::stderr(), "BOOM: synthetic startup failure");
        let _ = std::io::stderr().flush();
        std::process::exit(7);
    }
    if mode == "noisy_stderr" {
        let _ = std::io::stderr().write_all(&vec![b'x'; 2_000_000]);
        let _ = std::io::stderr().flush();
    }
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let mut out = stdout.lock();
        if line.contains("\"method\":\"initialize\"") {
            let _ = out.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":");
            let _ = out.flush();
            std::thread::sleep(Duration::from_millis(25));
            let _ = out.write_all(
                b"{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{},\"serverInfo\":{\"name\":\"helper\"}}}\n",
            );
            let _ = out.flush();
        } else if line.contains("\"method\":\"tools/list\"") {
            let _ = out.write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"z_tool\"},{\"name\":\"a_tool\"}]}}\n",
            );
            let _ = out.flush();
        }
    }
    std::process::exit(0);
}

#[test]
fn registry_covers_whitelist_and_rejects_unknown_transport() {
    assert_eq!(get_transport("stdio").unwrap().name(), "stdio");
    assert_eq!(
        get_transport("streamable-http").unwrap().name(),
        "streamable-http"
    );
    let error = get_transport("websocket").err().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("websocket"));

    let defaults = ProbeSpec::default();
    assert_eq!(defaults.transport, "streamable-http");
    assert!(defaults.args.is_empty());
    assert!(defaults.env.is_empty());
    assert_eq!(defaults.url_policy, UrlPolicy::Strict);
}

#[test]
fn probe_spec_debug_redacts_tokens_and_environment_values() {
    let mut spec = ProbeSpec::http("https://example.invalid/mcp?token=synthetic-query-secret")
        .with_token("synthetic-token-value");
    spec.args = vec!["--auth".to_string(), "synthetic-arg-secret".to_string()];
    spec.env
        .insert("PROBE_TOKEN".to_string(), "synthetic-env-value".to_string());
    let rendered = format!("{spec:?}");
    assert!(!rendered.contains("synthetic-token-value"));
    assert!(!rendered.contains("synthetic-env-value"));
    assert!(!rendered.contains("synthetic-query-secret"));
    assert!(!rendered.contains("synthetic-arg-secret"));
    assert!(rendered.contains("[REDACTED]"));
}

#[tokio::test]
async fn stdio_transport_requires_a_command() {
    let error = StdioTransport
        .probe(
            &ProbeSpec {
                transport: "stdio".to_string(),
                ..ProbeSpec::default()
            },
            &ProbeContext::system(),
            CancellationToken::new(),
            Instant::now() + Duration::from_secs(1),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert!(error.message.contains("command"));
}

#[test]
fn expand_env_expands_references_and_rejects_missing_values_without_echoing_them() {
    let env = BTreeMap::from([("FOO".to_string(), "1".to_string())]);
    assert_eq!(expand_env("x${FOO}y", &env).unwrap(), "x1y");

    let missing = expand_env("${MISSING}", &env).unwrap_err();
    assert_eq!(missing.code, ErrorCode::CredentialDenied);
    assert!(missing.message.contains("MISSING"));
    assert!(!missing.message.contains("synthetic-secret-value"));

    let malformed = expand_env("x${FOO", &env).unwrap_err();
    assert_eq!(malformed.code, ErrorCode::InvalidArgument);
}

#[tokio::test]
async fn stdio_probe_handles_half_line_json_and_tools_list() {
    let spec = helper_spec("protocol");
    let started = Instant::now();
    let result = probe_stdio(
        &spec,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(8),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert_eq!(result.tool_names, vec!["a_tool", "z_tool"]);
    assert!(result.error.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn stdio_probe_expands_environment_for_the_child() {
    let parent_path = std::env::var("PATH").expect("test process PATH must exist");
    assert!(!parent_path.is_empty());
    let mut spec = helper_spec("env_guard");
    spec.env
        .insert("PROBE_TOKEN".to_string(), "${PATH}".to_string());
    spec.env
        .insert("EXPECTED_PROBE_TOKEN".to_string(), parent_path);
    let result = probe_stdio(
        &spec,
        &ProbeContext::new(
            Arc::new(sms_foundation::ReqwestHttpClient::trusted()),
            Arc::new(SystemProcessRunner::new()),
        ),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(8),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
}

#[tokio::test]
async fn stdio_probe_reports_stderr_tail_and_exit_on_early_eof() {
    let spec = helper_spec("stderr_eof");
    let started = Instant::now();
    let result = probe_stdio(
        &spec,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(result.error.contains("exited"));
    assert!(result.error.contains("BOOM: synthetic startup failure"));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn stdio_probe_drains_large_stderr_without_newline() {
    let spec = helper_spec("noisy_stderr");
    let started = Instant::now();
    let result = probe_stdio(
        &spec,
        &ProbeContext::system(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(5),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert_eq!(result.tool_names, vec!["a_tool", "z_tool"]);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn stdio_probe_reports_oversized_output_clearly() {
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![vec![b'x'; 96], b"\n".to_vec()],
        exit_delay: Duration::from_millis(20),
        ..ScriptedProcessSpec::default()
    });
    let context = ProbeContext::new(
        Arc::new(sms_foundation::ReqwestHttpClient::trusted()),
        process.clone(),
    );
    let mut spec = ProbeSpec::stdio("synthetic-helper", Vec::<String>::new());
    spec.max_line_bytes = 32;
    let result = probe_stdio(
        &spec,
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(result.output_truncated);
    assert!(
        result.error.contains("exceeds 32 bytes"),
        "{}",
        result.error
    );
    assert!(process.records()[0].reaped);
}

#[tokio::test]
async fn stdio_probe_enforces_total_response_budget() {
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n"
                .to_vec(),
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"x\"}]}}\n".to_vec(),
        ],
        exit_delay: Duration::from_secs(5),
        ..ScriptedProcessSpec::default()
    });
    let context = ProbeContext::new(
        Arc::new(sms_foundation::ReqwestHttpClient::trusted()),
        process.clone(),
    );
    let mut spec = ProbeSpec::stdio("synthetic-helper", Vec::<String>::new());
    spec.max_response_bytes = 120;
    let result = probe_stdio(
        &spec,
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(!result.tools_list_ok);
    assert!(result.output_truncated);
    assert!(result.error.contains("response exceeds 120 bytes"));
    assert!(process.records()[0].reaped);
}

#[tokio::test]
async fn scripted_stdio_skips_noise_and_accepts_fragmented_json_lines() {
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![
            b"running 1 test\n\n".to_vec(),
            b"{\"jsonrpc\":\"2.0\",\"id\":1,".to_vec(),
            b"\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n".to_vec(),
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"beta\"},{\"name\":\"alpha\"}]}}\n"
                .to_vec(),
        ],
        chunk_delay: Duration::from_millis(4),
        exit_delay: Duration::from_secs(5),
        ..ScriptedProcessSpec::default()
    });
    let context = ProbeContext::new(
        Arc::new(sms_foundation::ReqwestHttpClient::trusted()),
        process.clone(),
    );
    let result = probe_stdio(
        &ProbeSpec::stdio("synthetic-helper", Vec::<String>::new()),
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert_eq!(result.tool_names, vec!["alpha", "beta"]);
    assert!(process.records()[0].reaped);
}

#[tokio::test]
async fn dispatch_probe_uses_registered_transport() {
    let spec = helper_spec("protocol");
    let result = dispatch_probe(
        &spec,
        &ProbeContext::new(
            Arc::new(sms_foundation::ReqwestHttpClient::trusted()),
            Arc::new(SystemProcessRunner::new()),
        ),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(8),
    )
    .await
    .unwrap();
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
}
