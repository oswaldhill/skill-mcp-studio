use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::SystemTime;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{TimeZone, Utc};
use http::{header, HeaderMap, HeaderValue, Method};
use serde_json::{json, Value};
use sms_contracts::{
    AppError, ErrorCode, ICloudBackupStatus, LegacyBackupKeyImportRequest, OperationJournal,
    OperationReceipt, OperationTargetReceipt, PolicyPath, ReceiptStatus, RecoveryPlan,
    RestoreExecutor, RestoreFile, SecretState, Sensitivity, SetWebdavCredentialRequest,
    SetWebdavUrlRequest, VerificationState,
};
use sms_data::cloud_backup::{
    self, CloudBackupService, LegacyBackupKeySource, BACKUP_FILES, WARNING_UNAUTHENTICATED_LEGACY,
};
use sms_data::operations::FileOperationJournal;
use sms_data::webdav::WebDavService;
use sms_data::{
    build_export_payload, config_path, credential_path, crypto, set_credential, set_url,
    DataRestoreExecutor, SYNC_FILES,
};
use sms_foundation::http::{HttpClient, HttpRequest, HttpResponse, HttpStreamResponse};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::permissions::mode_matches;
use sms_foundation::{
    Clock, FakeClock, FakeSecretStore, FaultPlan, SecretKey, SecretStore, SecretValue,
};
use tempfile::tempdir;

const KEY_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const KEY_B: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
const TOKEN_TEXT: &str = "TEST_ONLY_PLACEHOLDER\n";
const WEBDAV_BASE: &str = "https://dav.example.invalid/dav";
const WEBDAV_CREDENTIAL: &str = "demo:fixture-credential-only";

fn test_clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
    ))
}

fn temp_paths() -> (tempfile::TempDir, AppPaths) {
    let temp = tempdir().unwrap();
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
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    (temp, paths)
}

fn seed_cloud_sources(paths: &AppPaths) {
    fs::write(
        paths.config_path(),
        b"schema_version: 1\nactive_profile: synthetic\n",
    )
    .unwrap();
    fs::write(
        paths.local_overrides_path(),
        b"active_profile: synthetic-overlay\n",
    )
    .unwrap();
    fs::write(
        paths.discovered_tools_path(),
        b"- name: synthetic-client\n  config_path: /synthetic/client.json\n",
    )
    .unwrap();
    fs::write(paths.git_sources_path(), b"sources: []\n").unwrap();
    fs::write(paths.market_sources_path(), b"sources: []\n").unwrap();
    fs::write(paths.github_token_path(), TOKEN_TEXT.as_bytes()).unwrap();
}

fn seed_fake_key(store: &FakeSecretStore, value: &str) {
    store.seed(
        cloud_backup::keychain_key(),
        SecretValue::from_utf8(value.to_string()),
    );
}

#[derive(Default)]
struct CountingLegacyKeySource {
    present: AtomicBool,
    present_calls: AtomicUsize,
    read_calls: AtomicUsize,
    value: Mutex<Option<String>>,
}

impl CountingLegacyKeySource {
    fn new(value: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            present: AtomicBool::new(value.is_some()),
            present_calls: AtomicUsize::new(0),
            read_calls: AtomicUsize::new(0),
            value: Mutex::new(value.map(str::to_string)),
        })
    }
}

impl LegacyBackupKeySource for CountingLegacyKeySource {
    fn is_present(&self) -> bool {
        self.present_calls.fetch_add(1, Ordering::SeqCst);
        self.present.load(Ordering::SeqCst)
    }

    fn read_once(&self) -> Result<Option<String>, AppError> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.value.lock().unwrap().clone())
    }
}

struct TrackingSecretStore {
    state: Mutex<SecretState>,
    value: Mutex<Option<SecretValue>>,
    get_calls: AtomicUsize,
    set_calls: AtomicUsize,
}

impl TrackingSecretStore {
    fn new(state: SecretState, value: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(state),
            value: Mutex::new(value.map(SecretValue::from_utf8)),
            get_calls: AtomicUsize::new(0),
            set_calls: AtomicUsize::new(0),
        })
    }
}

impl SecretStore for TrackingSecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        key.validate()?;
        self.get_calls.fetch_add(1, Ordering::SeqCst);
        match *self.state.lock().unwrap() {
            SecretState::Present => Ok(self.value.lock().unwrap().clone()),
            SecretState::Missing => Ok(None),
            SecretState::AccessDenied => Err(AppError::new(
                ErrorCode::CredentialDenied,
                "synthetic credential denial",
            )),
            SecretState::Timeout => Err(AppError::new(
                ErrorCode::ExecutionError,
                "synthetic credential timeout",
            )),
            SecretState::BackendError => Err(AppError::new(
                ErrorCode::ExecutionError,
                "synthetic credential backend error",
            )),
        }
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        key.validate()?;
        self.set_calls.fetch_add(1, Ordering::SeqCst);
        *self.value.lock().unwrap() = Some(value);
        *self.state.lock().unwrap() = SecretState::Present;
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        key.validate()?;
        *self.value.lock().unwrap() = None;
        *self.state.lock().unwrap() = SecretState::Missing;
        Ok(())
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        if key.validate().is_err() {
            SecretState::BackendError
        } else {
            *self.state.lock().unwrap()
        }
    }
}

fn make_cloud_service(
    paths: &AppPaths,
    backup_dir: &Path,
    secrets: Arc<dyn SecretStore>,
    legacy: Arc<dyn LegacyBackupKeySource>,
) -> CloudBackupService {
    CloudBackupService::with_backup_dir(paths.clone(), backup_dir, secrets, true)
        .with_legacy_key_source(legacy)
        .with_clock(test_clock())
}

#[derive(Debug, PartialEq, Eq)]
struct TreeEntry {
    is_dir: bool,
    is_symlink: bool,
    bytes: Vec<u8>,
    mode: u32,
    modified: Option<SystemTime>,
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, TreeEntry> {
    fn visit(root: &Path, current: &Path, out: &mut BTreeMap<String, TreeEntry>) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let is_dir = metadata.is_dir();
            let is_symlink = metadata.file_type().is_symlink();
            let bytes = if metadata.is_file() && !is_symlink {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            out.insert(
                relative,
                TreeEntry {
                    is_dir,
                    is_symlink,
                    bytes,
                    mode: sms_foundation::permissions::file_mode_bits(&metadata, 0o644),
                    modified: metadata.modified().ok(),
                },
            );
            if is_dir && !is_symlink {
                visit(root, &path, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn restore_file(path: &Path, bytes: &[u8], sensitive: bool) -> RestoreFile {
    RestoreFile {
        target: PolicyPath::from_backend_path(path.to_path_buf()),
        bytes: bytes.to_vec(),
        sensitive,
    }
}

fn recovery_plan(backup_id: &str, targets: &[&Path]) -> RecoveryPlan {
    RecoveryPlan {
        backup_id: backup_id.to_string(),
        preconditions: vec!["synthetic precondition".to_string()],
        rollback_available: true,
        source_kind: "synthetic_domain".to_string(),
        targets: targets
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
    }
}

#[test]
fn restore_mid_commit_failure_rolls_back_files_modes_and_new_directories() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("targets");
    fs::create_dir_all(&root).unwrap();
    let first = root.join("first.yaml");
    let second = root.join("second.yaml");
    let nested = root.join("new-dir").join("nested").join("third.yaml");
    fs::write(&first, b"first: before\n").unwrap();
    fs::write(&second, b"second: before\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&first, fs::Permissions::from_mode(0o644)).unwrap();
        fs::set_permissions(&second, fs::Permissions::from_mode(0o640)).unwrap();
    }

    let executor = DataRestoreExecutor::with_faults(
        temp.path().join("transactions"),
        FaultPlan {
            fail_after_replace: Some(0),
            ..FaultPlan::default()
        },
    );
    let files = vec![
        restore_file(&first, b"first: after\n", false),
        restore_file(&second, b"second: after\n", true),
        restore_file(&nested, b"third: after\n", true),
    ];
    let error = executor
        .execute_plan(&recovery_plan("synthetic-restore", &[&root]), &files, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
    assert_eq!(fs::read(&first).unwrap(), b"first: before\n");
    assert_eq!(fs::read(&second).unwrap(), b"second: before\n");
    assert!(mode_matches(&first, 0o644).unwrap());
    assert!(mode_matches(&second, 0o640).unwrap());
    assert!(!root.join("new-dir").exists());
    let log_dir = temp.path().join("transactions");
    assert!(
        !log_dir.exists()
            || !fs::read_dir(&log_dir).unwrap().any(|entry| entry
                .unwrap()
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                == Some("json"))
    );
}

#[test]
fn icloud_hmac_vector_tampering_legacy_warning_and_failed_restore_are_safe() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../fixtures/parity/data/data_cases.json"
    ))
    .unwrap();
    let fixture_text = include_str!("../../../fixtures/parity/data/icloud/schema2_v060.json");
    let fixture: Value = serde_json::from_str(fixture_text).unwrap();
    let key = cases["public_test_vector_key_hex"].as_str().unwrap();
    let vector = &cases["icloud_crypto"]["v1_integrity"]["test_vector"];
    let kind = fixture["kind"].as_str().unwrap();
    let schema_version = u32::try_from(fixture["schema_version"].as_u64().unwrap()).unwrap();
    let encoding = fixture["encoding"].as_str().unwrap();
    let payload = fixture["payload"].as_str().unwrap();

    let integrity =
        crypto::compute_integrity(kind, schema_version, encoding, payload, key).unwrap();
    assert_eq!(
        integrity.value,
        vector["integrity_value_hex"].as_str().unwrap()
    );
    let envelope = json!({
        "kind": kind,
        "schema_version": schema_version,
        "encoding": encoding,
        "payload": payload,
        "integrity": integrity,
    });
    let valid = cloud_backup::load_backup_document(&envelope.to_string(), Some(key)).unwrap();
    assert!(valid.has_integrity && valid.warnings.is_empty());

    for (field, replacement) in [
        (
            "payload",
            Value::String(format!("{}x", &payload[..payload.len() - 2])),
        ),
        ("kind", Value::String("tampered-kind".to_string())),
        ("encoding", Value::String("tampered-encoding".to_string())),
        ("schema_version", Value::Number(99.into())),
    ] {
        let mut changed = envelope.clone();
        changed[field] = replacement;
        assert_eq!(
            cloud_backup::load_backup_document(&changed.to_string(), Some(key))
                .unwrap_err()
                .code,
            ErrorCode::IntegrityMismatch,
            "field {field}"
        );
    }
    let mut bad_hmac = envelope.clone();
    bad_hmac["integrity"]["value"] = Value::String("0".repeat(64));
    assert_eq!(
        cloud_backup::load_backup_document(&bad_hmac.to_string(), Some(key))
            .unwrap_err()
            .code,
        ErrorCode::IntegrityMismatch
    );

    let legacy = cloud_backup::load_backup_document(fixture_text, Some(key)).unwrap();
    assert!(!legacy.has_integrity);
    assert!(legacy
        .warnings
        .iter()
        .any(|warning| warning == WARNING_UNAUTHENTICATED_LEGACY));
    let legacy_v1 = cloud_backup::load_backup_document(
        include_str!("../../../fixtures/parity/data/icloud/schema1.json"),
        None,
    )
    .unwrap();
    assert_eq!(legacy_v1.schema_version, 1);
    assert!(legacy_v1
        .warnings
        .iter()
        .any(|warning| warning == WARNING_UNAUTHENTICATED_LEGACY));

    let (temp, paths) = temp_paths();
    seed_cloud_sources(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    seed_fake_key(&store, KEY_A);
    let service = make_cloud_service(
        &paths,
        &backup_dir,
        store,
        CountingLegacyKeySource::new(None),
    );
    let created = service.create_backup(false).unwrap();
    let dry = service.restore_backup(&created.backup_id, true).unwrap();
    assert_eq!(dry.status, "dry-run");
    let backup_path = PathBuf::from(&created.path);
    let text = fs::read_to_string(&backup_path).unwrap();
    let mut tampered: Value = serde_json::from_str(&text).unwrap();
    let original_payload = tampered["payload"].as_str().unwrap().to_string();
    let replacement = if original_payload.starts_with('A') {
        "B"
    } else {
        "A"
    };
    let mut changed_payload = original_payload;
    changed_payload.replace_range(0..1, replacement);
    tampered["payload"] = Value::String(changed_payload);
    fs::write(&backup_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    let before = snapshot_tree(temp.path());
    let error = service
        .restore_backup(&created.backup_id, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn icloud_keychain_failures_never_rotate_or_read_legacy_env() {
    let (temp, paths) = temp_paths();
    seed_cloud_sources(&paths);
    let backup_dir = temp.path().join("cloud");

    let missing = TrackingSecretStore::new(SecretState::Missing, None);
    let legacy = CountingLegacyKeySource::new(Some(KEY_A));
    let service = make_cloud_service(&paths, &backup_dir, missing.clone(), legacy.clone());
    let status: ICloudBackupStatus = service.status();
    assert_eq!(status.key_state, SecretState::Missing);
    assert!(status.legacy_env_key_present);
    assert!(status.import_available);
    assert!(!status.cross_device_restore);
    assert_eq!(legacy.present_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert!(!serde_json::to_string(&status).unwrap().contains(KEY_A));
    let created = service.create_backup(false).unwrap();
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(missing.set_calls.load(Ordering::SeqCst), 1);
    assert_ne!(
        missing
            .get(&cloud_backup::keychain_key())
            .unwrap()
            .unwrap()
            .expose_secret(),
        KEY_A.as_bytes()
    );

    for state in [
        SecretState::AccessDenied,
        SecretState::Timeout,
        SecretState::BackendError,
    ] {
        let store = TrackingSecretStore::new(state, None);
        let legacy = CountingLegacyKeySource::new(Some(KEY_A));
        let service = make_cloud_service(&paths, &backup_dir, store.clone(), legacy.clone());
        let status = service.status();
        assert_eq!(status.key_state, state);
        assert!(!status.legacy_env_key_present);
        let error = service.create_backup(false).unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::CredentialDenied | ErrorCode::ExecutionError
        ));
        assert_eq!(store.set_calls.load(Ordering::SeqCst), 0);
        assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    }

    let empty = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(Some(KEY_A));
    let other_device = make_cloud_service(&paths, &backup_dir, empty.clone(), legacy.clone());
    let status = other_device.status();
    assert!(!status.cross_device_restore);
    let error = other_device
        .restore_backup(&created.backup_id, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::CredentialDenied);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);

    let wrong = Arc::new(FakeSecretStore::new());
    seed_fake_key(&wrong, KEY_B);
    let wrong_service = make_cloud_service(
        &paths,
        &backup_dir,
        wrong,
        CountingLegacyKeySource::new(Some(KEY_A)),
    );
    let before = fs::read(paths.config_path()).unwrap();
    assert_eq!(
        wrong_service
            .restore_backup(&created.backup_id, false)
            .unwrap_err()
            .code,
        ErrorCode::IntegrityMismatch
    );
    assert_eq!(fs::read(paths.config_path()).unwrap(), before);
}

#[test]
fn icloud_legacy_import_dry_run_is_zero_read_and_never_overwrites_different_key() {
    let (temp, paths) = temp_paths();
    seed_cloud_sources(&paths);
    let backup_dir = temp.path().join("cloud");
    let missing = TrackingSecretStore::new(SecretState::Missing, None);
    let legacy = CountingLegacyKeySource::new(Some(KEY_A));
    let service = make_cloud_service(&paths, &backup_dir, missing.clone(), legacy.clone());
    let dry = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: true,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry.status, ReceiptStatus::Planned);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(missing.set_calls.load(Ordering::SeqCst), 0);
    assert_eq!(service.key_state(), SecretState::Missing);
    let refused = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: false,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::BlockedPolicy);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);

    let existing = TrackingSecretStore::new(SecretState::Present, Some(KEY_B));
    let service = make_cloud_service(&paths, &backup_dir, existing.clone(), legacy.clone());
    let error = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: true,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(existing.set_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        existing
            .get(&cloud_backup::keychain_key())
            .unwrap()
            .unwrap()
            .expose_secret(),
        KEY_B.as_bytes()
    );
}

#[derive(Clone)]
struct RecordedWebDavRequest {
    method: Method,
    url: String,
    body: Option<Vec<u8>>,
}

#[derive(Default)]
struct MockWebDavState {
    files: BTreeMap<String, (Vec<u8>, Option<String>)>,
    redirects: BTreeMap<String, String>,
    requests: Vec<RecordedWebDavRequest>,
}

#[derive(Default)]
struct MockWebDav {
    state: Mutex<MockWebDavState>,
}

impl MockWebDav {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn url(name: &str) -> String {
        format!("{WEBDAV_BASE}/{name}")
    }

    fn set_file(&self, url: &str, bytes: &[u8], content_type: Option<&str>) {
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

    fn requests(&self) -> Vec<RecordedWebDavRequest> {
        self.state.lock().unwrap().requests.clone()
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
        _cancel: sms_foundation::CancellationToken,
    ) -> Result<HttpResponse, AppError> {
        let url = request.url.to_string();
        let body = request.body.as_ref().map(|bytes| bytes.to_vec());
        let mut state = self.state.lock().unwrap();
        state.requests.push(RecordedWebDavRequest {
            method: request.method.clone(),
            url: url.clone(),
            body: body.clone(),
        });
        if let Some(location) = state.redirects.get(&url).cloned() {
            let mut headers = HeaderMap::new();
            headers.insert(header::LOCATION, HeaderValue::from_str(&location).unwrap());
            return Ok(HttpResponse {
                status: 302,
                headers,
                body: Bytes::new(),
            });
        }
        match request.method.as_str() {
            "PROPFIND" => Ok(HttpResponse {
                status: 207,
                headers: HeaderMap::new(),
                body: Bytes::new(),
            }),
            "GET" => {
                if let Some((bytes, content_type)) = state.files.get(&url).cloned() {
                    let mut headers = HeaderMap::new();
                    if let Some(content_type) = content_type {
                        headers.insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_str(&content_type).unwrap(),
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
        _cancel: sms_foundation::CancellationToken,
    ) -> Result<HttpStreamResponse, AppError> {
        Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            "stream is not used",
        ))
    }
}

fn configure_webdav(paths: &AppPaths) {
    set_url(
        paths,
        &SetWebdavUrlRequest {
            dry_run: false,
            url: format!("{WEBDAV_BASE}/"),
        },
    )
    .unwrap();
    set_credential(
        paths,
        &SetWebdavCredentialRequest {
            credential: WEBDAV_CREDENTIAL.to_string(),
            dry_run: false,
        },
    )
    .unwrap();
}

#[tokio::test]
async fn webdav_dry_run_archives_limits_html_and_credential_isolation() {
    let (_temp, paths) = temp_paths();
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
    configure_webdav(&paths);
    assert_eq!(config_path(&paths), paths.webdav_config_path());
    assert_eq!(credential_path(&paths), paths.webdav_credential_path());
    assert!(mode_matches(&paths.webdav_credential_path(), 0o600).unwrap());
    assert!(!SYNC_FILES.contains(&"webdav_credential"));
    assert!(!BACKUP_FILES.contains(&"webdav_credential"));

    let export = build_export_payload(
        &json!({
            "active_profile": "synthetic",
            "settings": {"patrol_enabled": true},
            "webdav_credential": "must-not-export"
        }),
        None,
        false,
        "0.60.0",
        test_clock().now(),
    )
    .unwrap();
    let export_text = serde_json::to_string(&export).unwrap();
    assert!(!export_text.contains("webdav_credential"));
    assert!(!export_text.contains("must-not-export"));

    let local = paths.local_overrides_path();
    fs::write(&local, b"mode: local\n").unwrap();
    let mock = MockWebDav::new();
    mock.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        b"mode: remote-old\n",
        None,
    );
    let before_tree = snapshot_tree(paths.data_root());
    let before_remote = mock.snapshot();
    let dry_push = WebDavService::new(paths.clone(), mock.clone())
        .with_clock(test_clock())
        .push(true)
        .await
        .unwrap();
    assert_eq!(dry_push.status, ReceiptStatus::Planned);
    assert_eq!(snapshot_tree(paths.data_root()), before_tree);
    assert_eq!(mock.snapshot(), before_remote);

    let receipt = WebDavService::new(paths.clone(), mock.clone())
        .with_clock(test_clock())
        .push(false)
        .await
        .unwrap();
    assert_eq!(receipt.status, ReceiptStatus::Succeeded);
    let archive = fs::read_dir(paths.data_root())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("local_overrides.yaml.remote-"))
        })
        .expect("real remote archive");
    assert_eq!(fs::read(&archive).unwrap(), b"mode: remote-old\n");
    assert!(mode_matches(&archive, 0o600).unwrap());
    assert!(receipt
        .items
        .iter()
        .filter_map(|item| item.backup.as_ref())
        .all(|backup| backup.sensitive && backup.mode == 0o600));
    let pushed_requests = mock.requests();
    assert!(pushed_requests
        .iter()
        .any(|request| request.method == Method::PUT));
    assert!(pushed_requests
        .iter()
        .all(|request| matches!(request.method.as_str(), "GET" | "PUT")));
    for request in pushed_requests {
        assert!(!request.url.contains("webdav_credential"));
        if let Some(body) = request.body {
            assert!(!body
                .windows(WEBDAV_CREDENTIAL.len())
                .any(|window| window == WEBDAV_CREDENTIAL.as_bytes()));
        }
    }

    let downgrade = MockWebDav::new();
    downgrade.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        b"mode: remote-new\n",
        None,
    );
    downgrade.redirect(
        &MockWebDav::url("local_overrides.yaml"),
        "http://dav.example.invalid/plain.yaml",
    );
    let before = snapshot_tree(paths.data_root());
    assert_eq!(
        WebDavService::new(paths.clone(), downgrade)
            .with_clock(test_clock())
            .pull(false)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NetworkError
    );
    assert_eq!(snapshot_tree(paths.data_root()), before);

    let html = MockWebDav::new();
    html.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        b"<!doctype html><html><body>login</body></html>",
        Some("text/html"),
    );
    let before = snapshot_tree(paths.data_root());
    assert_eq!(
        WebDavService::new(paths.clone(), html)
            .with_clock(test_clock())
            .pull(false)
            .await
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedFormat
    );
    assert_eq!(snapshot_tree(paths.data_root()), before);

    let oversized = MockWebDav::new();
    oversized.set_file(
        &MockWebDav::url("local_overrides.yaml"),
        &vec![b'x'; 256],
        None,
    );
    let before = snapshot_tree(paths.data_root());
    assert_eq!(
        WebDavService::new(paths.clone(), oversized)
            .with_clock(test_clock())
            .with_max_bytes(64)
            .pull(false)
            .await
            .unwrap_err()
            .code,
        ErrorCode::NetworkError
    );
    assert_eq!(snapshot_tree(paths.data_root()), before);
}

fn journal_receipt(id: &str, status: ReceiptStatus, error: Option<AppError>) -> OperationReceipt {
    let verification = match status {
        ReceiptStatus::Succeeded => VerificationState::Verified,
        ReceiptStatus::Unchanged => VerificationState::Skipped,
        ReceiptStatus::Planned => VerificationState::Planned,
        _ => VerificationState::Failed,
    };
    let target = format!("target-{id}");
    OperationReceipt {
        action: "restore_backup".to_string(),
        backup: None,
        changed: Vec::new(),
        id: id.to_string(),
        items: vec![OperationTargetReceipt {
            backup: None,
            changed: false,
            error,
            recovery: None,
            status,
            target: target.clone(),
            verification,
        }],
        occurred_at: Utc.with_ymd_and_hms(2026, 12, 22, 10, 0, 0).unwrap(),
        recovery: None,
        sensitivity: Sensitivity::Secret,
        status,
        targets: vec![target],
        verification,
    }
}

#[test]
fn operation_journal_repairs_failed_restore_tail_and_serializes_concurrent_appends() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("operations.log");
    let journal = Arc::new(FileOperationJournal::new(&path));
    let mut failed = journal_receipt(
        "failed-restore",
        ReceiptStatus::Failed,
        Some(AppError::new(
            ErrorCode::ExecutionError,
            "restore failed token={{PASSWORD_tbdzktlt}}token https://demo:synthetic-pass@dav.example.invalid/path?q=secret",
        )),
    );
    journal.append(&mut failed).unwrap();
    let stored = journal.get("failed-restore").unwrap().unwrap();
    let stored_text = serde_json::to_string(&stored).unwrap();
    assert!(!stored_text.contains("token-secret"));
    assert!(!stored_text.contains("q=secret"));
    assert!(!stored_text.contains("synthetic-pass"));

    let valid_len = fs::metadata(&path).unwrap().len();
    let mut file = OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"{\"id\":\"torn-restore\"").unwrap();
    drop(file);
    let torn_len = fs::metadata(&path).unwrap().len();
    assert_eq!(journal.list(None, 10).unwrap().items.len(), 1);
    assert_eq!(fs::metadata(&path).unwrap().len(), torn_len);
    assert!(journal
        .repair_corrupt_tail()
        .unwrap()
        .is_some_and(|warning| warning.contains("truncated")));
    assert_eq!(fs::metadata(&path).unwrap().len(), valid_len);
    assert!(!journal.drain_warnings().is_empty());

    let barrier = Arc::new(Barrier::new(4));
    let mut workers = Vec::new();
    for worker in 0..4 {
        let journal = journal.clone();
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            barrier.wait();
            for item in 0..5 {
                let mut receipt = journal_receipt(
                    &format!("restore-{worker}-{item}"),
                    ReceiptStatus::Succeeded,
                    None,
                );
                journal.append(&mut receipt).unwrap();
            }
        }));
    }
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(journal.list(None, 100).unwrap().items.len(), 21);
    let raw = fs::read_to_string(&path).unwrap();
    assert_eq!(raw.lines().count(), 21);
    for line in raw.lines() {
        let _: Value = serde_json::from_str(line).unwrap();
    }
    assert!(!raw.contains("{{PASSWORD_tbdzktlt}}token"));
    assert!(!raw.contains("q=secret"));
}
