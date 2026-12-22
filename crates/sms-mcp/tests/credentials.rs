use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;
use sms_contracts::{AppError, SecretState};
use sms_foundation::{
    AllowedRoots, FakeSecretStore, PathPolicy, SecretFileStore, SecretKey, SecretStore,
    SecretValue, SymlinkPolicy,
};
use sms_mcp::credentials::{
    auth_configured, describe_all_auth, describe_auth_with_env, env_var_for, injection_hint,
    mask_token, normalize_auth_mode, redact_profile, resolve_auth, resolve_auth_fields,
    resolve_auth_with_env, resolve_for_fix, scrub_env, set_auth_secret, AuthMode, ResolvedAuth,
    SetAuthSecretRequest, REDACTED,
};
use sms_mcp::endpoint_store::EndpointWriteContext;
use sms_mcp::render::parse_yaml_document;

#[derive(Default)]
struct SpySecretStore {
    inner: FakeSecretStore,
    gets: AtomicUsize,
    states: AtomicUsize,
    sets: AtomicUsize,
    deletes: AtomicUsize,
}

impl SpySecretStore {
    fn seed(&self, key: SecretKey, value: &str) {
        self.inner.seed(key, SecretValue::from_utf8(value));
    }

    fn fail_with(&self, state: Option<SecretState>) {
        self.inner.fail_with(state);
    }
}

impl SecretStore for SpySecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(key)
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        self.sets.fetch_add(1, Ordering::SeqCst);
        self.inner.set(key, value)
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        self.inner.delete(key)
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        self.states.fetch_add(1, Ordering::SeqCst);
        self.inner.state(key)
    }
}

fn policy_for(root: &Path) -> PathPolicy {
    PathPolicy::new(
        AllowedRoots::new(vec![root.to_path_buf()]),
        SymlinkPolicy::RejectSymlink,
    )
}

fn write_secret_file(path: &Path, value: &str) {
    SecretFileStore::new(path)
        .set(
            &SecretKey::new("endpoint-file", "credential"),
            SecretValue::from_utf8(value),
        )
        .expect("write secret file");
}

fn secret_bytes(resolved: &ResolvedAuth) -> String {
    String::from_utf8(resolved.token.expose_secret().to_vec()).expect("utf8 secret")
}

fn request(mode: &str, secret: Option<&str>, dry_run: bool) -> SetAuthSecretRequest {
    SetAuthSecretRequest {
        endpoint_key: "demo".to_string(),
        mode: mode.to_string(),
        secret: secret.map(str::to_string),
        env_var: None,
        keychain_service: None,
        keychain_account: None,
        file_path: None,
        dry_run,
    }
}

#[test]
fn auth_mode_normalization_and_configuration_cover_four_sources() {
    assert_eq!(normalize_auth_mode(&json!({})), "token");
    assert_eq!(
        normalize_auth_mode(&json!({"auth_mode": " KEYCHAIN "})),
        "keychain"
    );
    assert_eq!(normalize_auth_mode(&json!({"auth_mode": "vault"})), "token");
    assert_eq!(AuthMode::parse_strict("token").unwrap(), AuthMode::Token);
    assert_eq!(AuthMode::parse_strict("ENV").unwrap(), AuthMode::Env);
    assert_eq!(AuthMode::parse_strict(" file ").unwrap(), AuthMode::File);
    assert!(AuthMode::parse_strict("vault").is_err());

    assert!(auth_configured(&json!({"auth_token": "x"})));
    assert!(!auth_configured(&json!({"auth_token": ""})));
    assert!(auth_configured(&json!({
        "auth_mode": "env",
        "auth_token_env": "SYNTHETIC_TOKEN"
    })));
    assert!(auth_configured(&json!({
        "auth_mode": "keychain",
        "auth_keychain": "synthetic-service"
    })));
    assert!(auth_configured(&json!({
        "auth_mode": "file",
        "auth_file": "https://example.invalid/mcp"
    })));
    assert!(!auth_configured(&json!({"auth_mode": "keychain"})));
    assert!(!auth_configured(&json!({"auth_mode": "env"})));
}

#[test]
fn resolve_auth_covers_token_env_keychain_file_and_never_leaks() {
    let store = SpySecretStore::default();
    let token_profile = json!({
        "auth_mode": "token",
        "auth_token": "synthetic-plain-secret"
    });
    let token = resolve_auth_with_env(&token_profile, &store, &BTreeMap::new());
    assert!(token.ok);
    assert_eq!(token.mode, AuthMode::Token);
    assert_eq!(token.source, "auth_token");
    assert_eq!(token.state, SecretState::Present);
    assert_eq!(secret_bytes(&token), "synthetic-plain-secret");
    assert!(!format!("{token:?}").contains("plain-secret"));

    let env_profile = json!({
        "auth_mode": "env",
        "auth_token_env": "SYNTHETIC_ENV_TOKEN"
    });
    let mut env = BTreeMap::new();
    env.insert(
        "SYNTHETIC_ENV_TOKEN".to_string(),
        "synthetic-env-secret".to_string(),
    );
    let resolved_env = resolve_auth_with_env(&env_profile, &store, &env);
    assert!(resolved_env.ok);
    assert_eq!(resolved_env.mode, AuthMode::Env);
    assert_eq!(resolved_env.source, "SYNTHETIC_ENV_TOKEN");
    assert_eq!(secret_bytes(&resolved_env), "synthetic-env-secret");
    let missing_env = resolve_auth_with_env(&env_profile, &store, &BTreeMap::new());
    assert!(!missing_env.ok);
    assert_eq!(missing_env.state, SecretState::Missing);
    assert!(missing_env
        .error
        .as_deref()
        .unwrap()
        .contains("SYNTHETIC_ENV_TOKEN"));

    let keychain_profile = json!({
        "auth_mode": "keychain",
        "auth_keychain": "synthetic-service"
    });
    store.seed(
        SecretKey::new("synthetic-service", "default"),
        "synthetic-keychain-secret",
    );
    let keychain = resolve_auth(&keychain_profile, &store);
    assert!(keychain.ok);
    assert_eq!(keychain.mode, AuthMode::Keychain);
    assert_eq!(secret_bytes(&keychain), "synthetic-keychain-secret");
    assert!(store.gets.load(Ordering::SeqCst) >= 1);
    assert!(!format!("{keychain:?}").contains("keychain-secret"));

    let missing_keychain = resolve_auth(
        &json!({"auth_mode": "keychain", "auth_keychain": "missing-service"}),
        &store,
    );
    assert!(!missing_keychain.ok);
    assert_eq!(missing_keychain.state, SecretState::Missing);
    store.fail_with(Some(SecretState::BackendError));
    let denied = resolve_auth(&keychain_profile, &store);
    assert!(!denied.ok);
    assert_eq!(denied.state, SecretState::BackendError);
    assert_eq!(
        denied.error.as_deref(),
        Some("keychain credential is unavailable")
    );
    assert!(!format!("{denied:?}").contains("keychain-secret"));
    store.fail_with(None);

    let temp = tempfile::tempdir().expect("tempdir");
    let file_path = temp.path().join("token");
    let file_profile = json!({
        "auth_mode": "file",
        "auth_file": file_path
    });
    let missing_file = resolve_auth(&file_profile, &store);
    assert!(!missing_file.ok);
    assert_eq!(missing_file.state, SecretState::Missing);
    write_secret_file(&file_path, "  synthetic-file-secret\n");
    let file = resolve_auth(&file_profile, &store);
    assert!(file.ok);
    assert_eq!(file.mode, AuthMode::File);
    assert_eq!(secret_bytes(&file), "synthetic-file-secret");
    assert!(!format!("{file:?}").contains("file-secret"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file_path, fs::Permissions::from_mode(0o644)).unwrap();
        let bad_mode = resolve_auth(&file_profile, &store);
        assert!(!bad_mode.ok);
        assert_eq!(bad_mode.state, SecretState::AccessDenied);
        assert_eq!(
            bad_mode.error.as_deref(),
            Some("credential file is unavailable")
        );
    }
}

#[test]
fn auth_fields_helpers_debug_and_scrub_never_expose_secret() {
    let profile = json!({
        "name": "demo-endpoint",
        "auth_mode": "keychain",
        "auth_keychain": "synthetic-service",
        "auth_env_name": "DEMO_CUSTOM_TOKEN"
    });
    let fields = resolve_auth_fields(&profile);
    assert_eq!(fields.mode, "keychain");
    assert_eq!(fields.template_var, "DEMO_CUSTOM_TOKEN");
    assert_eq!(env_var_for(&fields, ""), "DEMO_CUSTOM_TOKEN");
    assert!(fields.token.is_empty());
    assert!(fields.env_var.is_empty());

    let secret_fields = resolve_auth_fields(&json!({
        "name": "demo",
        "auth_mode": "token",
        "auth_token": "synthetic-inline"
    }));
    assert!(!format!("{secret_fields:?}").contains("inline"));
    assert!(format!("{secret_fields:?}").contains(REDACTED));

    let inline_secret = "synthetic-inline-secret";
    let sensitive_ref =
        "https://synthetic-user:synthetic-secret@example.invalid/key?token=query-secret";
    let secret_request = SetAuthSecretRequest {
        endpoint_key: "demo".to_string(),
        mode: "keychain".to_string(),
        secret: Some(inline_secret.to_string()),
        env_var: Some(sensitive_ref.to_string()),
        keychain_service: Some(sensitive_ref.to_string()),
        keychain_account: Some(sensitive_ref.to_string()),
        file_path: Some(PathBuf::from(sensitive_ref)),
        dry_run: true,
    };
    let request_debug = format!("{secret_request:?}");
    for forbidden in [
        inline_secret,
        "synthetic-user",
        "synthetic-secret",
        "query-secret",
        "token=",
    ] {
        assert!(
            !request_debug.contains(forbidden),
            "leaked {forbidden}: {request_debug}"
        );
    }

    let store = SpySecretStore::default();
    let fix =
        resolve_for_fix(&json!({"auth_mode": "keychain", "auth_keychain": "synthetic-service"}));
    assert!(fix.ok);
    assert_eq!(store.gets.load(Ordering::SeqCst), 0);
    let missing_fix = resolve_for_fix(&json!({"auth_mode": "keychain"}));
    assert!(!missing_fix.ok);
    assert!(missing_fix.error.unwrap().contains("未声明"));

    let mut env = BTreeMap::new();
    env.insert("SYNTHETIC_VAR".to_string(), "synthetic-value".to_string());
    assert_eq!(
        scrub_env("synthetic-value", &env),
        Some("SYNTHETIC_VAR".to_string())
    );
    assert_eq!(scrub_env("", &env), None);
    assert_eq!(injection_hint("token", "VAR"), "");
    assert!(injection_hint("keychain", "VAR").contains("VAR"));
    assert!(injection_hint("file", "VAR").contains("VAR"));
    assert!(!injection_hint("keychain", "VAR").contains("synthetic-"));

    let masked = mask_token("prefix-middle-suffix");
    assert_eq!(masked, REDACTED);
    assert!(!masked.contains("prefix"));
    assert!(!masked.contains("suffix"));
}

#[test]
fn describe_auth_is_metadata_only_and_avoids_reading_by_default() {
    let store = SpySecretStore::default();
    store.seed(
        SecretKey::new("synthetic-service", "default"),
        "synthetic-status-secret",
    );
    let keychain_profile = json!({
        "auth_mode": "keychain",
        "auth_keychain": "synthetic-service"
    });
    let status = describe_auth_with_env(&keychain_profile, &store, "demo", false, &BTreeMap::new());
    assert!(status.configured);
    assert!(status.available);
    assert_eq!(status.mode, "keychain");
    assert_eq!(status.source, "synthetic-service");
    assert_eq!(status.entry_exists, Some(true));
    assert!(status.error.is_none());
    assert_eq!(store.gets.load(Ordering::SeqCst), 0);
    assert!(store.states.load(Ordering::SeqCst) >= 1);

    let checked = describe_auth_with_env(&keychain_profile, &store, "demo", true, &BTreeMap::new());
    assert!(checked.available);
    assert_eq!(checked.entry_exists, Some(true));
    assert_eq!(store.gets.load(Ordering::SeqCst), 1);
    let checked_json = serde_json::to_string(&checked).unwrap();
    assert!(!checked_json.contains("status-secret"));

    let env_profile = json!({
        "auth_mode": "env",
        "auth_token_env": "SYNTHETIC_ENV_TOKEN"
    });
    let env_missing =
        describe_auth_with_env(&env_profile, &store, "env-demo", false, &BTreeMap::new());
    assert!(!env_missing.available);
    assert!(env_missing.error.is_none());
    let env_checked =
        describe_auth_with_env(&env_profile, &store, "env-demo", true, &BTreeMap::new());
    assert!(env_checked
        .error
        .as_deref()
        .unwrap()
        .contains("SYNTHETIC_ENV_TOKEN"));

    let sanitized_ref = describe_auth_with_env(
        &json!({
            "auth_mode": "keychain",
            "auth_keychain": "https://synthetic-user:synthetic-secret@example.invalid/key?token=query-secret"
        }),
        &store,
        "sanitized",
        false,
        &BTreeMap::new(),
    );
    assert_eq!(sanitized_ref.source, "https://example.invalid/key");
    let serialized = serde_json::to_string(&sanitized_ref).unwrap();
    for forbidden in ["user", "secret", "query-secret", "token="] {
        assert!(!serialized.contains(forbidden), "{serialized}");
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let file_path = temp.path().join("token");
    let file_profile = json!({
        "auth_mode": "file",
        "auth_file": file_path
    });
    write_secret_file(&file_path, "");
    let empty_file =
        describe_auth_with_env(&file_profile, &store, "file-demo", false, &BTreeMap::new());
    assert_eq!(empty_file.entry_exists, Some(true));
    assert!(!empty_file.available);
    let empty_checked =
        describe_auth_with_env(&file_profile, &store, "file-demo", true, &BTreeMap::new());
    assert!(!empty_checked.available);
    assert!(empty_checked.error.as_deref().unwrap().contains("empty"));
    write_secret_file(&file_path, "synthetic-file-secret\n");
    let filled =
        describe_auth_with_env(&file_profile, &store, "file-demo", false, &BTreeMap::new());
    assert!(filled.available);
    assert!(!serde_json::to_string(&filled)
        .unwrap()
        .contains("file-secret"));

    let all = describe_all_auth(
        &json!({
            "profiles": {
                "a": {"auth_mode": "env", "auth_token_env": "A"},
                "b": {"auth_mode": "keychain", "auth_keychain": "synthetic-service"}
            }
        }),
        &store,
        false,
    );
    assert_eq!(all.entries.len(), 2);
    assert!(!serde_json::to_string(&all)
        .unwrap()
        .contains("status-secret"));
}

#[test]
fn redact_profile_masks_all_credential_shapes_and_url_queries() {
    let url_secret = "synthetic-gateway-passwordurl";
    let query_secret = "synthetic-gateway-passwordquery";
    let profile = json!({
        "name": "demo",
        "url": format!("https://synthetic-user:{url_secret}@example.invalid/mcp?token={query_secret}#fragment"),
        "auth_token": "synthetic-gateway-passwordinline",
        "auth_keychain": format!("https://synthetic-user:{url_secret}@example.invalid/key?token={query_secret}"),
        "auth_file": format!("https://synthetic-user:{url_secret}@example.invalid/file?token={query_secret}"),
        "headers": {
            "Authorization": "synthetic-gateway-password",
            "X-Api-Key": "synthetic-gateway-passwordapi",
            "X-Normal": "ok"
        },
        "env": {
            "SYNTHETIC_API_KEY": "synthetic-gateway-passwordenv",
            "NORMAL": "ok"
        },
        "args": [
            "--token", "synthetic-gateway-passwordarg",
            "--api-key=synthetic-gateway-passwordkey",
            "Bearer synthetic-gateway-passwordbearer",
            "Authorization: Bearer synthetic-gateway-passwordheader",
            format!("https://synthetic-user:{url_secret}@example.invalid/mcp?x={query_secret}")
        ],
        "nested": {
            "token": "synthetic-gateway-passwordnested",
            "api_key": "synthetic-gateway-passwordnested-key",
            "safe": "value"
        },
        "note": format!("see https://synthetic-user:{url_secret}@example.invalid/path?token={query_secret}")
    });
    let redacted = redact_profile(&profile);
    assert_eq!(profile["auth_token"], "synthetic-gateway-passwordinline");
    assert_eq!(redacted["auth_token"], REDACTED);
    assert_eq!(redacted["url"], "https://example.invalid/mcp");
    assert_eq!(redacted["auth_keychain"], "https://example.invalid/key");
    assert_eq!(redacted["auth_file"], "https://example.invalid/file");
    assert_eq!(redacted["headers"]["Authorization"], REDACTED);
    assert_eq!(redacted["headers"]["X-Api-Key"], REDACTED);
    assert_eq!(redacted["headers"]["X-Normal"], "ok");
    assert_eq!(redacted["env"]["SYNTHETIC_API_KEY"], REDACTED);
    assert_eq!(redacted["env"]["NORMAL"], "ok");
    assert_eq!(redacted["nested"]["token"], REDACTED);
    assert_eq!(redacted["nested"]["api_key"], REDACTED);
    assert_eq!(redacted["nested"]["safe"], "value");
    assert_eq!(redacted["note"], "see https://example.invalid/path");

    let serialized = serde_json::to_string(&redacted).unwrap();
    let debug = format!("{redacted:?}");
    for text in [&serialized, &debug] {
        for forbidden in [
            url_secret,
            query_secret,
            "synthetic-gateway-passwordinline",
            "synthetic-gateway-passwordapi",
            "synthetic-gateway-passwordenv",
            "synthetic-gateway-passwordarg",
            "synthetic-gateway-passwordkey",
            "synthetic-gateway-passwordbearer",
            "synthetic-gateway-passwordheader",
            "synthetic-gateway-passwordnested",
            "synthetic-gateway-passwordnested-key",
            "#fragment",
            "example.invalid/mcp?",
            "token=",
        ] {
            assert!(!text.contains(forbidden), "leaked {forbidden}: {text}");
        }
    }
}

#[test]
fn set_auth_secret_supports_all_modes_dry_run_and_store_failures() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    fs::write(&overlay, "profiles: {}\n").unwrap();
    let secrets = Arc::new(SpySecretStore::default());
    let context = EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy_for(root),
        secrets.clone(),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {
            "demo": {
                "name": "demo",
                "url": "https://demo.example.invalid/mcp",
                "auth_token": "synthetic-gateway-passwordold",
                "auth_token_env": "OLD_VAR"
            }
        }
    });

    let token_secret = "synthetic-gateway-passwordtoken-secret";
    let token_dry = set_auth_secret(
        &context,
        &config,
        &request("token", Some(token_secret), true),
    )
    .expect("token dry-run");
    assert_eq!(token_dry.status, "dry-run");
    assert!(token_dry.stored);
    assert_eq!(fs::read_to_string(&overlay).unwrap(), "profiles: {}\n");
    let token_result = set_auth_secret(
        &context,
        &config,
        &request("token", Some(token_secret), false),
    )
    .expect("token set");
    assert_eq!(token_result.status, "ok");
    assert_eq!(token_result.source, "auth_token");
    assert!(token_result.stored);
    assert!(!format!("{token_result:?}").contains(token_secret));
    let parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "token");
    assert_eq!(parsed["profiles"]["demo"]["auth_token"], token_secret);
    assert!(parsed["profiles"]["demo"].get("auth_token_env").is_none());

    let env_secret = "synthetic-gateway-passwordenv-request";
    let mut env_request = request("env", Some(env_secret), false);
    env_request.env_var = Some("SYNTHETIC_ENV_VAR".to_string());
    let env_result = set_auth_secret(&context, &config, &env_request).expect("env set");
    assert_eq!(env_result.status, "ok");
    assert!(!env_result.stored);
    assert!(!env_result.deleted);
    assert!(!format!("{env_result:?}").contains(env_secret));
    let parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "env");
    assert_eq!(
        parsed["profiles"]["demo"]["auth_token_env"],
        "SYNTHETIC_ENV_VAR"
    );
    assert!(parsed["profiles"]["demo"].get("auth_token").is_none());

    let keychain_service = "synthetic-service";
    let keychain_secret = "synthetic-gateway-passwordkeychain";
    let mut keychain_request = request("keychain", Some(keychain_secret), true);
    keychain_request.keychain_service = Some(keychain_service.to_string());
    keychain_request.keychain_account = Some("synthetic-account".to_string());
    let keychain_dry =
        set_auth_secret(&context, &config, &keychain_request).expect("keychain dry-run");
    assert_eq!(keychain_dry.status, "dry-run");
    assert!(keychain_dry.stored);
    assert!(!secrets
        .inner
        .contains(&SecretKey::new(keychain_service, "synthetic-account")));
    assert_eq!(secrets.sets.load(Ordering::SeqCst), 0);
    keychain_request.dry_run = false;
    let keychain_result =
        set_auth_secret(&context, &config, &keychain_request).expect("keychain set");
    assert!(keychain_result.stored);
    assert!(secrets
        .inner
        .contains(&SecretKey::new(keychain_service, "synthetic-account")));
    let parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "keychain");
    assert_eq!(
        parsed["profiles"]["demo"]["auth_keychain"],
        keychain_service
    );
    assert_eq!(
        parsed["profiles"]["demo"]["auth_keychain_account"],
        "synthetic-account"
    );
    assert!(parsed["profiles"]["demo"].get("auth_token").is_none());
    assert!(!format!("{keychain_result:?}").contains(keychain_secret));

    let mut clear_keychain = keychain_request.clone();
    clear_keychain.secret = Some(String::new());
    let cleared = set_auth_secret(&context, &config, &clear_keychain).expect("keychain clear");
    assert!(cleared.deleted);
    assert!(!cleared.stored);
    assert!(!secrets
        .inner
        .contains(&SecretKey::new(keychain_service, "synthetic-account")));

    let file_path = root.join("creds").join("token");
    let file_secret = "synthetic-gateway-passwordfile";
    let mut file_request = request("file", Some(file_secret), true);
    file_request.file_path = Some(file_path.clone());
    let file_dry = set_auth_secret(&context, &config, &file_request).expect("file dry-run");
    assert_eq!(file_dry.status, "dry-run");
    assert!(!root.join("creds").exists());
    assert!(!file_path.exists());
    file_request.dry_run = false;
    let file_result = set_auth_secret(&context, &config, &file_request).expect("file set");
    assert!(file_result.stored);
    assert_eq!(
        fs::read_to_string(&file_path).unwrap(),
        format!("{file_secret}\n")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(parsed["profiles"]["demo"]["auth_mode"], "file");
    assert_eq!(
        parsed["profiles"]["demo"]["auth_file"],
        file_path.to_string_lossy().as_ref()
    );
    assert!(parsed["profiles"]["demo"].get("auth_token").is_none());
    assert!(!format!("{file_result:?}").contains(file_secret));

    let mut clear_file = file_request.clone();
    clear_file.secret = Some(String::new());
    let file_cleared = set_auth_secret(&context, &config, &clear_file).expect("file clear");
    assert!(file_cleared.deleted);
    assert!(!file_path.exists());

    let failure_secret = "synthetic-gateway-passwordfailure";
    secrets.fail_with(Some(SecretState::BackendError));
    let mut failing = request("keychain", Some(failure_secret), false);
    failing.keychain_service = Some("synthetic-service".to_string());
    let error = set_auth_secret(&context, &config, &failing).expect_err("store failure");
    assert!(!error.message.contains(failure_secret));
    secrets.fail_with(None);

    let unknown = set_auth_secret(
        &context,
        &config,
        &SetAuthSecretRequest {
            endpoint_key: "missing".to_string(),
            ..request("token", Some("synthetic"), false)
        },
    )
    .expect_err("unknown endpoint");
    assert_eq!(unknown.code, sms_contracts::ErrorCode::InvalidArgument);
    let invalid_mode = set_auth_secret(
        &context,
        &config,
        &request("vault", Some("synthetic"), false),
    )
    .expect_err("invalid mode");
    assert_eq!(invalid_mode.code, sms_contracts::ErrorCode::InvalidArgument);
}

#[test]
fn set_auth_secret_resolves_overlay_endpoints_and_store_failure_keeps_config() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let overlay = root.join("profiles.local.yaml");
    fs::write(
        &overlay,
        concat!(
            "profiles:\n",
            "  overlay-only:\n",
            "    name: overlay-only\n",
            "    url: https://overlay.example.invalid/mcp\n",
        ),
    )
    .expect("write overlay");
    let secrets = Arc::new(SpySecretStore::default());
    let context = EndpointWriteContext::new(
        root.join("config.yaml"),
        root.to_path_buf(),
        root.to_path_buf(),
        policy_for(root),
        secrets.clone(),
    );
    let config = json!({
        "profile_sources": [overlay],
        "profiles": {}
    });
    let token_secret = "synthetic-overlay-token";
    let token_result = set_auth_secret(
        &context,
        &config,
        &SetAuthSecretRequest {
            endpoint_key: "overlay-only".to_string(),
            mode: "token".to_string(),
            secret: Some(token_secret.to_string()),
            env_var: None,
            keychain_service: None,
            keychain_account: None,
            file_path: None,
            dry_run: false,
        },
    )
    .expect("set token on overlay endpoint");
    assert_eq!(token_result.status, "ok");
    assert!(!format!("{token_result:?}").contains(token_secret));
    let parsed = parse_yaml_document(&fs::read_to_string(&overlay).unwrap()).unwrap();
    assert_eq!(parsed["profiles"]["overlay-only"]["auth_mode"], "token");
    assert_eq!(
        parsed["profiles"]["overlay-only"]["auth_token"],
        token_secret
    );

    let before = fs::read(&overlay).unwrap();
    let failing_secret = "synthetic-secretfailure-secret";
    secrets.fail_with(Some(SecretState::BackendError));
    let error = set_auth_secret(
        &context,
        &config,
        &SetAuthSecretRequest {
            endpoint_key: "overlay-only".to_string(),
            mode: "keychain".to_string(),
            secret: Some(failing_secret.to_string()),
            env_var: None,
            keychain_service: Some("synthetic-service".to_string()),
            keychain_account: Some("synthetic-account".to_string()),
            file_path: None,
            dry_run: false,
        },
    )
    .expect_err("store failure");
    assert_eq!(error.code, sms_contracts::ErrorCode::ExecutionError);
    assert!(!error.message.contains(failing_secret));
    assert_eq!(fs::read(&overlay).unwrap(), before);
}
