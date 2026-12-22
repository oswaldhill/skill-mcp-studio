use std::fs;
use std::sync::Arc;

use sms_ai::{guess_from_name, AiClient, AiConfigStore, ModelSpec, ModelSpecCatalog, ProbeOptions};
use sms_contracts::{AiConfigPatch, ErrorCode};
use sms_foundation::{Clock, TestEnvironment};

fn config_patch() -> AiConfigPatch {
    AiConfigPatch {
        api_key: Some("test-secret-token-123456".to_string()),
        base_url: Some("https://api.example.invalid/v1".to_string()),
        enabled: None,
        model: Some("custom-model".to_string()),
    }
}

#[test]
fn builtin_cache_inference_and_overrides_follow_priority() {
    let env = TestEnvironment::new().unwrap();
    let catalog = ModelSpecCatalog::new(env.paths.clone());
    let base = "https://api.example.invalid/v1";

    let exact = catalog.discover_local_detailed(base, "deepseek-v4.1-flash-20260101", None, None);
    assert_eq!(exact.context_window, 1_000_000);
    assert_eq!(exact.max_output, 393_216);

    let prefix = catalog.discover_local_detailed(base, "deepseek-v3.1-custom", None, None);
    assert_eq!(prefix.context_window, 128_000);

    let coder = catalog.discover_local_detailed(base, "deepseek-coder", None, None);
    assert_eq!(coder.context_window, 64_000);
    assert_eq!(coder.max_output, 8_192);

    let k_guess = guess_from_name("llama-3.1-128k").unwrap();
    assert_eq!(k_guess.context_window, 128_000);
    assert_eq!(k_guess.max_output, 16_000);
    assert_eq!(k_guess.source, "name_inference");

    let m_guess = guess_from_name("qwen-1.5m").unwrap();
    assert_eq!(m_guess.context_window, 1_500_000);
    assert_eq!(m_guess.max_output, 32_768);

    let fallback = catalog.discover_local_detailed(base, "unknown-model", None, None);
    assert_eq!(fallback.context_window, sms_ai::UNKNOWN_CONTEXT_WINDOW);
    assert_eq!(fallback.max_output, sms_ai::UNKNOWN_MAX_OUTPUT);
    assert_eq!(fallback.source, "fallback");

    let overridden =
        catalog.discover_local_detailed(base, "unknown-model", Some(64_000), Some(8_000));
    assert_eq!(overridden.context_window, 64_000);
    assert_eq!(overridden.max_output, 8_000);
    assert!(overridden.source.contains("config_override"));

    assert_eq!(exact.pick_output_budget(), 16_384);
    assert_eq!(prefix.pick_output_budget(), 1_024);
    assert!(exact.pick_input_budget() >= 4_096);
}

#[test]
fn cache_write_dry_run_and_probe_result_are_explicit() {
    let env = TestEnvironment::new().unwrap();
    let catalog = ModelSpecCatalog::new(env.paths.clone());
    let base = "https://api.example.invalid/v1";
    let cache_path = catalog.cache_path();

    let cached_spec = ModelSpec {
        model: "custom-model".to_string(),
        context_window: 500_000,
        max_output: 16_000,
        source: "probe_lower_bound".to_string(),
        note: String::new(),
        updated_at: Some(env.clock.now()),
    };
    catalog
        .put_cached(base, "custom-model", &cached_spec, true)
        .unwrap();
    assert!(!cache_path.exists(), "dry-run must not create cache file");
    assert!(catalog.get_cached(base, "custom-model").is_none());

    catalog
        .put_cached(base, "custom-model", &cached_spec, false)
        .unwrap();
    assert!(cache_path.exists());
    let cached = catalog.get_cached(base, "custom-model").unwrap();
    assert_eq!(cached.context_window, 500_000);
    let resolved = catalog.discover_local_detailed(base, "custom-model", None, None);
    assert_eq!(resolved.context_window, 500_000);
    assert_eq!(resolved.source, "probe_lower_bound");
}

#[tokio::test]
async fn probe_uses_http_only_when_explicit_and_records_cache() {
    let env = TestEnvironment::new().unwrap();
    let clock: Arc<dyn sms_foundation::Clock> = env.clock.clone();
    let configs = Arc::new(AiConfigStore::new(env.paths.clone()));
    configs.apply_patch(&config_patch(), false).unwrap();
    let config = configs.load().unwrap();
    let before = fs::read(configs.config_path()).unwrap();

    let catalog = ModelSpecCatalog::new(env.paths.clone());
    catalog.discover_local_detailed(
        &config.base_url,
        "another-preview-model",
        config.context_window,
        config.max_output_tokens,
    );
    assert_eq!(
        fs::read(configs.config_path()).unwrap(),
        before,
        "spec preview must not modify the saved config"
    );

    let success = |tokens: u64| {
        serde_json::json!({
            "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
            "usage": {
                "prompt_tokens": tokens,
                "completion_tokens": 2,
                "total_tokens": tokens + 2
            }
        })
        .to_string()
    };
    env.http.push_response(200, success(100));
    env.http.push_response(200, success(200));
    let client = AiClient::new(env.http.clone(), clock.clone());
    let probe = client
        .probe_model_with_options(
            &config,
            "custom-model",
            ProbeOptions::with_steps(vec![100, 200]),
            sms_foundation::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(probe.ok);
    assert_eq!(probe.spec.as_ref().unwrap().context_window, 200);
    assert_eq!(probe.spec.as_ref().unwrap().source, "probe_lower_bound");

    let recorded = catalog
        .record_probe_result(
            &config.base_url,
            "custom-model",
            200,
            env.clock.now(),
            false,
        )
        .unwrap();
    assert_eq!(recorded.context_window, 200);
    assert_eq!(
        catalog
            .discover_local_detailed(&config.base_url, "custom-model", None, None)
            .context_window,
        200
    );

    env.http.push_response(
        400,
        "{\"error\":{\"message\":\"maximum context length is 64000\"}}",
    );
    let client = AiClient::new(env.http.clone(), clock);
    let from_error = client
        .probe_model_with_options(
            &config,
            "custom-model",
            ProbeOptions::with_steps(vec![100, 200]),
            sms_foundation::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(from_error.ok);
    assert_eq!(from_error.spec.as_ref().unwrap().context_window, 64_000);
    assert_eq!(
        from_error.probe.as_ref().unwrap()["from_error"],
        serde_json::Value::Bool(true)
    );
}

#[test]
fn local_model_spec_status_is_read_only_and_rejects_bad_config() {
    let env = TestEnvironment::new().unwrap();
    let store = AiConfigStore::new(env.paths.clone());
    store.apply_patch(&config_patch(), false).unwrap();
    let status = store.status().unwrap();
    assert!(status.active_model_spec.is_some());

    let invalid = AiConfigPatch {
        api_key: None,
        base_url: Some("file:///tmp/not-http".to_string()),
        enabled: None,
        model: None,
    };
    assert_eq!(
        store.apply_patch(&invalid, false).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
}
