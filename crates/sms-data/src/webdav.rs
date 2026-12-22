//! HTTPS-only WebDAV synchronization for personal configuration files.
//!
//! Only four non-credential configuration files can be synchronized. The
//! credential lives in the AppPaths-resolved `webdav_credential` file through
//! `SecretFileStore` and never enters a request body, backup, cloud backup or
//! export.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::{header, HeaderMap, HeaderValue, Method};
use sms_contracts::{
    AppError, BackupRecord, CredentialMetadata, ErrorCode, OperationReceipt,
    OperationTargetReceipt, ReceiptStatus, SecretState, Sensitivity, SetWebdavCredentialRequest,
    SetWebdavUrlRequest, SyncDirection, SyncWebdavRequest, VerificationState, WebdavStatus,
};
use sms_foundation::http::{HttpClient, HttpRequest, HttpResponse};
use sms_foundation::paths::{is_link_like, AppPaths};
use sms_foundation::permissions::{mode_matches, remove_file_if_exists, sync_parent_dir};
use sms_foundation::ssrf::RedirectPolicy;
use sms_foundation::{
    sha256_bytes, AlwaysVerify, AtomicFileStore, AtomicWriteOptions, CancellationToken, Clock,
    FaultPlan, FileMode, FileTransaction, SecretFileStore, SecretKey, SecretStore, SecretValue,
    SystemClock, TransactionWrite,
};
use url::Url;
use uuid::Uuid;

use crate::prepare_sensitive_transaction;

pub const SYNC_FILES: [&str; 4] = [
    "local_overrides.yaml",
    "market_sources.yaml",
    "discovered_tools.yaml",
    "skill_versions.json",
];
pub const WEBDAV_CONFIG_NAME: &str = "webdav_config.yaml";
pub const WEBDAV_CREDENTIAL_NAME: &str = "webdav_credential";
pub const MAX_REMOTE_FILE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 5;
const MAX_PROPFIND_BYTES: usize = 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MODE: u32 = 0o644;
const OWNER_ONLY_MODE: u32 = 0o600;
const USER_AGENT: &str = "skill-mcp-studio-webdav/1.0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDavConfig {
    pub enabled: bool,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub url: Option<String>,
}

impl Default for WebDavConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            last_synced_at: None,
            url: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebDavRemoteStatus {
    pub http_status: u16,
}

pub struct WebDavService {
    paths: AppPaths,
    client: Arc<dyn HttpClient>,
    clock: Arc<dyn Clock>,
    max_bytes: usize,
    faults: FaultPlan,
}

struct Session {
    config: WebDavConfig,
    base_url: Url,
    auth_header: HeaderValue,
    config_path: PathBuf,
}

impl WebDavService {
    pub fn new(paths: AppPaths, client: Arc<dyn HttpClient>) -> Self {
        Self {
            paths,
            client,
            clock: Arc::new(SystemClock),
            max_bytes: MAX_REMOTE_FILE_BYTES,
            faults: FaultPlan::default(),
        }
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes.max(1);
        self
    }

    /// Inject transaction faults for rollback tests.
    #[doc(hidden)]
    pub fn with_faults(mut self, faults: FaultPlan) -> Self {
        self.faults = faults;
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn status(&self) -> Result<WebdavStatus, AppError> {
        status(&self.paths)
    }

    pub fn set_url(&self, request: &SetWebdavUrlRequest) -> Result<WebdavStatus, AppError> {
        set_url(&self.paths, request)
    }

    pub fn set_credential(
        &self,
        request: &SetWebdavCredentialRequest,
    ) -> Result<WebdavStatus, AppError> {
        set_credential(&self.paths, request)
    }

    pub async fn check_remote(&self) -> Result<WebDavRemoteStatus, AppError> {
        let session = self.load_session()?;
        self.probe_remote(&session).await
    }

    pub async fn sync(&self, request: &SyncWebdavRequest) -> Result<OperationReceipt, AppError> {
        match request.direction {
            SyncDirection::Push => self.push(request.dry_run).await,
            SyncDirection::Pull => self.pull(request.dry_run).await,
        }
    }

    pub async fn push(&self, dry_run: bool) -> Result<OperationReceipt, AppError> {
        let session = self.load_session()?;
        let now = self.clock.now();
        let mut plans: Vec<PushPlan> = Vec::new();
        let mut items: Vec<OperationTargetReceipt> = Vec::new();
        let mut skipped_items: Vec<OperationTargetReceipt> = Vec::new();

        for name in SYNC_FILES {
            let local_path = sync_file_path(&self.paths, name);
            let metadata = match fs::symlink_metadata(&local_path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    skipped_items.push(unchanged_item(name));
                    continue;
                }
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot inspect local WebDAV file: {error}"),
                    ));
                }
            };
            if is_link_like(&metadata) || !metadata.is_file() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("WebDAV source must be a regular file: {name}"),
                ));
            }
            if metadata.len() > self.max_bytes as u64 {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("local WebDAV file exceeds size limit: {name}"),
                ));
            }
            let local_bytes = fs::read(&local_path).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot read local WebDAV file {name}: {error}"),
                )
            })?;
            validate_webdav_content(name, &local_bytes, None)?;
            let url = sync_file_url(&session.base_url, name)?;
            let remote_old = self
                .get_remote_file(&session, &url, name)
                .await?
                .map(|(bytes, _)| bytes);
            plans.push(PushPlan {
                name,
                local_path,
                local_bytes,
                url,
                remote_old,
                backup: None,
            });
        }

        if dry_run {
            for plan in &plans {
                items.push(OperationTargetReceipt {
                    backup: None,
                    changed: false,
                    error: None,
                    recovery: None,
                    status: ReceiptStatus::Planned,
                    target: plan.name.to_string(),
                    verification: VerificationState::Planned,
                });
            }
            items.extend(skipped_items);
            return Ok(build_sync_receipt(
                "push",
                ReceiptStatus::Planned,
                VerificationState::Planned,
                items,
                Vec::new(),
                now,
            ));
        }

        if plans.is_empty() {
            return Ok(build_sync_receipt(
                "push",
                ReceiptStatus::Unchanged,
                VerificationState::Skipped,
                skipped_items,
                Vec::new(),
                now,
            ));
        }

        // Save every existing remote value locally before the first PUT.
        let stamp = now.format("%Y%m%d-%H%M%S-%f").to_string();
        let mut created_backups = Vec::new();
        for plan in &mut plans {
            if let Some(remote_old) = &plan.remote_old {
                let backup_path = allocate_branch_path(
                    plan.local_path.parent().unwrap_or_else(|| Path::new(".")),
                    &format!("{}.remote-{stamp}", plan.name),
                );
                match write_owner_only_backup(&backup_path, remote_old) {
                    Ok(record) => {
                        created_backups.push(backup_path);
                        plan.backup = Some(record);
                    }
                    Err(error) => {
                        let mut cleanup_errors = Vec::new();
                        for path in created_backups.iter().rev() {
                            if let Err(remove_error) = remove_file_if_exists(path) {
                                cleanup_errors.push(remove_error.message);
                            }
                        }
                        return Err(if cleanup_errors.is_empty() {
                            error
                        } else {
                            error.with_detail(format!(
                                "local remote-backup cleanup failed: {}",
                                cleanup_errors.join("; ")
                            ))
                        });
                    }
                }
            }
        }

        let mut uploaded: Vec<UploadedEntry> = Vec::new();
        for plan in &plans {
            match self
                .put_remote_file(&session, &plan.url, &plan.local_bytes, plan.name)
                .await
            {
                Ok(()) => {
                    uploaded.push(UploadedEntry {
                        name: plan.name,
                        url: plan.url.clone(),
                        old_remote: plan.remote_old.clone(),
                    });
                }
                Err(error) => {
                    let attempted = UploadedEntry {
                        name: plan.name,
                        url: plan.url.clone(),
                        old_remote: plan.remote_old.clone(),
                    };
                    let mut rollback_entries: Vec<&UploadedEntry> = uploaded.iter().collect();
                    rollback_entries.push(&attempted);
                    let rollback_error = self.rollback_remote(&session, &rollback_entries).await;
                    return Err(attach_rollback_error(error, rollback_error));
                }
            }
        }

        let updated_config = WebDavConfig {
            last_synced_at: Some(now),
            ..session.config.clone()
        };
        if let Err(error) = write_config_file(&session.config_path, &updated_config) {
            let refs: Vec<&UploadedEntry> = uploaded.iter().collect();
            let rollback_error = self.rollback_remote(&session, &refs).await;
            return Err(attach_rollback_error(error, rollback_error));
        }

        for plan in &plans {
            let backup = plan.backup.clone();
            items.push(OperationTargetReceipt {
                backup,
                changed: true,
                error: None,
                recovery: None,
                status: ReceiptStatus::Succeeded,
                target: plan.name.to_string(),
                verification: VerificationState::Verified,
            });
        }
        items.extend(skipped_items);
        Ok(build_sync_receipt(
            "push",
            ReceiptStatus::Succeeded,
            VerificationState::Verified,
            items,
            plans
                .iter()
                .filter_map(|plan| plan.backup.clone())
                .collect(),
            now,
        ))
    }

    pub async fn pull(&self, dry_run: bool) -> Result<OperationReceipt, AppError> {
        let session = self.load_session()?;
        let now = self.clock.now();
        let mut downloaded: Vec<PullPlan> = Vec::new();
        let mut items: Vec<OperationTargetReceipt> = Vec::new();

        for name in SYNC_FILES {
            let local_path = sync_file_path(&self.paths, name);
            let url = sync_file_url(&session.base_url, name)?;
            let Some((remote_bytes, _)) = self.get_remote_file(&session, &url, name).await? else {
                items.push(unchanged_item(name));
                continue;
            };

            match fs::symlink_metadata(&local_path) {
                Ok(metadata) => {
                    if is_link_like(&metadata) || !metadata.is_file() {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            format!("WebDAV destination must be a regular file: {name}"),
                        ));
                    }
                    let local = fs::read(&local_path).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot read local WebDAV file {name}: {error}"),
                        )
                    })?;
                    if local == remote_bytes {
                        items.push(unchanged_item(name));
                        continue;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot inspect local WebDAV file {name}: {error}"),
                    ));
                }
            }

            items.push(OperationTargetReceipt {
                backup: None,
                changed: false,
                error: None,
                recovery: None,
                status: ReceiptStatus::Planned,
                target: name.to_string(),
                verification: VerificationState::Planned,
            });
            downloaded.push(PullPlan {
                name,
                local_path,
                bytes: remote_bytes,
            });
        }

        if dry_run {
            return Ok(build_sync_receipt(
                "pull",
                ReceiptStatus::Planned,
                VerificationState::Planned,
                items,
                Vec::new(),
                now,
            ));
        }
        if downloaded.is_empty() {
            for item in &mut items {
                if item.status == ReceiptStatus::Planned {
                    item.status = ReceiptStatus::Unchanged;
                    item.verification = VerificationState::Skipped;
                }
            }
            return Ok(build_sync_receipt(
                "pull",
                ReceiptStatus::Unchanged,
                VerificationState::Skipped,
                items,
                Vec::new(),
                now,
            ));
        }

        let updated_config = WebDavConfig {
            last_synced_at: Some(now),
            ..session.config.clone()
        };
        let config_bytes = serialize_config(&updated_config)?;
        let mut writes: Vec<TransactionWrite> = downloaded
            .iter()
            .map(|plan| TransactionWrite {
                target: plan.local_path.clone(),
                bytes: plan.bytes.clone(),
                mode: FileMode::Preserve,
            })
            .collect();
        writes.push(TransactionWrite {
            target: session.config_path.clone(),
            bytes: config_bytes,
            mode: FileMode::Preserve,
        });
        let mut pre_states = Vec::with_capacity(writes.len());
        for write in &writes {
            match fs::symlink_metadata(&write.target) {
                Ok(metadata) => {
                    if is_link_like(&metadata) || !metadata.is_file() {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            "WebDAV pull target must be a regular file",
                        ));
                    }
                    pre_states.push((
                        write.target.clone(),
                        true,
                        Some(sms_foundation::permissions::file_mode_bits(
                            &metadata,
                            DEFAULT_MODE,
                        )),
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    pre_states.push((write.target.clone(), false, None));
                }
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot inspect WebDAV pull target: {error}"),
                    ));
                }
            }
        }
        let transaction = FileTransaction::with_faults(
            self.paths.transaction_log_dir(),
            Arc::new(AlwaysVerify),
            self.faults.clone(),
        );
        let prepared = prepare_sensitive_transaction(&transaction, &writes)?;
        let mut receipts = prepared.commit(&transaction)?;

        let verify_result = (|| -> Result<Vec<BackupRecord>, AppError> {
            if receipts.len() != writes.len() {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "WebDAV pull transaction returned incomplete receipts",
                ));
            }
            for ((write, receipt), (_, existed, mode)) in writes
                .iter()
                .zip(receipts.iter_mut())
                .zip(pre_states.iter())
            {
                let actual = fs::read(&write.target).map_err(|error| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        format!("cannot verify WebDAV target: {error}"),
                    )
                })?;
                if actual != write.bytes || sha256_bytes(&actual) != receipt.sha256 {
                    return Err(AppError::new(
                        ErrorCode::IntegrityMismatch,
                        "pulled WebDAV file does not match expected bytes",
                    ));
                }
                let expected_mode = if *existed {
                    mode.unwrap_or(DEFAULT_MODE)
                } else {
                    DEFAULT_MODE
                };
                if !mode_matches(&write.target, expected_mode)? {
                    return Err(AppError::new(
                        ErrorCode::IntegrityMismatch,
                        "pulled WebDAV file permissions do not match expected mode",
                    ));
                }
                if let Some(record) = &mut receipt.backup {
                    verify_and_mark_backup(record)?;
                }
            }

            let mut backup_records = Vec::new();
            for plan in &downloaded {
                let receipt = receipts
                    .iter()
                    .find(|receipt| receipt.path == plan.local_path)
                    .ok_or_else(|| {
                        AppError::new(
                            ErrorCode::IntegrityMismatch,
                            "WebDAV pull transaction omitted a downloaded file",
                        )
                    })?;
                if let Some(record) = &receipt.backup {
                    backup_records.push(record.clone());
                }
                if let Some(item) = items
                    .iter_mut()
                    .find(|item| item.target == plan.name && item.status == ReceiptStatus::Planned)
                {
                    item.status = ReceiptStatus::Succeeded;
                    item.verification = VerificationState::Verified;
                    item.changed = true;
                    item.backup = receipt.backup.clone();
                }
            }
            Ok(backup_records)
        })();

        let backup_records = match verify_result {
            Ok(records) => records,
            Err(error) => {
                let rollback = rollback_pull_writes(&pre_states, &receipts);
                return Err(match rollback {
                    Ok(()) => error,
                    Err(rollback_error) => {
                        error.with_detail(format!("post-commit rollback failed: {rollback_error}"))
                    }
                });
            }
        };

        Ok(build_sync_receipt(
            "pull",
            ReceiptStatus::Succeeded,
            VerificationState::Verified,
            items,
            backup_records,
            now,
        ))
    }

    fn load_session(&self) -> Result<Session, AppError> {
        let config_path = self.paths.webdav_config_path();
        let config = read_config(&self.paths)?;
        if !config.enabled {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "WebDAV synchronization is disabled",
            ));
        }
        let raw_url = config
            .url
            .as_deref()
            .ok_or_else(|| AppError::new(ErrorCode::ConfigError, "WebDAV URL is not configured"))?;
        let normalized = normalize_webdav_url(raw_url)?;
        let base_url = Url::parse(&normalized).map_err(|_| {
            AppError::new(ErrorCode::ConfigError, "normalized WebDAV URL is invalid")
        })?;
        let credential = read_credential(&self.paths)?.ok_or_else(|| {
            AppError::new(
                ErrorCode::CredentialDenied,
                "WebDAV credential is not configured",
            )
        })?;
        let auth_header = basic_auth_header(&credential)?;
        Ok(Session {
            config,
            base_url,
            auth_header,
            config_path,
        })
    }

    async fn probe_remote(&self, session: &Session) -> Result<WebDavRemoteStatus, AppError> {
        let method = Method::from_bytes(b"PROPFIND").map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot construct PROPFIND method",
            )
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        headers.insert("depth", HeaderValue::from_static("0"));
        let response = self
            .send_with_redirects(
                session,
                method,
                session.base_url.clone(),
                headers,
                None,
                MAX_PROPFIND_BYTES,
                CHECK_TIMEOUT,
            )
            .await?;
        match response.status {
            200 | 204 | 207 | 404 | 405 => Ok(WebDavRemoteStatus {
                http_status: response.status,
            }),
            401 | 403 => Err(AppError::new(
                ErrorCode::CredentialDenied,
                format!("WebDAV authentication failed (HTTP {})", response.status),
            )),
            status => Err(AppError::new(
                ErrorCode::NetworkError,
                format!("WebDAV remote check failed (HTTP {status})"),
            )),
        }
    }

    async fn get_remote_file(
        &self,
        session: &Session,
        url: &Url,
        name: &str,
    ) -> Result<Option<(Vec<u8>, Option<String>)>, AppError> {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        let response = self
            .send_with_redirects(
                session,
                Method::GET,
                url.clone(),
                headers,
                None,
                self.max_bytes,
                REQUEST_TIMEOUT,
            )
            .await?;
        match response.status {
            404 => Ok(None),
            401 | 403 => Err(AppError::new(
                ErrorCode::CredentialDenied,
                format!("WebDAV authentication failed (HTTP {})", response.status),
            )),
            200 => {
                enforce_response_limit(&response, self.max_bytes)?;
                let content_type = response
                    .headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string);
                let bytes = response.body.to_vec();
                validate_webdav_content(name, &bytes, content_type.as_deref())?;
                Ok(Some((bytes, content_type)))
            }
            status => Err(AppError::new(
                ErrorCode::NetworkError,
                format!("WebDAV download failed (HTTP {status})"),
            )),
        }
    }

    async fn put_remote_file(
        &self,
        session: &Session,
        url: &Url,
        bytes: &[u8],
        name: &str,
    ) -> Result<(), AppError> {
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(if name.ends_with(".json") {
                "application/json"
            } else {
                "application/yaml"
            }),
        );
        let response = self
            .send_with_redirects(
                session,
                Method::PUT,
                url.clone(),
                headers,
                Some(Bytes::copy_from_slice(bytes)),
                MAX_PROPFIND_BYTES,
                REQUEST_TIMEOUT,
            )
            .await?;
        match response.status {
            200 | 201 | 204 => Ok(()),
            401 | 403 => Err(AppError::new(
                ErrorCode::CredentialDenied,
                format!("WebDAV authentication failed (HTTP {})", response.status),
            )),
            status => Err(AppError::new(
                ErrorCode::NetworkError,
                format!("WebDAV upload failed for {name} (HTTP {status})"),
            )),
        }
    }

    async fn delete_remote_file(&self, session: &Session, url: &Url) -> Result<(), AppError> {
        let method = Method::from_bytes(b"DELETE").map_err(|_| {
            AppError::new(ErrorCode::ExecutionError, "cannot construct DELETE method")
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(header::USER_AGENT, HeaderValue::from_static(USER_AGENT));
        let response = self
            .send_with_redirects(
                session,
                method,
                url.clone(),
                headers,
                None,
                MAX_PROPFIND_BYTES,
                REQUEST_TIMEOUT,
            )
            .await?;
        match response.status {
            200 | 202 | 204 | 404 => Ok(()),
            401 | 403 => Err(AppError::new(
                ErrorCode::CredentialDenied,
                format!("WebDAV authentication failed (HTTP {})", response.status),
            )),
            status => Err(AppError::new(
                ErrorCode::NetworkError,
                format!("WebDAV rollback delete failed (HTTP {status})"),
            )),
        }
    }

    async fn rollback_remote(&self, session: &Session, uploaded: &[&UploadedEntry]) -> Vec<String> {
        let mut errors = Vec::new();
        for entry in uploaded.iter().rev() {
            let result = if let Some(old) = &entry.old_remote {
                self.put_remote_file(session, &entry.url, old, entry.name)
                    .await
            } else {
                self.delete_remote_file(session, &entry.url).await
            };
            if let Err(error) = result {
                errors.push(format!("{}: {}", entry.name, error.message));
            }
        }
        errors
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_with_redirects(
        &self,
        session: &Session,
        mut method: Method,
        mut url: Url,
        mut headers: HeaderMap,
        mut body: Option<Bytes>,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<HttpResponse, AppError> {
        let base_origin = origin_key(&session.base_url);
        let mut visited = BTreeSet::new();
        let mut hops = 0usize;
        let deadline = Instant::now() + timeout;

        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO);
            if remaining.is_zero() {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "WebDAV request timed out",
                ));
            }
            ensure_https_url(&url)?;
            if !visited.insert(url.as_str().to_string()) {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "WebDAV redirect loop detected",
                ));
            }
            let mut request = HttpRequest::new(method.clone(), url.clone());
            request.headers = headers.clone();
            if origin_key(&url) == base_origin {
                request
                    .headers
                    .insert(header::AUTHORIZATION, session.auth_header.clone());
            }
            request.body = body.clone();
            request.timeout = remaining;
            request.max_bytes = max_bytes;
            request.redirect = RedirectPolicy::Disabled;
            let response = self.client.send(request, CancellationToken::new()).await?;
            if response.body.len() > max_bytes {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "WebDAV response body exceeds size limit",
                ));
            }
            if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            if hops >= MAX_REDIRECTS {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "WebDAV redirect limit exceeded",
                ));
            }
            let location = response
                .headers
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::NetworkError,
                        "WebDAV redirect is missing a valid Location header",
                    )
                })?;
            let next_url = url.join(location).map_err(|_| {
                AppError::new(
                    ErrorCode::NetworkError,
                    "WebDAV redirect Location is invalid",
                )
            })?;
            if next_url.scheme() != "https" {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "refusing non-HTTPS WebDAV redirect",
                ));
            }
            if !next_url.username().is_empty() || next_url.password().is_some() {
                return Err(AppError::new(
                    ErrorCode::NetworkError,
                    "refusing WebDAV redirect with URL credentials",
                ));
            }
            if response.status == 303 {
                if method == Method::PUT {
                    return Err(AppError::new(
                        ErrorCode::NetworkError,
                        "WebDAV redirect cannot preserve PUT semantics",
                    ));
                }
                method = Method::GET;
                body = None;
                headers.remove(header::CONTENT_TYPE);
                headers.remove(header::CONTENT_LENGTH);
            } else if matches!(response.status, 301 | 302) && method == Method::POST {
                method = Method::GET;
                body = None;
                headers.remove(header::CONTENT_TYPE);
                headers.remove(header::CONTENT_LENGTH);
            }
            hops += 1;
            url = next_url;
        }
    }
}

struct PushPlan {
    name: &'static str,
    local_path: PathBuf,
    local_bytes: Vec<u8>,
    url: Url,
    remote_old: Option<Vec<u8>>,
    backup: Option<BackupRecord>,
}

struct PullPlan {
    name: &'static str,
    local_path: PathBuf,
    bytes: Vec<u8>,
}

struct UploadedEntry {
    name: &'static str,
    url: Url,
    old_remote: Option<Vec<u8>>,
}

pub fn config_path(paths: &AppPaths) -> PathBuf {
    paths.webdav_config_path()
}

pub fn credential_path(paths: &AppPaths) -> PathBuf {
    paths.webdav_credential_path()
}

pub fn read_config(paths: &AppPaths) -> Result<WebDavConfig, AppError> {
    let path = config_path(paths);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(WebDavConfig::default());
        }
        Err(error) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot inspect WebDAV configuration: {error}"),
            ));
        }
    };
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "WebDAV configuration must be a regular file",
        ));
    }
    let text = fs::read_to_string(&path).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("cannot read WebDAV configuration: {error}"),
        )
    })?;
    let docs = yaml_rust2::YamlLoader::load_from_str(&text).map_err(|error| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("WebDAV configuration is not valid YAML: {error}"),
        )
    })?;
    if docs.is_empty() {
        return Ok(WebDavConfig::default());
    }
    if docs.len() != 1 {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "WebDAV configuration must contain exactly one YAML document",
        ));
    }
    let yaml_rust2::Yaml::Hash(map) = &docs[0] else {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "WebDAV configuration root must be a mapping",
        ));
    };
    let url = match map.get(&yaml_rust2::Yaml::String("url".to_string())) {
        None | Some(yaml_rust2::Yaml::Null) => None,
        Some(yaml_rust2::Yaml::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV configuration url must be a string",
            ));
        }
    };
    let enabled = match map.get(&yaml_rust2::Yaml::String("enabled".to_string())) {
        None => true,
        Some(yaml_rust2::Yaml::Boolean(value)) => *value,
        Some(_) => {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV configuration enabled must be a boolean",
            ));
        }
    };
    let last_synced_at = match map.get(&yaml_rust2::Yaml::String("last_synced_at".to_string())) {
        None | Some(yaml_rust2::Yaml::Null) => None,
        Some(yaml_rust2::Yaml::String(value)) => Some(
            DateTime::parse_from_rfc3339(value)
                .map_err(|_| {
                    AppError::new(
                        ErrorCode::ConfigError,
                        "WebDAV last_synced_at is not a valid timestamp",
                    )
                })?
                .with_timezone(&Utc),
        ),
        Some(_) => {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV last_synced_at must be a string",
            ));
        }
    };
    Ok(WebDavConfig {
        enabled,
        last_synced_at,
        url,
    })
}

pub fn set_url(paths: &AppPaths, request: &SetWebdavUrlRequest) -> Result<WebdavStatus, AppError> {
    let trimmed = request.url.trim();
    if trimmed.is_empty() {
        if !request.dry_run {
            let path = config_path(paths);
            match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    if is_link_like(&metadata) || !metadata.is_file() {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            "WebDAV configuration must be a regular file",
                        ));
                    }
                    if remove_file_if_exists(&path)? {
                        if let Some(parent) = path.parent() {
                            sync_parent_dir(parent)?;
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(AppError::new(
                        ErrorCode::ExecutionError,
                        format!("cannot inspect WebDAV configuration: {error}"),
                    ));
                }
            }
        }
        return status(paths);
    }
    let normalized = normalize_webdav_url(trimmed)?;
    if request.dry_run {
        return status(paths);
    }
    let path = config_path(paths);
    let config = WebDavConfig {
        enabled: true,
        last_synced_at: None,
        url: Some(normalized),
    };
    write_config_file(&path, &config)?;
    status(paths)
}

pub fn read_credential(paths: &AppPaths) -> Result<Option<SecretValue>, AppError> {
    let store = SecretFileStore::new(credential_path(paths));
    store.get(&webdav_secret_key())
}

pub fn set_credential(
    paths: &AppPaths,
    request: &SetWebdavCredentialRequest,
) -> Result<WebdavStatus, AppError> {
    let raw = request.credential.trim();
    let store = SecretFileStore::new(credential_path(paths));
    if raw.is_empty() {
        if !request.dry_run {
            store.delete(&webdav_secret_key())?;
        }
        return status(paths);
    }
    validate_credential_text(raw)?;
    if request.dry_run {
        return status(paths);
    }
    ensure_parent_dir(&credential_path(paths))?;
    store.set(
        &webdav_secret_key(),
        SecretValue::new(format!("{raw}\n").into_bytes()),
    )?;
    status(paths)
}

pub fn status(paths: &AppPaths) -> Result<WebdavStatus, AppError> {
    let config = read_config(paths)?;
    let credential = credential_metadata(paths);
    let parsed_url = config
        .url
        .as_deref()
        .and_then(|raw| normalize_webdav_url(raw).ok())
        .and_then(|raw| Url::parse(&raw).ok());
    let url_host = parsed_url
        .as_ref()
        .and_then(|url| url.host_str())
        .map(str::to_string);
    let configured = config.enabled
        && parsed_url.is_some()
        && credential.resolution_state == "present"
        && credential.configured;
    let pending_files = SYNC_FILES
        .iter()
        .filter(|name| {
            fs::symlink_metadata(sync_file_path(paths, name))
                .map(|metadata| !is_link_like(&metadata) && metadata.is_file())
                .unwrap_or(false)
        })
        .map(|name| (*name).to_string())
        .collect();
    Ok(WebdavStatus {
        configured,
        credential,
        https_required: true,
        last_synced_at: config.last_synced_at,
        pending_files,
        url_host,
    })
}

pub async fn check_remote(
    paths: &AppPaths,
    client: Arc<dyn HttpClient>,
) -> Result<WebDavRemoteStatus, AppError> {
    WebDavService::new(paths.clone(), client)
        .check_remote()
        .await
}

pub async fn push(
    paths: &AppPaths,
    client: Arc<dyn HttpClient>,
    dry_run: bool,
) -> Result<OperationReceipt, AppError> {
    WebDavService::new(paths.clone(), client)
        .push(dry_run)
        .await
}

pub async fn pull(
    paths: &AppPaths,
    client: Arc<dyn HttpClient>,
    dry_run: bool,
) -> Result<OperationReceipt, AppError> {
    WebDavService::new(paths.clone(), client)
        .pull(dry_run)
        .await
}

fn webdav_secret_key() -> SecretKey {
    SecretKey::new("webdav", "credential")
}

fn credential_metadata(paths: &AppPaths) -> CredentialMetadata {
    let path = credential_path(paths);
    let store = SecretFileStore::new(&path);
    let state = store.state(&webdav_secret_key());
    let metadata = fs::symlink_metadata(&path).ok();
    let exists = metadata.is_some();
    let permissions_ok = metadata.as_ref().map(|metadata| {
        !is_link_like(metadata)
            && metadata.is_file()
            && mode_matches(&path, OWNER_ONLY_MODE).unwrap_or(false)
    });
    let updated_at = metadata
        .as_ref()
        .and_then(|metadata| metadata.modified().ok())
        .map(DateTime::<Utc>::from);
    CredentialMetadata {
        backend: "file".to_string(),
        configured: state == SecretState::Present,
        exists,
        permissions_ok,
        resolution_state: match state {
            SecretState::Present => "present",
            SecretState::Missing => "missing",
            SecretState::AccessDenied => "access_denied",
            SecretState::Timeout => "timeout",
            SecretState::BackendError => "backend_error",
        }
        .to_string(),
        source: WEBDAV_CREDENTIAL_NAME.to_string(),
        updated_at,
    }
}

fn normalize_webdav_url(raw: &str) -> Result<String, AppError> {
    let mut url = Url::parse(raw.trim()).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV URL is not a valid absolute URL",
        )
    })?;
    if url.scheme() != "https" {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "WebDAV URL must use HTTPS",
        ));
    }
    if url.host_str().is_none() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV URL must include a host",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "WebDAV URL must not embed credentials",
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV URL must not contain a query or fragment",
        ));
    }
    let normalized = url.as_str().trim_end_matches('/').to_string();
    // Reparse the normalized form so callers always receive a valid URL.
    url = Url::parse(&normalized).map_err(|_| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV URL could not be normalized",
        )
    })?;
    ensure_https_url(&url)?;
    Ok(normalized)
}

fn ensure_https_url(url: &Url) -> Result<(), AppError> {
    if url.scheme() != "https" {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "WebDAV URL must use HTTPS",
        ));
    }
    if url.host_str().is_none() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV URL must include a host",
        ));
    }
    Ok(())
}

fn validate_credential_text(raw: &str) -> Result<(), AppError> {
    if raw
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\r' | '\n' | '\0'))
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV credential must not contain control characters",
        ));
    }
    let Some((user, password)) = raw.split_once(':') else {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV credential must use user:password format",
        ));
    };
    if user.trim().is_empty() || password.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "WebDAV credential requires a non-empty user and password",
        ));
    }
    Ok(())
}

fn basic_auth_header(credential: &SecretValue) -> Result<HeaderValue, AppError> {
    let bytes = credential.expose_secret();
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map_or(start, |index| index + 1);
    let trimmed = &bytes[start..end];
    let Some(colon) = trimmed.iter().position(|byte| *byte == b':') else {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "WebDAV credential is malformed",
        ));
    };
    if colon == 0 || colon + 1 >= trimmed.len() {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "WebDAV credential is malformed",
        ));
    }
    if trimmed
        .iter()
        .any(|byte| matches!(*byte, b'\r' | b'\n' | 0))
    {
        return Err(AppError::new(
            ErrorCode::CredentialDenied,
            "WebDAV credential contains invalid characters",
        ));
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(trimmed);
    HeaderValue::from_str(&format!("Basic {encoded}")).map_err(|_| {
        AppError::new(
            ErrorCode::CredentialDenied,
            "WebDAV credential cannot be encoded for authentication",
        )
    })
}

fn write_config_file(path: &Path, config: &WebDavConfig) -> Result<(), AppError> {
    ensure_parent_dir(path)?;
    let bytes = serialize_config(config)?;
    AtomicFileStore::always().atomic_write_with_options(
        path,
        &bytes,
        FileMode::Exact(DEFAULT_MODE),
        AtomicWriteOptions { backup: false },
    )?;
    Ok(())
}

fn serialize_config(config: &WebDavConfig) -> Result<Vec<u8>, AppError> {
    let mut out = String::from("# WebDAV remote sync configuration\n");
    out.push_str(&format!("enabled: {}\n", config.enabled));
    if let Some(url) = &config.url {
        let encoded = serde_json::to_string(url).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot encode WebDAV URL: {error}"),
            )
        })?;
        out.push_str(&format!("url: {encoded}\n"));
    }
    if let Some(timestamp) = &config.last_synced_at {
        let encoded = serde_json::to_string(&timestamp.to_rfc3339()).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("cannot encode WebDAV timestamp: {error}"),
            )
        })?;
        out.push_str(&format!("last_synced_at: {encoded}\n"));
    }
    Ok(out.into_bytes())
}

fn ensure_parent_dir(path: &Path) -> Result<(), AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "target path has no parent directory",
        )
    })?;
    if parent.is_dir() {
        return Ok(());
    }
    if parent.exists() {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            "target parent is not a directory",
        ));
    }
    fs::create_dir_all(parent).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot create target directory: {error}"),
        )
    })
}

fn sync_file_path(paths: &AppPaths, name: &str) -> PathBuf {
    match name {
        "local_overrides.yaml" => paths.local_overrides_path(),
        "market_sources.yaml" => paths.market_sources_path(),
        "discovered_tools.yaml" => paths.discovered_tools_path(),
        "skill_versions.json" => paths.skill_versions_path(),
        other => paths.data_root().join(other),
    }
}

fn sync_file_url(base: &Url, name: &str) -> Result<Url, AppError> {
    let joined = format!("{}/{}", base.as_str().trim_end_matches('/'), name);
    Url::parse(&joined)
        .map_err(|_| AppError::new(ErrorCode::ConfigError, "cannot build WebDAV file URL"))
}

fn validate_webdav_content(
    name: &str,
    bytes: &[u8],
    content_type: Option<&str>,
) -> Result<(), AppError> {
    if bytes.is_empty() {
        return Err(AppError::new(
            ErrorCode::ConfigError,
            format!("WebDAV file is empty: {name}"),
        ));
    }
    if content_type.is_some_and(|value| {
        let lower = value.to_ascii_lowercase();
        lower.contains("text/html") || lower.contains("application/xhtml")
    }) {
        return Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            "HTML error pages are rejected for WebDAV synchronization",
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| {
        AppError::new(
            ErrorCode::ConfigError,
            format!("WebDAV file is not valid UTF-8: {name}"),
        )
    })?;
    if looks_like_html(text) {
        return Err(AppError::new(
            ErrorCode::UnsupportedFormat,
            "HTML error pages are rejected for WebDAV synchronization",
        ));
    }
    if name.ends_with(".json") {
        let value: serde_json::Value = serde_json::from_str(text).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("WebDAV JSON file is malformed: {error}"),
            )
        })?;
        if !value.is_object() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV skill_versions.json root must be a JSON object",
            ));
        }
    } else {
        let docs = yaml_rust2::YamlLoader::load_from_str(text).map_err(|error| {
            AppError::new(
                ErrorCode::ConfigError,
                format!("WebDAV YAML file is malformed: {error}"),
            )
        })?;
        if docs.len() != 1 {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV YAML file must contain exactly one document",
            ));
        }
        if !matches!(
            docs[0],
            yaml_rust2::Yaml::Hash(_) | yaml_rust2::Yaml::Array(_) | yaml_rust2::Yaml::Null
        ) {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "WebDAV YAML root must be a mapping, sequence or null",
            ));
        }
    }
    Ok(())
}

fn looks_like_html(text: &str) -> bool {
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    let lower = trimmed
        .chars()
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    [
        "<!doctype html",
        "<html",
        "<head",
        "<body",
        "<script",
        "<?xml",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

fn enforce_response_limit(response: &HttpResponse, max_bytes: usize) -> Result<(), AppError> {
    if response.body.len() > max_bytes {
        return Err(AppError::new(
            ErrorCode::NetworkError,
            "WebDAV response body exceeds size limit",
        ));
    }
    if let Some(length) = response
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        if length > max_bytes as u64 {
            return Err(AppError::new(
                ErrorCode::NetworkError,
                "WebDAV response Content-Length exceeds size limit",
            ));
        }
    }
    Ok(())
}

fn write_owner_only_backup(path: &Path, bytes: &[u8]) -> Result<BackupRecord, AppError> {
    let parent = path.parent().ok_or_else(|| {
        AppError::new(
            ErrorCode::InvalidArgument,
            "remote backup path has no parent",
        )
    })?;
    if !parent.is_dir() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "remote backup parent directory does not exist",
        ));
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        path,
        bytes,
        FileMode::Exact(OWNER_ONLY_MODE),
        AtomicWriteOptions { backup: false },
    )?;
    Ok(BackupRecord {
        bytes: receipt.bytes_written,
        mode: receipt.mode,
        path: path.to_string_lossy().into_owned(),
        sensitive: true,
        sha256: receipt.sha256,
        windows_acl: cfg!(windows).then(|| "protected-current-user-dacl".to_string()),
    })
}

fn verify_and_mark_backup(record: &mut BackupRecord) -> Result<(), AppError> {
    let path = PathBuf::from(&record.path);
    let metadata = fs::symlink_metadata(&path).map_err(|error| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("cannot inspect WebDAV safety backup: {error}"),
        )
    })?;
    if is_link_like(&metadata) || !metadata.is_file() {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "WebDAV safety backup must be a regular file",
        ));
    }
    if !mode_matches(&path, OWNER_ONLY_MODE)? {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "WebDAV safety backup is not owner-only",
        ));
    }
    let bytes = fs::read(&path).map_err(|error| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            format!("cannot read WebDAV safety backup: {error}"),
        )
    })?;
    if sha256_bytes(&bytes) != record.sha256 || bytes.len() as u64 != record.bytes {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "WebDAV safety backup hash mismatch",
        ));
    }
    record.mode = OWNER_ONLY_MODE;
    record.sensitive = true;
    record.windows_acl = cfg!(windows).then(|| "protected-current-user-dacl".to_string());
    Ok(())
}

fn allocate_branch_path(parent: &Path, stem: &str) -> PathBuf {
    let candidate = parent.join(stem);
    if !candidate.exists() {
        return candidate;
    }
    for index in 2..=10_000u32 {
        let next = parent.join(format!("{stem}-{index}"));
        if !next.exists() {
            return next;
        }
    }
    parent.join(format!("{stem}-{}", Uuid::new_v4().simple()))
}

fn origin_key(url: &Url) -> (String, String, Option<u16>) {
    (
        url.scheme().to_string(),
        url.host_str().unwrap_or_default().to_string(),
        url.port_or_known_default(),
    )
}

fn unchanged_item(name: &str) -> OperationTargetReceipt {
    OperationTargetReceipt {
        backup: None,
        changed: false,
        error: None,
        recovery: None,
        status: ReceiptStatus::Unchanged,
        target: name.to_string(),
        verification: VerificationState::Skipped,
    }
}

fn build_sync_receipt(
    _action: &str,
    status: ReceiptStatus,
    verification: VerificationState,
    items: Vec<OperationTargetReceipt>,
    mut backups: Vec<BackupRecord>,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let targets: Vec<String> = items.iter().map(|item| item.target.clone()).collect();
    let changed: Vec<String> = items
        .iter()
        .filter(|item| item.changed)
        .map(|item| item.target.clone())
        .collect();
    let top_backup = backups.drain(..).next();
    OperationReceipt {
        action: "sync_webdav".to_string(),
        backup: top_backup,
        changed,
        id: Uuid::new_v4().to_string(),
        items,
        occurred_at: now,
        recovery: None,
        sensitivity: Sensitivity::Internal,
        status,
        targets,
        verification,
    }
}

fn rollback_pull_writes(
    pre_states: &[(PathBuf, bool, Option<u32>)],
    receipts: &[sms_foundation::WriteReceipt],
) -> Result<(), AppError> {
    let mut errors = Vec::new();
    for (target, existed, mode) in pre_states.iter().rev() {
        let result = if *existed {
            receipts
                .iter()
                .find(|receipt| receipt.path == *target)
                .and_then(|receipt| receipt.backup.as_ref())
                .map(|backup| PathBuf::from(&backup.path))
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        "pre-existing WebDAV target has no safety backup",
                    )
                })
                .and_then(|backup_path| {
                    let bytes = fs::read(&backup_path).map_err(|error| {
                        AppError::new(
                            ErrorCode::IntegrityMismatch,
                            format!("cannot read WebDAV rollback backup: {error}"),
                        )
                    })?;
                    AtomicFileStore::always().atomic_write_with_options(
                        target,
                        &bytes,
                        FileMode::Exact(mode.unwrap_or(DEFAULT_MODE)),
                        AtomicWriteOptions { backup: false },
                    )
                })
                .map(|_| ())
        } else {
            remove_file_if_exists(target).map(|_| ())
        };
        if let Err(error) = result {
            errors.push(format!("{}: {}", target.display(), error.message));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(AppError::new(ErrorCode::ExecutionError, errors.join("; ")))
    }
}

fn attach_rollback_error(error: AppError, rollback_errors: Vec<String>) -> AppError {
    if rollback_errors.is_empty() {
        error
    } else {
        error.with_detail(format!(
            "remote rollback failed: {}",
            rollback_errors.join("; ")
        ))
    }
}
