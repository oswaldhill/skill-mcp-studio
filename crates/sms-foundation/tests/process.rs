use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::{Duration, Instant};

use sms_contracts::ErrorCode;
use sms_foundation::process::{
    build_npx_skills_args, build_pnpm_args, parse_version, resolve_executable, scripted_process,
    validate_minimum_version, validate_npm_package_spec, validate_npx_skills_fallback, EnvPolicy,
    PnpmAction, ProcessRunner, ProcessSpec, RequiredTool, ScriptedProcessSpec, SystemProcessRunner,
    SKILLS_PACKAGE_SPEC,
};
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::CancellationToken;

fn helper_spec(mode: &str) -> ProcessSpec {
    let executable = std::env::current_exe().unwrap();
    let mut spec = ProcessSpec::new(executable.to_string_lossy().into_owned());
    spec.args = vec![
        "--exact".to_string(),
        "helper_entrypoint".to_string(),
        "--nocapture".to_string(),
    ];
    spec.env = EnvPolicy::clean().with_var("SMS_PROCESS_HELPER", mode);
    spec.timeout = Duration::from_secs(20);
    spec
}

#[test]
fn helper_entrypoint() {
    let Ok(mode) = std::env::var("SMS_PROCESS_HELPER") else {
        return;
    };
    use std::io::{BufRead, Read, Write};
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match mode.as_str() {
        "protocol" => {
            let _ = out.write_all(b"\n{\"name\":");
            let _ = out.flush();
            std::thread::sleep(Duration::from_millis(120));
            let _ = out.write_all(b"\"ok\"}\n");
            let _ = out.write_all(b"trailer\n");
            let _ = out.flush();
            std::process::exit(0);
        }
        "echo" => {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            for _ in 0..2 {
                let mut line = String::new();
                if input.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                let _ = write!(out, "\nECHO:{line}");
                let _ = out.flush();
            }
            std::process::exit(0);
        }
        "sleep_with_child" => {
            let executable = std::env::current_exe().unwrap();
            let mut command = std::process::Command::new(executable);
            command
                .args(["--exact", "helper_entrypoint", "--nocapture"])
                .env_clear()
                .env("SMS_PROCESS_HELPER", "grandchild_sleep")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = command.spawn().unwrap();
            let _ = write!(
                out,
                "\nPID={}\nGRANDCHILD_PID={}\n",
                std::process::id(),
                child.id()
            );
            let _ = out.flush();
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(0);
        }
        "grandchild_sleep" => {
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(0);
        }
        "flood" => {
            let payload = vec![b'x'; 300_000];
            let _ = out.write_all(&payload);
            let _ = out.flush();
            let _ = std::io::stderr().write_all(&vec![b'e'; 60_000]);
            std::process::exit(0);
        }
        "only_stdin" => {
            let mut buf = [0u8; 64];
            let _ = std::io::stdin().read(&mut buf);
            std::process::exit(0);
        }
        _ => std::process::exit(2),
    }
}

async fn read_until_prefix(handle: &mut sms_foundation::ProcessHandle, prefix: &str) -> String {
    for _ in 0..80 {
        let Some(line) = handle.read_stdout_line(16 * 1024).await.unwrap() else {
            panic!("EOF before prefix {prefix}");
        };
        let text = String::from_utf8_lossy(&line).trim_end().to_string();
        if text.starts_with(prefix) {
            return text;
        }
    }
    panic!("prefix not observed: {prefix}");
}

#[test]
fn env_policy_uses_minimal_allowlist_and_never_leaks_secrets() {
    let parent: BTreeMap<String, String> = [
        ("PATH", "/usr/bin"),
        ("HOME", "/home/example"),
        ("GITHUB_TOKEN", "synthetic-token-value"),
        ("OPENAI_API_KEY", "synthetic-key-value"),
        ("REMOVED_KEY", "synthetic-removed-value"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();

    let policy = EnvPolicy::minimal()
        .with_var("PATH", "/custom/bin")
        .with_var("SAFE_ONE", "visible");
    let mut with_remove = policy.clone();
    with_remove.remove.push("HOME".to_string());
    let resolved = with_remove
        .resolve_env(|key| parent.get(key).cloned())
        .unwrap();
    assert_eq!(
        resolved.get("PATH").map(String::as_str),
        Some("/custom/bin")
    );
    assert_eq!(
        resolved.get("SAFE_ONE").map(String::as_str),
        Some("visible")
    );
    assert!(!resolved.contains_key("HOME"));
    assert!(!resolved.contains_key("GITHUB_TOKEN"));
    assert!(!resolved.contains_key("OPENAI_API_KEY"));

    let clean = EnvPolicy::clean()
        .with_var("ONLY", "one")
        .resolve_env(|key| parent.get(key).cloned())
        .unwrap();
    assert_eq!(clean.len(), 1);
    assert_eq!(clean.get("ONLY").map(String::as_str), Some("one"));

    let overlap = EnvPolicy::clean()
        .with_var("PATH", "/one")
        .with_var("X", "1");
    let mut invalid = overlap.clone();
    invalid.remove.push("X".to_string());
    assert_eq!(
        invalid.validate().unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    let debug = format!("{overlap:?}");
    assert!(!debug.contains("/one"));
}

#[test]
fn executable_resolution_uses_fallback_dirs_without_inherited_path() {
    let temp = tempdir().unwrap();
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let name = if cfg!(windows) {
        "fake-tool.cmd"
    } else {
        "fake-tool"
    };
    let executable = bin.join(name);
    std::fs::write(&executable, b"#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let policy = EnvPolicy::clean();
    let resolved =
        resolve_executable("fake-tool", &policy, None, std::slice::from_ref(&bin)).unwrap();
    assert_eq!(resolved, executable);

    let missing =
        resolve_executable("definitely-missing-tool-xyz", &policy, None, &[bin]).unwrap_err();
    assert_eq!(missing.code, ErrorCode::ExecutionError);
}

#[cfg(unix)]
#[tokio::test]
async fn arguments_are_passed_literally_without_a_shell() {
    let spec = ProcessSpec {
        program: "/bin/echo".to_string(),
        args: vec![
            "two words".to_string(),
            "'single quotes'".to_string(),
            "\"double quotes\"".to_string(),
            "semi;colon $(not-run)".to_string(),
        ],
        env: EnvPolicy::clean(),
        ..ProcessSpec::new("/bin/echo")
    };
    let output = SystemProcessRunner::new()
        .run(spec, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        "two words 'single quotes' \"double quotes\" semi;colon $(not-run)"
    );
}

#[tokio::test]
async fn process_handles_bounded_lines_stdin_and_end_of_file() {
    let runner = SystemProcessRunner::new();
    let mut handle = runner
        .spawn(helper_spec("protocol"), CancellationToken::new())
        .await
        .unwrap();
    let line = read_until_prefix(&mut handle, "{").await;
    let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(parsed["name"], "ok");
    let trailer = read_until_prefix(&mut handle, "trailer").await;
    assert_eq!(trailer, "trailer");
    assert!(handle.read_stdout_line(1024).await.unwrap().is_none());
    let output = handle
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert!(!output.truncated);
    assert!(String::from_utf8_lossy(&output.stdout).contains("{\"name\":\"ok\"}"));

    let mut echo = runner
        .spawn(helper_spec("echo"), CancellationToken::new())
        .await
        .unwrap();
    echo.write_stdin(b"first line\nsecond line\n")
        .await
        .unwrap();
    let output = echo
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("ECHO:first line"));
    assert!(stdout.contains("ECHO:second line"));
}

#[tokio::test]
async fn output_limit_truncates_and_marks_output() {
    let mut spec = helper_spec("flood");
    spec.max_stdout = 256;
    spec.max_stderr = 128;
    let output = SystemProcessRunner::new()
        .run(spec, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert!(output.stdout.len() <= 256);
    assert!(output.stderr.len() <= 128);
    assert!(output.truncated);
}

#[tokio::test]
async fn wait_timeout_kills_direct_process_and_descendants() {
    let runner = SystemProcessRunner::new();
    let mut handle = runner
        .spawn(helper_spec("sleep_with_child"), CancellationToken::new())
        .await
        .unwrap();
    let pid = parse_pid(&read_until_prefix(&mut handle, "PID=").await);
    let grandchild = parse_pid(&read_until_prefix(&mut handle, "GRANDCHILD_PID=").await);
    let error = handle
        .wait(Instant::now() + Duration::from_millis(600))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert!(error.message.contains("timed out"));
    wait_until_dead(pid).await;
    wait_until_dead(grandchild).await;
}

#[tokio::test]
async fn cancellation_kills_process_tree_and_reaps() {
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    let mut handle = runner
        .spawn(helper_spec("sleep_with_child"), cancel.clone())
        .await
        .unwrap();
    let pid = parse_pid(&read_until_prefix(&mut handle, "PID=").await);
    let grandchild = parse_pid(&read_until_prefix(&mut handle, "GRANDCHILD_PID=").await);
    cancel.cancel();
    let error = handle
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(error.message.contains("cancelled"));
    wait_until_dead(pid).await;
    wait_until_dead(grandchild).await;
}

#[tokio::test]
async fn stdio_mcp_half_line() {
    let (mut handle, _record) = scripted_process(
        ScriptedProcessSpec {
            stdout_chunks: vec![
                b"{\"jsonrpc\":\"2.0\",".to_vec(),
                b"\"id\":1,\"result\":{}}\n".to_vec(),
            ],
            stderr_chunks: vec![b"synthetic-stderr\n".to_vec()],
            chunk_delay: Duration::from_millis(10),
            exit_delay: Duration::from_millis(30),
            exit_status: 0,
        },
        CancellationToken::new(),
    );
    let line = handle
        .read_stdout_line(1024)
        .await
        .unwrap()
        .expect("one complete line after waiting for newline");
    let parsed: serde_json::Value = serde_json::from_slice(&line).unwrap();
    assert_eq!(parsed["jsonrpc"], "2.0");
    assert_eq!(parsed["id"], 1);
    assert_eq!(parsed["result"], serde_json::json!({}));
    let stderr = handle.read_stderr_line(1024).await.unwrap().unwrap();
    assert_eq!(stderr, b"synthetic-stderr\n");
    let output = handle
        .wait(Instant::now() + Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\n"
    );
}

#[tokio::test]
async fn stdio_mcp_early_eof_returns_immediately() {
    let (mut handle, _record) = scripted_process(
        ScriptedProcessSpec {
            stdout_chunks: vec![b"{\"jsonrpc\":".to_vec()],
            stderr_chunks: Vec::new(),
            chunk_delay: Duration::ZERO,
            exit_delay: Duration::from_millis(10),
            exit_status: 0,
        },
        CancellationToken::new(),
    );
    let started = Instant::now();
    let partial = handle.read_stdout_line(1024).await.unwrap();
    assert_eq!(partial.as_deref(), Some(b"{\"jsonrpc\":".as_slice()));
    let eof = handle
        .read_stdout_line(1024)
        .await
        .expect("EOF must be reported immediately");
    assert!(eof.is_none());
    let output = handle
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn stdio_mcp_cancel_reaps_process_tree() {
    cancellation_kills_process_tree_and_reaps();
}

#[tokio::test]
async fn run_timeout_is_bounded() {
    let mut spec = helper_spec("sleep_with_child");
    spec.timeout = Duration::from_millis(400);
    let started = Instant::now();
    let error = SystemProcessRunner::new()
        .run(spec, CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.message.contains("timed out"));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn scripted_handle_supports_half_lines_stdin_timeout_and_cancel() {
    let cancel = CancellationToken::new();
    let (mut handle, record) = scripted_process(
        ScriptedProcessSpec {
            stdout_chunks: vec![b"{\"a\":".to_vec(), b"1}\n".to_vec()],
            stderr_chunks: vec![b"warn\n".to_vec()],
            chunk_delay: Duration::from_millis(5),
            exit_delay: Duration::from_millis(25),
            exit_status: 0,
        },
        cancel,
    );
    handle.write_stdin(b"input\n").await.unwrap();
    let line = handle.read_stdout_line(1024).await.unwrap().unwrap();
    assert_eq!(line, b"{\"a\":1}\n");
    let output = handle
        .wait(Instant::now() + Duration::from_secs(2))
        .await
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, b"{\"a\":1}\n");
    assert_eq!(output.stderr, b"warn\n");
    {
        let state = record.lock().unwrap();
        assert_eq!(state.stdin, b"input\n");
        assert!(state.reaped);
    }

    let (mut timed, _) = scripted_process(
        ScriptedProcessSpec {
            exit_delay: Duration::from_secs(5),
            ..ScriptedProcessSpec::default()
        },
        CancellationToken::new(),
    );
    let error = timed
        .wait(Instant::now() + Duration::from_millis(30))
        .await
        .unwrap_err();
    assert!(error.message.contains("timed out"));
}

#[test]
fn tool_versions_npx_fallbacks_and_pnpm_arguments_are_strict() {
    assert_eq!(
        parse_version("git version 2.39.5 (Apple Git-154)"),
        Some((2, 39, 5))
    );
    assert_eq!(parse_version("v8.15.1"), Some((8, 15, 1)));
    assert_eq!(parse_version("no version here"), None);
    assert_eq!(
        validate_minimum_version(RequiredTool::Git, "git version 2.30.0").unwrap(),
        (2, 30, 0)
    );
    assert!(validate_minimum_version(RequiredTool::Git, "git version 2.29.9").is_err());
    assert_eq!(
        validate_minimum_version(RequiredTool::Pnpm, "8.0.0").unwrap(),
        (8, 0, 0)
    );
    assert!(validate_minimum_version(RequiredTool::Pnpm, "7.33.0").is_err());

    let args = build_npx_skills_args(&[
        "add".to_string(),
        "https://github.com/acme/skills".to_string(),
    ])
    .unwrap();
    assert_eq!(args[0], "-y");
    assert_eq!(args[1], SKILLS_PACKAGE_SPEC);
    assert_eq!(SKILLS_PACKAGE_SPEC, "skills@1.12.1");

    validate_npx_skills_fallback(&[
        "add".to_string(),
        "https://github.com/acme/skills.git".to_string(),
        "-g".to_string(),
        "-y".to_string(),
    ])
    .unwrap();
    for rejected in [
        vec![
            "remove".to_string(),
            "https://github.com/acme/skills".to_string(),
        ],
        vec![
            "add".to_string(),
            "https://evil.example/acme/skills".to_string(),
        ],
        vec![
            "add".to_string(),
            "https://user@github.com/acme/skills".to_string(),
        ],
        vec![
            "add".to_string(),
            "https://github.com/acme/skills?token=x".to_string(),
        ],
        vec![
            "add".to_string(),
            "https://github.com/acme/skills".to_string(),
            "--registry=https://evil.example".to_string(),
        ],
    ] {
        assert_eq!(
            validate_npx_skills_fallback(&rejected).unwrap_err().code,
            ErrorCode::BlockedPolicy
        );
    }

    let add = build_pnpm_args(PnpmAction::Add, Some("@acme/plugin@1.2.3")).unwrap();
    assert_eq!(add, ["add", "--ignore-scripts", "--", "@acme/plugin@1.2.3"]);
    let remove = build_pnpm_args(PnpmAction::Remove, Some("left-pad")).unwrap();
    assert_eq!(remove, ["remove", "--ignore-scripts", "--", "left-pad"]);
    let install = build_pnpm_args(PnpmAction::Install, None).unwrap();
    assert_eq!(install, ["install", "--ignore-scripts"]);
    assert!(build_pnpm_args(PnpmAction::Install, Some("pkg")).is_err());

    for invalid in [
        "",
        "-g",
        "--registry=https://evil.example",
        "pkg;rm -rf /",
        "link:../plugin",
        "file:./plugin",
        "../plugin",
        "@scope",
        "@scope/",
        "@scope/Upper",
        "pkg@",
        "pkg with space",
    ] {
        assert!(
            validate_npm_package_spec(invalid).is_err(),
            "package should be rejected: {invalid:?}"
        );
    }
    for valid in ["left-pad", "pkg@1.2.3", "@acme/plugin", "@acme/plugin@next"] {
        validate_npm_package_spec(valid).unwrap();
    }
}

#[tokio::test]
async fn drop_handle_terminates_spawned_process_tree() {
    let runner = SystemProcessRunner::new();
    let mut handle = runner
        .spawn(helper_spec("sleep_with_child"), CancellationToken::new())
        .await
        .unwrap();
    let pid = parse_pid(&read_until_prefix(&mut handle, "PID=").await);
    let grandchild = parse_pid(&read_until_prefix(&mut handle, "GRANDCHILD_PID=").await);
    drop(handle);
    wait_until_dead(pid).await;
    wait_until_dead(grandchild).await;
}

fn parse_pid(line: &str) -> u32 {
    line.split_once('=').unwrap().1.trim().parse().unwrap()
}

async fn wait_until_dead(pid: u32) {
    for _ in 0..40 {
        if !process_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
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
