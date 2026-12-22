use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use futures_core::Stream;
use futures_util::stream;
use http::{HeaderMap, Method};
use reqwest::redirect::Policy as ReqwestRedirectPolicy;
use sms_contracts::{AppError, ErrorCode};
use tokio::time::{sleep_until, Instant as TokioInstant};
use url::{Host, Url};

use crate::ssrf::{
    host_and_port, redirect_url, resolve_host_for_policy, sanitize_url_for_error,
    validate_http_url, DnsPolicy, ProxyPolicy, RedirectPolicy, SsrfPolicy,
};
use crate::CancellationToken;

const MAX_REDIRECT_HOPS: u8 = 5;
const MAX_RESTRICTED_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_RESPONSE_HEADERS: usize = 128;
const MAX_RESPONSE_HEADER_VALUE_BYTES: usize = 8 * 1024;
const MAX_RESPONSE_HEADER_TOTAL_BYTES: usize = 64 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_BYTES: usize = 2 * 1024 * 1024;

pub struct HttpRequest {
    pub method: Method,
    pub url: Url,
    pub headers: HeaderMap,
    pub body: Option<Bytes>,
    pub timeout: Duration,
    pub max_bytes: usize,
    pub redirect: RedirectPolicy,
    pub proxy: ProxyPolicy,
    pub dns: DnsPolicy,
    pub ssrf: SsrfPolicy,
}

impl HttpRequest {
    /// Defaults to the trusted-client profile: system proxy, TLS verification,
    /// system DNS and SSRF policy disabled.
    pub fn new(method: Method, url: Url) -> Self {
        Self {
            method,
            url,
            headers: HeaderMap::new(),
            body: None,
            timeout: DEFAULT_TIMEOUT,
            max_bytes: DEFAULT_MAX_BYTES,
            redirect: RedirectPolicy::Disabled,
            proxy: ProxyPolicy::System,
            dns: DnsPolicy::System,
            ssrf: SsrfPolicy::Disabled,
        }
    }

    pub fn get(url: Url) -> Self {
        Self::new(Method::GET, url)
    }

    /// Fixed restricted profile used by AI `fetch_url`.
    pub fn for_fetch_url(url: Url) -> Self {
        Self {
            redirect: RedirectPolicy::Limited {
                max_hops: MAX_REDIRECT_HOPS,
            },
            proxy: ProxyPolicy::Disabled,
            dns: DnsPolicy::System,
            ssrf: SsrfPolicy::PublicOnly,
            ..Self::get(url)
        }
    }

    /// Restricted profile for user-configured local model endpoints.
    pub fn for_local_model(method: Method, url: Url) -> Self {
        Self {
            redirect: RedirectPolicy::Limited {
                max_hops: MAX_REDIRECT_HOPS,
            },
            proxy: ProxyPolicy::Disabled,
            dns: DnsPolicy::System,
            ssrf: SsrfPolicy::PublicOrLoopback,
            ..Self::new(method, url)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

pub struct HttpStreamResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Pin<Box<dyn Stream<Item = Result<Bytes, AppError>> + Send>>,
}

#[async_trait]
pub trait HttpClient: Send + Sync {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, AppError>;

    async fn send_stream(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpStreamResponse, AppError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpClientProfile {
    Trusted,
    FetchUrl,
    LocalModel,
}

#[derive(Debug, Clone)]
enum CachedClient {
    Ready(Arc<reqwest::Client>),
    Failed(Arc<String>),
}

#[derive(Debug, Clone)]
pub struct ReqwestHttpClient {
    profile: HttpClientProfile,
    client: Arc<OnceLock<CachedClient>>,
}

impl ReqwestHttpClient {
    fn new(profile: HttpClientProfile) -> Self {
        Self {
            profile,
            client: Arc::new(OnceLock::new()),
        }
    }

    pub fn trusted() -> Self {
        Self::new(HttpClientProfile::Trusted)
    }

    pub fn fetch_url() -> Self {
        Self::new(HttpClientProfile::FetchUrl)
    }

    pub fn local_model() -> Self {
        Self::new(HttpClientProfile::LocalModel)
    }

    pub fn profile(&self) -> HttpClientProfile {
        self.profile
    }

    fn cached_client(&self) -> &CachedClient {
        self.client.get_or_init(|| {
            let mut builder = reqwest::Client::builder()
                .redirect(ReqwestRedirectPolicy::none())
                .connect_timeout(Duration::from_secs(10));
            if self.profile != HttpClientProfile::Trusted {
                builder = builder.no_proxy();
            }
            match builder.build() {
                Ok(client) => CachedClient::Ready(Arc::new(client)),
                Err(error) => CachedClient::Failed(Arc::new(format!(
                    "cannot build HTTP client: {}",
                    reqwest_error_kind(&error)
                ))),
            }
        })
    }
}

struct EffectiveLimits {
    max_bytes: usize,
    max_hops: u8,
}

fn validate_request(
    profile: HttpClientProfile,
    request: &HttpRequest,
) -> Result<EffectiveLimits, AppError> {
    if request.max_bytes == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "response body limit must be greater than zero",
        ));
    }
    let max_hops = request.redirect.max_hops()?;
    match profile {
        HttpClientProfile::Trusted => {
            if request.proxy != ProxyPolicy::System || request.ssrf != SsrfPolicy::Disabled {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "trusted client requires system proxy and disabled SSRF policy",
                ));
            }
        }
        HttpClientProfile::FetchUrl => {
            if request.proxy != ProxyPolicy::Disabled
                || request.ssrf != SsrfPolicy::PublicOnly
                || request.redirect
                    != (RedirectPolicy::Limited {
                        max_hops: MAX_REDIRECT_HOPS,
                    })
            {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "fetch_url requires no proxy, public-only SSRF policy and at most five redirects",
                ));
            }
        }
        HttpClientProfile::LocalModel => {
            if request.proxy != ProxyPolicy::Disabled
                || request.ssrf != SsrfPolicy::PublicOrLoopback
            {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "local model client requires no proxy and loopback-allowed SSRF policy",
                ));
            }
        }
    }
    validate_http_url(&request.url, request.ssrf)?;
    let max_bytes = if profile == HttpClientProfile::Trusted {
        request.max_bytes
    } else {
        request.max_bytes.min(MAX_RESTRICTED_BODY_BYTES)
    };
    Ok(EffectiveLimits {
        max_bytes,
        max_hops,
    })
}

fn build_client(
    request: &HttpRequest,
    url: &Url,
    pinned: Option<&[std::net::IpAddr]>,
    port: u16,
    deadline: Instant,
) -> Result<reqwest::Client, AppError> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or(Duration::ZERO);
    if remaining.is_zero() {
        return Err(network_error("request timed out"));
    }
    let mut builder = reqwest::Client::builder()
        .redirect(ReqwestRedirectPolicy::none())
        .connect_timeout(remaining.min(Duration::from_secs(10)));
    if request.proxy == ProxyPolicy::Disabled {
        builder = builder.no_proxy();
    }
    if let Some(addresses) = pinned {
        if let Some(Host::Domain(domain)) = url.host() {
            let socket_addresses: Vec<SocketAddr> = addresses
                .iter()
                .map(|address| SocketAddr::new(*address, port))
                .collect();
            builder = builder.resolve_to_addrs(domain, &socket_addresses);
        }
    }
    builder.build().map_err(|error| {
        AppError::new(
            ErrorCode::NetworkError,
            format!("cannot build HTTP client: {}", reqwest_error_kind(&error)),
        )
    })
}

async fn send_headers(
    cached: &CachedClient,
    request: &HttpRequest,
    limits: &EffectiveLimits,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<reqwest::Response, AppError> {
    let mut current_url = request.url.clone();
    let mut current_method = request.method.clone();
    let mut current_headers = request.headers.clone();
    let mut current_body = request.body.clone();
    let mut hops = 0_u8;

    loop {
        validate_http_url(&current_url, request.ssrf)?;
        let (host, port) = host_and_port(&current_url)?;
        let pinned = resolve_host_for_policy(&host, port, &request.dns, request.ssrf).await?;
        let client = if pinned.is_some() {
            build_client(request, &current_url, pinned.as_deref(), port, deadline)?
        } else {
            match cached {
                CachedClient::Ready(client) => (**client).clone(),
                CachedClient::Failed(message) => return Err(network_error(message.as_str())),
            }
        };
        let mut builder = client
            .request(current_method.clone(), current_url.clone())
            .headers(current_headers.clone());
        if let Some(body) = &current_body {
            builder = builder.body(body.clone());
        }
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(network_error("request cancelled")),
            _ = sleep_until(TokioInstant::from_std(deadline)) => return Err(network_error("request timed out")),
            result = builder.send() => result.map_err(|error| reqwest_error("request failed", &error))?,
        };

        if !response.status().is_redirection() || limits.max_hops == 0 {
            return Ok(response);
        }
        if hops >= limits.max_hops {
            return Err(network_error("too many redirects"));
        }
        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| network_error("redirect response is missing a valid Location header"))?;
        let next_url = redirect_url(&current_url, location, request.ssrf)?;
        let previous_origin = origin_key(&current_url);
        let next_origin = origin_key(&next_url);
        if previous_origin != next_origin {
            current_headers.remove(reqwest::header::AUTHORIZATION);
            current_headers.remove(reqwest::header::COOKIE);
            current_headers.remove(reqwest::header::PROXY_AUTHORIZATION);
        }
        let status = response.status().as_u16();
        if status == 303 || ((status == 301 || status == 302) && current_method == Method::POST) {
            current_method = Method::GET;
            current_body = None;
            current_headers.remove(reqwest::header::CONTENT_LENGTH);
            current_headers.remove(reqwest::header::CONTENT_TYPE);
            current_headers.remove(reqwest::header::TRANSFER_ENCODING);
        }
        hops = hops.saturating_add(1);
        current_url = next_url;
    }
}

fn origin_key(url: &Url) -> (String, String, Option<u16>) {
    let host = match url.host() {
        Some(Host::Domain(domain)) => domain.to_string(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        None => String::new(),
    };
    (url.scheme().to_string(), host, url.port_or_known_default())
}

fn response_headers(response: &reqwest::Response) -> Result<HeaderMap, AppError> {
    let headers: HeaderMap = response.headers().clone();
    if headers.len() > MAX_RESPONSE_HEADERS {
        return Err(network_error("response headers exceed count limit"));
    }
    let mut total = 0usize;
    for (name, value) in &headers {
        let entry_size = name.as_str().len().saturating_add(value.as_bytes().len());
        total = total.saturating_add(entry_size);
        if value.as_bytes().len() > MAX_RESPONSE_HEADER_VALUE_BYTES
            || total > MAX_RESPONSE_HEADER_TOTAL_BYTES
        {
            return Err(network_error("response headers exceed size limit"));
        }
    }
    Ok(headers)
}

async fn read_body_limited(
    mut response: reqwest::Response,
    max_bytes: usize,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<Bytes, AppError> {
    if let Some(length) = response.content_length() {
        if length > max_bytes as u64 {
            return Err(network_error("response body exceeds size limit"));
        }
    }
    let mut body = Vec::new();
    loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(network_error("request cancelled")),
            _ = sleep_until(TokioInstant::from_std(deadline)) => return Err(network_error("request timed out")),
            result = response.chunk() => result.map_err(|error| reqwest_error("response body read failed", &error))?,
        };
        let Some(chunk) = next else {
            break;
        };
        if body.len().saturating_add(chunk.len()) > max_bytes {
            return Err(network_error("response body exceeds size limit"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Bytes::from(body))
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, AppError> {
        let limits = validate_request(self.profile, &request)?;
        let deadline = Instant::now() + request.timeout;
        let response =
            send_headers(self.cached_client(), &request, &limits, deadline, &cancel).await?;
        let status = response.status().as_u16();
        let headers = response_headers(&response)?;
        let body = read_body_limited(response, limits.max_bytes, deadline, &cancel).await?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }

    async fn send_stream(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpStreamResponse, AppError> {
        let limits = validate_request(self.profile, &request)?;
        let deadline = Instant::now() + request.timeout;
        let response =
            send_headers(self.cached_client(), &request, &limits, deadline, &cancel).await?;
        let status = response.status().as_u16();
        let headers = response_headers(&response)?;
        let state = StreamState {
            response,
            cancel,
            deadline,
            remaining: limits.max_bytes,
            done: false,
        };
        let body = stream::unfold(state, |mut state| async move {
            if state.done {
                return None;
            }
            let outcome = tokio::select! {
                biased;
                _ = state.cancel.cancelled() => Err(network_error("request cancelled")),
                _ = sleep_until(TokioInstant::from_std(state.deadline)) => Err(network_error("request timed out")),
                result = state.response.chunk() => result.map_err(|error| reqwest_error("stream read failed", &error)),
            };
            match outcome {
                Ok(Some(chunk)) => {
                    if chunk.len() > state.remaining {
                        state.done = true;
                        Some((
                            Err(network_error("response body exceeds size limit")),
                            state,
                        ))
                    } else {
                        state.remaining -= chunk.len();
                        Some((Ok(chunk), state))
                    }
                }
                Ok(None) => None,
                Err(error) => {
                    state.done = true;
                    Some((Err(error), state))
                }
            }
        });
        Ok(HttpStreamResponse {
            status,
            headers,
            body: Box::pin(body),
        })
    }
}

struct StreamState {
    response: reqwest::Response,
    cancel: CancellationToken,
    deadline: Instant,
    remaining: usize,
    done: bool,
}

fn network_error(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::NetworkError, message.into())
}

fn reqwest_error(context: &str, error: &reqwest::Error) -> AppError {
    network_error(format!("{context}: {}", reqwest_error_kind(error)))
}

fn reqwest_error_kind(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connection failed"
    } else if error.is_body() {
        "invalid response body"
    } else if error.is_redirect() {
        "redirect error"
    } else if error.is_decode() {
        "decode error"
    } else {
        "transport error"
    }
}

pub fn describe_safe_destination(url: &Url) -> String {
    sanitize_url_for_error(url)
}
