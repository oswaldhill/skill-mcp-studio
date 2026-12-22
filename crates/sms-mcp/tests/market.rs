use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use serde_json::{json, Value};
use sms_contracts::snapshot::EndpointRecord;
use sms_contracts::AppError;
use sms_foundation::{CancellationToken, ReqwestHttpClient, TestEnvironment};
use sms_mcp::market::{
    dedupe_by_registry, endpoint_from_server, is_retryable_mcp_market_error, key_from_name,
    version_key, MarketEndpointInstaller, MarketServer, McpMarket, McpMarketInstallPlan,
};
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const SAFE_REMOTE_URL: &str = "https://example.invalid/mcp";

fn query_param(request: &Request, name: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

fn registry_page(servers: Vec<Value>, next_cursor: Option<&str>) -> ResponseTemplate {
    let metadata = match next_cursor {
        Some(cursor) => json!({"nextCursor": cursor}),
        None => json!({}),
    };
    ResponseTemplate::new(200).set_body_string(
        json!({
            "servers": servers,
            "metadata": metadata
        })
        .to_string(),
    )
}

fn remote_server(name: &str, version: &str, url: &str) -> Value {
    json!({
        "server": {
            "name": name,
            "title": name.rsplit('/').next().unwrap_or(name),
            "description": "synthetic registry entry",
            "version": version,
            "remotes": [{"type": "streamable-http", "url": url}]
        }
    })
}

fn package_server(name: &str, version: &str, identifier: &str, runtime_hint: &str) -> Value {
    json!({
        "server": {
            "name": name,
            "title": "Demo Server",
            "description": "demo package",
            "version": version,
            "packages": [{
                "registryType": "npm",
                "identifier": identifier,
                "runtimeHint": runtime_hint,
                "transport": {"type": "stdio"},
                "runtimeArguments": [{"type": "positional", "value": "-y"}],
                "environmentVariables": [
                    {"name": "API_KEY", "isRequired": true, "description": "synthetic"}
                ]
            }]
        }
    })
}

fn test_market(environment: &TestEnvironment, server: &MockServer) -> McpMarket {
    let base = Url::parse(&format!("{}/v0/servers", server.uri())).unwrap();
    McpMarket::with_registry_base(
        &environment.paths,
        Arc::new(ReqwestHttpClient::trusted()),
        environment.clock.clone(),
        base,
    )
    .unwrap()
}

fn market_server(registry_name: &str, version: &str) -> MarketServer {
    MarketServer {
        registry_name: registry_name.to_string(),
        key: key_from_name(registry_name),
        name: registry_name.to_string(),
        description: None,
        version: Some(version.to_string()),
        website_url: None,
        transport: "streamable-http".to_string(),
        url: Some(SAFE_REMOTE_URL.to_string()),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
    }
}

#[test]
fn key_naming_uses_tail_plus_owner_and_safe_fallback() {
    assert_eq!(
        key_from_name("io.synthetic.owner/my-server"),
        "my-server-owner"
    );
    assert_eq!(
        key_from_name("ac.synthetic/air-conditioners"),
        "air-conditioners-synthetic"
    );
    assert_eq!(key_from_name("Owner/MyServer"), "myserver-owner");
    let degenerate = key_from_name("///");
    assert!(!degenerate.is_empty());
    let sanitized = key_from_name("a.synthetic/weird name!");
    assert!(!sanitized.starts_with(['-', '.', '_']));
    assert!(!sanitized.ends_with(['-', '.', '_']));
}

#[test]
fn version_key_compares_numerically() {
    assert!(version_key("1.10.0") > version_key("1.9.0"));
    assert_eq!(version_key("abc"), vec![0]);
    assert_eq!(version_key(""), vec![0]);
}

#[test]
fn dedupe_keeps_newest_version_and_distinct_registries() {
    let rows = vec![
        market_server("io.synthetic/alpha", "1.0.0"),
        market_server("io.synthetic/alpha", "1.1.0"),
        market_server("io.synthetic/beta", "1.0.0"),
    ];
    let deduped = dedupe_by_registry(rows);
    assert_eq!(deduped.len(), 2);
    let alpha = deduped
        .iter()
        .find(|row| row.registry_name == "io.synthetic/alpha")
        .unwrap();
    assert_eq!(alpha.version.as_deref(), Some("1.1.0"));
}

#[test]
fn endpoint_from_server_prefers_remote_and_builds_stdio_packages() {
    let remote = json!({
        "name": "io.synthetic/demo",
        "version": "1.0.0",
        "remotes": [{"type": "streamable-http", "url": SAFE_REMOTE_URL}],
        "packages": [{
            "registryType": "npm",
            "identifier": "demo-mcp",
            "runtimeHint": "npx",
            "transport": {"type": "stdio"}
        }]
    });
    let row = endpoint_from_server(&remote).unwrap();
    assert_eq!(row.transport, "streamable-http");
    assert_eq!(row.url.as_deref(), Some(SAFE_REMOTE_URL));

    let package = json!({
        "name": "io.synthetic/demo",
        "version": "2.0.0",
        "packages": [{
            "registryType": "npm",
            "identifier": "demo-mcp",
            "runtimeHint": "npx",
            "transport": {"type": "stdio"},
            "runtimeArguments": [{"type": "positional", "value": "-y"}],
            "environmentVariables": [
                {"name": "API_KEY", "isRequired": true, "description": "synthetic"}
            ]
        }]
    });
    let row = endpoint_from_server(&package).unwrap();
    assert_eq!(row.transport, "stdio");
    assert_eq!(row.command.as_deref(), Some("npx"));
    assert_eq!(row.args, vec!["-y", "demo-mcp"]);
    assert_eq!(row.env.len(), 1);
    assert_eq!(row.env[0].name, "API_KEY");
    assert!(row.env[0].required);
}

#[test]
fn endpoint_from_server_infers_runtime_and_rejects_unusable_entries() {
    for (registry_type, expected_command) in [("npm", "npx"), ("pypi", "uvx")] {
        let server = json!({
            "name": "io.synthetic/runtime",
            "packages": [{
                "registryType": registry_type,
                "identifier": "runtime-package",
                "transport": {"type": "stdio"}
            }]
        });
        assert_eq!(
            endpoint_from_server(&server).unwrap().command.as_deref(),
            Some(expected_command)
        );
    }
    for unusable in [
        json!({}),
        json!({"name": "io.synthetic/empty"}),
        json!({"name": "io.synthetic/empty", "remotes": []}),
        json!({"name": "io.synthetic/empty", "packages": [{"identifier": ""}]}),
    ] {
        assert!(endpoint_from_server(&unusable).is_none());
    }
}

#[tokio::test]
async fn index_pagination_deduplicates_and_caches_until_ttl_expiry() {
    let environment = TestEnvironment::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            if query_param(request, "search").is_some() {
                return ResponseTemplate::new(400);
            }
            match query_param(request, "cursor").as_deref() {
                None => registry_page(
                    vec![remote_server(
                        "io.synthetic/alpha",
                        "1.0.0",
                        SAFE_REMOTE_URL,
                    )],
                    Some("page-two"),
                ),
                Some("page-two") => registry_page(
                    vec![
                        remote_server("io.synthetic/alpha", "1.1.0", SAFE_REMOTE_URL),
                        remote_server("io.synthetic/beta", "2.0.0", SAFE_REMOTE_URL),
                    ],
                    None,
                ),
                _ => ResponseTemplate::new(400),
            }
        })
        .mount(&server)
        .await;
    let market = test_market(&environment, &server);
    let deadline = Instant::now() + Duration::from_secs(5);
    let first = market
        .fetch_index_page(false, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(!first.cache_hit);
    assert_eq!(first.source, "registry");
    assert_eq!(first.total, 2);
    assert!(first.fetched_at.is_some());
    let alpha = first
        .servers
        .iter()
        .find(|item| item.source == "io.synthetic/alpha")
        .unwrap();
    assert_eq!(alpha.latest_version.as_deref(), Some("1.1.0"));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
    assert!(market.index_cache_path().is_file());

    let cached = market
        .fetch_index_page(false, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(cached.cache_hit);
    assert_eq!(cached.total, 2);
    assert_eq!(cached.fetched_at, first.fetched_at);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    environment.clock.advance(ChronoDuration::hours(13));
    let refreshed = market
        .fetch_index_page(false, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(!refreshed.cache_hit);
    assert_eq!(server.received_requests().await.unwrap().len(), 4);
}

#[tokio::test]
async fn search_is_online_and_featured_uses_multiple_cached_queries() {
    let environment = TestEnvironment::new().unwrap();
    let server = MockServer::start().await;
    let searches = Arc::new(Mutex::new(Vec::new()));
    let seen = searches.clone();
    Mock::given(any())
        .respond_with(move |request: &Request| {
            let Some(search) = query_param(request, "search") else {
                return ResponseTemplate::new(400);
            };
            seen.lock().unwrap().push(search.clone());
            if query_param(request, "cursor").is_some() {
                return registry_page(Vec::new(), None);
            }
            match search.as_str() {
                "filesystem" => registry_page(
                    vec![remote_server(
                        "io.synthetic/filesystem",
                        "1.2.0",
                        SAFE_REMOTE_URL,
                    )],
                    None,
                ),
                "github" => registry_page(
                    vec![package_server(
                        "io.synthetic/github",
                        "2.0.0",
                        "github-mcp",
                        "npx",
                    )],
                    None,
                ),
                _ => registry_page(Vec::new(), None),
            }
        })
        .mount(&server)
        .await;
    let market = test_market(&environment, &server);
    let deadline = Instant::now() + Duration::from_secs(5);
    let featured = market
        .featured(60, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(!featured.cache_hit);
    assert_eq!(featured.source, "registry");
    assert_eq!(featured.total, 2);
    assert_eq!(featured.servers.len(), 2);
    assert_eq!(searches.lock().unwrap().len(), 4);
    assert!(market.featured_cache_path().is_file());

    let cached = market
        .featured(60, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(cached.cache_hit);
    assert_eq!(cached.fetched_at, featured.fetched_at);
    assert_eq!(searches.lock().unwrap().len(), 4);

    let searched = market
        .search("filesystem", 60, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(!searched.cache_hit);
    assert_eq!(searched.total, 1);
    assert_eq!(searched.servers[0].source, "io.synthetic/filesystem");
    assert_eq!(searches.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn registry_errors_distinguish_retryable_failures() {
    let environment = TestEnvironment::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| match request.url.path() {
            "/transient/v0/servers" => ResponseTemplate::new(503),
            "/missing/v0/servers" => ResponseTemplate::new(404),
            "/invalid/v0/servers" => ResponseTemplate::new(200).set_body_string("not-json"),
            _ => ResponseTemplate::new(400),
        })
        .mount(&server)
        .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    for (prefix, retryable) in [("transient", true), ("missing", false), ("invalid", false)] {
        let base = Url::parse(&format!("{}/{prefix}/v0/servers", server.uri())).unwrap();
        let market = McpMarket::with_registry_base(
            &environment.paths,
            Arc::new(ReqwestHttpClient::trusted()),
            environment.clock.clone(),
            base,
        )
        .unwrap();
        let error = market
            .fetch_index(true, CancellationToken::new(), deadline)
            .await
            .unwrap_err();
        assert_eq!(
            is_retryable_mcp_market_error(&error),
            retryable,
            "{prefix}: {error:?}"
        );
    }
}

struct RecordingInstaller {
    calls: AtomicUsize,
    plan: Mutex<Option<McpMarketInstallPlan>>,
}

impl RecordingInstaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            plan: Mutex::new(None),
        }
    }
}

#[async_trait]
impl MarketEndpointInstaller for RecordingInstaller {
    async fn install_market_endpoint(
        &self,
        plan: &McpMarketInstallPlan,
    ) -> Result<EndpointRecord, AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.plan.lock().unwrap() = Some(plan.clone());
        Ok(EndpointRecord {
            args: plan.args.clone(),
            auth_mode: "token".to_string(),
            auth_ref: None,
            command: plan.command.clone(),
            key: plan.key.clone(),
            legacy_names: Vec::new(),
            mcp_attach: Vec::new(),
            name: plan.name.clone(),
            required_yaml: None,
            transport: plan.transport.clone(),
            url: plan.url.clone(),
        })
    }
}

fn tree_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                visit(root, &path, out);
            } else if metadata.is_file() {
                out.push((relative, fs::read(&path).unwrap_or_default()));
            } else {
                out.push((relative, Vec::new()));
            }
        }
    }
    let mut out = Vec::new();
    visit(root, root, &mut out);
    out.sort_by(|left, right| left.0.cmp(&right.0));
    out
}

#[tokio::test]
async fn dry_run_market_install_writes_nothing_and_real_install_guides_fix_mcp() {
    let environment = TestEnvironment::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| {
            if query_param(request, "search").as_deref() != Some("demo") {
                return ResponseTemplate::new(400);
            }
            registry_page(
                vec![package_server(
                    "io.synthetic/demo",
                    "2.0.0",
                    "demo-mcp",
                    "npx",
                )],
                None,
            )
        })
        .mount(&server)
        .await;
    let market = test_market(&environment, &server);
    let installer = RecordingInstaller::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let before = tree_snapshot(environment.root_path());
    let dry_run = market
        .install(
            "io.synthetic/demo",
            true,
            Some(&installer),
            CancellationToken::new(),
            deadline,
        )
        .await
        .unwrap();
    let after = tree_snapshot(environment.root_path());
    assert_eq!(before, after);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
    assert!(dry_run.dry_run);
    assert!(!dry_run.applied);
    assert!(dry_run.endpoint.is_none());
    assert_eq!(dry_run.plan.key, "demo-synthetic");
    assert_eq!(dry_run.plan.transport, "stdio");
    assert_eq!(dry_run.plan.command.as_deref(), Some("npx"));
    assert_eq!(dry_run.plan.args, vec!["-y", "demo-mcp"]);
    assert_eq!(dry_run.plan.env_required, vec!["API_KEY"]);
    assert!(dry_run.next_step.contains("fix_mcp"));
    assert!(!market.index_cache_path().exists());
    assert!(!market.featured_cache_path().exists());

    let installed = market
        .install(
            "io.synthetic/demo",
            false,
            Some(&installer),
            CancellationToken::new(),
            deadline,
        )
        .await
        .unwrap();
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
    assert!(installed.applied);
    assert!(!installed.dry_run);
    assert_eq!(installed.endpoint.unwrap().key, "demo-synthetic");
    assert!(installed.next_step.contains("fix_mcp"));
    assert!(!installed.next_step.to_ascii_lowercase().contains("mounted"));
}

#[tokio::test]
async fn corrupt_index_cache_is_ignored_and_rebuilt() {
    let environment = TestEnvironment::new().unwrap();
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|_request: &Request| {
            registry_page(
                vec![remote_server(
                    "io.synthetic/cache",
                    "1.0.0",
                    SAFE_REMOTE_URL,
                )],
                None,
            )
        })
        .mount(&server)
        .await;
    let market = test_market(&environment, &server);
    fs::create_dir_all(environment.paths.data_root()).unwrap();
    fs::write(market.index_cache_path(), b"{not json").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let page = market
        .fetch_index_page(false, CancellationToken::new(), deadline)
        .await
        .unwrap();
    assert!(!page.cache_hit);
    assert_eq!(page.total, 1);
    let rewritten = fs::read(market.index_cache_path()).unwrap();
    assert!(serde_json::from_slice::<Value>(&rewritten).is_ok());
}

#[test]
fn default_market_source_is_fixed_and_read_only() {
    let environment = TestEnvironment::new().unwrap();
    let market = McpMarket::new(
        &environment.paths,
        Arc::new(ReqwestHttpClient::trusted()),
        environment.clock.clone(),
    )
    .unwrap();
    assert_eq!(market.registry_base().scheme(), "https");
    assert_eq!(
        market.registry_base().path().trim_end_matches('/'),
        "/v0/servers"
    );
}
