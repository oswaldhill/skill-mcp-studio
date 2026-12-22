use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use http::Method;
use sms_contracts::ErrorCode;
use sms_foundation::http::{HttpClient, HttpRequest, ReqwestHttpClient};
use sms_foundation::ssrf::{
    resolve_host_for_policy, resolve_redirect_target, sanitize_url_for_error, validate_http_url,
    validate_ip, DnsPolicy, DnsResolver, ProxyPolicy, SsrfPolicy,
};
use sms_foundation::CancellationToken;
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn public_ipv4() -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))
}

#[test]
fn ssrf_blocks_non_public_addresses_and_allows_loopback_only_when_explicit() {
    let blocked_public_only = [
        "127.0.0.1",
        "127.2.3.4",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "192.0.2.1",
        "198.51.100.1",
        "203.0.113.1",
        "::1",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "::ffff:8.8.8.8",
        "2001:db8::1",
        "2001::1",
        "ff02::1",
    ];
    for raw in blocked_public_only {
        let ip: IpAddr = raw.parse().unwrap();
        let error = validate_ip(ip, SsrfPolicy::PublicOnly).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::BlockedPolicy,
            "expected block for {raw}"
        );
    }

    for raw in [
        "8.8.8.8",
        "1.1.1.1",
        "93.184.216.34",
        "2606:4700:4700::1111",
    ] {
        let ip: IpAddr = raw.parse().unwrap();
        validate_ip(ip, SsrfPolicy::PublicOnly).unwrap();
    }

    validate_ip("127.0.0.1".parse().unwrap(), SsrfPolicy::PublicOrLoopback).unwrap();
    validate_ip("::1".parse().unwrap(), SsrfPolicy::PublicOrLoopback).unwrap();
    for raw in [
        "10.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "::ffff:127.0.0.1",
        "fe80::1",
    ] {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(
            validate_ip(ip, SsrfPolicy::PublicOrLoopback).is_err(),
            "expected block for {raw}"
        );
    }
    assert_eq!(
        validate_ip(
            IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)),
            SsrfPolicy::PublicOnly
        ),
        Ok(())
    );
}

struct StaticResolver {
    addresses: Vec<IpAddr>,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DnsResolver for StaticResolver {
    async fn resolve(
        &self,
        _host: &str,
        _port: u16,
    ) -> Result<Vec<IpAddr>, sms_contracts::AppError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.addresses.clone())
    }
}

#[tokio::test]
async fn multi_address_resolution_is_rejected_if_any_address_is_restricted() {
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = DnsPolicy::custom(StaticResolver {
        addresses: vec![public_ipv4(), "127.0.0.1".parse().unwrap()],
        calls: calls.clone(),
    });
    let error = resolve_host_for_policy("mixed.example", 443, &policy, SsrfPolicy::PublicOnly)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let pinned = DnsPolicy::Pinned(vec![public_ipv4(), "10.1.2.3".parse().unwrap()]);
    assert!(
        resolve_host_for_policy("pinned.example", 443, &pinned, SsrfPolicy::PublicOnly)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn redirects_file_urls_userinfo_and_metadata_are_rejected_without_leaking_query() {
    let current = Url::parse("https://example.com/start").unwrap();
    let pinned = DnsPolicy::Pinned(vec!["127.0.0.1".parse().unwrap()]);
    let error = resolve_redirect_target(
        &current,
        "http://127.0.0.1/admin?access_token=super-secret",
        &pinned,
        SsrfPolicy::PublicOnly,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("super-secret"));
    assert!(!error.to_string().contains("access_token"));

    for location in [
        "file:///etc/passwd",
        "ftp://example.com/file",
        "http://169.254.169.254/latest/meta-data",
        "http://[::ffff:127.0.0.1]/private",
    ] {
        let error = resolve_redirect_target(&current, location, &pinned, SsrfPolicy::PublicOnly)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy, "location {location}");
    }

    let next = resolve_redirect_target(
        &current,
        "http://127.0.0.1:8080/ok",
        &pinned,
        SsrfPolicy::PublicOrLoopback,
    )
    .await
    .unwrap()
    .0;
    assert_eq!(next.as_str(), "http://127.0.0.1:8080/ok");
}

struct RebindingResolver {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DnsResolver for RebindingResolver {
    async fn resolve(
        &self,
        _host: &str,
        _port: u16,
    ) -> Result<Vec<IpAddr>, sms_contracts::AppError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(vec!["127.0.0.1".parse().unwrap()])
        } else {
            Ok(vec!["169.254.169.254".parse().unwrap()])
        }
    }
}

#[tokio::test]
async fn dns_rebinding_and_redirect_rejected() {
    let server = MockServer::start().await;
    let port = Url::parse(&server.uri()).unwrap().port().unwrap();
    Mock::given(any())
        .respond_with(|request: &wiremock::Request| match request.url.path() {
            "/ok" => ResponseTemplate::new(200).set_body_string("pinned-ok"),
            "/metadata" => ResponseTemplate::new(302).insert_header(
                "Location",
                "http://169.254.169.254/latest/meta-data?access_token=synthetic--metadata",
            ),
            "/private" => ResponseTemplate::new(302)
                .insert_header("Location", "http://10.0.0.1/internal?token=query-secret"),
            "/file" => ResponseTemplate::new(302).insert_header("Location", "file:///etc/passwd"),
            _ => ResponseTemplate::new(404),
        })
        .mount(&server)
        .await;

    let calls = Arc::new(AtomicUsize::new(0));
    let client = ReqwestHttpClient::local_model();
    let mut request = HttpRequest::for_local_model(
        Method::GET,
        Url::parse(&format!("http://rebind.test:{port}/ok")).unwrap(),
    );
    request.dns = DnsPolicy::custom(RebindingResolver {
        calls: calls.clone(),
    });
    let response = client
        .send(request, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, bytes::Bytes::from_static(b"pinned-ok"));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the validated address must be pinned instead of resolving again"
    );

    for path in ["/metadata", "/private", "/file"] {
        let mut redirected = HttpRequest::for_local_model(
            Method::GET,
            Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap(),
        );
        redirected.timeout = Duration::from_secs(5);
        let error = client
            .send(redirected, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy, "path {path}");
        assert!(!error.to_string().contains("meta-data"));
        assert!(!error.to_string().contains("query-secret"));
        assert!(!error.to_string().contains("access_token"));
        assert!(!error.to_string().contains("passwd"));
    }

    let fetch = ReqwestHttpClient::fetch_url();
    let mut loopback = HttpRequest::for_fetch_url(
        Url::parse("https://rebind.example/search?token=query-secret").unwrap(),
    );
    loopback.dns = DnsPolicy::Pinned(vec!["127.0.0.1".parse().unwrap()]);
    let error = fetch
        .send(loopback, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("query-secret"));

    let mut proxied = HttpRequest::for_fetch_url(Url::parse("https://example.com/public").unwrap());
    proxied.proxy = ProxyPolicy::System;
    let error = fetch
        .send(proxied, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);

    let current = Url::parse("https://example.com/start").unwrap();
    let error = resolve_redirect_target(
        &current,
        "http://127.0.0.1/admin?access_token=query-secret",
        &DnsPolicy::Pinned(vec![public_ipv4()]),
        SsrfPolicy::PublicOnly,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("query-secret"));
}

#[test]
fn error_sanitization_and_restricted_url_validation_hide_credentials() {
    let with_userinfo = Url::parse("https://user@example.com/path?token=secret").unwrap();
    let error = validate_http_url(&with_userinfo, SsrfPolicy::PublicOnly).unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("user@example.com"));
    assert!(!error.to_string().contains("secret"));

    let safe = sanitize_url_for_error(&with_userinfo);
    assert_eq!(safe, "https://example.com");
    assert!(!safe.contains('?'));
    assert!(!safe.contains('@'));

    let file = Url::parse("file:///etc/passwd").unwrap();
    assert_eq!(
        validate_http_url(&file, SsrfPolicy::Disabled)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
}
