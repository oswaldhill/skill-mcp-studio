use std::fs;
#[cfg(any(unix, windows))]
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use sms_contracts::ErrorCode;
use sms_foundation::log::{SafeJsonlLog, SafeLogEvent};
use sms_foundation::paths::{is_link_like, AppMode, AppPaths};
use sms_foundation::process::{EnvPolicy, ProcessRunner, ProcessSpec, SystemProcessRunner};
use sms_foundation::test_env::{
    scoped_tempdir as tempdir, CanaryGuard, ProcessEnv, TestEnvironment,
};
use sms_foundation::{
    AllowedRoots, AtomicFileStore, CancellationToken, FakeClock, FileMode, PathPolicy,
    SymlinkPolicy,
};

#[cfg(any(unix, windows))]
fn policy_for(root: &Path, mode: SymlinkPolicy) -> PathPolicy {
    PathPolicy::new(AllowedRoots::new([root.to_path_buf()]), mode)
}

#[cfg(unix)]
#[test]
fn path_policy_rejects_outside_symlink() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let outside_file = outside.join("target.txt");
    fs::write(&outside_file, b"outside-original").unwrap();
    let link = allowed.join("escape.txt");
    symlink(&outside_file, &link).unwrap();

    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        let error = policy_for(&allowed, mode).validate(&link).unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }
    assert!(is_link_like(&fs::symlink_metadata(&link).unwrap()));
    assert_eq!(fs::read(&outside_file).unwrap(), b"outside-original");
}

#[cfg(unix)]
#[test]
fn write_through_symlink_requires_target_within_allowed_roots() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let inside_file = allowed.join("inside.txt");
    let outside_file = outside.join("outside.txt");
    fs::write(&inside_file, b"inside-original").unwrap();
    fs::write(&outside_file, b"outside-original").unwrap();
    let inside_link = allowed.join("inside-link.txt");
    let outside_link = allowed.join("outside-link.txt");
    symlink(&inside_file, &inside_link).unwrap();
    symlink(&outside_file, &outside_link).unwrap();

    let policy = policy_for(&allowed, SymlinkPolicy::WriteTargetWithinRoots);
    assert!(policy.validate(&inside_link).is_ok());
    assert_eq!(
        policy.validate(&outside_link).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        policy_for(&allowed, SymlinkPolicy::RejectSymlink)
            .validate(&inside_link)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fs::read(&outside_file).unwrap(), b"outside-original");
}

#[cfg(unix)]
#[test]
fn dangling_symlink_is_not_silently_replaced() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let target = outside.join("missing.txt");
    let link = allowed.join("dangling.txt");
    symlink(&target, &link).unwrap();

    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        assert_eq!(
            policy_for(&allowed, mode).validate(&link).unwrap_err().code,
            ErrorCode::BlockedPolicy
        );
    }
    let error = AtomicFileStore::always()
        .atomic_write_with_options(
            &link,
            b"replacement",
            FileMode::Preserve,
            Default::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(is_link_like(&fs::symlink_metadata(&link).unwrap()));
    assert!(!target.exists());
}

#[cfg(unix)]
#[test]
fn parent_replacement_is_revalidated_before_write() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let live = allowed.join("live");
    let moved = allowed.join("moved");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&live).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let target = live.join("file.txt");
    fs::write(&target, b"inside-original").unwrap();
    let policy = policy_for(&allowed, SymlinkPolicy::WriteTargetWithinRoots);
    policy.validate(&target).unwrap();

    fs::rename(&live, &moved).unwrap();
    symlink(&outside, &live).unwrap();
    let error = policy.validate(&target).unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!outside.join("file.txt").exists());
    assert_eq!(
        fs::read(moved.join("file.txt")).unwrap(),
        b"inside-original"
    );

    fs::remove_file(&live).unwrap();
    fs::rename(&moved, &live).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_junction_outside_allowed_roots_is_rejected() {
    let temp = tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&allowed).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let junction = allowed.join("junction");
    if std::os::windows::fs::symlink_dir(&outside, &junction).is_err() {
        return;
    }
    let error = policy_for(&allowed, SymlinkPolicy::WriteTargetWithinRoots)
        .validate(&junction.join("file.txt"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!outside.join("file.txt").exists());
}

#[test]
fn canary_guard_rejects_deliberate_write() {
    let temp = tempdir().unwrap();
    let canary = CanaryGuard::new(temp.path().join("canary")).unwrap();
    canary.verify_unchanged().unwrap();
    fs::write(canary.root().join("deliberate-write.txt"), b"escaped").unwrap();
    assert_eq!(
        canary.verify_unchanged().unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    canary.rebaseline().unwrap();
    canary.verify_unchanged().unwrap();
}

#[test]
fn test_environment_isolates_home_tmpdir_and_home_dir() {
    let env = TestEnvironment::new().unwrap();
    let root = env.root_path();
    for key in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        let value = std::env::var_os(key).unwrap_or_else(|| panic!("{key} is not set"));
        assert!(
            PathBuf::from(value).starts_with(root),
            "{key} escaped the test root"
        );
    }
    assert!(std::env::temp_dir().starts_with(root));
    #[allow(deprecated)]
    let home = std::env::home_dir().expect("home directory");
    assert!(home.starts_with(root));
    let from_env = AppPaths::from_env(AppMode::Source);
    assert!(from_env.user_home().starts_with(root));
    assert!(from_env.home_root().starts_with(root));
    let probe = tempfile::tempdir().unwrap();
    assert!(probe.path().starts_with(root));
    env.assert_isolated().unwrap();
    env.assert_unchanged().unwrap();
}

#[test]
fn process_env_capture_helper() {
    if std::env::var_os("SMS_SECURITY_ENV_HELPER").is_none() {
        return;
    }
    let snapshot = ProcessEnv::capture();
    assert_eq!(snapshot.get("HOME"), std::env::var("HOME").ok().as_deref());
    assert_eq!(
        snapshot.get("TMPDIR"),
        std::env::var("TMPDIR").ok().as_deref()
    );
    for key in [
        "GITHUB_TOKEN",
        "OPENAI_API_KEY",
        "SMS_BACKUP_KEY",
        "WEBDAV_PASSWORD",
    ] {
        assert!(!snapshot.vars().contains_key(key), "captured {key}");
    }
}

#[test]
fn process_env_does_not_capture_real_tokens() {
    let temp = tempdir().unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "process_env_capture_helper", "--nocapture"])
        .env("SMS_SECURITY_ENV_HELPER", "1")
        .env("HOME", temp.path().join("home"))
        .env("TMPDIR", temp.path().join("tmp"))
        .env("GITHUB_TOKEN", "synthetic-github-token")
        .env("OPENAI_API_KEY", "synthetic-openai-key")
        .env("SMS_BACKUP_KEY", "synthetic-backup-key")
        .env("WEBDAV_PASSWORD", "synthetic-webdav-password")
        .status()
        .unwrap();
    assert!(status.success());
    let snapshot = ProcessEnv::capture();
    for key in [
        "GITHUB_TOKEN",
        "OPENAI_API_KEY",
        "SMS_BACKUP_KEY",
        "WEBDAV_PASSWORD",
    ] {
        assert!(!snapshot.vars().contains_key(key));
    }
}

#[test]
fn log_redaction_blocks_windows_paths_tokens_queries_panics_and_argv() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 9, 0, 0).unwrap(),
    ));
    let log = SafeJsonlLog::with_clock(&path, clock);
    let mut event = SafeLogEvent::new("security.test")
        .stage("completed")
        .outcome("ok")
        .location(r"C:\Users\alice\project\config.yaml");
    event.fields.insert(
        "argv".into(),
        "--token {{PASSWORD_kq92mcfw}}argv-secret".into(),
    );
    event.fields.insert(
        "panic".into(),
        "thread panicked with {{PASSWORD_kq92mcfw}}panic-secret".into(),
    );
    event
        .fields
        .insert("token".into(), "{{PASSWORD_kq92mcfw}}token-secret".into());
    event.fields.insert(
        "query".into(),
        "https://example.com/callback?access_token={{PASSWORD_kq92mcfw}}query".into(),
    );
    event.fields.insert(
        "url".into(),
        "https://user@example.com/path?token={{PASSWORD_kq92mcfw}}url".into(),
    );

    let record = log.append(event).unwrap();
    assert_eq!(record.location.as_deref(), Some("config.yaml"));
    for field in ["argv", "panic", "token", "query"] {
        assert_eq!(
            record.fields.get(field).map(String::as_str),
            Some("[REDACTED]")
        );
    }
    assert_eq!(
        record.fields.get("url").map(String::as_str),
        Some("https://example.com")
    );
    let raw = fs::read_to_string(&path).unwrap();
    for forbidden in [
        "alice",
        r"project\config.yaml",
        "{{PASSWORD_kq92mcfw}}argv-secret",
        "{{PASSWORD_kq92mcfw}}panic-secret",
        "{{PASSWORD_kq92mcfw}}token-secret",
        "{{PASSWORD_kq92mcfw}}query",
        "{{PASSWORD_kq92mcfw}}url",
        "user@example.com",
    ] {
        assert!(!raw.contains(forbidden), "raw log leaked {forbidden}");
    }
}

#[test]
#[allow(clippy::zombie_processes)]
fn process_tree_helper() {
    let Ok(mode) = std::env::var("SMS_SECURITY_PROCESS_MODE") else {
        return;
    };
    if mode == "child" {
        use std::io::Write;

        let executable = std::env::current_exe().unwrap();
        let mut command = Command::new(executable);
        command
            .args(["--exact", "process_tree_helper", "--nocapture"])
            .env("SMS_SECURITY_PROCESS_MODE", "grandchild")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().unwrap();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "SMS_HELPER_PID={}", std::process::id());
        let _ = writeln!(out, "SMS_HELPER_GRANDCHILD_PID={}", child.id());
        let _ = out.flush();
        std::thread::sleep(Duration::from_secs(60));
    } else if mode == "grandchild" {
        std::thread::sleep(Duration::from_secs(60));
    }
}

async fn read_helper_pid(handle: &mut sms_foundation::ProcessHandle, prefix: &str) -> u32 {
    for _ in 0..120 {
        let Some(line) = handle.read_stdout_line(16 * 1024).await.unwrap() else {
            panic!("helper exited before {prefix}");
        };
        let text = String::from_utf8_lossy(&line);
        let trimmed = text.trim();
        if let Some(value) = trimmed.strip_prefix(prefix) {
            return value.trim().parse().unwrap();
        }
    }
    panic!("helper did not emit {prefix}");
}

#[tokio::test]
async fn cancelled_process_tree_exits() {
    let executable = std::env::current_exe().unwrap();
    let mut spec = ProcessSpec::new(executable.to_string_lossy().into_owned());
    spec.args = vec![
        "--exact".to_string(),
        "process_tree_helper".to_string(),
        "--nocapture".to_string(),
    ];
    spec.env = EnvPolicy::clean().with_var("SMS_SECURITY_PROCESS_MODE", "child");
    spec.timeout = Duration::from_secs(20);
    let cancel = CancellationToken::new();
    let mut handle = SystemProcessRunner::new()
        .spawn(spec, cancel.clone())
        .await
        .unwrap();
    let pid = read_helper_pid(&mut handle, "SMS_HELPER_PID=").await;
    let grandchild = read_helper_pid(&mut handle, "SMS_HELPER_GRANDCHILD_PID=").await;

    cancel.cancel();
    let error = handle
        .wait(Instant::now() + Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(error.message.contains("cancelled"));
    wait_until_dead(pid).await;
    wait_until_dead(grandchild).await;
}

async fn wait_until_dead(pid: u32) {
    for _ in 0..60 {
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
