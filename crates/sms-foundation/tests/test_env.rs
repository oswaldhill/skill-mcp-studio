use std::sync::Arc;
use std::time::Duration;

use sms_contracts::{ErrorCode, PathGrantMode, PathScope, SelectPathRequest};
use sms_foundation::http::{HttpClient, HttpRequest};
use sms_foundation::paths::{FakePathDialog, PathGrantRegistry};
use sms_foundation::process::ScriptedProcessSpec;
use sms_foundation::secrets::{
    get_or_create_secret, SecretKey, SecretState, SecretStore, SecretValue,
};
use sms_foundation::test_env::{
    scoped_tempdir, CanaryGuard, ProcessEnv, TestEnvironment, ISOLATED_ENV_KEYS,
};
use sms_foundation::{Clock, ProcessRunner, ProcessSpec};
use url::Url;

#[test]
fn canary_guard_detects_deliberate_writes() {
    let temp = scoped_tempdir().unwrap();
    let canary = CanaryGuard::new(temp.path().join("canary")).unwrap();
    canary.verify_unchanged().unwrap();
    canary.simulate_write().unwrap();
    assert_eq!(
        canary.verify_unchanged().unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    canary.rebaseline().unwrap();
    canary.verify_unchanged().unwrap();
}

#[test]
fn scoped_tempdirs_can_coexist_without_blocking_each_other() {
    let first = scoped_tempdir().unwrap();
    let second = scoped_tempdir().unwrap();
    assert_ne!(first.path(), second.path());
    assert!(first.path().is_dir());
    assert!(second.path().is_dir());
}

#[test]
fn scoped_tempdir_waits_for_test_environment_and_survives_drop() {
    let env = TestEnvironment::new().unwrap();
    let env_root = env.root_path().to_path_buf();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (path_tx, path_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        let temp = scoped_tempdir().unwrap();
        let path = temp.path().to_path_buf();
        path_tx.send(path.clone()).unwrap();
        release_rx.recv().unwrap();
        assert!(path.is_dir());
    });

    started_rx.recv().unwrap();
    assert!(path_rx.recv_timeout(Duration::from_millis(50)).is_err());
    drop(env);

    let path = path_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!path.starts_with(&env_root));
    assert!(path.is_dir());
    release_tx.send(()).unwrap();
    worker.join().unwrap();
}

#[test]
fn process_env_snapshot_is_limited_to_isolation_keys() {
    let snapshot = ProcessEnv::capture();
    for key in snapshot.vars().keys() {
        assert!(
            ISOLATED_ENV_KEYS.contains(&key.as_str()),
            "unexpected env key captured: {key}"
        );
    }
    assert!(ProcessEnv::empty().vars().is_empty());
}

#[test]
fn environment_isolates_all_fake_services_and_restores_process_state() {
    let env = TestEnvironment::new().unwrap();
    let expected_restored = env.env.clone();
    let root_path = env.root_path().to_path_buf();
    env.assert_isolated().unwrap();
    env.assert_unchanged().unwrap();

    assert!(env.paths.config_path().starts_with(&root_path));
    assert!(env.paths.data_root().starts_with(&root_path));
    assert!(env.paths.transaction_log_dir().starts_with(&root_path));
    assert_eq!(
        std::env::var_os("HOME").as_deref(),
        Some(env.home_dir().as_os_str())
    );
    let temp_probe = tempfile::tempdir().unwrap();
    assert!(temp_probe.path().starts_with(&root_path));
    assert!(std::env::temp_dir().starts_with(&root_path));

    // Secret store injection and failure-state behavior.
    let secret_key = SecretKey::new("skill-mcp-studio", "isolated");
    env.secrets
        .seed(secret_key.clone(), SecretValue::from_utf8("isolated-value"));
    assert_eq!(env.secrets.state(&secret_key), SecretState::Present);
    assert_eq!(
        env.secrets
            .get(&secret_key)
            .unwrap()
            .unwrap()
            .expose_secret(),
        b"isolated-value"
    );
    env.secrets.fail_with(Some(SecretState::AccessDenied));
    let denied_key = SecretKey::new("skill-mcp-studio", "denied");
    assert!(env.secrets.get(&denied_key).is_err());
    assert!(get_or_create_secret(env.secrets.as_ref(), &denied_key, true).is_err());
    assert!(!env.secrets.contains(&denied_key));
    env.secrets.fail_with(None);

    // Clock injection into PathGrantRegistry.
    let registry = PathGrantRegistry::new(Duration::from_secs(30), env.clock.clone());
    let dialog = FakePathDialog::new();
    dialog.push_path(env.home_dir().to_path_buf());
    let selected = registry
        .select_with(
            &dialog,
            SelectPathRequest {
                mode: PathGrantMode::Directory,
                scope: PathScope::UserSelectedRoot,
                title: None,
            },
        )
        .unwrap()
        .selected
        .unwrap();
    let resolved = registry
        .resolve(
            &selected.token,
            PathScope::UserSelectedRoot,
            PathGrantMode::Directory,
        )
        .unwrap();
    assert_eq!(
        resolved.as_path(),
        std::fs::canonicalize(env.home_dir()).unwrap()
    );
    env.clock.advance(chrono::Duration::seconds(31));
    assert!(registry
        .resolve(
            &selected.token,
            PathScope::UserSelectedRoot,
            PathGrantMode::Directory,
        )
        .is_err());

    // HTTP fake captures requests and returns queued responses without network.
    env.http.push_response(200, b"fixture-body".to_vec());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let response = runtime
        .block_on(env.http.send(
            HttpRequest::get(Url::parse("https://example.invalid/fixture").unwrap()),
            Default::default(),
        ))
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body.as_ref(), b"fixture-body");
    assert_eq!(env.http.requests().len(), 1);
    assert_eq!(
        env.http.requests()[0].url.as_str(),
        "https://example.invalid/fixture"
    );

    // Process fake returns scripted output and records reaping.
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"scripted-line\n".to_vec()],
        stderr_chunks: vec![b"scripted-stderr\n".to_vec()],
        chunk_delay: Duration::from_millis(1),
        exit_delay: Duration::from_millis(15),
        exit_status: 0,
    });
    let output = runtime
        .block_on(
            env.process
                .run(ProcessSpec::new("fake-tool"), Default::default()),
        )
        .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(output.stdout, b"scripted-line\n");
    assert_eq!(output.stderr, b"scripted-stderr\n");
    let records = env.process.records();
    assert_eq!(records.len(), 1);
    assert!(records[0].reaped);

    // Canary detects accidental writes.
    env.canary.simulate_write().unwrap();
    assert_eq!(
        env.assert_unchanged().unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    env.canary.rebaseline().unwrap();
    env.assert_unchanged().unwrap();

    // Verify Arc<FakeClock> coerces to Arc<dyn Clock>.
    let _clock_trait: Arc<dyn Clock> = env.clock.clone();

    drop(temp_probe);
    drop(env);
    assert!(!root_path.exists());
    assert_eq!(ProcessEnv::capture(), expected_restored);
    assert!(std::env::var_os("HOME").is_none_or(|home| !home.is_empty()));
}
