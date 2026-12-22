use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::{header, HeaderMap, HeaderValue, Method};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sms_contracts::snapshot::{EndpointRecord, McpMarketItem, McpMarketPage};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::fs_atomic::{AtomicFileStore, AtomicWriteOptions, FileMode};
use sms_foundation::http::HttpRequest;
use sms_foundation::paths::AppPaths;
use sms_foundation::time::Clock;
use sms_foundation::{CancellationToken, HttpClient};
use url::Url;

pub type McpMarketError = AppError;

pub const REGISTRY_BASE: &str = "https://registry.modelcontextprotocol.io/v0/servers";
pub const FEATURED_QUERIES: &[&str] = &["filesystem", "github", "database", "search"];
pub const PAGE_LIMIT: usize = 100;
pub const MAX_PAGES: usize = 8;
pub const MAX_SEARCH_PAGES: usize = 2;
pub const INDEX_CACHE_TTL_SECONDS: i64 = 12 * 60 * 60;
pub const FEATURED_CACHE_TTL_SECONDS: i64 = 6 * 60 * 60;

const CACHE_SCHEMA_VERSION: u32 = 1;
const REQUEST_TIMEOUT_CAP: Duration = Duration::from_secs(25);
const MARKET_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const USER_AGENT: &str = "skill-mcp-studio";
const MARKET_SOURCE: &str = "registry";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketEnvironmentVariable {
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketServer {
    pub registry_name: String,
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub website_url: Option<String>,
    pub transport: String,
    pub url: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<MarketEnvironmentVariable>,
}

impl MarketServer {
    pub fn to_market_item(&self) -> McpMarketItem {
        McpMarketItem {
            description: self.description.clone(),
            latest_version: self.version.clone(),
            name: self.name.clone(),
            source: self.registry_name.clone(),
            url: self.url.clone().or_else(|| self.website_url.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpMarketInstallPlan {
    pub dry_run: bool,
    pub registry_name: String,
    pub key: String,
    pub name: String,
    pub transport: String,
    pub url: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env_required: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpMarketInstallOutcome {
    pub dry_run: bool,
    pub applied: bool,
    pub plan: McpMarketInstallPlan,
    pub endpoint: Option<EndpointRecord>,
    pub next_step: String,
}

#[async_trait]
pub trait MarketEndpointInstaller: Send + Sync {
    async fn install_market_endpoint(
        &self,
        plan: &McpMarketInstallPlan,
    ) -> Result<EndpointRecord, AppError>;
}

#[derive(Debug, Serialize, Deserialize)]
struct IndexCache {
    schema_version: u32,
    fetched_at: DateTime<Utc>,
    servers: Vec<MarketServer>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FeaturedCache {
    schema_version: u32,
    fetched_at: DateTime<Utc>,
    servers: Vec<MarketServer>,
    total: usize,
}

struct IndexFetch {
    servers: Vec<MarketServer>,
    fetched_at: DateTime<Utc>,
    cache_hit: bool,
}

pub struct McpMarket {
    http: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
    registry_base: Url,
    index_cache_path: PathBuf,
    featured_cache_path: PathBuf,
    page_limit: usize,
    max_pages: usize,
    max_search_pages: usize,
    max_response_bytes: usize,
}

impl fmt::Debug for McpMarket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpMarket")
            .field("registry_base", &self.registry_base.as_str())
            .field("index_cache_path", &self.index_cache_path)
            .field("featured_cache_path", &self.featured_cache_path)
            .field("page_limit", &self.page_limit)
            .field("max_pages", &self.max_pages)
            .field("max_search_pages", &self.max_search_pages)
            .field("max_response_bytes", &self.max_response_bytes)
            .finish()
    }
}

impl McpMarket {
    pub fn new(
        paths: &AppPaths,
        http: Arc<dyn HttpClient>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AppError> {
        let registry_base = Url::parse(REGISTRY_BASE).map_err(|_| {
            AppError::new(
                ErrorCode::ConfigError,
                "the fixed MCP registry URL is invalid",
            )
        })?;
        Self::with_registry_base(paths, http, clock, registry_base)
    }

    /// Inject a registry endpoint for tests or a controlled mirror. The source
    /// is fixed for the lifetime of the market instance and is never editable
    /// through user configuration.
    pub fn with_registry_base(
        paths: &AppPaths,
        http: Arc<dyn HttpClient>,
        clock: Arc<dyn Clock>,
        mut registry_base: Url,
    ) -> Result<Self, AppError> {
        if !matches!(registry_base.scheme(), "http" | "https") || registry_base.host_str().is_none()
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "MCP registry base must be an absolute HTTP(S) URL",
            ));
        }
        registry_base.set_query(None);
        registry_base.set_fragment(None);
        Ok(Self {
            http,
            clock,
            registry_base,
            index_cache_path: paths.mcp_market_index_path(),
            featured_cache_path: paths.mcp_market_featured_path(),
            page_limit: PAGE_LIMIT,
            max_pages: MAX_PAGES,
            max_search_pages: MAX_SEARCH_PAGES,
            max_response_bytes: MARKET_MAX_RESPONSE_BYTES,
        })
    }

    pub fn registry_base(&self) -> &Url {
        &self.registry_base
    }

    pub fn index_cache_path(&self) -> &Path {
        &self.index_cache_path
    }

    pub fn featured_cache_path(&self) -> &Path {
        &self.featured_cache_path
    }

    pub async fn fetch_index(
        &self,
        force: bool,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<Vec<MarketServer>, McpMarketError> {
        Ok(self
            .fetch_index_internal(force, &cancel, deadline)
            .await?
            .servers)
    }

    pub async fn fetch_index_page(
        &self,
        force: bool,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<McpMarketPage, McpMarketError> {
        let fetched = self.fetch_index_internal(force, &cancel, deadline).await?;
        let total = fetched.servers.len();
        Ok(McpMarketPage {
            cache_hit: fetched.cache_hit,
            fetched_at: Some(fetched.fetched_at),
            servers: fetched
                .servers
                .iter()
                .map(MarketServer::to_market_item)
                .collect(),
            source: MARKET_SOURCE.to_string(),
            total,
        })
    }

    async fn fetch_index_internal(
        &self,
        force: bool,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<IndexFetch, McpMarketError> {
        ensure_active(cancel, deadline, "MCP registry index fetch")?;
        if !force {
            if let Some(cache) = self.load_index_cache() {
                return Ok(IndexFetch {
                    servers: cache.servers,
                    fetched_at: cache.fetched_at,
                    cache_hit: true,
                });
            }
        }
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0_usize;
        while pages < self.max_pages {
            ensure_active(cancel, deadline, "MCP registry index fetch")?;
            let url = self.registry_url(None, cursor.as_deref());
            let payload = self.get_json(url, cancel, deadline).await?;
            let (page_rows, next_cursor) = parse_registry_page(&payload)?;
            rows.extend(page_rows);
            pages += 1;
            match next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => break,
            }
        }
        let servers = dedupe_by_registry(rows);
        let fetched_at = self.clock.now();
        let _ = self.save_index_cache(&servers, fetched_at);
        Ok(IndexFetch {
            servers,
            fetched_at,
            cache_hit: false,
        })
    }

    pub async fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<McpMarketPage, McpMarketError> {
        ensure_active(&cancel, deadline, "MCP registry search")?;
        let query = query.trim();
        if query.is_empty() {
            return self.featured(limit, cancel, deadline).await;
        }
        if limit == 0 {
            return Ok(self.empty_page());
        }
        let (servers, fetched_at) = self.search_servers(query, limit, &cancel, deadline).await?;
        let total = servers.len();
        Ok(McpMarketPage {
            cache_hit: false,
            fetched_at: Some(fetched_at),
            servers: servers
                .into_iter()
                .take(limit)
                .map(|server| server.to_market_item())
                .collect(),
            source: MARKET_SOURCE.to_string(),
            total,
        })
    }

    async fn search_servers(
        &self,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<(Vec<MarketServer>, DateTime<Utc>), McpMarketError> {
        ensure_active(cancel, deadline, "MCP registry search")?;
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0_usize;
        let target = limit.max(1).saturating_mul(2);
        while pages < self.max_search_pages && rows.len() < target {
            ensure_active(cancel, deadline, "MCP registry search")?;
            let url = self.registry_url(Some(query), cursor.as_deref());
            let payload = self.get_json(url, cancel, deadline).await?;
            let (page_rows, next_cursor) = parse_registry_page(&payload)?;
            rows.extend(page_rows);
            pages += 1;
            match next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => break,
            }
        }
        Ok((dedupe_by_registry(rows), self.clock.now()))
    }

    pub async fn featured(
        &self,
        limit: usize,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<McpMarketPage, McpMarketError> {
        self.featured_with_cache(limit, cancel, deadline, true)
            .await
    }

    pub async fn featured_with_cache(
        &self,
        limit: usize,
        cancel: CancellationToken,
        deadline: Instant,
        persist_cache: bool,
    ) -> Result<McpMarketPage, McpMarketError> {
        ensure_active(&cancel, deadline, "MCP registry featured request")?;
        if let Some(cache) = self.load_featured_cache() {
            return Ok(McpMarketPage {
                cache_hit: true,
                fetched_at: Some(cache.fetched_at),
                servers: cache
                    .servers
                    .iter()
                    .take(limit)
                    .map(MarketServer::to_market_item)
                    .collect(),
                source: MARKET_SOURCE.to_string(),
                total: cache.total.max(cache.servers.len()),
            });
        }
        let mut merged = Vec::new();
        let mut positions: BTreeMap<String, usize> = BTreeMap::new();
        let mut failures = Vec::new();
        let mut successes = 0_usize;
        for query in FEATURED_QUERIES {
            match self.search_servers(query, limit, &cancel, deadline).await {
                Ok((rows, _)) => {
                    successes += 1;
                    for row in rows {
                        let registry_name = row.registry_name.clone();
                        if let std::collections::btree_map::Entry::Vacant(entry) =
                            positions.entry(registry_name)
                        {
                            entry.insert(merged.len());
                            merged.push(row);
                        }
                    }
                }
                Err(error) => failures.push(error),
            }
            if cancel.is_cancelled() {
                return Err(market_error(
                    ErrorCode::NetworkError,
                    "MCP registry featured request cancelled",
                    false,
                ));
            }
        }
        if successes == 0 && !failures.is_empty() {
            return Err(failures.remove(0));
        }
        let fetched_at = self.clock.now();
        let total = merged.len();
        if persist_cache && !merged.is_empty() {
            let _ = self.save_featured_cache(&merged, fetched_at);
        }
        Ok(McpMarketPage {
            cache_hit: false,
            fetched_at: Some(fetched_at),
            servers: merged
                .into_iter()
                .take(limit)
                .map(|server| server.to_market_item())
                .collect(),
            source: MARKET_SOURCE.to_string(),
            total,
        })
    }

    pub async fn describe(
        &self,
        registry_name: &str,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<Option<MarketServer>, McpMarketError> {
        ensure_active(&cancel, deadline, "MCP registry describe")?;
        let target = registry_name.trim();
        if target.is_empty() {
            return Ok(None);
        }
        let tail = target
            .replace('\\', "/")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if tail.is_empty() {
            return Ok(None);
        }
        let (rows, _) = self.search_servers(&tail, 100, &cancel, deadline).await?;
        Ok(rows
            .into_iter()
            .find(|server| server.registry_name == target))
    }

    pub async fn plan_install(
        &self,
        registry_name: &str,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<McpMarketInstallPlan, McpMarketError> {
        let server = self
            .describe(registry_name, cancel, deadline)
            .await?
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("MCP registry service not found: {}", registry_name.trim()),
                )
            })?;
        Ok(install_plan(&server, true))
    }

    pub async fn install(
        &self,
        registry_name: &str,
        dry_run: bool,
        installer: Option<&dyn MarketEndpointInstaller>,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<McpMarketInstallOutcome, McpMarketError> {
        let server = self
            .describe(registry_name, cancel, deadline)
            .await?
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("MCP registry service not found: {}", registry_name.trim()),
                )
            })?;
        let plan = install_plan(&server, dry_run);
        if dry_run {
            return Ok(McpMarketInstallOutcome {
                dry_run: true,
                applied: false,
                plan,
                endpoint: None,
                next_step:
                    "dry-run: endpoint library was not modified; after a real install run fix_mcp to attach it to clients"
                        .to_string(),
            });
        }
        let installer = installer.ok_or_else(|| {
            AppError::new(
                ErrorCode::BlockedPolicy,
                "MCP endpoint installer is unavailable",
            )
        })?;
        let endpoint = installer.install_market_endpoint(&plan).await?;
        Ok(McpMarketInstallOutcome {
            dry_run: false,
            applied: true,
            plan,
            endpoint: Some(endpoint),
            next_step: "endpoint stored in library; run fix_mcp to attach it to clients"
                .to_string(),
        })
    }

    fn empty_page(&self) -> McpMarketPage {
        McpMarketPage {
            cache_hit: false,
            fetched_at: Some(self.clock.now()),
            servers: Vec::new(),
            source: MARKET_SOURCE.to_string(),
            total: 0,
        }
    }

    fn registry_url(&self, search: Option<&str>, cursor: Option<&str>) -> Url {
        let mut url = self.registry_base.clone();
        url.set_query(None);
        url.set_fragment(None);
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(search) = search {
                pairs.append_pair("search", search);
            }
            pairs.append_pair("limit", &self.page_limit.to_string());
            if let Some(cursor) = cursor {
                pairs.append_pair("cursor", cursor);
            }
        }
        url
    }

    async fn get_json(
        &self,
        url: Url,
        cancel: &CancellationToken,
        deadline: Instant,
    ) -> Result<Value, McpMarketError> {
        ensure_active(cancel, deadline, "MCP registry request")?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mut request = HttpRequest::new(Method::GET, url);
        request.timeout = remaining.min(REQUEST_TIMEOUT_CAP);
        request.max_bytes = self.max_response_bytes;
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        request.headers = headers;

        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(market_error(
                    ErrorCode::NetworkError,
                    "MCP registry request cancelled",
                    false,
                ));
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                return Err(market_error(
                    ErrorCode::NetworkError,
                    "MCP registry request timed out",
                    true,
                ));
            }
            result = self.http.send(request, cancel.clone()) => result,
        };
        let response = match response {
            Ok(response) => response,
            Err(error) => return Err(classify_transport_error(error)),
        };
        if !(200..300).contains(&response.status) {
            let retryable =
                response.status == 408 || response.status == 429 || response.status >= 500;
            return Err(market_error(
                ErrorCode::NetworkError,
                format!("MCP registry returned HTTP {}", response.status),
                retryable,
            ));
        }
        serde_json::from_slice::<Value>(&response.body).map_err(|_| {
            market_error(
                ErrorCode::NetworkError,
                "MCP registry returned invalid JSON",
                false,
            )
        })
    }

    fn load_index_cache(&self) -> Option<IndexCache> {
        let cache: IndexCache = read_cache(&self.index_cache_path)?;
        if cache.schema_version != CACHE_SCHEMA_VERSION {
            return None;
        }
        cache_is_fresh(
            self.clock.now(),
            cache.fetched_at,
            ChronoDuration::seconds(INDEX_CACHE_TTL_SECONDS),
        )
        .then_some(cache)
    }

    fn save_index_cache(
        &self,
        servers: &[MarketServer],
        fetched_at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        write_cache(
            &self.index_cache_path,
            &IndexCache {
                schema_version: CACHE_SCHEMA_VERSION,
                fetched_at,
                servers: servers.to_vec(),
            },
        )
    }

    fn load_featured_cache(&self) -> Option<FeaturedCache> {
        let cache: FeaturedCache = read_cache(&self.featured_cache_path)?;
        if cache.schema_version != CACHE_SCHEMA_VERSION {
            return None;
        }
        cache_is_fresh(
            self.clock.now(),
            cache.fetched_at,
            ChronoDuration::seconds(FEATURED_CACHE_TTL_SECONDS),
        )
        .then_some(cache)
    }

    fn save_featured_cache(
        &self,
        servers: &[MarketServer],
        fetched_at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        write_cache(
            &self.featured_cache_path,
            &FeaturedCache {
                schema_version: CACHE_SCHEMA_VERSION,
                fetched_at,
                servers: servers.to_vec(),
                total: servers.len(),
            },
        )
    }
}

pub fn is_retryable_mcp_market_error(error: &McpMarketError) -> bool {
    error.details.iter().any(|detail| detail == "retryable")
}

pub fn key_from_name(name: &str) -> String {
    let normalized = name.replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let tail = parts.last().copied().unwrap_or("mcp-server");
    let owner = if parts.len() >= 2 {
        let candidate = parts[parts.len() - 2];
        let candidate = if candidate.contains('.') {
            candidate
                .split('.')
                .rfind(|part| !part.is_empty())
                .unwrap_or(candidate)
        } else {
            candidate
        };
        if matches!(
            candidate.to_ascii_lowercase().as_str(),
            "io" | "com" | "dev" | "org" | "net" | "ai"
        ) {
            ""
        } else {
            candidate
        }
    } else {
        ""
    };
    let base = clean_key_part(tail);
    let owner = clean_key_part(owner);
    let base = if base.is_empty() {
        "mcp-server".to_string()
    } else {
        base
    };
    if owner.is_empty() {
        base
    } else {
        format!("{base}-{owner}")
    }
}

fn clean_key_part(segment: &str) -> String {
    segment
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches(|ch| matches!(ch, '-' | '.' | '_'))
        .to_string()
}

pub fn version_key(version: &str) -> Vec<u64> {
    version
        .replace('-', ".")
        .split('.')
        .map(|segment| segment.parse::<u64>().unwrap_or(0))
        .collect()
}

pub fn dedupe_by_registry(rows: Vec<MarketServer>) -> Vec<MarketServer> {
    let mut best: Vec<MarketServer> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows {
        let identity = if row.registry_name.is_empty() {
            row.key.clone()
        } else {
            row.registry_name.clone()
        };
        if let Some(index) = positions.get(&identity).copied() {
            let current = version_key(best[index].version.as_deref().unwrap_or(""));
            let candidate = version_key(row.version.as_deref().unwrap_or(""));
            if candidate > current {
                best[index] = row;
            }
        } else {
            positions.insert(identity, best.len());
            best.push(row);
        }
    }
    best
}

pub fn endpoint_from_server(server: &Value) -> Option<MarketServer> {
    let object = server.as_object()?;
    let registry_name = string_field(object, "name")?;
    let name = string_field(object, "title").unwrap_or_else(|| registry_name.clone());
    let description = string_field(object, "description");
    let version = string_field(object, "version");
    let website_url = string_field(object, "websiteUrl");
    let key = key_from_name(&registry_name);

    if let Some(remotes) = object.get("remotes").and_then(Value::as_array) {
        for remote in remotes {
            let Some(remote) = remote.as_object() else {
                continue;
            };
            let Some(url) = string_field(remote, "url") else {
                continue;
            };
            let Ok(parsed) = Url::parse(&url) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                continue;
            }
            return Some(MarketServer {
                registry_name,
                key,
                name,
                description,
                version,
                website_url,
                transport: "streamable-http".to_string(),
                url: Some(url),
                command: None,
                args: Vec::new(),
                env: Vec::new(),
            });
        }
    }

    let packages = object.get("packages").and_then(Value::as_array)?;
    for package in packages {
        let Some(package) = package.as_object() else {
            continue;
        };
        let Some(identifier) = string_field(package, "identifier") else {
            continue;
        };
        let mut command = string_field(package, "runtimeHint").unwrap_or_default();
        if command.is_empty() {
            command = match string_field(package, "registryType")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "npm" => "npx".to_string(),
                "pypi" => "uvx".to_string(),
                _ => continue,
            };
        }
        let transport = package
            .get("transport")
            .and_then(Value::as_object)
            .and_then(|transport| string_field(transport, "type"));
        if transport.as_deref().is_some_and(|value| value != "stdio") {
            continue;
        }
        let mut args = package
            .get("runtimeArguments")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_object()?.get("value")?.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        args.push(identifier);
        let env = package
            .get("environmentVariables")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let item = item.as_object()?;
                        let name = string_field(item, "name")?;
                        let required = item
                            .get("isRequired")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let description = string_field(item, "description");
                        Some(MarketEnvironmentVariable {
                            name,
                            required,
                            description,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Some(MarketServer {
            registry_name,
            key,
            name,
            description,
            version,
            website_url,
            transport: "stdio".to_string(),
            url: None,
            command: Some(command),
            args,
            env,
        });
    }
    None
}

fn string_field(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let value = object.get(key)?;
    let text = match value {
        Value::String(value) => value.trim().to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(value) => value.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn parse_registry_page(payload: &Value) -> Result<(Vec<MarketServer>, Option<String>), AppError> {
    let servers = payload
        .get("servers")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            market_error(
                ErrorCode::NetworkError,
                "MCP registry response is missing the servers array",
                false,
            )
        })?;
    let rows = servers
        .iter()
        .filter_map(|item| {
            let server = item.as_object()?.get("server")?;
            endpoint_from_server(server)
        })
        .collect();
    let next_cursor = payload
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|metadata| metadata.get("nextCursor"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_string);
    Ok((rows, next_cursor))
}

fn install_plan(server: &MarketServer, dry_run: bool) -> McpMarketInstallPlan {
    McpMarketInstallPlan {
        dry_run,
        registry_name: server.registry_name.clone(),
        key: server.key.clone(),
        name: server.name.clone(),
        transport: server.transport.clone(),
        url: server.url.clone(),
        command: server.command.clone(),
        args: server.args.clone(),
        env_required: server
            .env
            .iter()
            .filter(|variable| variable.required)
            .map(|variable| variable.name.clone())
            .collect(),
    }
}

fn ensure_active(
    cancel: &CancellationToken,
    deadline: Instant,
    action: &str,
) -> Result<(), AppError> {
    if cancel.is_cancelled() {
        return Err(market_error(
            ErrorCode::NetworkError,
            format!("{action} cancelled"),
            false,
        ));
    }
    if Instant::now() >= deadline {
        return Err(market_error(
            ErrorCode::NetworkError,
            format!("{action} timed out"),
            true,
        ));
    }
    Ok(())
}

fn market_error(code: ErrorCode, message: impl Into<String>, retryable: bool) -> AppError {
    let mut error = AppError::new(code, message);
    error.details.push(if retryable {
        "retryable".to_string()
    } else {
        "non_retryable".to_string()
    });
    error
}

fn classify_transport_error(mut error: AppError) -> AppError {
    let message = error.message.to_ascii_lowercase();
    let retryable = !message.contains("cancel")
        && !message.contains("blocked")
        && !message.contains("size limit")
        && !message.contains("exceeds")
        && !message.contains("invalid");
    error
        .details
        .retain(|detail| detail != "retryable" && detail != "non_retryable");
    error.details.push(if retryable {
        "retryable".to_string()
    } else {
        "non_retryable".to_string()
    });
    error
}

fn cache_is_fresh(now: DateTime<Utc>, fetched_at: DateTime<Utc>, ttl: ChronoDuration) -> bool {
    let age = now.signed_duration_since(fetched_at);
    age >= ChronoDuration::zero() && age <= ttl
}

fn read_cache<T>(path: &Path) -> Option<T>
where
    T: serde::de::DeserializeOwned,
{
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_cache<T>(path: &Path, value: &T) -> Result<(), AppError>
where
    T: Serialize,
{
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "MCP registry cache path has no parent",
        )
    })?;
    if !parent.is_dir() {
        fs::create_dir_all(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create MCP registry cache directory: {error}"),
            )
        })?;
    }
    let bytes = serde_json::to_vec(value).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot encode MCP registry cache: {error}"),
        )
    })?;
    AtomicFileStore::always().atomic_write_with_options(
        path,
        &bytes,
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: false },
    )?;
    Ok(())
}
