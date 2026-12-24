use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use futures_core::Stream;
use futures_util::stream;
use sms_contracts::{AppError, ErrorCode};
use tempfile::TempDir;

use crate::hash::{sha256_bytes, sha256_file};
use crate::http::{HttpClient, HttpRequest, HttpResponse, HttpStreamResponse};
use crate::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use crate::process::{
    scripted_process, ProcessHandle, ProcessOutput, ProcessRunner, ProcessSpec,
    ScriptedProcessRecord, ScriptedProcessSpec,
};
use crate::secrets::{SecretKey, SecretState, SecretStore, SecretValue};
use crate::time::FakeClock;
use crate::CancellationToken;

pub const ISOLATED_ENV_KEYS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "TMPDIR",
    "TEMP",
    "TMP",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "SKILL_MCP_STUDIO_HOME",
    "CODEX_HOME",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_NOSYSTEM",
    "SMS_DEV",
];

#[derive(Default)]
struct EnvLockState {
    exclusive: bool,
    readers: usize,
}

static ENV_LOCK: OnceLock<Arc<(Mutex<EnvLockState>, Condvar)>> = OnceLock::new();

fn env_lock() -> Arc<(Mutex<EnvLockState>, Condvar)> {
    ENV_LOCK
        .get_or_init(|| Arc::new((Mutex::new(EnvLockState::default()), Condvar::new())))
        .clone()
}

struct EnvLease {
    lock: Arc<(Mutex<EnvLockState>, Condvar)>,
}

impl EnvLease {
    fn acquire() -> Self {
        let lock = env_lock();
        let (mutex, condvar) = &*lock;
        let mut state = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.exclusive || state.readers > 0 {
            state = condvar
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.exclusive = true;
        drop(state);
        Self { lock }
    }
}

impl Drop for EnvLease {
    fn drop(&mut self) {
        let (mutex, condvar) = &*self.lock;
        let mut state = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.exclusive = false;
        condvar.notify_all();
    }
}

struct TempDirLease {
    lock: Arc<(Mutex<EnvLockState>, Condvar)>,
}

impl TempDirLease {
    fn acquire() -> Self {
        let lock = env_lock();
        let (mutex, condvar) = &*lock;
        let mut state = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.exclusive {
            state = condvar
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        state.readers += 1;
        drop(state);
        Self { lock }
    }
}

impl Drop for TempDirLease {
    fn drop(&mut self) {
        let (mutex, condvar) = &*self.lock;
        let mut state = mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.readers -= 1;
        condvar.notify_all();
    }
}

pub struct ScopedTempDir {
    temp: TempDir,
    _lease: TempDirLease,
}

impl ScopedTempDir {
    pub fn path(&self) -> &Path {
        self.temp.path()
    }
}

impl std::ops::Deref for ScopedTempDir {
    type Target = TempDir;

    fn deref(&self) -> &Self::Target {
        &self.temp
    }
}

pub fn scoped_tempdir() -> std::io::Result<ScopedTempDir> {
    let lease = TempDirLease::acquire();
    let temp = tempfile::tempdir()?;
    Ok(ScopedTempDir {
        temp,
        _lease: lease,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessEnv {
    vars: BTreeMap<String, String>,
}

impl ProcessEnv {
    pub fn capture() -> Self {
        let mut vars = BTreeMap::new();
        for key in ISOLATED_ENV_KEYS {
            if let Ok(value) = std::env::var(key) {
                vars.insert((*key).to_string(), value);
            }
        }
        Self { vars }
    }

    pub fn empty() -> Self {
        Self {
            vars: BTreeMap::new(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }

    pub fn vars(&self) -> &BTreeMap<String, String> {
        &self.vars
    }

    pub fn apply_to_command(&self, command: &mut std::process::Command) {
        command.env_clear();
        command.envs(&self.vars);
    }

    fn restore(&self) {
        for key in ISOLATED_ENV_KEYS {
            match self.vars.get(*key) {
                Some(value) => {
                    std::env::set_var(key, value);
                }
                None => {
                    std::env::remove_var(key);
                }
            }
        }
    }
}

pub struct CanaryGuard {
    root: PathBuf,
    baseline: Mutex<BTreeMap<String, String>>,
}

impl CanaryGuard {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, AppError> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create canary directory: {error}"),
            )
        })?;
        fs::write(root.join("sentinel.txt"), b"skill-mcp-studio-canary\n").map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create canary sentinel: {error}"),
            )
        })?;
        let baseline = fingerprint_tree(&root)?;
        Ok(Self {
            root,
            baseline: Mutex::new(baseline),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn verify_unchanged(&self) -> Result<(), AppError> {
        let current = fingerprint_tree(&self.root)?;
        let baseline = self
            .baseline
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if current != *baseline {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "canary directory changed during isolated test",
            ));
        }
        Ok(())
    }

    /// Deliberately mutate the canary to prove that isolation checks detect writes.
    pub fn simulate_write(&self) -> Result<(), AppError> {
        fs::write(self.root.join("intrusion.txt"), b"simulated write\n").map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot simulate canary write: {error}"),
            )
        })
    }

    pub fn rebaseline(&self) -> Result<(), AppError> {
        let current = fingerprint_tree(&self.root)?;
        *self
            .baseline
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = current;
        Ok(())
    }
}

#[derive(Default)]
pub struct FakeSecretStore {
    values: Mutex<BTreeMap<SecretKey, SecretValue>>,
    failure: Mutex<Option<SecretState>>,
}

impl FakeSecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed(&self, key: SecretKey, value: SecretValue) {
        self.values.lock().unwrap().insert(key, value);
    }

    pub fn fail_with(&self, state: Option<SecretState>) {
        *self.failure.lock().unwrap() = state;
    }

    pub fn contains(&self, key: &SecretKey) -> bool {
        self.values.lock().unwrap().contains_key(key)
    }

    fn failure_error(&self) -> Option<AppError> {
        match *self.failure.lock().unwrap() {
            Some(SecretState::AccessDenied) => Some(AppError::new(
                ErrorCode::CredentialDenied,
                "fake credential access denied",
            )),
            Some(SecretState::Timeout) => Some(AppError::new(
                ErrorCode::ExecutionError,
                "fake credential backend timed out",
            )),
            Some(SecretState::BackendError) => Some(AppError::new(
                ErrorCode::ExecutionError,
                "fake credential backend failed",
            )),
            _ => None,
        }
    }
}

impl SecretStore for FakeSecretStore {
    fn get(&self, key: &SecretKey) -> Result<Option<SecretValue>, AppError> {
        key.validate()?;
        if let Some(error) = self.failure_error() {
            return Err(error);
        }
        if matches!(*self.failure.lock().unwrap(), Some(SecretState::Missing)) {
            return Ok(None);
        }
        Ok(self.values.lock().unwrap().get(key).cloned())
    }

    fn set(&self, key: &SecretKey, value: SecretValue) -> Result<(), AppError> {
        key.validate()?;
        if let Some(error) = self.failure_error() {
            return Err(error);
        }
        self.values.lock().unwrap().insert(key.clone(), value);
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<(), AppError> {
        key.validate()?;
        if let Some(error) = self.failure_error() {
            return Err(error);
        }
        self.values.lock().unwrap().remove(key);
        Ok(())
    }

    fn state(&self, key: &SecretKey) -> SecretState {
        if let Some(state) = *self.failure.lock().unwrap() {
            return state;
        }
        if self.values.lock().unwrap().contains_key(key) {
            SecretState::Present
        } else {
            SecretState::Missing
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecordedHttpRequest {
    pub method: http::Method,
    pub url: url::Url,
    pub max_bytes: usize,
    pub timeout: Duration,
}

#[derive(Default)]
pub struct FakeHttpClient {
    responses: Mutex<VecDeque<Result<HttpResponse, AppError>>>,
    requests: Mutex<Vec<RecordedHttpRequest>>,
}

impl FakeHttpClient {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_response(&self, status: u16, body: impl Into<Vec<u8>>) {
        self.responses.lock().unwrap().push_back(Ok(HttpResponse {
            status,
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::from(body.into()),
        }));
    }

    pub fn push_error(&self, error: AppError) {
        self.responses.lock().unwrap().push_back(Err(error));
    }

    pub fn requests(&self) -> Vec<RecordedHttpRequest> {
        self.requests.lock().unwrap().clone()
    }

    fn record(&self, request: &HttpRequest) {
        self.requests.lock().unwrap().push(RecordedHttpRequest {
            method: request.method.clone(),
            url: request.url.clone(),
            max_bytes: request.max_bytes,
            timeout: request.timeout,
        });
    }

    fn next_response(&self) -> Result<HttpResponse, AppError> {
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| {
                Ok(HttpResponse {
                    status: 200,
                    headers: http::HeaderMap::new(),
                    body: bytes::Bytes::new(),
                })
            })
    }
}

#[async_trait]
impl HttpClient for FakeHttpClient {
    async fn send(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpResponse, AppError> {
        self.record(&request);
        if cancel.is_cancelled() {
            return Err(AppError::new(
                ErrorCode::NetworkError,
                "fake request cancelled",
            ));
        }
        self.next_response()
    }

    async fn send_stream(
        &self,
        request: HttpRequest,
        cancel: CancellationToken,
    ) -> Result<HttpStreamResponse, AppError> {
        self.record(&request);
        if cancel.is_cancelled() {
            return Err(AppError::new(
                ErrorCode::NetworkError,
                "fake request cancelled",
            ));
        }
        let response = self.next_response()?;
        let body = stream::iter(vec![Ok(response.body)]);
        let body: Pin<Box<dyn Stream<Item = Result<bytes::Bytes, AppError>> + Send>> =
            Box::pin(body);
        Ok(HttpStreamResponse {
            status: response.status,
            headers: response.headers,
            body,
        })
    }
}

#[derive(Default)]
pub struct FakeProcessRunner {
    scripts: Mutex<VecDeque<ScriptedProcessSpec>>,
    records: Mutex<Vec<Arc<Mutex<ScriptedProcessRecord>>>>,
}

impl FakeProcessRunner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_script(&self, spec: ScriptedProcessSpec) {
        self.scripts.lock().unwrap().push_back(spec);
    }

    pub fn records(&self) -> Vec<ScriptedProcessRecord> {
        self.records
            .lock()
            .unwrap()
            .iter()
            .map(|record| {
                record
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            })
            .collect()
    }
}

#[async_trait]
impl ProcessRunner for FakeProcessRunner {
    async fn run(
        &self,
        spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessOutput, AppError> {
        let mut handle = self.spawn(spec, cancel).await?;
        let deadline = handle.deadline();
        handle.wait(deadline).await
    }

    async fn spawn(
        &self,
        _spec: ProcessSpec,
        cancel: CancellationToken,
    ) -> Result<ProcessHandle, AppError> {
        let script = self.scripts.lock().unwrap().pop_front().unwrap_or_default();
        let (handle, record) = scripted_process(script, cancel);
        self.records.lock().unwrap().push(record);
        Ok(handle)
    }
}

pub struct TestEnvironment {
    pub paths: AppPaths,
    pub env: ProcessEnv,
    pub clock: Arc<FakeClock>,
    pub secrets: Arc<FakeSecretStore>,
    pub http: Arc<FakeHttpClient>,
    pub process: Arc<FakeProcessRunner>,
    pub canary: CanaryGuard,
    home: PathBuf,
    tmp: PathBuf,
    root: TempDir,
    _lease: EnvLease,
}

impl TestEnvironment {
    pub fn new() -> Result<Self, AppError> {
        let lease = EnvLease::acquire();
        let root = tempfile::Builder::new()
            .prefix("sms-test-env-")
            .tempdir()
            .map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create test root: {error}"),
                )
            })?;
        let home = root.path().join("home");
        let tmp = root.path().join("tmp");
        let repo = root.path().join("repo");
        let resources = repo.join("resources");
        let local_app_data = root.path().join("local-app-data");
        let unified = home.join(".agents").join("skills");
        let canary_root = root.path().join("canary");
        for dir in [&home, &tmp, &repo, &resources, &local_app_data, &unified] {
            fs::create_dir_all(dir).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create test directory: {error}"),
                )
            })?;
        }
        let canary = CanaryGuard::new(&canary_root)?;
        let original = ProcessEnv::capture();

        let root_path = root.path();
        set_env("HOME", &home);
        set_env("USERPROFILE", &home);
        set_env("TMPDIR", &tmp);
        set_env("TEMP", &tmp);
        set_env("TMP", &tmp);
        set_env("APPDATA", &root_path.join("app-data"));
        set_env("LOCALAPPDATA", &local_app_data);
        set_env("XDG_CONFIG_HOME", &root_path.join("xdg-config"));
        set_env("XDG_DATA_HOME", &root_path.join("xdg-data"));
        set_env("XDG_CACHE_HOME", &root_path.join("xdg-cache"));
        set_env("SKILL_MCP_STUDIO_HOME", &home);
        set_env("CODEX_HOME", &root_path.join("codex"));
        set_env("GIT_CONFIG_GLOBAL", &root_path.join("gitconfig"));
        set_env("GIT_CONFIG_NOSYSTEM", Path::new("1"));
        set_env("SMS_DEV", Path::new("0"));

        let paths = AppPaths::detect(
            AppMode::Source,
            AppPathInputs {
                platform: PathPlatform::current(),
                repo_root: Some(repo),
                resource_dir: Some(resources),
                local_app_data: Some(local_app_data),
                skill_home_root: Some(home.clone()),
            },
            home.clone(),
        );
        let clock = Arc::new(FakeClock::new(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        ));
        Ok(Self {
            paths,
            env: original,
            clock,
            secrets: Arc::new(FakeSecretStore::new()),
            http: Arc::new(FakeHttpClient::new()),
            process: Arc::new(FakeProcessRunner::new()),
            canary,
            home,
            tmp,
            root,
            _lease: lease,
        })
    }

    pub fn root_path(&self) -> &Path {
        self.root.path()
    }

    pub fn home_dir(&self) -> &Path {
        &self.home
    }

    pub fn tmp_dir(&self) -> &Path {
        &self.tmp
    }

    pub fn unified_dir(&self) -> PathBuf {
        self.home.join(".agents").join("skills")
    }

    pub fn assert_isolated(&self) -> Result<(), AppError> {
        if std::env::var_os("HOME").as_deref() != Some(self.home.as_os_str()) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "HOME is not isolated to the test root",
            ));
        }
        if std::env::var_os("TMPDIR").as_deref() != Some(self.tmp.as_os_str())
            && std::env::var_os("TMP").as_deref() != Some(self.tmp.as_os_str())
            && std::env::var_os("TEMP").as_deref() != Some(self.tmp.as_os_str())
        {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "temporary directory is not isolated to the test root",
            ));
        }
        if !std::env::temp_dir().starts_with(self.root.path()) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "std::env::temp_dir escaped the test root",
            ));
        }
        let probe = tempfile::tempdir().map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create isolated tempdir: {error}"),
            )
        })?;
        if !probe.path().starts_with(&self.tmp) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "tempfile::tempdir escaped the test root",
            ));
        }
        if !self.paths.home_root().starts_with(self.root.path()) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "AppPaths home root escaped the test root",
            ));
        }
        Ok(())
    }

    pub fn assert_unchanged(&self) -> Result<(), AppError> {
        self.canary.verify_unchanged()
    }
}

impl Drop for TestEnvironment {
    fn drop(&mut self) {
        self.env.restore();
    }
}

fn set_env(key: &str, value: &Path) {
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var(key, value);
    }
}

fn fingerprint_tree(root: &Path) -> Result<BTreeMap<String, String>, AppError> {
    let mut entries = Vec::new();
    collect_fingerprint(root, root, &mut entries)?;
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(entries.into_iter().collect())
}

fn collect_fingerprint(
    root: &Path,
    current: &Path,
    entries: &mut Vec<(String, String)>,
) -> Result<(), AppError> {
    let mut children: Vec<PathBuf> = fs::read_dir(current)
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read canary tree: {error}"),
            )
        })?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot enumerate canary tree: {error}"),
            )
        })?;
    children.sort();
    for path in children {
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = fs::symlink_metadata(&path).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect canary entry: {error}"),
            )
        })?;
        if metadata.is_dir() {
            entries.push((format!("dir:{relative}"), sha256_bytes(b"dir")));
            collect_fingerprint(root, &path, entries)?;
        } else if metadata.is_file() {
            entries.push((format!("file:{relative}"), sha256_file(&path)?));
        } else {
            entries.push((format!("other:{relative}"), sha256_bytes(b"other")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_environment_isolates_home_tmp_and_app_paths() {
        let env = TestEnvironment::new().expect("test environment");
        env.assert_isolated().expect("isolated environment");
        assert_eq!(env.paths.home_root(), env.home_dir());
        assert!(env.paths.resource_dir().starts_with(env.root_path()));
        assert!(env.unified_dir().starts_with(env.home_dir()));
        assert!(std::env::temp_dir().starts_with(env.tmp_dir()));
        env.assert_unchanged().expect("canary unchanged");
    }

    #[test]
    fn canary_guard_detects_deliberate_write() {
        let env = TestEnvironment::new().expect("test environment");
        env.canary.simulate_write().expect("simulate write");
        let error = env
            .assert_unchanged()
            .expect_err("canary mutation must be detected");
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
        env.canary.rebaseline().expect("rebaseline");
        env.assert_unchanged().expect("canary reset");
    }

    #[test]
    fn process_env_capture_excludes_secret_tokens() {
        let env = ProcessEnv::capture();
        for key in env.vars().keys() {
            assert!(
                ISOLATED_ENV_KEYS.contains(&key.as_str()),
                "unexpected inherited environment key {key}"
            );
        }
        for secret_key in ["GITHUB_TOKEN", "OPENAI_API_KEY", "SMS_BACKUP_KEY"] {
            assert!(
                env.get(secret_key).is_none(),
                "{secret_key} must never be inherited by capture()"
            );
        }
    }
}
