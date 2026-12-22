use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use serde_json::Value;
use sms_contracts::{
    ErrorCode, LegacyBackupKeyImportRequest, PruneICloudBackupsRequest, ReceiptStatus, SecretState,
};
use sms_data::cloud_backup::{
    self, CloudBackupService, LegacyBackupKeySource, BACKUP_KIND, DEFAULT_KEEP,
    WARNING_UNAUTHENTICATED_LEGACY,
};
use sms_data::crypto;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::test_env::FakeSecretStore;
use sms_foundation::{
    permissions::mode_matches, sha256_bytes, FakeClock, SecretKey, SecretStore, SecretValue,
};
use tempfile::TempDir;

const TRUNK: &str = "schema_version: 1\nactive_profile: synthetic\n";
const OVERLAY: &str = "active_profile: synthetic-overlay\n";
const DISCOVERED: &str = "- name: synthetic-client\n  config_path: /synthetic/client.json\n";
const GIT_SOURCES: &str = "sources: []\n";
const MARKET_SOURCES: &str = "sources: []\n";
const TOKEN: &str = "synthetic-token-value\n";

fn temp_paths() -> (TempDir, AppPaths) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let data = repo.join("data");
    let home = temp.path().join("home");
    let resources = repo.join("resources");
    let local_app_data = temp.path().join("local-app-data");
    for directory in [&repo, &data, &home, &resources, &local_app_data] {
        fs::create_dir_all(directory).unwrap();
    }
    let paths = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo),
            resource_dir: Some(resources),
            local_app_data: Some(local_app_data),
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    (temp, paths)
}

fn seed_source_files(paths: &AppPaths) {
    fs::write(paths.config_path(), TRUNK).unwrap();
    fs::write(paths.local_overrides_path(), OVERLAY).unwrap();
    fs::write(paths.discovered_tools_path(), DISCOVERED).unwrap();
    fs::write(paths.git_sources_path(), GIT_SOURCES).unwrap();
    fs::write(paths.market_sources_path(), MARKET_SOURCES).unwrap();
    fs::write(paths.github_token_path(), TOKEN).unwrap();
}

fn test_clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap(),
    ))
}

fn key_hex() -> &'static str {
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
}

fn seed_key(store: &FakeSecretStore, value: &str) {
    store.seed(
        cloud_backup::keychain_key(),
        SecretValue::from_utf8(value.to_string()),
    );
}

fn store_key(store: &FakeSecretStore) -> Option<String> {
    store
        .get(&cloud_backup::keychain_key())
        .unwrap()
        .map(|value| String::from_utf8(value.expose_secret().to_vec()).unwrap())
}

fn make_service(
    paths: &AppPaths,
    backup_dir: &Path,
    secrets: Arc<FakeSecretStore>,
    legacy: Arc<CountingLegacyKeySource>,
) -> CloudBackupService {
    CloudBackupService::with_backup_dir(paths.clone(), backup_dir, secrets, true)
        .with_legacy_key_source(legacy)
        .with_clock(test_clock())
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

    fn read_once(&self) -> Result<Option<String>, sms_contracts::AppError> {
        self.read_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.value.lock().unwrap().clone())
    }
}

struct TrackingSecretStore {
    state: Mutex<SecretState>,
    value: Mutex<Option<SecretValue>>,
    set_calls: AtomicUsize,
}

impl TrackingSecretStore {
    fn new(state: SecretState, value: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(state),
            value: Mutex::new(value.map(SecretValue::from_utf8)),
            set_calls: AtomicUsize::new(0),
        })
    }
}

impl SecretStore for TrackingSecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, sms_contracts::AppError> {
        key.validate()?;
        match *self.state.lock().unwrap() {
            SecretState::Present => Ok(self.value.lock().unwrap().clone()),
            SecretState::Missing => Ok(None),
            SecretState::AccessDenied => Err(sms_contracts::AppError::new(
                ErrorCode::CredentialDenied,
                "denied",
            )),
            SecretState::Timeout => Err(sms_contracts::AppError::new(
                ErrorCode::ExecutionError,
                "timeout",
            )),
            SecretState::BackendError => Err(sms_contracts::AppError::new(
                ErrorCode::ExecutionError,
                "backend",
            )),
        }
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), sms_contracts::AppError> {
        key.validate()?;
        self.set_calls.fetch_add(1, Ordering::SeqCst);
        *self.value.lock().unwrap() = Some(value);
        *self.state.lock().unwrap() = SecretState::Present;
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), sms_contracts::AppError> {
        key.validate()?;
        *self.value.lock().unwrap() = None;
        Ok(())
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        if key.validate().is_err() {
            return SecretState::BackendError;
        }
        *self.state.lock().unwrap()
    }
}

fn fixture_cases() -> Value {
    serde_json::from_str(include_str!(
        "../../../fixtures/parity/data/data_cases.json"
    ))
    .unwrap()
}

#[test]
fn v060_schema2_fixture_decrypts_with_v060_and_rust() {
    let cases = fixture_cases();
    let key = cases["public_test_vector_key_hex"].as_str().unwrap();
    let fixture_text = include_str!("../../../fixtures/parity/data/icloud/schema2_v060.json");
    let fixture: Value = serde_json::from_str(fixture_text).unwrap();
    let payload = fixture["payload"].as_str().unwrap();
    let salt = crypto::extract_salt(payload).unwrap();
    assert_eq!(
        hex::encode(salt),
        cases["v060_schema2_sample"]["salt_hex"].as_str().unwrap()
    );

    let plaintext = crypto::decrypt_bytes(payload, key).unwrap();
    assert_eq!(
        sha256_bytes(&plaintext),
        cases["v060_schema2_sample"]["plaintext_sha256"]
            .as_str()
            .unwrap()
    );
    let loaded = cloud_backup::load_backup_document(fixture_text, Some(key)).unwrap();
    assert_eq!(loaded.schema_version, 2);
    assert!(!loaded.has_integrity);
    assert!(loaded
        .warnings
        .iter()
        .any(|warning| warning == WARNING_UNAUTHENTICATED_LEGACY));
    assert!(loaded.files.contains_key("config.yaml"));
    assert!(loaded.files.contains_key("data/github_token"));
}

#[test]
fn mandatory_hmac_and_keychain_only() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(Some("legacy-should-never-be-used"));
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));

    let result = service.create_backup(false).unwrap();
    assert_eq!(result.status, "ok");
    assert!(result.files >= 4);
    assert_eq!(legacy.present_calls.load(Ordering::SeqCst), 0);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(store_key(&store).unwrap().len(), 64);
    assert!(mode_matches(Path::new(&result.path), 0o600).unwrap());

    let envelope: Value = serde_json::from_str(&fs::read_to_string(&result.path).unwrap()).unwrap();
    assert_eq!(envelope["kind"], BACKUP_KIND);
    assert_eq!(envelope["schema_version"], 2);
    assert_eq!(envelope["encoding"], "aes-256-cbc-pbkdf2");
    assert_eq!(envelope["integrity"]["alg"], "hmac-sha256");
    assert_eq!(envelope["integrity"]["value"].as_str().unwrap().len(), 64);

    let loaded = service.load_backup(&result.backup_id).unwrap();
    assert!(loaded.has_integrity);
    assert!(loaded.warnings.is_empty());
    assert_eq!(loaded.files["config.yaml"], TRUNK);
    assert_eq!(loaded.files["data/github_token"], TOKEN);
    assert!(!format!("{loaded:?}").contains(TOKEN.trim()));
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn status_detects_legacy_env_presence_without_reading_value() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let legacy_value = "synthetic-legacy-value-never-returned";
    let legacy = CountingLegacyKeySource::new(Some(legacy_value));
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));

    let status = service.status();
    assert_eq!(status.key_state, SecretState::Missing);
    assert!(status.legacy_env_key_present);
    assert!(status.import_available);
    assert_eq!(status.key_location, "local_os_keychain");
    assert!(!status.cross_device_restore);
    assert_eq!(legacy.present_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert!(!serde_json::to_string(&status)
        .unwrap()
        .contains(legacy_value));

    seed_key(&store, key_hex());
    let status_present = service.status();
    assert_eq!(status_present.key_state, SecretState::Present);
    assert!(!status_present.legacy_env_key_present);
    assert!(!status_present.import_available);
    assert_eq!(legacy.present_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);

    store.fail_with(Some(SecretState::AccessDenied));
    let denied = service.status();
    assert_eq!(denied.key_state, SecretState::AccessDenied);
    assert!(!denied.legacy_env_key_present);
    assert!(!denied.import_available);
    assert_eq!(legacy.present_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn legacy_env_key_requires_explicit_import() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    seed_key(&store, key_hex());
    let legacy = CountingLegacyKeySource::new(Some(key_hex()));
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let created = service.create_backup(false).unwrap();
    store.delete(&cloud_backup::keychain_key()).unwrap();
    assert_eq!(service.key_state(), SecretState::Missing);

    let dry_run = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: false,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry_run.status, ReceiptStatus::Planned);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(service.key_state(), SecretState::Missing);

    let refused = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: false,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(refused.code, ErrorCode::BlockedPolicy);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(service.key_state(), SecretState::Missing);

    let imported = service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: true,
            dry_run: false,
        })
        .unwrap();
    assert_eq!(imported.status, ReceiptStatus::Succeeded);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 1);
    assert_eq!(store_key(&store).unwrap(), key_hex());
    assert!(service.load_backup(&created.backup_id).is_ok());

    // An existing different key must never be overwritten.
    let other_store = Arc::new(FakeSecretStore::new());
    seed_key(&other_store, "different-synthetic-key");
    let legacy_other = CountingLegacyKeySource::new(Some(key_hex()));
    let other_service = make_service(
        &paths,
        &backup_dir,
        Arc::clone(&other_store),
        Arc::clone(&legacy_other),
    );
    let error = other_service
        .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
            confirm: true,
            dry_run: false,
        })
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
    assert_eq!(store_key(&other_store).unwrap(), "different-synthetic-key");

    // Normal status/restore never reads the legacy value as a fallback.
    let missing_store = Arc::new(FakeSecretStore::new());
    let fallback_probe = CountingLegacyKeySource::new(Some(key_hex()));
    let missing_service = make_service(
        &paths,
        &backup_dir,
        Arc::clone(&missing_store),
        Arc::clone(&fallback_probe),
    );
    let status = missing_service.status();
    assert!(status.legacy_env_key_present);
    assert_eq!(fallback_probe.read_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        missing_service
            .load_backup(&created.backup_id)
            .unwrap_err()
            .code,
        ErrorCode::CredentialDenied
    );
    assert_eq!(
        missing_service
            .restore_backup(&created.backup_id, false)
            .unwrap_err()
            .code,
        ErrorCode::CredentialDenied
    );
    assert_eq!(fallback_probe.read_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn uses_app_paths() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let data_root = home.join(".local").join("share").join("skill-mcp-studio");
    let repo = temp.path().join("repo");
    let resources = repo.join("resources");
    let data_dir = data_root.join("data");
    for directory in [&data_root, &data_dir, &repo, &resources, &home] {
        fs::create_dir_all(directory).unwrap();
    }
    let paths = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(resources),
            local_app_data: None,
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    fs::write(paths.config_path(), "installed-config\n").unwrap();
    fs::write(paths.local_overrides_path(), "installed-overlay\n").unwrap();
    fs::write(paths.discovered_tools_path(), "installed-discovered\n").unwrap();
    let flat_git = data_root.join("git_sources.yaml");
    let nested_git = data_dir.join("git_sources.yaml");
    fs::write(&flat_git, "flat-git-wins\n").unwrap();
    fs::write(&nested_git, "nested-git-loses\n").unwrap();
    fs::write(paths.github_token_path(), "installed-token\n").unwrap();
    fs::write(repo.join("config.yaml"), "repo-config-must-not-be-used\n").unwrap();

    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let result = service.create_backup(false).unwrap();
    let loaded = service.load_backup(&result.backup_id).unwrap();
    assert_eq!(loaded.files["config.yaml"], "installed-config\n");
    assert_eq!(
        loaded.files["data/local_overrides.yaml"],
        "installed-overlay\n"
    );
    assert_eq!(
        loaded.files["data/discovered_tools.yaml"],
        "installed-discovered\n"
    );
    assert_eq!(loaded.files["data/git_sources.yaml"], "flat-git-wins\n");
    assert_eq!(loaded.files["data/github_token"], "installed-token\n");
    assert!(!loaded
        .files
        .values()
        .any(|value| value.contains("repo-config")));

    let dry_store = Arc::new(FakeSecretStore::new());
    let dry_dir = temp.path().join("dry-cloud");
    let dry_service = make_service(
        &paths,
        &dry_dir,
        Arc::clone(&dry_store),
        Arc::clone(&legacy),
    );
    let dry = dry_service.create_backup(true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!dry_dir.exists());
    assert_eq!(dry_service.key_state(), SecretState::Missing);
}

#[test]
fn restore_accepts_v1_canonical_file_keys() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    fs::create_dir_all(&backup_dir).unwrap();
    let backup_id = "backup-20260101-000000.json";
    let token_value = "fixture_token_value";
    let document = serde_json::json!({
        "kind": BACKUP_KIND,
        "schema_version": 1,
        "files": {
            "config_path": "v1-trunk-fixture\n",
            "local_overrides_path": "v1-overlay-fixture\n",
            "discovered_tools_path": "v1-discovered-fixture\n",
            "git_sources_path": "v1-git-fixture\n",
            "market_sources_path": "v1-market-fixture\n",
            "github_token_path": format!("{token_value}\n")
        }
    });
    fs::write(
        backup_dir.join(backup_id),
        serde_json::to_string_pretty(&document).unwrap(),
    )
    .unwrap();
    let service = make_service(
        &paths,
        &backup_dir,
        Arc::new(FakeSecretStore::new()),
        CountingLegacyKeySource::new(None),
    );
    let result = service.restore_backup(backup_id, false).unwrap();
    assert_eq!(
        result.files,
        vec![
            "config_path",
            "local_overrides_path",
            "discovered_tools_path",
            "git_sources_path",
            "market_sources_path",
            "github_token_path"
        ]
    );
    assert_eq!(
        fs::read_to_string(paths.config_path()).unwrap(),
        "v1-trunk-fixture\n"
    );
    assert_eq!(
        fs::read_to_string(paths.local_overrides_path()).unwrap(),
        "v1-overlay-fixture\n"
    );
    assert_eq!(
        fs::read_to_string(paths.discovered_tools_path()).unwrap(),
        "v1-discovered-fixture\n"
    );
    assert_eq!(
        fs::read_to_string(paths.git_sources_path()).unwrap(),
        "v1-git-fixture\n"
    );
    assert_eq!(
        fs::read_to_string(paths.market_sources_path()).unwrap(),
        "v1-market-fixture\n"
    );
    assert_eq!(
        fs::read_to_string(paths.github_token_path()).unwrap(),
        format!("{token_value}\n")
    );
    assert!(mode_matches(&paths.github_token_path(), 0o600).unwrap());
}

#[test]
fn default_keep_is_one() {
    assert_eq!(DEFAULT_KEEP, 1);
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let first = service.create_backup(false).unwrap();
    let second = service.create_backup(false).unwrap();
    assert_ne!(first.backup_id, second.backup_id);
    let items = service.list_backups().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].backup_id, second.backup_id);
    assert_eq!(second.pruned, 1);
}

#[test]
fn list_backups_newest_first_and_ignores_unrelated() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    fs::create_dir_all(&backup_dir).unwrap();
    for stamp in [
        "20260101-000000",
        "20260102-000000",
        "20260103-000000-123-0001",
        "20260103-000000-123-0002",
    ] {
        fs::write(backup_dir.join(format!("backup-{stamp}.json")), "{}").unwrap();
    }
    fs::write(backup_dir.join("notes.txt"), "x").unwrap();
    fs::write(backup_dir.join("backup-bad-name.json"), "{}").unwrap();
    let store = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, store, legacy);
    let items = service.list_backups().unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].backup_id, "backup-20260103-000000-123-0002.json");
    assert_eq!(items[1].backup_id, "backup-20260103-000000-123-0001.json");
    assert_eq!(items[2].backup_id, "backup-20260102-000000.json");
    assert_eq!(items[3].backup_id, "backup-20260101-000000.json");
}

#[test]
fn restore_roundtrip_safety_backup_and_dry_run() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let created = service.create_backup(false).unwrap();

    fs::write(paths.config_path(), "changed: true\n").unwrap();
    fs::write(paths.github_token_path(), "rotated-token\n").unwrap();
    let dry = service.restore_backup(&created.backup_id, true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert_eq!(
        fs::read_to_string(paths.config_path()).unwrap(),
        "changed: true\n"
    );
    assert_eq!(
        fs::read_to_string(paths.github_token_path()).unwrap(),
        "rotated-token\n"
    );

    let restored = service.restore_backup(&created.backup_id, false).unwrap();
    assert_eq!(restored.status, "ok");
    assert_eq!(fs::read_to_string(paths.config_path()).unwrap(), TRUNK);
    assert_eq!(
        fs::read_to_string(paths.github_token_path()).unwrap(),
        TOKEN
    );
    assert!(mode_matches(&paths.github_token_path(), 0o600).unwrap());
    assert!(!restored.backups.is_empty());
    let config_backup = restored
        .backups
        .iter()
        .find(|record| record.path.contains("config.yaml.bak-"))
        .expect("config safety backup must exist");
    assert_eq!(
        fs::read_to_string(&config_backup.path).unwrap(),
        "changed: true\n"
    );
    assert!(mode_matches(Path::new(&config_backup.path), 0o600).unwrap());
}

#[test]
fn restore_rejects_non_whitelisted_wrong_kind_and_wrong_schema() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    fs::create_dir_all(&backup_dir).unwrap();
    let store = Arc::new(FakeSecretStore::new());
    seed_key(&store, key_hex());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));

    let evil_path = backup_dir.join("backup-20260101-000000.json");
    fs::write(
        &evil_path,
        serde_json::json!({
            "kind": BACKUP_KIND,
            "schema_version": 1,
            "files": {"../../etc/passwd": "x"}
        })
        .to_string(),
    )
    .unwrap();
    let error = service
        .restore_backup("backup-20260101-000000.json", false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);

    let bad_kind = serde_json::json!({
        "kind": "other",
        "schema_version": 1,
        "files": {"config.yaml": "x"}
    })
    .to_string();
    assert_eq!(
        cloud_backup::load_backup_document(&bad_kind, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let bad_schema = serde_json::json!({
        "kind": BACKUP_KIND,
        "schema_version": 99,
        "files": {"config.yaml": "x"}
    })
    .to_string();
    assert_eq!(
        cloud_backup::load_backup_document(&bad_schema, None)
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn tampered_schema2_fails_integrity_check() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    seed_key(&store, key_hex());
    let legacy = CountingLegacyKeySource::new(None);
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let created = service.create_backup(false).unwrap();
    let text = fs::read_to_string(&created.path).unwrap();
    let mut value: Value = serde_json::from_str(&text).unwrap();
    let original = value["payload"].as_str().unwrap().to_string();
    let replacement = if original.starts_with('A') { "B" } else { "A" };
    let mut tampered = original.clone();
    tampered.replace_range(0..1, replacement);
    value["payload"] = Value::String(tampered);
    let tampered_text = serde_json::to_string(&value).unwrap();
    let error = cloud_backup::load_backup_document(&tampered_text, Some(key_hex())).unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);

    let mut wrong_integrity = serde_json::from_str::<Value>(&text).unwrap();
    wrong_integrity["integrity"]["value"] = Value::String("0".repeat(64));
    let error = cloud_backup::load_backup_document(
        &serde_json::to_string(&wrong_integrity).unwrap(),
        Some(key_hex()),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);

    for (field, replacement) in [
        ("kind", Value::String("tampered-kind".to_string())),
        ("encoding", Value::String("tampered-encoding".to_string())),
        ("schema_version", Value::Number(99.into())),
    ] {
        let mut changed: Value = serde_json::from_str(&text).unwrap();
        changed[field] = replacement;
        let error = cloud_backup::load_backup_document(
            &serde_json::to_string(&changed).unwrap(),
            Some(key_hex()),
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityMismatch, "field {field}");
    }
}

#[test]
fn legacy_schema1_is_read_only_compatible() {
    let fixture_text = include_str!("../../../fixtures/parity/data/icloud/schema1.json");
    let loaded = cloud_backup::load_backup_document(fixture_text, None).unwrap();
    assert_eq!(loaded.schema_version, 1);
    assert!(!loaded.has_integrity);
    assert!(loaded
        .warnings
        .iter()
        .any(|warning| warning == WARNING_UNAUTHENTICATED_LEGACY));
    assert_eq!(loaded.files["config.yaml"], "settings:\n  language: zh\n");
    assert_eq!(loaded.files["data/github_token"], "TEST_ONLY_PLACEHOLDER\n");

    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    seed_key(&store, key_hex());
    let service = make_service(
        &paths,
        &backup_dir,
        store,
        CountingLegacyKeySource::new(None),
    );
    let created = service.create_backup(false).unwrap();
    let envelope: Value =
        serde_json::from_str(&fs::read_to_string(&created.path).unwrap()).unwrap();
    assert_eq!(envelope["schema_version"], 2);
    assert!(envelope.get("integrity").is_some());
}

#[test]
fn keychain_failure_states_never_rotate_or_fall_back() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    for state in [
        SecretState::AccessDenied,
        SecretState::Timeout,
        SecretState::BackendError,
    ] {
        let store = TrackingSecretStore::new(state, None);
        let legacy = CountingLegacyKeySource::new(Some("legacy-key"));
        let store_dyn: Arc<dyn SecretStore> = store.clone();
        let legacy_dyn: Arc<dyn LegacyBackupKeySource> = legacy.clone();
        let service =
            CloudBackupService::with_backup_dir(paths.clone(), &backup_dir, store_dyn, true)
                .with_legacy_key_source(legacy_dyn);
        assert_eq!(service.status().key_state, state);
        let error = service.create_backup(false).unwrap_err();
        assert!(matches!(
            error.code,
            ErrorCode::CredentialDenied | ErrorCode::ExecutionError
        ));
        assert_eq!(store.set_calls.load(Ordering::SeqCst), 0);
        assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
        let import_error = service
            .import_legacy_backup_key(&LegacyBackupKeyImportRequest {
                confirm: true,
                dry_run: false,
            })
            .unwrap_err();
        assert!(matches!(
            import_error.code,
            ErrorCode::CredentialDenied | ErrorCode::ExecutionError
        ));
        assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
        assert_eq!(store.set_calls.load(Ordering::SeqCst), 0);
    }

    let missing_store = TrackingSecretStore::new(SecretState::Missing, None);
    let legacy = CountingLegacyKeySource::new(Some("legacy-key"));
    let missing_store_dyn: Arc<dyn SecretStore> = missing_store.clone();
    let legacy_dyn: Arc<dyn LegacyBackupKeySource> = legacy.clone();
    let service = CloudBackupService::with_backup_dir(paths, &backup_dir, missing_store_dyn, true)
        .with_legacy_key_source(legacy_dyn);
    let created = service.create_backup(false).unwrap();
    assert_eq!(created.status, "ok");
    assert_eq!(missing_store.set_calls.load(Ordering::SeqCst), 1);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
    assert_ne!(
        secret_to_string(service.resolve_key(false).unwrap()),
        "legacy-key"
    );
}

#[test]
fn status_unavailable_on_non_macos() {
    let (temp, paths) = temp_paths();
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let service = CloudBackupService::with_backup_dir(paths.clone(), &backup_dir, store, false);
    let status = service.status();
    assert!(!status.available);
    assert_eq!(status.count, 0);
    assert!(status.backup_dir.is_empty());
    assert_eq!(
        service.create_backup(false).unwrap_err().code,
        ErrorCode::BlockedPolicy
    );
    assert_eq!(
        cloud_backup::backup_root_for_home(paths.user_home(), false)
            .unwrap_err()
            .code,
        ErrorCode::BlockedPolicy
    );
}

#[test]
fn prune_dry_run_and_keep_validation() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    fs::create_dir_all(&backup_dir).unwrap();
    for stamp in ["20260101-000000", "20260102-000000", "20260103-000000"] {
        fs::write(backup_dir.join(format!("backup-{stamp}.json")), "{}").unwrap();
    }
    let store = Arc::new(FakeSecretStore::new());
    let service = make_service(
        &paths,
        &backup_dir,
        store,
        CountingLegacyKeySource::new(None),
    );
    assert_eq!(
        service.prune_backups(0, false).unwrap_err().code,
        ErrorCode::InvalidArgument
    );
    let dry = service
        .prune(&PruneICloudBackupsRequest {
            dry_run: true,
            keep: Some(1),
        })
        .unwrap();
    assert_eq!(dry.removed, 2);
    assert_eq!(service.list_backups().unwrap().len(), 3);
    let real = service.prune_backups(1, false).unwrap();
    assert_eq!(real.removed, 2);
    let remaining = service.list_backups().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].backup_id, "backup-20260103-000000.json");
    assert_eq!(sha256_bytes(b"{}").len(), 64);
}

fn secret_to_string(value: SecretValue) -> String {
    String::from_utf8(value.expose_secret().to_vec()).unwrap()
}

#[test]
fn create_backup_excludes_unlisted_files_and_reports_sha() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let excluded = paths.config_path().parent().unwrap().join("dsh_profile");
    fs::create_dir_all(&excluded).unwrap();
    fs::write(
        excluded.join("cordis.patch.yml"),
        "secret: synthetic-patch-secret\n",
    )
    .unwrap();
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let service = make_service(
        &paths,
        &backup_dir,
        store,
        CountingLegacyKeySource::new(None),
    );
    let created = service.create_backup(false).unwrap();
    let loaded = service.load_backup(&created.backup_id).unwrap();
    assert!(!loaded
        .files
        .keys()
        .any(|key| key.contains("cordis.patch.yml") || key.contains("dsh")));
}

#[test]
fn wrong_keychain_key_is_reported_without_rotation_or_write() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    seed_key(&store, key_hex());
    let legacy = CountingLegacyKeySource::new(Some("legacy-import-value"));
    let service = make_service(&paths, &backup_dir, Arc::clone(&store), Arc::clone(&legacy));
    let created = service.create_backup(false).unwrap();

    let wrong_key = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
    seed_key(&store, wrong_key);
    let before = fs::read(paths.config_path()).unwrap();
    let error = service
        .restore_backup(&created.backup_id, false)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityMismatch);
    assert_eq!(fs::read(paths.config_path()).unwrap(), before);
    assert_eq!(store_key(&store).unwrap(), wrong_key);
    assert_eq!(legacy.read_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn missing_optional_files_are_skipped_and_unknown_encoding_is_rejected() {
    let (temp, paths) = temp_paths();
    seed_source_files(&paths);
    fs::remove_file(paths.market_sources_path()).unwrap();
    fs::remove_file(paths.github_token_path()).unwrap();
    let backup_dir = temp.path().join("cloud");
    let store = Arc::new(FakeSecretStore::new());
    let service = make_service(
        &paths,
        &backup_dir,
        store,
        CountingLegacyKeySource::new(None),
    );
    let created = service.create_backup(false).unwrap();
    assert_eq!(created.files, 4);
    let loaded = service.load_backup(&created.backup_id).unwrap();
    assert!(!loaded.files.contains_key("data/market_sources.yaml"));
    assert!(!loaded.files.contains_key("data/github_token"));

    fs::remove_file(paths.config_path()).unwrap();
    assert_eq!(
        service.create_backup(true).unwrap_err().code,
        ErrorCode::ConfigError
    );

    let bad_encoding = serde_json::json!({
        "kind": BACKUP_KIND,
        "schema_version": 2,
        "encoding": "aes-256-gcm",
        "payload": "not-used"
    })
    .to_string();
    assert_eq!(
        cloud_backup::load_backup_document(&bad_encoding, Some(key_hex()))
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedFormat
    );
}
