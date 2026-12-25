use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use sms_contracts::{
    AppError, BackupRecord, BackupRestorer, BackupSource, BackupSourceDescriptor,
    BackupSourceEntry, BackupSourceKind, ErrorCode, PolicyPath, RecoveryPlan, RestoreBackupRequest,
    RestoreFile, Sensitivity, StateValidator,
};
use sms_foundation::hash::{is_lower_sha256_hex, sha256_bytes, sha256_file};
use sms_foundation::paths::is_link_like;
use sms_foundation::permissions::{
    file_mode_bits, mode_matches, remove_file_if_exists, sync_parent_dir, SECRET_FILE_MODE,
};
use sms_foundation::{
    AllowedRoots, AtomicFileStore, AtomicWriteOptions, Clock, FileLock, FileMode, PathPolicy,
    SymlinkPolicy,
};
use uuid::Uuid;

use crate::plugins::{
    contains_sensitive_content, is_protected_profile, DshPaths, CORDIS_PATCH_FILE,
};

pub const DSH_PROFILE_SOURCE_ID: &str = "dsh_profile";
pub const DSH_PROFILE_SOURCE_KIND: &str = "dsh_profile";
const MANIFEST_NAME: &str = "manifest.json";
const MAX_ARCHIVE_FILES: usize = 10_000;
const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ProfileBackup {
    pub backup_id: String,
    pub profile: String,
    pub contains_secrets: bool,
    pub sensitivity: Sensitivity,
    pub record: BackupRecord,
    pub archive_path: PathBuf,
}

pub type BackupProfileResult = ProfileBackup;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupManifest {
    schema_version: u32,
    profile: String,
    created_at: DateTime<Utc>,
    contains_secrets: bool,
    files: Vec<BackupManifestFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BackupManifestFile {
    path: String,
    bytes: u64,
    mode: u32,
    sha256: String,
}

struct CollectedFile {
    manifest: BackupManifestFile,
    bytes: Vec<u8>,
}

struct ParsedArchive {
    manifest: BackupManifest,
    files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct DshBackupStore {
    paths: DshPaths,
}

impl DshBackupStore {
    pub fn new(paths: &DshPaths) -> Self {
        Self {
            paths: paths.clone(),
        }
    }

    pub fn paths(&self) -> &DshPaths {
        &self.paths
    }

    pub fn create_profile_backup(
        &self,
        profile: &str,
        clock: &dyn Clock,
    ) -> Result<ProfileBackup, AppError> {
        let _lock = FileLock::acquire(&self.paths.dsh_home().join(".dsh.lock"))?;
        self.create_profile_backup_locked(profile, clock)
    }

    pub(crate) fn create_profile_backup_locked(
        &self,
        profile: &str,
        clock: &dyn Clock,
    ) -> Result<ProfileBackup, AppError> {
        crate::profile::validate_profile_name(profile)?;
        let profile_dir = self.paths.profiles_dir().join(profile);
        let metadata = fs::symlink_metadata(&profile_dir).map_err(|_| {
            AppError::new(
                ErrorCode::InvalidArgument,
                "requested DSH profile does not exist",
            )
        })?;
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "requested DSH profile is not a regular directory",
            ));
        }

        let collected = collect_profile_files(&profile_dir)?;
        if collected.is_empty() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile contains no files; refusing to create an unrestorable backup",
            ));
        }
        let contains_secrets = collected.iter().any(|file| {
            file.manifest.path == CORDIS_PATCH_FILE
                && contains_sensitive_content(&String::from_utf8_lossy(&file.bytes))
        });
        let created_at = clock.now();
        let manifest = BackupManifest {
            schema_version: 1,
            profile: profile.to_string(),
            created_at,
            contains_secrets,
            files: collected.iter().map(|file| file.manifest.clone()).collect(),
        };
        let archive_bytes = build_archive(&manifest, &collected)?;
        let archive_sha256 = sha256_bytes(&archive_bytes);

        let backup_dir = self.paths.backups_dir();
        ensure_backup_dir(backup_dir)?;
        let stamp = created_at.format("%Y%m%dT%H%M%S%.6fZ").to_string();
        let suffix = Uuid::new_v4().simple().to_string();
        let backup_id = format!(
            "dsh_{}_{}_{}",
            sanitize_backup_component(profile),
            stamp,
            &suffix[..8]
        );
        validate_backup_id(&backup_id)?;
        let archive_path = backup_dir.join(format!("{backup_id}.tar.gz"));
        let digest_path = backup_dir.join(format!("{backup_id}.sha256"));

        let atomic = AtomicFileStore::always();
        atomic.atomic_write_with_options(
            &archive_path,
            &archive_bytes,
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        )?;
        let digest_bytes = format!("{archive_sha256}\n");
        if let Err(error) = atomic.atomic_write_with_options(
            &digest_path,
            digest_bytes.as_bytes(),
            FileMode::Secret0600,
            AtomicWriteOptions { backup: false },
        ) {
            let _ = remove_file_if_exists(&archive_path);
            return Err(error);
        }

        let verify_result = (|| -> Result<(), AppError> {
            let actual = sha256_file(&archive_path)?;
            if actual != archive_sha256 {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH profile backup hash verification failed",
                ));
            }
            if !mode_matches(&archive_path, SECRET_FILE_MODE)? {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH profile backup permissions are not owner-only",
                ));
            }
            let (_, parsed) = self.read_verified_archive(&backup_id)?;
            if parsed.manifest.profile != profile {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH profile backup manifest does not match profile name",
                ));
            }
            Ok(())
        })();
        if let Err(error) = verify_result {
            let _ = remove_file_if_exists(&digest_path);
            let _ = remove_file_if_exists(&archive_path);
            return Err(error);
        }

        let record = BackupRecord {
            bytes: archive_bytes.len() as u64,
            mode: SECRET_FILE_MODE,
            path: archive_path.to_string_lossy().into_owned(),
            sensitive: contains_secrets,
            sha256: archive_sha256,
            windows_acl: cfg!(windows).then(|| "protected-current-user-dacl".to_string()),
        };
        Ok(ProfileBackup {
            backup_id,
            profile: profile.to_string(),
            contains_secrets,
            sensitivity: if contains_secrets {
                Sensitivity::Secret
            } else {
                Sensitivity::Internal
            },
            record,
            archive_path,
        })
    }

    pub fn list_backups(&self) -> Result<Vec<BackupSourceEntry>, AppError> {
        let backup_dir = self.paths.backups_dir();
        let metadata = match fs::symlink_metadata(backup_dir) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => {
                return Err(AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot inspect DSH backup directory",
                ));
            }
        };
        if is_link_like(&metadata) || !metadata.is_dir() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH backup directory is not a regular directory",
            ));
        }

        let mut entries = Vec::new();
        let read_dir = fs::read_dir(backup_dir).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot enumerate DSH backup directory",
            )
        })?;
        for entry in read_dir.filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("gz") {
                continue;
            }
            let Some(backup_id) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".tar.gz"))
                .map(str::to_string)
            else {
                continue;
            };
            if validate_backup_id(&backup_id).is_err() {
                continue;
            }
            let Ok((_, parsed)) = self.read_verified_archive(&backup_id) else {
                continue;
            };
            if parsed.manifest.files.is_empty() {
                continue;
            }
            let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
            entries.push(BackupSourceEntry {
                backup_id,
                bytes: size,
                cloud_allowed: false,
                contains_secrets: parsed.manifest.contains_secrets,
                created_at: Some(parsed.manifest.created_at),
                cross_device_restore: false,
                included_in_sync: false,
                key_location: "local_plaintext".to_string(),
                label: format!("DSH profile ({})", parsed.manifest.profile),
                path: path.to_string_lossy().into_owned(),
                restore_kind: DSH_PROFILE_SOURCE_KIND.to_string(),
                retention: "until_deleted".to_string(),
                scope: DSH_PROFILE_SOURCE_ID.to_string(),
                sensitive: parsed.manifest.contains_secrets,
            });
        }
        entries.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.backup_id.cmp(&left.backup_id))
        });
        Ok(entries)
    }

    pub fn restore_profile_locally(
        &self,
        backup_id: &str,
        target_name: &str,
        dry_run: bool,
    ) -> Result<Vec<RestoreFile>, AppError> {
        let request = RestoreBackupRequest {
            backup_id: backup_id.to_string(),
            dry_run,
            source_kind: BackupSourceKind::DshProfile,
            target_name: Some(target_name.to_string()),
        };
        let plan = self.plan_restore(&request)?;
        let files = self.expand_restore(&plan)?;
        self.validate_restore(&plan, &files)?;
        if !dry_run {
            let _lock = FileLock::acquire(&self.paths.dsh_home().join(".dsh.lock"))?;
            self.restore_archive_to_directory(backup_id, target_name)?;
        }
        Ok(files)
    }

    pub(crate) fn restore_archive_to_directory(
        &self,
        backup_id: &str,
        target_name: &str,
    ) -> Result<(), AppError> {
        crate::profile::validate_profile_name(target_name)?;
        if is_protected_profile(target_name) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "built-in profile protection: refusing to restore over desktop",
            ));
        }
        let (_, parsed) = self.read_verified_archive(backup_id)?;
        let profiles_dir = self.paths.profiles_dir();
        ensure_profiles_dir_for_restore(profiles_dir)?;
        let target_dir = profiles_dir.join(target_name);
        if let Ok(metadata) = fs::symlink_metadata(&target_dir) {
            if is_link_like(&metadata) || !metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "restore target is not a regular profile directory",
                ));
            }
        }

        let staging = profiles_dir.join(format!(".dsh-restore-{}", Uuid::new_v4().simple()));
        fs::create_dir(&staging).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create restore staging directory: {error}"),
            )
        })?;
        let atomic = AtomicFileStore::always();
        let populate = (|| -> Result<(), AppError> {
            for entry in &parsed.manifest.files {
                let relative = safe_relative_path(&entry.path)?;
                let staging_target = staging.join(&relative);
                if let Some(parent) = staging_target.parent() {
                    fs::create_dir_all(parent).map_err(|error| {
                        AppError::new(
                            ErrorCode::ExecutionError,
                            format!("cannot create restore directory: {error}"),
                        )
                    })?;
                }
                let bytes = parsed.files.get(&entry.path).ok_or_else(|| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        "restore archive is missing a manifest file",
                    )
                })?;
                let mode = if entry.path == CORDIS_PATCH_FILE {
                    FileMode::Secret0600
                } else {
                    FileMode::Exact(if entry.mode == 0 {
                        0o644
                    } else {
                        entry.mode & 0o777
                    })
                };
                atomic.atomic_write_with_options(
                    &staging_target,
                    bytes,
                    mode,
                    AtomicWriteOptions { backup: false },
                )?;
            }
            Ok(())
        })();
        if let Err(error) = populate {
            let _ = crate::profile::remove_tree(&staging);
            return Err(error);
        }

        let replaced = profiles_dir.join(format!(".dsh-replaced-{}", Uuid::new_v4().simple()));
        let target_existed = target_dir.exists();
        if target_existed {
            fs::rename(&target_dir, &replaced).map_err(|error| {
                let _ = crate::profile::remove_tree(&staging);
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot stage existing DSH profile for restore: {error}"),
                )
            })?;
        }
        if let Err(error) = fs::rename(&staging, &target_dir) {
            let _ = crate::profile::remove_tree(&staging);
            if target_existed {
                let _ = fs::rename(&replaced, &target_dir);
            }
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot activate restored DSH profile: {error}"),
            ));
        }
        if target_existed {
            crate::profile::remove_tree(&replaced).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "DSH profile was restored but the previous profile copy could not be removed",
                )
                .with_detail(error.message)
            })?;
        }
        sync_parent_dir(profiles_dir)?;
        Ok(())
    }

    fn archive_paths(&self, backup_id: &str) -> Result<(PathBuf, PathBuf), AppError> {
        validate_backup_id(backup_id)?;
        let backup_dir = self.paths.backups_dir();
        let archive_path = backup_dir.join(format!("{backup_id}.tar.gz"));
        let digest_path = backup_dir.join(format!("{backup_id}.sha256"));
        let policy = PathPolicy::new(
            AllowedRoots::new([backup_dir.to_path_buf()]),
            SymlinkPolicy::RejectSymlink,
        );
        let archive = policy.validate_existing(&archive_path)?;
        let digest = policy.validate_existing(&digest_path).map_err(|error| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup digest sidecar is missing",
            )
            .with_detail(error.message)
        })?;
        Ok((
            archive.as_path().to_path_buf(),
            digest.as_path().to_path_buf(),
        ))
    }

    fn read_verified_archive(&self, backup_id: &str) -> Result<(Vec<u8>, ParsedArchive), AppError> {
        let (archive_path, digest_path) = self.archive_paths(backup_id)?;
        let digest_bytes = fs::read(&digest_path).map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "cannot read DSH backup digest sidecar",
            )
        })?;
        let expected = String::from_utf8(digest_bytes)
            .map_err(|_| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH backup digest sidecar is not UTF-8",
                )
            })?
            .trim()
            .to_string();
        if !is_lower_sha256_hex(&expected) {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup digest sidecar is malformed",
            ));
        }
        let archive_bytes = fs::read(&archive_path).map_err(|_| {
            AppError::new(ErrorCode::ExecutionError, "cannot read DSH profile backup")
        })?;
        let actual = sha256_bytes(&archive_bytes);
        if actual != expected {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH profile backup hash does not match its digest sidecar",
            ));
        }
        let parsed = parse_archive(&archive_bytes)?;
        Ok((archive_bytes, parsed))
    }

    fn restore_target_dir(&self, plan: &RecoveryPlan) -> Result<(PathBuf, String), AppError> {
        if plan.source_kind != DSH_PROFILE_SOURCE_KIND {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "sms-dsh only supports dsh_profile restores",
            ));
        }
        if plan.targets.len() != 1 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "DSH recovery plan must contain exactly one target",
            ));
        }
        let target = PathBuf::from(&plan.targets[0]);
        let relative = target
            .strip_prefix(self.paths.profiles_dir())
            .map_err(|_| {
                AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH restore target escapes the profiles directory",
                )
            })?;
        let mut components = relative.components();
        let name = match (components.next(), components.next()) {
            (Some(Component::Normal(name)), None) => name.to_string_lossy().into_owned(),
            _ => {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH restore target must be a direct profile child",
                ));
            }
        };
        crate::profile::validate_profile_name(&name)?;
        if is_protected_profile(&name) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "built-in profile protection: refusing to restore over desktop",
            ));
        }
        Ok((target, name))
    }
}

impl BackupSource for DshBackupStore {
    fn describe(&self) -> Vec<BackupSourceDescriptor> {
        vec![BackupSourceDescriptor {
            cloud_allowed: false,
            contains_secrets: true,
            cross_device_restore: false,
            id: DSH_PROFILE_SOURCE_ID.to_string(),
            included_in_sync: false,
            key_location: "local_plaintext".to_string(),
            label: "DSH profile backups".to_string(),
            path: self.paths.backups_dir().to_string_lossy().into_owned(),
            restore_kind: DSH_PROFILE_SOURCE_KIND.to_string(),
            retention: "until_deleted".to_string(),
            scope: DSH_PROFILE_SOURCE_ID.to_string(),
            sensitive: true,
        }]
    }
}

impl BackupRestorer for DshBackupStore {
    fn supports(&self, source_kind: BackupSourceKind) -> bool {
        source_kind == BackupSourceKind::DshProfile
    }

    fn plan_restore(&self, request: &RestoreBackupRequest) -> Result<RecoveryPlan, AppError> {
        if !self.supports(request.source_kind) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "sms-dsh only supports dsh_profile restores",
            ));
        }
        let (_, parsed) = self.read_verified_archive(&request.backup_id)?;
        if parsed.manifest.files.is_empty() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile backup contains no files and cannot be restored",
            ));
        }
        let target_name = request
            .target_name
            .as_deref()
            .unwrap_or(&parsed.manifest.profile);
        crate::profile::validate_profile_name(target_name)?;
        if is_protected_profile(target_name) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "built-in profile protection: refusing to restore over desktop",
            ));
        }
        let target_dir = self.paths.profiles_dir().join(target_name);
        let mut preconditions = vec![
            "backup sha256 verified".to_string(),
            "archive manifest and file hashes verified".to_string(),
            "local-only DSH profile restore".to_string(),
            "built-in profile protection: target is not desktop".to_string(),
        ];
        if parsed.manifest.contains_secrets {
            preconditions.push(
                "sensitive backup remains local and is excluded from sync/export".to_string(),
            );
        }
        Ok(RecoveryPlan {
            backup_id: request.backup_id.clone(),
            preconditions,
            rollback_available: true,
            source_kind: DSH_PROFILE_SOURCE_KIND.to_string(),
            targets: vec![target_dir.to_string_lossy().into_owned()],
        })
    }

    fn expand_restore(&self, plan: &RecoveryPlan) -> Result<Vec<RestoreFile>, AppError> {
        let (target_dir, _) = self.restore_target_dir(plan)?;
        let (_, parsed) = self.read_verified_archive(&plan.backup_id)?;
        let mut files = Vec::with_capacity(parsed.manifest.files.len());
        for entry in &parsed.manifest.files {
            let relative = safe_relative_path(&entry.path)?;
            let bytes = parsed.files.get(&entry.path).ok_or_else(|| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "restore archive is missing a manifest file",
                )
            })?;
            files.push(RestoreFile {
                target: PolicyPath::from_backend_path(target_dir.join(relative)),
                bytes: bytes.clone(),
                sensitive: true,
            });
        }
        Ok(files)
    }

    fn validate_restore(&self, plan: &RecoveryPlan, files: &[RestoreFile]) -> Result<(), AppError> {
        let (target_dir, _) = self.restore_target_dir(plan)?;
        let (_, parsed) = self.read_verified_archive(&plan.backup_id)?;
        if files.len() != parsed.manifest.files.len() {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "restore file count does not match the DSH backup manifest",
            ));
        }
        let mut seen = BTreeSet::new();
        for file in files {
            if !file.sensitive {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profile restore files must be marked sensitive",
                ));
            }
            let relative = file
                .target
                .as_path()
                .strip_prefix(&target_dir)
                .map_err(|_| {
                    AppError::new(
                        ErrorCode::BlockedPolicy,
                        "restore file target escapes the DSH profile directory",
                    )
                })?;
            let relative_text = relative
                .components()
                .map(|component| match component {
                    Component::Normal(value) => value.to_str().map(str::to_string),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::BlockedPolicy,
                        "restore file target contains an unsafe path component",
                    )
                })?
                .join("/");
            if !seen.insert(relative_text.clone()) {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "restore plan contains duplicate target files",
                ));
            }
            let entry = parsed
                .manifest
                .files
                .iter()
                .find(|entry| entry.path == relative_text)
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::IntegrityMismatch,
                        "restore file is not listed in the DSH backup manifest",
                    )
                })?;
            let expected = parsed.files.get(&entry.path).ok_or_else(|| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "restore archive is missing a manifest file",
                )
            })?;
            if file.bytes != *expected || sha256_bytes(&file.bytes) != entry.sha256 {
                return Err(AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "restore file contents do not match the verified DSH backup",
                ));
            }
        }
        if seen.len() != parsed.manifest.files.len() {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "restore files are incomplete",
            ));
        }
        Ok(())
    }
}

impl StateValidator for DshBackupStore {
    fn validate(&self, path: &PolicyPath, bytes: &[u8]) -> Result<(), AppError> {
        let file_name = path
            .as_path()
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if file_name.ends_with(".tar.gz") {
            if let Some(backup_id) = file_name.strip_suffix(".tar.gz") {
                if let Some(parent) = path.as_path().parent() {
                    let digest_path = parent.join(format!("{backup_id}.sha256"));
                    if digest_path.exists() {
                        let expected = fs::read_to_string(&digest_path)
                            .map_err(|_| {
                                AppError::new(
                                    ErrorCode::IntegrityMismatch,
                                    "cannot read DSH backup digest sidecar",
                                )
                            })?
                            .trim()
                            .to_string();
                        if !is_lower_sha256_hex(&expected) || sha256_bytes(bytes) != expected {
                            return Err(AppError::new(
                                ErrorCode::IntegrityMismatch,
                                "DSH backup bytes do not match the digest sidecar",
                            ));
                        }
                    } else if backup_id.starts_with("dsh_") {
                        return Err(AppError::new(
                            ErrorCode::IntegrityMismatch,
                            "DSH backup digest sidecar is missing",
                        ));
                    }
                }
            }
            parse_archive(bytes)?;
            return Ok(());
        }
        if file_name == "package.json" {
            let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "DSH profile package.json is not valid JSON",
                )
            })?;
            let object = value.as_object().ok_or_else(|| {
                AppError::new(
                    ErrorCode::ConfigError,
                    "DSH profile package.json must be a JSON object",
                )
            })?;
            if let Some(dependencies) = object.get("dependencies") {
                if !dependencies.is_object() {
                    return Err(AppError::new(
                        ErrorCode::ConfigError,
                        "DSH dependencies must be an object",
                    ));
                }
            }
            if let Some(bundles) = object
                .get("dsh")
                .and_then(serde_json::Value::as_object)
                .and_then(|dsh| dsh.get("profile"))
                .and_then(serde_json::Value::as_object)
                .and_then(|profile| profile.get("bundles"))
            {
                if !bundles
                    .as_array()
                    .is_some_and(|items| items.iter().all(serde_json::Value::is_string))
                {
                    return Err(AppError::new(
                        ErrorCode::ConfigError,
                        "DSH profile bundles must be a string array",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn sanitize_backup_component(profile: &str) -> String {
    profile
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn validate_backup_id(backup_id: &str) -> Result<(), AppError> {
    if backup_id.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "DSH backup id must not be empty",
        ));
    }
    if backup_id.len() > 180
        || !backup_id.starts_with("dsh_")
        || backup_id.contains("..")
        || !backup_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH backup id is not a safe single file component",
        ));
    }
    Ok(())
}

fn ensure_backup_dir(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_link_like(&metadata) || !metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH backup directory is not a regular directory",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot create DSH backup directory",
                )
            })?;
        }
        Err(_) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect DSH backup directory",
            ));
        }
    }
    Ok(())
}

fn ensure_profiles_dir_for_restore(path: &Path) -> Result<(), AppError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if is_link_like(&metadata) || !metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profiles directory is not a regular directory",
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot create DSH profiles directory",
                )
            })?;
        }
        Err(_) => {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect DSH profiles directory",
            ));
        }
    }
    Ok(())
}

fn collect_profile_files(root: &Path) -> Result<Vec<CollectedFile>, AppError> {
    let mut files = Vec::new();
    let mut total_bytes = 0_u64;
    collect_dir(root, root, &mut files, &mut total_bytes)?;
    Ok(files)
}

pub(crate) fn profile_file_count(root: &Path) -> Result<usize, AppError> {
    fn visit(root: &Path, directory: &Path, count: &mut usize) -> Result<(), AppError> {
        let mut children = fs::read_dir(directory)
            .map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot read DSH profile directory",
                )
            })?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot enumerate DSH profile directory",
                )
            })?;
        children.sort();
        for child in children {
            let metadata = fs::symlink_metadata(&child).map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot inspect DSH profile entry",
                )
            })?;
            let relative = child.strip_prefix(root).map_err(|_| {
                AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profile entry escapes profile root",
                )
            })?;
            let relative_text = safe_relative_path_from_path(relative)?;
            if relative_text == "node_modules" || relative_text.starts_with("node_modules/") {
                continue;
            }
            if is_link_like(&metadata) {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profile contains a symlink; refusing to back up or follow it",
                ));
            }
            if metadata.is_dir() {
                visit(root, &child, count)?;
                continue;
            }
            if !metadata.is_file() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profile contains a non-regular file",
                ));
            }
            *count += 1;
        }
        Ok(())
    }

    let mut count = 0_usize;
    visit(root, root, &mut count)?;
    Ok(count)
}

fn collect_dir(
    root: &Path,
    directory: &Path,
    files: &mut Vec<CollectedFile>,
    total_bytes: &mut u64,
) -> Result<(), AppError> {
    let mut children = fs::read_dir(directory)
        .map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot read DSH profile directory",
            )
        })?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot enumerate DSH profile directory",
            )
        })?;
    children.sort();
    for child in children {
        let metadata = fs::symlink_metadata(&child).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot inspect DSH profile entry",
            )
        })?;
        let relative = child.strip_prefix(root).map_err(|_| {
            AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile entry escapes profile root",
            )
        })?;
        let relative_text = safe_relative_path_from_path(relative)?;
        if relative_text == "node_modules" || relative_text.starts_with("node_modules/") {
            continue;
        }
        if is_link_like(&metadata) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile contains a symlink; refusing to back up or follow it",
            ));
        }
        if metadata.is_dir() {
            collect_dir(root, &child, files, total_bytes)?;
            continue;
        }
        if !metadata.is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile contains a non-regular file",
            ));
        }
        let size = metadata.len();
        if size > MAX_FILE_BYTES || total_bytes.saturating_add(size) > MAX_UNCOMPRESSED_BYTES {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH profile backup exceeds the maximum supported size",
            ));
        }
        let bytes = fs::read(&child).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot read DSH profile file for backup",
            )
        })?;
        *total_bytes = total_bytes.saturating_add(size);
        let sha256 = sha256_bytes(&bytes);
        let original_mode = file_mode_bits(&metadata, 0o644) & 0o777;
        let mode = if relative_text == CORDIS_PATCH_FILE {
            SECRET_FILE_MODE
        } else if original_mode & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        files.push(CollectedFile {
            manifest: BackupManifestFile {
                path: relative_text,
                bytes: size,
                mode,
                sha256,
            },
            bytes,
        });
    }
    Ok(())
}

fn build_archive(manifest: &BackupManifest, files: &[CollectedFile]) -> Result<Vec<u8>, AppError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        builder.follow_symlinks(false);
        let manifest_bytes = serde_json::to_vec_pretty(manifest).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot serialize DSH backup manifest",
            )
        })?;
        let mut manifest_header = tar::Header::new_gnu();
        manifest_header.set_path(MANIFEST_NAME).map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot encode DSH backup manifest path",
            )
        })?;
        manifest_header.set_size(manifest_bytes.len() as u64);
        manifest_header.set_mode(SECRET_FILE_MODE);
        manifest_header.set_mtime(manifest.created_at.timestamp().max(0) as u64);
        manifest_header.set_cksum();
        builder
            .append_data(
                &mut manifest_header,
                MANIFEST_NAME,
                Cursor::new(manifest_bytes),
            )
            .map_err(|_| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    "cannot write DSH backup manifest",
                )
            })?;

        for file in files {
            let archive_name = format!("{}/{}", manifest.profile, file.manifest.path);
            let mut header = tar::Header::new_gnu();
            header.set_path(&archive_name).map_err(|_| {
                AppError::new(ErrorCode::ExecutionError, "cannot encode DSH backup path")
            })?;
            header.set_size(file.bytes.len() as u64);
            header.set_mode(file.manifest.mode);
            header.set_mtime(manifest.created_at.timestamp().max(0) as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, &archive_name, Cursor::new(&file.bytes))
                .map_err(|_| {
                    AppError::new(ErrorCode::ExecutionError, "cannot write DSH backup file")
                })?;
        }
        builder.finish().map_err(|_| {
            AppError::new(
                ErrorCode::ExecutionError,
                "cannot finish DSH backup archive",
            )
        })?;
    }
    encoder.finish().map_err(|_| {
        AppError::new(
            ErrorCode::ExecutionError,
            "cannot compress DSH backup archive",
        )
    })
}

fn parse_archive(bytes: &[u8]) -> Result<ParsedArchive, AppError> {
    let decoder = GzDecoder::new(Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH backup archive cannot be read",
        )
    })?;
    let mut raw_files = BTreeMap::new();
    let mut total_bytes = 0_u64;
    let mut entry_count = 0_usize;
    for entry in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_FILES {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH backup archive contains too many entries",
            ));
        }
        let mut entry = entry.map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup archive entry is malformed",
            )
        })?;
        if !entry.header().entry_type().is_file() {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH backup archive contains a non-regular entry",
            ));
        }
        let size = entry.size();
        if size > MAX_FILE_BYTES || total_bytes.saturating_add(size) > MAX_UNCOMPRESSED_BYTES {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "DSH backup archive exceeds the maximum supported size",
            ));
        }
        let path = entry
            .path()
            .map_err(|_| {
                AppError::new(
                    ErrorCode::IntegrityMismatch,
                    "DSH backup archive path is invalid",
                )
            })?
            .to_string_lossy()
            .replace('\\', "/");
        validate_archive_member(&path)?;
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|_| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup archive entry cannot be read",
            )
        })?;
        if data.len() as u64 != size {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup archive entry is truncated",
            ));
        }
        total_bytes = total_bytes.saturating_add(size);
        if raw_files.insert(path, data).is_some() {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup archive contains duplicate entries",
            ));
        }
    }

    let manifest_bytes = raw_files.remove(MANIFEST_NAME).ok_or_else(|| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH backup archive is missing its manifest",
        )
    })?;
    let manifest: BackupManifest = serde_json::from_slice(&manifest_bytes).map_err(|_| {
        AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH backup manifest is not valid JSON",
        )
    })?;
    if manifest.schema_version != 1 {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "unsupported DSH backup manifest schema",
        ));
    }
    crate::profile::validate_profile_name(&manifest.profile)?;
    let mut manifest_paths = BTreeSet::new();
    let mut files = BTreeMap::new();
    for entry in &manifest.files {
        safe_relative_path(&entry.path)?;
        if !matches!(entry.mode, 0o600 | 0o644 | 0o755)
            || (entry.path == CORDIS_PATCH_FILE && entry.mode != SECRET_FILE_MODE)
        {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup manifest contains an unsafe file mode",
            ));
        }
        if !manifest_paths.insert(entry.path.clone()) {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup manifest contains duplicate paths",
            ));
        }
        let archive_name = format!("{}/{}", manifest.profile, entry.path);
        let data = raw_files.remove(&archive_name).ok_or_else(|| {
            AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup manifest references a missing file",
            )
        })?;
        if data.len() as u64 != entry.bytes || sha256_bytes(&data) != entry.sha256 {
            return Err(AppError::new(
                ErrorCode::IntegrityMismatch,
                "DSH backup file does not match its manifest hash",
            ));
        }
        files.insert(entry.path.clone(), data);
    }
    if !raw_files.is_empty() {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH backup archive contains files not listed in the manifest",
        ));
    }
    let expected_sensitive = files
        .get(CORDIS_PATCH_FILE)
        .is_some_and(|data| contains_sensitive_content(&String::from_utf8_lossy(data)));
    if manifest.contains_secrets != expected_sensitive {
        return Err(AppError::new(
            ErrorCode::IntegrityMismatch,
            "DSH backup sensitivity metadata does not match its files",
        ));
    }
    Ok(ParsedArchive { manifest, files })
}

fn validate_archive_member(path: &str) -> Result<(), AppError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "DSH backup archive contains an unsafe path",
        ));
    }
    Ok(())
}

fn safe_relative_path(path: &str) -> Result<PathBuf, AppError> {
    validate_archive_member(path)?;
    let mut result = PathBuf::new();
    for segment in path.split('/') {
        result.push(segment);
    }
    Ok(result)
}

fn safe_relative_path_from_path(path: &Path) -> Result<String, AppError> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let text = value.to_str().ok_or_else(|| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "DSH profile path is not valid UTF-8",
                    )
                })?;
                if text.contains('\0') || text.contains('\\') {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        "DSH profile path contains an unsafe character",
                    ));
                }
                parts.push(text.to_string());
            }
            _ => {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    "DSH profile path contains an unsafe component",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "DSH profile path is empty",
        ));
    }
    Ok(parts.join("/"))
}
