use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use http::{Method, StatusCode};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::http::{HttpClient, HttpRequest, ReqwestHttpClient};
use sms_foundation::ssrf::{DnsPolicy, DnsResolver};
use sms_foundation::CancellationToken;
use url::Url;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

struct RebindingResolver {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl DnsResolver for RebindingResolver {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, AppError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            Ok(vec!["127.0.0.1".parse().unwrap()])
        } else {
            Ok(vec!["169.254.169.254".parse().unwrap()])
        }
    }
}

fn server_port(server: &MockServer) -> u16 {
    Url::parse(&server.uri()).unwrap().port().unwrap()
}

#[tokio::test]
async fn client_profiles_cannot_be_downgraded_or_misconfigured() {
    let server = MockServer::start().await;
    let url = Url::parse(&format!("{}/ok", server.uri())).unwrap();
    let cancel = CancellationToken::new();

    let mut disabled_proxy = HttpRequest::get(url.clone());
    disabled_proxy.proxy = sms_foundation::ProxyPolicy::Disabled;
    let error = ReqwestHttpClient::trusted()
        .send(disabled_proxy, cancel.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);

    let mut ssrf_on_trusted = HttpRequest::get(url.clone());
    ssrf_on_trusted.ssrf = sms_foundation::SsrfPolicy::PublicOrLoopback;
    assert_eq!(
        ReqwestHttpClient::trusted()
            .send(ssrf_on_trusted, cancel.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let mut fetch_with_proxy = HttpRequest::for_fetch_url(url.clone());
    fetch_with_proxy.proxy = sms_foundation::ProxyPolicy::System;
    assert_eq!(
        ReqwestHttpClient::fetch_url()
            .send(fetch_with_proxy, cancel.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let mut fetch_with_loopback = HttpRequest::for_fetch_url(url.clone());
    fetch_with_loopback.ssrf = sms_foundation::SsrfPolicy::PublicOrLoopback;
    assert_eq!(
        ReqwestHttpClient::fetch_url()
            .send(fetch_with_loopback, cancel.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );

    let mut too_many = HttpRequest::get(url);
    too_many.redirect = sms_foundation::RedirectPolicy::Limited { max_hops: 6 };
    assert_eq!(
        ReqwestHttpClient::trusted()
            .send(too_many, cancel)
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn trusted_client_handles_bodies_streams_size_timeout_and_cancel() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| match request.url.path() {
            "/ok" => ResponseTemplate::new(200).set_body_string("hello"),
            "/stream" => ResponseTemplate::new(200).set_body_string("part-one-part-two"),
            "/large" => ResponseTemplate::new(200).set_body_string("0123456789"),
            "/slow" => ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_string("late"),
            _ => ResponseTemplate::new(404),
        })
        .mount(&server)
        .await;
    let client = ReqwestHttpClient::trusted();

    let response = client
        .send(
            HttpRequest::get(Url::parse(&format!("{}/ok", server.uri())).unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from_static(b"hello"));

    let mut stream = client
        .send_stream(
            HttpRequest::get(Url::parse(&format!("{}/stream", server.uri())).unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stream.status, 200);
    let mut streamed = Vec::new();
    while let Some(chunk) = stream.body.next().await {
        streamed.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(streamed, b"part-one-part-two");

    let mut large = HttpRequest::get(Url::parse(&format!("{}/large", server.uri())).unwrap());
    large.max_bytes = 5;
    let error = client
        .send(large, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(!error.to_string().contains("0123456789"));

    let mut short_stream =
        HttpRequest::get(Url::parse(&format!("{}/stream", server.uri())).unwrap());
    short_stream.max_bytes = 4;
    let mut response = client
        .send_stream(short_stream, CancellationToken::new())
        .await
        .unwrap();
    let first = response.body.next().await.unwrap();
    assert!(first.is_err());

    let mut slow = HttpRequest::get(Url::parse(&format!("{}/slow", server.uri())).unwrap());
    slow.timeout = Duration::from_millis(80);
    let error = client
        .send(slow, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("timed out"));

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let error = client
        .send(
            HttpRequest::get(Url::parse(&format!("{}/ok", server.uri())).unwrap()),
            cancelled,
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("cancelled"));
}

#[tokio::test]
async fn redirects_enforce_five_hops_rewrite_methods_and_strip_cross_origin_auth() {
    let server = MockServer::start().await;
    let port = server_port(&server);
    Mock::given(any())
        .respond_with(move |request: &Request| {
            let path = request.url.path();
            if let Some(rest) = path.strip_prefix("/ok/") {
                let hop: u8 = rest.parse().unwrap();
                if hop < 5 {
                    return ResponseTemplate::new(302)
                        .insert_header("Location", format!("/ok/{}", hop + 1));
                }
                return ResponseTemplate::new(200).set_body_string("ok-end");
            }
            if let Some(rest) = path.strip_prefix("/bad/") {
                let hop: u8 = rest.parse().unwrap();
                if hop < 6 {
                    return ResponseTemplate::new(302)
                        .insert_header("Location", format!("/bad/{}", hop + 1));
                }
                return ResponseTemplate::new(200).set_body_string("too-far");
            }
            match path {
                "/cross" => ResponseTemplate::new(302)
                    .insert_header("Location", format!("http://localhost:{port}/target")),
                "/target" => {
                    let has_auth = request.headers.contains_key(http::header::AUTHORIZATION);
                    ResponseTemplate::new(200).set_body_string(if has_auth {
                        "auth-present"
                    } else {
                        "auth-stripped"
                    })
                }
                "/post" => ResponseTemplate::new(302).insert_header("Location", "/method"),
                "/method" => ResponseTemplate::new(200).set_body_string(format!(
                    "{}:{}",
                    request.method,
                    String::from_utf8_lossy(&request.body)
                )),
                _ => ResponseTemplate::new(404),
            }
        })
        .mount(&server)
        .await;
    let client = ReqwestHttpClient::trusted();

    let mut ok = HttpRequest::get(Url::parse(&format!("{}/ok/0", server.uri())).unwrap());
    ok.redirect = sms_foundation::RedirectPolicy::Limited { max_hops: 5 };
    let response = client.send(ok, CancellationToken::new()).await.unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from_static(b"ok-end"));

    let mut bad = HttpRequest::get(Url::parse(&format!("{}/bad/0", server.uri())).unwrap());
    bad.redirect = sms_foundation::RedirectPolicy::Limited { max_hops: 5 };
    let error = client
        .send(bad, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(error.message.contains("redirect"));

    let mut cross = HttpRequest::get(Url::parse(&format!("{}/cross", server.uri())).unwrap());
    cross.redirect = sms_foundation::RedirectPolicy::Limited { max_hops: 5 };
    cross.headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_static("Bearer synthetic-token"),
    );
    let response = client.send(cross, CancellationToken::new()).await.unwrap();
    assert_eq!(response.body, Bytes::from_static(b"auth-stripped"));

    let mut post = HttpRequest::new(
        Method::POST,
        Url::parse(&format!("{}/post", server.uri())).unwrap(),
    );
    post.redirect = sms_foundation::RedirectPolicy::Limited { max_hops: 5 };
    post.body = Some(Bytes::from_static(b"payload"));
    post.headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("text/plain"),
    );
    let response = client.send(post, CancellationToken::new()).await.unwrap();
    assert_eq!(response.body, Bytes::from_static(b"GET:"));
}

#[tokio::test]
async fn fetch_url_rejects_loopback_metadata_file_ipv4_mapped_and_userinfo() {
    let server = MockServer::start().await;
    let port = server_port(&server);
    let client = ReqwestHttpClient::fetch_url();

    for url in [
        Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap(),
        Url::parse(&format!("http://[::1]:{port}/")).unwrap(),
        Url::parse(&format!("http://[::ffff:127.0.0.1]:{port}/")).unwrap(),
        Url::parse("http://169.254.169.254/latest/meta-data").unwrap(),
        Url::parse("file:///etc/passwd").unwrap(),
    ] {
        let error = client
            .send(HttpRequest::for_fetch_url(url), CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }

    let mut synthetic_private = HttpRequest::for_fetch_url(
        Url::parse(&format!("http://rebind.example:{port}/?token=super-secret")).unwrap(),
    );
    synthetic_private.dns = DnsPolicy::Pinned(vec!["127.0.0.1".parse().unwrap()]);
    let error = client
        .send(synthetic_private, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("super-secret"));
    assert!(!error.to_string().contains("token="));

    let mut userinfo =
        HttpRequest::for_fetch_url(Url::parse("http://user@example.com/path?token=x").unwrap());
    userinfo.dns = DnsPolicy::Pinned(vec!["93.184.216.34".parse().unwrap()]);
    let error = client
        .send(userinfo, CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!error.to_string().contains("user@example"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn local_model_allows_loopback_pins_dns_and_blocks_redirect_escapes() {
    let server = MockServer::start().await;
    let port = server_port(&server);
    Mock::given(any())
        .respond_with(|request: &Request| match request.url.path() {
            "/ok" => ResponseTemplate::new(200).set_body_string("local-ok"),
            "/metadata" => ResponseTemplate::new(302)
                .insert_header("Location", "http://169.254.169.254/latest/meta-data"),
            "/private" => {
                ResponseTemplate::new(302).insert_header("Location", "http://10.0.0.1/internal")
            }
            "/file" => ResponseTemplate::new(302).insert_header("Location", "file:///etc/passwd"),
            _ => ResponseTemplate::new(404),
        })
        .mount(&server)
        .await;
    let client = ReqwestHttpClient::local_model();

    let calls = Arc::new(AtomicUsize::new(0));
    let mut rebinding = HttpRequest::for_local_model(
        Method::GET,
        Url::parse(&format!("http://local-model.test:{port}/ok")).unwrap(),
    );
    rebinding.body = None;
    rebinding.dns = DnsPolicy::custom(RebindingResolver {
        calls: calls.clone(),
    });
    let response = client
        .send(rebinding, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, Bytes::from_static(b"local-ok"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    for path in ["/metadata", "/private", "/file"] {
        let mut request = HttpRequest::for_local_model(
            Method::GET,
            Url::parse(&format!("http://local-model.test:{port}{path}")).unwrap(),
        );
        request.dns = DnsPolicy::Pinned(vec!["127.0.0.1".parse().unwrap()]);
        let error = client
            .send(request, CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy, "path {path}");
        assert!(!error.to_string().contains("meta-data"));
        assert!(!error.to_string().contains("internal"));
        assert!(!error.to_string().contains("passwd"));
    }
}

#[tokio::test]
async fn success_response_status_is_preserved_without_treating_http_status_as_transport_error() {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(StatusCode::NOT_FOUND).set_body_string("missing"))
        .mount(&server)
        .await;
    let response = ReqwestHttpClient::trusted()
        .send(
            HttpRequest::get(Url::parse(&server.uri()).unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(response.status, 404);
    assert_eq!(response.body, Bytes::from_static(b"missing"));
}
