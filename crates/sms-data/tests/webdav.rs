use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine;
use bytes::Bytes;
use chrono::{TimeZone, Utc};
use http::{header, HeaderMap, HeaderValue, Method};
use sms_contracts::{
    ErrorCode, ReceiptStatus, SetWebdavCredentialRequest, SetWebdavUrlRequest, SyncDirection,
    SyncWebdavRequest, VerificationState,
};
use sms_data::cloud_backup::BACKUP_FILES;
use sms_data::webdav::{read_config, read_credential, WebDavService};
use sms_data::{
    config_path, credential_path, set_credential, set_url, webdav_status as status, SYNC_FILES,
};
use sms_foundation::http::{HttpClient, HttpRequest, HttpResponse, HttpStreamResponse};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{CancellationToken, FaultPlan};
use tempfile::tempdir;

const BASE: &str = "https://dav.example.invalid/dav";
const CREDENTIAL: &str = "demo:fixture-auth-value";

#[derive(Clone)]
struct RecordedRequest {
    method: Method,
    url: String,
    authorization: Option<String>,
    depth: Option<String>,
    body: Option<Vec<u8>>,
}

#[derive(Default)]
struct MockState {
    files: BTreeMap<String, (Vec<u8>, Option<String>)>,
    redirects: BTreeMap<String, String>,
    propfind_status: Option<u16>,
    fail_next_put: Option<String>,
    requests: Vec<RecordedRequest>,
}

#[derive(Default)]
struct MockWebDav {
    state: Mutex<MockState>,
}

impl MockWebDav {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn url(name: &str) -> String {
        format!("{BASE}/{name}")
    }

    fn set_file(&self, url: &str, bytes: &[u8]) {
        self.set_file_with_type(url, bytes, None);
    }

    fn set_file_with_type(&self, url: &str, bytes: &[u8], content_type: Option<&str>) {
        self.state.lock().unwrap().files.insert(
            url.to_string(),
            (bytes.to_vec(), content_type.map(str::to_string)),
        );
    }

    fn redirect(&self, url: &str, location: &str) {
        self.state
            .lock()
            .unwrap()
            .redirects
            .insert(url.to_string(), location.to_string());
    }

    fn fail_next_put_for(&self, url: &str) {
        self.state.lock().unwrap().fail_next_put = Some(url.to_string());
    }

    fn set_propfind_status(&self, status: u16) {
        self.state.lock().unwrap().propfind_status = Some(status);
    }

    fn file(&self, url: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .files
            .get(url)
            .map(|(bytes, _)| bytes.clone())
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    fn clear_requests(&self) {
        self.state.lock().unwrap().requests.clear();
    }

    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .files
            .iter()
            .map(|(url, (bytes, _))| (url.clone(), bytes.clone()))
            .collect()
    }
}

#[async_trait]
impl HttpClient for MockWebDav {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, sms_contracts::AppError> {
        if cancel.is_cancelled() {
            return Err(sms_contracts::AppError::new(
                ErrorCode::NetworkError,
                "mock cancelled",
            ));
        }
        let url = request.url.to_string();
        let authorization = request
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let depth = request
            .headers
            .get("depth")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = request.body.as_ref().map(|bytes| bytes.to_vec());
        let mut state = self.state.lock().unwrap();
        state.requests.push(RecordedRequest {
            method: request.method.clone(),
            url: url.clone(),
            authorization,
            depth,
            body: body.clone(),
        });
        if let Some(location) = state.redirects.get(&url).cloned() {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::LOCATION,
                HeaderValue::from_str(&location).expect("location header"),
            );
            return Ok(HttpResponse {
                status: 302,
                headers,
                body: Bytes::new(),
            });
        }
        match request.method.as_str() {
            "PROPFIND" => Ok(HttpResponse {
                status: state.propfind_status.unwrap_or(207),
                headers: HeaderMap::new(),
                body: Bytes::new(),
            }),
            "GET" => {
                if let Some((bytes, content_type)) = state.files.get(&url).cloned() {
                    let mut headers = HeaderMap::new();
                    if let Some(content_type) = content_type {
                        headers.insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_str(&content_type).expect("content type"),
                        );
                    }
                    Ok(HttpResponse {
                        status: 200,
                        headers,
                        body: Bytes::from(bytes),
                    })
                } else {
                    Ok(HttpResponse {
                        status: 404,
                        headers: HeaderMap::new(),
                        body: Bytes::new(),
                    })
                }
            }
            "PUT" => {
                if state.fail_next_put.as_deref() == Some(url.as_str()) {
                    state.fail_next_put = None;
                    return Ok(HttpResponse {
                        status: 500,
                        headers: HeaderMap::new(),
                        body: Bytes::new(),
                    });
                }
                state.files.insert(
                    url,
                    (
                        body.unwrap_or_default(),
                        Some("application/yaml".to_string()),
                    ),
                );
                Ok(HttpResponse {
                    status: 201,
                    headers: HeaderMap::new(),
                    body: Bytes::new(),
                })
            }
            "DELETE" => {
                if state.files.remove(&url).is_some() {
                    Ok(HttpResponse {
                        status: 204,
                        headers: HeaderMap::new(),
                        body: Bytes::new(),
                    })
                } else {
                    Ok(HttpResponse {
                        status: 404,
                        headers: HeaderMap::new(),
                        body: Bytes::new(),
                    })
                }
            }
            _ => Ok(HttpResponse {
                status: 405,
                headers: HeaderMap::new(),
                body: Bytes::new(),
            }),
        }
    }

    async fn send_stream(
        &self,
        _request: HttpRequest,
        _cancel: CancellationToken,
    ) -> Result<HttpStreamResponse, sms_contracts::AppError> {
        Err(sms_contracts::AppError::new(
            ErrorCode::UnsupportedFormat,
            "streaming is not used in these tests",
        ))
    }
}

fn temp_paths() -> (tempfile::TempDir, AppPaths) {
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let home = temp.path().join("home");
    fs::create_dir_all(repo.join("data")).unwrap();
    fs::create_dir_all(&home).unwrap();
    let paths = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(repo.join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        home,
    );
    (temp, paths)
}

fn local_path(paths: &AppPaths, name: &str) -> PathBuf {
    match name {
        "local_overrides.yaml" => paths.local_overrides_path(),
        "market_sources.yaml" => paths.market_sources_path(),
        "discovered_tools.yaml" => paths.discovered_tools_path(),
        "skill_versions.json" => paths.skill_versions_path(),
        other => panic!("unexpected sync file {other}"),
    }
}

fn configure(paths: &AppPaths) {
    set_url(
        paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: format!("{BASE}/"),
        },
    )
    .expect("set url");
    let status = set_credential(
        paths,
        &SetWebdavCredentialRequest {
            credential: CREDENTIAL.to_string(),
            dry_run: false,
        },
    )
    .expect("set credential");
    assert!(status.configured);
}

fn service(paths: &AppPaths, mock: &Arc<MockWebDav>) -> WebDavService {
    let client: Arc<dyn HttpClient> = mock.clone();
    WebDavService::new(paths.clone(), client).with_clock(Arc::new(sms_foundation::FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0)
            .single()
            .unwrap(),
    )))
}

fn expected_auth() -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(CREDENTIAL.as_bytes())
    )
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, (bool, Vec<u8>, u32)> {
    fn visit(root: &Path, current: &Path, out: &mut BTreeMap<String, (bool, Vec<u8>, u32)>) {
        for entry in fs::read_dir(current).expect("read dir") {
            let entry = entry.expect("entry");
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).expect("metadata");
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let is_dir = metadata.is_dir();
            let bytes = if is_dir {
                Vec::new()
            } else {
                fs::read(&path).expect("bytes")
            };
            let mode = sms_foundation::permissions::file_mode_bits(&metadata, 0o644);
            out.insert(relative, (is_dir, bytes, mode));
            if is_dir {
                visit(root, &path, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

#[test]
fn sync_scope_is_exactly_four_personal_files() {
    assert_eq!(
        SYNC_FILES,
        [
            "local_overrides.yaml",
            "market_sources.yaml",
            "discovered_tools.yaml",
            "skill_versions.json"
        ]
    );
    for forbidden in [
        "webdav_credential",
        "github_token",
        "webdav_config.yaml",
        "skill_backups",
        "SKILL.md",
        "config.yaml",
    ] {
        assert!(!SYNC_FILES.contains(&forbidden));
    }
    assert!(!BACKUP_FILES.contains(&"webdav_credential"));
    assert!(!SYNC_FILES.contains(&"webdav_credential"));
    assert_eq!(
        SYNC_FILES
            .iter()
            .filter(|name| name.contains("credential") || name.contains("token"))
            .count(),
        0
    );
}

#[test]
fn url_is_https_only_and_credential_lifecycle_is_owner_only() {
    let (temp, paths) = temp_paths();
    assert_eq!(config_path(&paths), paths.webdav_config_path());
    assert_eq!(credential_path(&paths), paths.webdav_credential_path());

    let http_error = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: "http://dav.example.invalid/dav".to_string(),
        },
    )
    .unwrap_err();
    assert_eq!(http_error.code, ErrorCode::BlockedPolicy);
    assert!(!paths.webdav_config_path().exists());
    assert_eq!(
        set_url(
            &paths,
            &SetWebdavUrlRequest {
                dry_run: false,
                url: "ftp://dav.example.invalid/dav".to_string(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        set_url(
            &paths,
            &SetWebdavUrlRequest {
                dry_run: false,
                url: "/local/path".to_string(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        set_url(
            &paths,
            &SetWebdavUrlRequest {
                dry_run: false,
                url: "https://demo:fixture-auth-value@dav.example.invalid/dav".to_string(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        set_url(
            &paths,
            &SetWebdavUrlRequest {
                dry_run: false,
                url: "https://dav.example.invalid/dav?token=fixture".to_string(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::InvalidArgument
    );

    let dry_url = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: true,
            url: format!("{BASE}/"),
        },
    )
    .unwrap();
    assert!(!dry_url.configured);
    assert!(!paths.webdav_config_path().exists());

    for malformed in ["nopass", ":fixture", "demo:", "demo:fixture\nvalue"] {
        assert_eq!(
            set_credential(
                &paths,
                &SetWebdavCredentialRequest {
                    credential: malformed.to_string(),
                    dry_run: false,
                },
            )
            .unwrap_err()
            .code,
            ErrorCode::InvalidArgument
        );
    }
    assert!(!paths.webdav_credential_path().exists());

    let dry_credential = set_credential(
        &paths,
        &SetWebdavCredentialRequest {
            credential: CREDENTIAL.to_string(),
            dry_run: true,
        },
    )
    .unwrap();
    assert_eq!(dry_credential.credential.resolution_state, "missing");
    assert!(!paths.webdav_credential_path().exists());

    let configured = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: format!("{BASE}/"),
        },
    )
    .unwrap();
    assert!(!configured.configured);
    let configured = set_credential(
        &paths,
        &SetWebdavCredentialRequest {
            credential: CREDENTIAL.to_string(),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(configured.configured);
    assert!(configured.https_required);
    assert_eq!(configured.url_host.as_deref(), Some("dav.example.invalid"));
    assert_eq!(configured.credential.backend, "file");
    assert!(configured.credential.exists);
    assert_eq!(configured.credential.permissions_ok, Some(true));
    assert_eq!(configured.credential.resolution_state, "present");
    assert_eq!(configured.credential.source, "webdav_credential");
    let serialized = serde_json::to_string(&configured).unwrap();
    assert!(!serialized.contains("demo"));
    assert!(!serialized.contains("fixture-auth-value"));
    assert!(!serialized.contains("Basic"));

    let config_text = fs::read_to_string(paths.webdav_config_path()).unwrap();
    assert!(config_text.contains(BASE));
    assert!(!config_text.contains("http://"));
    assert_eq!(
        fs::read(paths.webdav_credential_path()).unwrap(),
        format!("{CREDENTIAL}\n").as_bytes()
    );
    #[cfg(unix)]
    {
        assert!(
            sms_foundation::permissions::mode_matches(&paths.webdav_credential_path(), 0o600)
                .unwrap()
        );
    }

    let before_config = fs::read(paths.webdav_config_path()).unwrap();
    assert_eq!(
        set_url(
            &paths,
            &SetWebdavUrlRequest {
                dry_run: false,
                url: "http://dav.example.invalid/dav".to_string(),
            },
        )
        .unwrap_err()
        .code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(fs::read(paths.webdav_config_path()).unwrap(), before_config);

    let cleared_dry = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: true,
            url: String::new(),
        },
    )
    .unwrap();
    assert!(cleared_dry.configured);
    assert!(paths.webdav_config_path().exists());
    let cleared = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: String::new(),
        },
    )
    .unwrap();
    assert!(!cleared.configured);
    assert!(!paths.webdav_config_path().exists());
    assert!(paths.webdav_credential_path().exists());

    let cleared_cred_dry = set_credential(
        &paths,
        &SetWebdavCredentialRequest {
            credential: String::new(),
            dry_run: true,
        },
    )
    .unwrap();
    assert!(cleared_cred_dry.credential.exists);
    assert!(paths.webdav_credential_path().exists());
    let cleared_cred = set_credential(
        &paths,
        &SetWebdavCredentialRequest {
            credential: String::new(),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(!cleared_cred.credential.exists);
    assert_eq!(cleared_cred.credential.resolution_state, "missing");
    assert!(!paths.webdav_credential_path().exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        configure(&paths);
        fs::set_permissions(
            paths.webdav_credential_path(),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let weak = status(&paths).unwrap();
        assert_eq!(weak.credential.resolution_state, "access_denied");
        assert_eq!(weak.credential.permissions_ok, Some(false));
        assert_eq!(
            read_credential(&paths).unwrap_err().code,
            ErrorCode::CredentialDenied
        );
    }
    let _ = temp;
}

#[tokio::test]
async fn legacy_config_is_readable_and_http_config_is_rejected_before_network() {
    let (_temp, paths) = temp_paths();
    fs::write(
        paths.webdav_config_path(),
        "url: https://dav.example.invalid/dav\nenabled: true\n",
    )
    .unwrap();
    let parsed = read_config(&paths).unwrap();
    assert_eq!(parsed.url.as_deref(), Some(BASE));
    assert!(parsed.enabled);

    fs::write(
        paths.webdav_config_path(),
        "url: http://dav.example.invalid/dav\nenabled: true\n",
    )
    .unwrap();
    let st = status(&paths).unwrap();
    assert!(!st.configured);
    assert_eq!(st.url_host, None);
    let mock = MockWebDav::new();
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(mock.requests().is_empty());

    fs::write(paths.webdav_config_path(), "url: [unterminated\n").unwrap();
    assert_eq!(
        read_config(&paths).unwrap_err().code,
        ErrorCode::ConfigError
    );
}

#[tokio::test]
async fn check_remote_uses_propfind_and_basic_auth() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let mock = MockWebDav::new();
    let remote = service(&paths, &mock).check_remote().await.unwrap();
    assert_eq!(remote.http_status, 207);
    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method.as_str(), "PROPFIND");
    assert_eq!(requests[0].url, BASE);
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some(expected_auth().as_str())
    );
    assert_eq!(requests[0].depth.as_deref(), Some("0"));

    mock.clear_requests();
    mock.set_propfind_status(401);
    let error = service(&paths, &mock).check_remote().await.unwrap_err();
    assert_eq!(error.code, ErrorCode::CredentialDenied);
}

#[tokio::test]
async fn push_saves_remote_old_values_before_upload_and_reports_hashes() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let local_overrides = local_path(&paths, "local_overrides.yaml");
    let versions = local_path(&paths, "skill_versions.json");
    fs::write(&local_overrides, b"mode: new\n").unwrap();
    fs::write(&versions, b"{\"demo\":\"1.0.0\"}\n").unwrap();
    let mock = MockWebDav::new();
    let old_overrides = b"mode: old\n";
    let old_versions = b"{\"demo\":\"0.9.0\"}\n";
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), old_overrides);
    mock.set_file(&MockWebDav::url("skill_versions.json"), old_versions);

    let receipt = service(&paths, &mock).push(false).await.expect("push");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.verification, VerificationState::Verified);
    assert_eq!(receipt.changed.len(), 2);
    let backups: Vec<_> = receipt
        .items
        .iter()
        .filter_map(|item| item.backup.as_ref())
        .collect();
    assert_eq!(backups.len(), 2);
    assert!(backups.iter().all(|backup| backup.sensitive));
    let mut expected = BTreeMap::new();
    expected.insert("local_overrides.yaml", old_overrides.as_slice());
    expected.insert("skill_versions.json", old_versions.as_slice());
    for backup in &backups {
        let path = PathBuf::from(&backup.path);
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name.contains(".remote-"));
        let key = if name.starts_with("local_overrides.yaml") {
            "local_overrides.yaml"
        } else {
            "skill_versions.json"
        };
        assert_eq!(fs::read(&path).unwrap(), expected[key]);
        assert_eq!(backup.sha256, sms_foundation::sha256_bytes(expected[key]));
        assert_eq!(backup.mode, 0o600);
        assert!(sms_foundation::permissions::mode_matches(&path, 0o600).unwrap());
    }
    assert_eq!(
        mock.file(&MockWebDav::url("local_overrides.yaml")),
        Some(b"mode: new\n".to_vec())
    );
    assert_eq!(
        mock.file(&MockWebDav::url("skill_versions.json")),
        Some(b"{\"demo\":\"1.0.0\"}\n".to_vec())
    );
    assert!(paths
        .local_overrides_path()
        .parent()
        .unwrap()
        .read_dir()
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".remote-")));

    let requests = mock.requests();
    let first_put = requests
        .iter()
        .position(|request| request.method == Method::PUT)
        .expect("put request");
    assert!(requests[..first_put]
        .iter()
        .all(|request| request.method == Method::GET));
    assert!(requests
        .iter()
        .filter(|request| request.method == Method::PUT)
        .all(|request| {
            let path = url::Url::parse(&request.url).unwrap().path().to_string();
            SYNC_FILES.iter().any(|name| path == format!("/dav/{name}"))
        }));
    for request in &requests {
        if let Some(body) = &request.body {
            assert!(!body
                .windows(CREDENTIAL.len())
                .any(|window| window == CREDENTIAL.as_bytes()));
        }
    }
    assert_eq!(
        read_config(&paths).unwrap().last_synced_at,
        Some(
            Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0)
                .single()
                .unwrap()
        )
    );
}

#[tokio::test]
async fn push_dry_run_is_zero_write() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    fs::write(paths.local_overrides_path(), b"mode: local\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"mode: remote\n");
    let before_tree = snapshot_tree(paths.data_root());
    let before_remote = mock.snapshot();
    let receipt = service(&paths, &mock)
        .push(true)
        .await
        .expect("push dry-run");
    assert_eq!(receipt.status, ReceiptStatus::Planned);
    assert_eq!(receipt.verification, VerificationState::Planned);
    assert!(receipt.backup.is_none());
    assert!(receipt.changed.is_empty());
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);
    assert_eq!(mock.snapshot(), before_remote);
    assert!(mock
        .requests()
        .iter()
        .all(|request| request.method == Method::GET));
    assert!(!paths.data_root().read_dir().unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .contains(".remote-")));
}

#[tokio::test]
async fn pull_saves_local_bak_updates_targets_and_skips_missing_remote() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let local_overrides = paths.local_overrides_path();
    let market_sources = paths.market_sources_path();
    let discovered = paths.discovered_tools_path();
    fs::write(&local_overrides, b"old: 1\n").unwrap();
    fs::write(&market_sources, b"market: true\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"new: 2\n");
    mock.set_file(&MockWebDav::url("market_sources.yaml"), b"market: true\n");
    let receipt = service(&paths, &mock).pull(false).await.expect("pull");
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(receipt.verification, VerificationState::Verified);
    assert_eq!(fs::read(&local_overrides).unwrap(), b"new: 2\n");
    assert_eq!(fs::read(&market_sources).unwrap(), b"market: true\n");
    assert!(!discovered.exists());

    let override_item = receipt
        .items
        .iter()
        .find(|item| item.target == "local_overrides.yaml")
        .expect("override item");
    assert_eq!(override_item.status, ReceiptStatus::Succeeded);
    let backup = override_item.backup.as_ref().expect("local .bak");
    assert!(backup.path.contains(".bak-"));
    assert_eq!(fs::read(&backup.path).unwrap(), b"old: 1\n");
    assert_eq!(backup.sha256, sms_foundation::sha256_bytes(b"old: 1\n"));
    assert!(sms_foundation::permissions::mode_matches(Path::new(&backup.path), 0o600).unwrap());

    let market_item = receipt
        .items
        .iter()
        .find(|item| item.target == "market_sources.yaml")
        .unwrap();
    assert_eq!(market_item.status, ReceiptStatus::Unchanged);
    assert!(market_item.backup.is_none());
    assert!(read_config(&paths).unwrap().last_synced_at.is_some());
}

#[tokio::test]
async fn pull_dry_run_is_zero_write_and_creates_no_baks() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    fs::write(paths.local_overrides_path(), b"old: 1\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"new: 2\n");
    let before_tree = snapshot_tree(paths.data_root());
    let before_remote = mock.snapshot();
    let receipt = service(&paths, &mock)
        .pull(true)
        .await
        .expect("pull dry-run");
    assert_eq!(receipt.status, ReceiptStatus::Planned);
    assert_eq!(receipt.verification, VerificationState::Planned);
    assert!(receipt.backup.is_none());
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);
    assert_eq!(mock.snapshot(), before_remote);
    assert!(mock
        .requests()
        .iter()
        .all(|request| request.method == Method::GET));
    assert!(!paths.data_root().read_dir().unwrap().any(|entry| {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        name.contains(".bak-")
    }));
}

#[tokio::test]
async fn pull_creates_missing_local_file_without_fake_backup() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let target = paths.discovered_tools_path();
    assert!(!target.exists());
    let mock = MockWebDav::new();
    mock.set_file(
        &MockWebDav::url("discovered_tools.yaml"),
        b"- name: demo-tool\n",
    );
    let receipt = service(&paths, &mock).pull(false).await.unwrap();
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(fs::read(&target).unwrap(), b"- name: demo-tool\n");
    let item = receipt
        .items
        .iter()
        .find(|item| item.target == "discovered_tools.yaml")
        .unwrap();
    assert_eq!(item.status, ReceiptStatus::Succeeded);
    assert!(item.backup.is_none());
    assert!(!paths.data_root().read_dir().unwrap().any(|entry| {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        name.starts_with("discovered_tools.yaml.bak-")
    }));
}

#[tokio::test]
async fn pull_rejects_html_malformed_and_oversized_payloads_without_writes() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let local = paths.local_overrides_path();
    fs::write(&local, b"old: 1\n").unwrap();
    let before_tree = snapshot_tree(paths.data_root());

    let mock = MockWebDav::new();
    mock.set_file_with_type(
        &MockWebDav::url("local_overrides.yaml"),
        b"<!DOCTYPE html><html><body>error</body></html>\n",
        Some("text/html"),
    );
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedFormat);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);

    let mock = MockWebDav::new();
    mock.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        b"key: [unterminated\n",
    );
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ConfigError);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);

    let mock = MockWebDav::new();
    mock.set_file_with_type(
        &MockWebDav::url("local_overrides.yaml"),
        b"valid: true\n",
        Some("text/html"),
    );
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedFormat);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);

    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("skill_versions.json"), b"{\"broken\":");
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ConfigError);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);

    let mock = MockWebDav::new();
    let oversized = format!("value: {}\n", "x".repeat(128));
    mock.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        oversized.as_bytes(),
    );
    let mut small = WebDavService::new(paths.clone(), {
        let client: Arc<dyn HttpClient> = mock.clone();
        client
    });
    small = small.with_max_bytes(64);
    let error = small.pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);

    // Push preflight must also reject a remote HTML page before any backup or PUT.
    let mock = MockWebDav::new();
    mock.set_file_with_type(
        &MockWebDav::url("local_overrides.yaml"),
        b"<html><body>login</body></html>",
        Some("text/html"),
    );
    let error = service(&paths, &mock).push(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedFormat);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);
    assert!(mock
        .requests()
        .iter()
        .all(|request| request.method == Method::GET));
}

#[tokio::test]
async fn rejects_https_to_http_redirect() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let local = paths.local_overrides_path();
    fs::write(&local, b"old: 1\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"new: 2\n");
    mock.redirect(
        &MockWebDav::url("local_overrides.yaml"),
        "http://dav.example.invalid/plain.yaml",
    );
    let before = snapshot_tree(paths.data_root());
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(snapshot_tree(paths.data_root()), before);
    assert_eq!(fs::read(&local).unwrap(), b"old: 1\n");
    assert_eq!(mock.requests().len(), 1);
    assert!(mock
        .requests()
        .iter()
        .all(|request| request.method != Method::PUT));

    let mock_push = MockWebDav::new();
    mock_push.set_file(&MockWebDav::url("local_overrides.yaml"), b"remote: 1\n");
    mock_push.redirect(
        &MockWebDav::url("local_overrides.yaml"),
        "http://dav.example.invalid/plain.yaml",
    );
    let before = snapshot_tree(paths.data_root());
    let error = service(&paths, &mock_push).push(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(snapshot_tree(paths.data_root()), before);
    assert_eq!(mock_push.requests().len(), 1);
    assert!(mock_push
        .requests()
        .iter()
        .all(|request| request.method == Method::GET));
}

#[tokio::test]
async fn reject_http_and_downgrade() {
    let (_temp, paths) = temp_paths();
    let error = set_url(
        &paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: "http://dav.example.invalid/dav".to_string(),
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert!(!paths.webdav_config_path().exists());

    configure(&paths);
    let local = paths.local_overrides_path();
    fs::write(&local, b"mode: before\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"mode: remote\n");
    mock.redirect(
        &MockWebDav::url("local_overrides.yaml"),
        "http://dav.example.invalid/plain.yaml",
    );
    let before = snapshot_tree(paths.data_root());
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(snapshot_tree(paths.data_root()), before);
    assert_eq!(fs::read(&local).unwrap(), b"mode: before\n");
    assert_eq!(mock.requests().len(), 1);
    assert!(mock
        .requests()
        .iter()
        .all(|request| request.method == Method::GET));
}

#[tokio::test]
async fn rejects_redirect_loop_and_redirect_limit() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    fs::write(paths.local_overrides_path(), b"old: 1\n").unwrap();
    let mock = MockWebDav::new();
    let original = MockWebDav::url("local_overrides.yaml");
    mock.redirect(&original, &original);
    let error = service(&paths, &mock).pull(true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(mock.requests().len(), 1);

    let long = MockWebDav::new();
    for index in 0..8 {
        let from = format!("{BASE}/hop-{index}.yaml");
        let to = format!("{BASE}/hop-{}.yaml", index + 1);
        long.redirect(&from, &to);
    }
    long.redirect(&original, &format!("{BASE}/hop-0.yaml"));
    long.set_file(&format!("{BASE}/hop-8.yaml"), b"value: final\n");
    let error = service(&paths, &long).pull(true).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(
        long.requests()
            .iter()
            .filter(|request| request.url.contains("/hop-"))
            .count(),
        5
    );
}

#[tokio::test]
async fn push_rolls_back_remote_on_partial_upload_failure() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    fs::write(paths.local_overrides_path(), b"mode: local\n").unwrap();
    fs::write(paths.market_sources_path(), b"market: local\n").unwrap();
    let mock = MockWebDav::new();
    let old_overrides = b"mode: remote-old\n".to_vec();
    let old_market = b"market: remote-old\n".to_vec();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), &old_overrides);
    mock.set_file(&MockWebDav::url("market_sources.yaml"), &old_market);
    mock.fail_next_put_for(&MockWebDav::url("market_sources.yaml"));

    let error = service(&paths, &mock).push(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(
        mock.file(&MockWebDav::url("local_overrides.yaml")),
        Some(old_overrides)
    );
    assert_eq!(
        mock.file(&MockWebDav::url("market_sources.yaml")),
        Some(old_market)
    );
    assert!(read_config(&paths).unwrap().last_synced_at.is_none());
    let requests = mock.requests();
    assert!(requests.iter().any(|request| request.method == Method::PUT
        && request.url == MockWebDav::url("market_sources.yaml")));
    let rollback_puts = requests
        .iter()
        .filter(|request| {
            request.method == Method::PUT
                && (request.url == MockWebDav::url("local_overrides.yaml")
                    || request.url == MockWebDav::url("market_sources.yaml"))
        })
        .count();
    assert!(rollback_puts >= 3);
    let data_root = paths.data_root();
    let backup_count = data_root
        .read_dir()
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .map(|entry| entry.file_name().to_string_lossy().contains(".remote-"))
                .unwrap_or(false)
        })
        .count();
    assert_eq!(backup_count, 2);
}

#[tokio::test]
async fn push_rolls_back_newly_created_remote_with_delete_on_failure() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    fs::write(paths.local_overrides_path(), b"mode: local\n").unwrap();
    fs::write(paths.market_sources_path(), b"market: local\n").unwrap();
    let mock = MockWebDav::new();
    mock.fail_next_put_for(&MockWebDav::url("market_sources.yaml"));
    let error = service(&paths, &mock).push(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(mock
        .file(&MockWebDav::url("local_overrides.yaml"))
        .is_none());
    assert!(mock.file(&MockWebDav::url("market_sources.yaml")).is_none());
    assert!(mock
        .requests()
        .iter()
        .any(|request| request.method.as_str() == "DELETE"));
}

#[tokio::test]
async fn pull_transaction_rolls_back_all_targets_and_modes_on_failure() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let overrides = paths.local_overrides_path();
    let market = paths.market_sources_path();
    fs::write(&overrides, b"mode: before\n").unwrap();
    fs::write(&market, b"market: before\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&overrides, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&market, fs::Permissions::from_mode(0o750)).unwrap();
    }
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"mode: remote\n");
    mock.set_file(&MockWebDav::url("market_sources.yaml"), b"market: remote\n");
    let mut service = service(&paths, &mock);
    service = service.with_faults(FaultPlan {
        fail_before_replace: Some(1),
        ..FaultPlan::default()
    });
    let error = service.pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert_eq!(fs::read(&overrides).unwrap(), b"mode: before\n");
    assert_eq!(fs::read(&market).unwrap(), b"market: before\n");
    assert!(sms_foundation::permissions::mode_matches(&overrides, 0o644).unwrap());
    assert!(sms_foundation::permissions::mode_matches(&market, 0o750).unwrap());
    assert!(read_config(&paths).unwrap().last_synced_at.is_none());
}

#[tokio::test]
async fn follows_same_origin_https_redirects_without_leaking_auth_cross_origin() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let mock = MockWebDav::new();
    let original = MockWebDav::url("local_overrides.yaml");
    mock.redirect(&original, "/redirected/local_overrides.yaml");
    mock.set_file(
        "https://dav.example.invalid/redirected/local_overrides.yaml",
        b"value: same-origin\n",
    );
    let receipt = service(&paths, &mock)
        .pull(true)
        .await
        .expect("same-origin redirect");
    assert_eq!(receipt.status, ReceiptStatus::Planned);
    let requests = mock.requests();
    let followed = requests
        .iter()
        .find(|request| request.url.ends_with("/redirected/local_overrides.yaml"))
        .expect("followed request");
    assert_eq!(
        followed.authorization.as_deref(),
        Some(expected_auth().as_str())
    );

    mock.clear_requests();
    mock.state.lock().unwrap().redirects.clear();
    mock.set_file(&original, b"value: original\n");
    mock.redirect(
        &original,
        "https://other.example.invalid/dav/local_overrides.yaml",
    );
    mock.set_file(
        "https://other.example.invalid/dav/local_overrides.yaml",
        b"value: cross-origin\n",
    );
    service(&paths, &mock)
        .pull(true)
        .await
        .expect("cross-origin redirect");
    let cross = mock
        .requests()
        .into_iter()
        .find(|request| request.url.contains("other.example.invalid"))
        .expect("cross-origin request");
    assert!(cross.authorization.is_none());
}

#[test]
fn installed_mode_uses_app_paths_for_webdav_files() {
    let temp = tempdir().expect("tempdir");
    let repo = temp.path().join("repo");
    let home = temp.path().join("home");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&home).unwrap();
    let installed = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: None,
            local_app_data: None,
            skill_home_root: None,
        },
        home.clone(),
    );
    let root = home.join(".local/share/skill-mcp-studio");
    fs::create_dir_all(&root).unwrap();
    assert_eq!(config_path(&installed), root.join("webdav_config.yaml"));
    assert_eq!(credential_path(&installed), root.join("webdav_credential"));
    set_url(
        &installed,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: format!("{BASE}/"),
        },
    )
    .unwrap();
    set_credential(
        &installed,
        &SetWebdavCredentialRequest {
            credential: CREDENTIAL.to_string(),
            dry_run: false,
        },
    )
    .unwrap();
    assert!(root.join("webdav_config.yaml").is_file());
    assert!(root.join("webdav_credential").is_file());
    assert!(!repo.join("webdav_config.yaml").exists());

    let windows = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::Windows,
            repo_root: Some(repo),
            resource_dir: None,
            local_app_data: Some(temp.path().join("local")),
            skill_home_root: None,
        },
        temp.path().join("win-home"),
    );
    assert_eq!(
        config_path(&windows),
        temp.path()
            .join("local/skill-mcp-studio/webdav_config.yaml")
    );
    assert_eq!(
        credential_path(&windows),
        temp.path().join("local/skill-mcp-studio/webdav_credential")
    );
}

#[tokio::test]
async fn sync_command_dispatches_and_reports_unchanged_when_no_local_files_exist() {
    let (_temp, paths) = temp_paths();
    configure(&paths);
    let mock = MockWebDav::new();
    let receipt = service(&paths, &mock)
        .sync(&SyncWebdavRequest {
            direction: SyncDirection::Push,
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(receipt.status, ReceiptStatus::Unchanged);
    assert_eq!(receipt.action, "sync_webdav");
    assert!(mock.requests().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_symlink_pull_target_without_touching_link_or_target() {
    use std::os::unix::fs::symlink;

    let (temp, paths) = temp_paths();
    configure(&paths);
    let outside = temp.path().join("outside.yaml");
    fs::write(&outside, b"outside: true\n").unwrap();
    symlink(&outside, paths.local_overrides_path()).unwrap();
    let mock = MockWebDav::new();
    mock.set_file(&MockWebDav::url("local_overrides.yaml"), b"remote: true\n");
    let error = service(&paths, &mock).pull(false).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(fs::read(&outside).unwrap(), b"outside: true\n");
    assert!(fs::symlink_metadata(paths.local_overrides_path())
        .unwrap()
        .file_type()
        .is_symlink());
}
