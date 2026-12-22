use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use sms_foundation::process::ScriptedProcessSpec;
use sms_foundation::{
    CancellationToken, FakeProcessRunner, ReqwestHttpClient, SystemProcessRunner,
};
use sms_mcp::transport::{probe_stdio, ProbeContext, ProbeSpec};
use tempfile::tempdir;

fn helper_spec(mode: &str, pid_file: &Path) -> ProbeSpec {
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
    spec.env.insert(
        "SMS_MCP_PID_FILE".to_string(),
        pid_file.to_string_lossy().into_owned(),
    );
    spec
}

fn write_pid_file(parent: u32, child: u32) {
    let Ok(path) = std::env::var("SMS_MCP_PID_FILE") else {
        std::process::exit(10);
    };
    if fs::write(path, format!("{parent}\n{child}\n")).is_err() {
        std::process::exit(11);
    }
}

fn spawn_sleeping_child() -> u32 {
    let executable = std::env::current_exe().unwrap();
    let mut child = Command::new(executable)
        .args(["--exact", "helper_entrypoint", "--nocapture"])
        .env("SMS_MCP_HELPER", "sleep")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    pid
}

#[test]
fn helper_entrypoint() {
    let Ok(mode) = std::env::var("SMS_MCP_HELPER") else {
        return;
    };
    match mode.as_str() {
        "sleep" => {
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(0);
        }
        "spawn_tree" => {
            let child = spawn_sleeping_child();
            write_pid_file(std::process::id(), child);
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(0);
        }
        "eof_with_child" => {
            let child = spawn_sleeping_child();
            write_pid_file(std::process::id(), child);
            std::process::exit(0);
        }
        _ => std::process::exit(2),
    }
}

async fn wait_for_pids(path: &Path) -> (u32, u32) {
    for _ in 0..100 {
        if let Ok(text) = fs::read_to_string(path) {
            let pids: Vec<u32> = text
                .lines()
                .filter_map(|line| line.trim().parse::<u32>().ok())
                .collect();
            if pids.len() == 2 {
                return (pids[0], pids[1]);
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("helper did not publish process ids");
}

fn system_context() -> ProbeContext {
    ProbeContext::new(
        Arc::new(ReqwestHttpClient::trusted()),
        Arc::new(SystemProcessRunner::new()),
    )
}

#[tokio::test]
async fn stdio_timeout_reaps_child_and_grandchild_within_three_seconds() {
    let directory = tempdir().unwrap();
    let pid_file = directory.path().join("timeout.pids");
    let spec = helper_spec("spawn_tree", &pid_file);
    let started = Instant::now();
    let result = probe_stdio(
        &spec,
        &system_context(),
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(800),
    )
    .await;
    assert!(result.error.contains("timed out"), "{}", result.error);
    assert!(started.elapsed() < Duration::from_secs(2));
    let (parent, grandchild) = wait_for_pids(&pid_file).await;
    wait_until_dead(parent, Duration::from_secs(3)).await;
    wait_until_dead(grandchild, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn stdio_cancel_returns_within_one_second_and_reaps_tree() {
    let directory = tempdir().unwrap();
    let pid_file = directory.path().join("cancel.pids");
    let spec = helper_spec("spawn_tree", &pid_file);
    let context = system_context();
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let task = tokio::spawn(async move {
        probe_stdio(
            &spec,
            &context,
            task_cancel,
            Instant::now() + Duration::from_secs(10),
        )
        .await
    });
    let (parent, grandchild) = wait_for_pids(&pid_file).await;
    let cancelled_at = Instant::now();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("probe task did not finish")
        .expect("probe task panicked");
    assert!(result.error.contains("cancelled"), "{}", result.error);
    assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    wait_until_dead(parent, Duration::from_secs(3)).await;
    wait_until_dead(grandchild, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn stdio_eof_reaps_descendant_without_waiting_for_deadline() {
    let directory = tempdir().unwrap();
    let pid_file = directory.path().join("eof.pids");
    let spec = helper_spec("eof_with_child", &pid_file);
    let started = Instant::now();
    let result = probe_stdio(
        &spec,
        &system_context(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(10),
    )
    .await;
    assert!(
        result.error.contains("EOF") || result.error.contains("exited"),
        "{}",
        result.error
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    let (parent, grandchild) = wait_for_pids(&pid_file).await;
    wait_until_dead(parent, Duration::from_secs(3)).await;
    wait_until_dead(grandchild, Duration::from_secs(3)).await;
}

#[tokio::test]
async fn stdio_shared_deadline_is_not_reset_per_step() {
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n"
                .to_vec(),
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"late_tool\"}]}}\n"
                .to_vec(),
        ],
        chunk_delay: Duration::from_millis(150),
        exit_delay: Duration::from_secs(5),
        ..ScriptedProcessSpec::default()
    });
    let context = ProbeContext::new(Arc::new(ReqwestHttpClient::trusted()), process.clone());
    let started = Instant::now();
    let result = probe_stdio(
        &ProbeSpec::stdio("synthetic-helper", Vec::<String>::new()),
        &context,
        CancellationToken::new(),
        Instant::now() + Duration::from_millis(240),
    )
    .await;
    assert!(result.error.contains("timed out"), "{}", result.error);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(190) && elapsed < Duration::from_millis(285),
        "elapsed={elapsed:?}"
    );
    assert!(process.records()[0].reaped);
}

#[tokio::test]
async fn successful_stdio_probe_does_not_cancel_caller_token() {
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"capabilities\":{}}}\n"
                .to_vec(),
            b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"ping\"}]}}\n"
                .to_vec(),
        ],
        chunk_delay: Duration::from_millis(2),
        exit_delay: Duration::from_secs(5),
        ..ScriptedProcessSpec::default()
    });
    let context = ProbeContext::new(Arc::new(ReqwestHttpClient::trusted()), process.clone());
    let cancel = CancellationToken::new();
    let result = probe_stdio(
        &ProbeSpec::stdio("synthetic-helper", Vec::<String>::new()),
        &context,
        cancel.clone(),
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(result.initialize_ok, "{}", result.error);
    assert!(result.tools_list_ok, "{}", result.error);
    assert!(!cancel.is_cancelled());
    assert!(process.records()[0].reaped);
}

#[tokio::test]
async fn stdio_already_cancelled_does_not_spawn_process() {
    let process = Arc::new(FakeProcessRunner::new());
    let context = ProbeContext::new(Arc::new(ReqwestHttpClient::trusted()), process.clone());
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = probe_stdio(
        &ProbeSpec::stdio("synthetic-helper", Vec::<String>::new()),
        &context,
        cancel,
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(result.error.contains("cancelled"));
    assert!(process.records().is_empty());
}

#[tokio::test]
async fn stdio_missing_command_reports_start_failure() {
    let spec = ProbeSpec::stdio("definitely-missing-synthetic-command", Vec::<String>::new());
    let result = probe_stdio(
        &spec,
        &system_context(),
        CancellationToken::new(),
        Instant::now() + Duration::from_secs(2),
    )
    .await;
    assert!(!result.initialize_ok);
    assert!(
        result.error.contains("failed to start") || result.error.contains("not found"),
        "{}",
        result.error
    );
}

async fn wait_until_dead(pid: u32, limit: Duration) {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("process {pid} is still alive");
}

#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    kill(Pid::from_raw(pid as i32), None).is_ok()
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    let mut code = 0_u32;
    let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe {
        CloseHandle(handle);
    }
    ok != 0 && code == STILL_ACTIVE as u32
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> bool {
    false
}
