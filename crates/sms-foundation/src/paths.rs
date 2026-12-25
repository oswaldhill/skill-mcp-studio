use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::rngs::OsRng;
use rand::RngCore;
use sms_contracts::{
    AppError, ErrorCode, PathGrantMode, PathGrantToken, PathScope, PolicyPath, SelectPathRequest,
    SelectPathResponse, SelectedPath,
};

use crate::time::Clock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedRoots {
    roots: Vec<PathBuf>,
    configured: Vec<PathBuf>,
}

impl AllowedRoots {
    pub fn new<I>(roots: I) -> Self
    where
        I: IntoIterator<Item = PathBuf>,
    {
        let mut entries: Vec<(PathBuf, PathBuf)> = roots
            .into_iter()
            .map(|root| {
                let configured = absolute_lexical(&root).unwrap_or(root);
                let canonical = normalize_root(&configured);
                (configured, canonical)
            })
            .collect();
        entries.sort();
        entries.dedup();
        Self {
            roots: entries
                .iter()
                .map(|(_, canonical)| canonical.clone())
                .collect(),
            configured: entries
                .into_iter()
                .map(|(configured, _)| configured)
                .collect(),
        }
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.canonical_or_normalized(path)
            .is_ok_and(|candidate| self.roots.iter().any(|root| candidate.starts_with(root)))
    }

    pub fn ensure_contains(&self, path: &Path) -> Result<PathBuf, AppError> {
        let candidate = self.canonical_or_normalized(path)?;
        if self.roots.iter().any(|root| candidate.starts_with(root)) {
            Ok(candidate)
        } else {
            Err(AppError::new(
                ErrorCode::BlockedPolicy,
                format!("path is outside allowed roots: {}", path.display()),
            ))
        }
    }

    fn canonical_or_normalized(&self, path: &Path) -> Result<PathBuf, AppError> {
        let absolute = absolute_lexical(path)?;
        if absolute.exists() {
            return canonicalize(&absolute);
        }
        let mut ancestor = absolute.as_path();
        let mut suffix: Vec<&std::ffi::OsStr> = Vec::new();
        while !ancestor.exists() {
            let Some(name) = ancestor.file_name() else {
                break;
            };
            suffix.push(name);
            let Some(parent) = ancestor.parent() else {
                break;
            };
            ancestor = parent;
        }
        let mut base = if ancestor.exists() {
            canonicalize(ancestor)?
        } else {
            absolute_lexical(ancestor)?
        };
        for part in suffix.into_iter().rev() {
            base.push(part);
        }
        Ok(base)
    }

    fn root_prefix_for<'a>(&'a self, absolute: &Path) -> Option<(&'a Path, PathBuf)> {
        let mut best: Option<(&Path, PathBuf)> = None;
        for (configured, canonical) in self.configured.iter().zip(self.roots.iter()) {
            for candidate in [configured, canonical] {
                if absolute.starts_with(candidate) {
                    let matches_better = best.as_ref().is_none_or(|(current, _)| {
                        candidate.components().count() > current.components().count()
                    });
                    if matches_better {
                        let relative = absolute
                            .strip_prefix(candidate)
                            .unwrap_or_else(|_| Path::new(""))
                            .to_path_buf();
                        best = Some((candidate.as_path(), relative));
                    }
                }
            }
        }
        best
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymlinkPolicy {
    RejectSymlink,
    WriteTargetWithinRoots,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPolicy {
    roots: AllowedRoots,
    symlink_mode: SymlinkPolicy,
}

impl PathPolicy {
    pub fn new(roots: AllowedRoots, symlink_mode: SymlinkPolicy) -> Self {
        Self {
            roots,
            symlink_mode,
        }
    }

    pub fn roots(&self) -> &AllowedRoots {
        &self.roots
    }

    pub fn symlink_mode(&self) -> SymlinkPolicy {
        self.symlink_mode
    }

    /// Validate a write target and return an internal path capability.
    pub fn validate(&self, target: &Path) -> Result<PolicyPath, AppError> {
        let target = self.validate_common(target)?;
        if let Ok(metadata) = std::fs::symlink_metadata(&target) {
            if metadata.file_type().is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("write target is a directory: {}", target.display()),
                ));
            }
        }
        Ok(PolicyPath::from_backend_path(target))
    }

    /// Validate an existing path and return an internal path capability.
    pub fn validate_existing(&self, target: &Path) -> Result<PolicyPath, AppError> {
        let target = self.validate_common(target)?;
        if std::fs::symlink_metadata(&target).is_err() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("path does not exist: {}", target.display()),
            ));
        }
        Ok(PolicyPath::from_backend_path(target))
    }

    fn validate_common(&self, target: &Path) -> Result<PathBuf, AppError> {
        if !target.is_absolute() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "path must be absolute",
            ));
        }
        if target
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "path must not contain parent-directory traversal",
            ));
        }

        if self.symlink_mode == SymlinkPolicy::RejectSymlink {
            self.reject_symlink_within_root(target)?;
        }

        let metadata = match std::fs::symlink_metadata(target) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(map_io(error)),
        };
        if let Some(metadata) = metadata {
            if is_link_like(&metadata) {
                if self.symlink_mode == SymlinkPolicy::RejectSymlink {
                    return Err(blocked_symlink(target));
                }
                let resolved = canonicalize(target).map_err(|_| blocked_symlink(target))?;
                self.roots.ensure_contains(&resolved)?;
                return Ok(target.to_path_buf());
            }
        }

        let parent = target.parent().ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidArgument,
                format!("write target has no parent: {}", target.display()),
            )
        })?;
        let canonical_parent = self.roots.canonical_or_normalized(parent)?;
        self.roots.ensure_contains(&canonical_parent)?;
        if target.file_name().is_some() {
            let parent_exists = parent.exists();
            if !parent_exists {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("parent directory does not exist: {}", parent.display()),
                ));
            }
            let metadata = std::fs::metadata(parent).map_err(|_| {
                AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("parent directory is not accessible: {}", parent.display()),
                )
            })?;
            if !metadata.is_dir() {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("parent is not a directory: {}", parent.display()),
                ));
            }
        }
        absolute_lexical(target)
    }

    fn reject_symlink_within_root(&self, target: &Path) -> Result<(), AppError> {
        let absolute = absolute_lexical(target)?;
        let Some((root, relative)) = self.roots.root_prefix_for(&absolute) else {
            return Ok(());
        };
        let mut current = root.to_path_buf();
        for component in relative.components() {
            current.push(component.as_os_str());
            if let Ok(metadata) = std::fs::symlink_metadata(&current) {
                if is_link_like(&metadata) {
                    return Err(blocked_symlink(&current));
                }
            }
        }
        Ok(())
    }
}

fn normalize_root(root: &Path) -> PathBuf {
    if let Ok(absolute) = absolute_lexical(root) {
        if absolute.exists() {
            if let Ok(canonical) = canonicalize(&absolute) {
                return canonical;
            }
        }
        return absolute;
    }
    root.to_path_buf()
}

fn absolute_lexical(path: &Path) -> Result<PathBuf, AppError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(map_io)?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn canonicalize(path: &Path) -> Result<PathBuf, AppError> {
    dunce::canonicalize(path).map_err(map_io)
}

fn blocked_symlink(path: &Path) -> AppError {
    AppError::new(
        ErrorCode::BlockedPolicy,
        format!("symlink path is not allowed: {}", path.display()),
    )
}

fn map_io(error: std::io::Error) -> AppError {
    AppError::new(ErrorCode::ExecutionError, error.to_string())
}

pub fn is_link_like(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Source,
    Installed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPlatform {
    MacOsLinux,
    Windows,
}

impl PathPlatform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::MacOsLinux
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPathInputs {
    pub platform: PathPlatform,
    pub repo_root: Option<PathBuf>,
    pub resource_dir: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub skill_home_root: Option<PathBuf>,
}

impl Default for AppPathInputs {
    fn default() -> Self {
        Self {
            platform: PathPlatform::current(),
            repo_root: None,
            resource_dir: None,
            local_app_data: None,
            skill_home_root: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSourcesResolution {
    pub path: PathBuf,
    pub flat_candidate: PathBuf,
    pub nested_candidate: PathBuf,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillWorkspacePaths {
    unified_dir: PathBuf,
}

impl SkillWorkspacePaths {
    pub fn new(unified_dir: PathBuf) -> Self {
        Self { unified_dir }
    }

    pub fn unified_dir(&self) -> &Path {
        &self.unified_dir
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.unified_dir.join("_backup")
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.unified_dir.join("_trash")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    mode: AppMode,
    platform: PathPlatform,
    user_home: PathBuf,
    skill_home_root: PathBuf,
    data_root: PathBuf,
    repo_root: PathBuf,
    resource_dir: PathBuf,
    warning: Option<String>,
    config_override: Option<PathBuf>,
    unified_dir_override: Option<PathBuf>,
    profile_override: Option<String>,
    dsh_home_override: Option<PathBuf>,
}

impl AppPaths {
    /// Detect paths from explicit inputs. This never reads cwd or real env.
    pub fn detect(mode: AppMode, inputs: AppPathInputs, home_root: PathBuf) -> Self {
        let user_home = absolute_lexical(&home_root).unwrap_or(home_root);
        let skill_home_root = inputs
            .skill_home_root
            .as_deref()
            .and_then(|path| absolute_lexical(path).ok())
            .unwrap_or_else(|| user_home.clone());
        let default_repo = default_repo_root();
        let repo_root = inputs
            .repo_root
            .as_deref()
            .and_then(|path| absolute_lexical(path).ok())
            .unwrap_or(default_repo);
        let (data_root, resource_dir) = match mode {
            AppMode::Source => (
                repo_root.join("data"),
                inputs
                    .resource_dir
                    .unwrap_or_else(|| repo_root.join("resources")),
            ),
            AppMode::Installed => {
                let root = match inputs.platform {
                    PathPlatform::Windows => inputs
                        .local_app_data
                        .unwrap_or_else(|| user_home.join("AppData").join("Local"))
                        .join("skill-mcp-studio"),
                    PathPlatform::MacOsLinux => user_home
                        .join(".local")
                        .join("share")
                        .join("skill-mcp-studio"),
                };
                (
                    root,
                    inputs.resource_dir.unwrap_or_else(default_resource_dir),
                )
            }
        };
        Self {
            mode,
            platform: inputs.platform,
            user_home,
            skill_home_root,
            data_root,
            repo_root,
            resource_dir,
            warning: None,
            config_override: None,
            unified_dir_override: None,
            profile_override: None,
            dsh_home_override: None,
        }
    }

    /// Resolve runtime paths from the process environment. Tests must use `detect`.
    pub fn from_env(requested_mode: AppMode) -> Self {
        let user_home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let skill_home_root = std::env::var_os("SKILL_MCP_STUDIO_HOME").map(PathBuf::from);
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        let sms_dev = std::env::var("SMS_DEV").ok();
        let (mode, warning) =
            effective_mode(requested_mode, sms_dev.as_deref(), cfg!(debug_assertions));
        let resource_dir = if mode == AppMode::Installed {
            current_executable_resource_dir()
        } else {
            None
        };
        let inputs = AppPathInputs {
            platform: PathPlatform::current(),
            repo_root: None,
            resource_dir,
            local_app_data,
            skill_home_root,
        };
        let mut paths = Self::detect(mode, inputs, user_home);
        paths.warning = warning;
        paths
    }

    pub fn mode(&self) -> AppMode {
        self.mode
    }

    pub fn platform(&self) -> PathPlatform {
        self.platform
    }

    pub fn home_root(&self) -> &Path {
        &self.skill_home_root
    }

    pub fn user_home(&self) -> &Path {
        &self.user_home
    }

    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    pub fn with_config_override(mut self, path: Option<PathBuf>) -> Self {
        self.config_override = path;
        self
    }

    pub fn with_unified_dir_override(mut self, path: Option<PathBuf>) -> Self {
        self.unified_dir_override = path;
        self
    }

    pub fn with_profile_override(mut self, profile: Option<String>) -> Self {
        self.profile_override = profile;
        self
    }

    pub fn with_dsh_home_override(mut self, path: Option<PathBuf>) -> Self {
        self.dsh_home_override = path;
        self
    }

    pub fn config_override(&self) -> Option<&Path> {
        self.config_override.as_deref()
    }

    pub fn unified_dir_override(&self) -> Option<&Path> {
        self.unified_dir_override.as_deref()
    }

    pub fn profile_override(&self) -> Option<&str> {
        self.profile_override.as_deref()
    }

    pub fn dsh_home_override(&self) -> Option<&Path> {
        self.dsh_home_override.as_deref()
    }

    pub fn config_path(&self) -> PathBuf {
        if let Some(path) = &self.config_override {
            return path.clone();
        }
        match self.mode {
            AppMode::Source => self.repo_root.join("config.yaml"),
            AppMode::Installed => self.data_root.join("config.yaml"),
        }
    }

    pub fn local_overrides_path(&self) -> PathBuf {
        self.data_path("local_overrides.yaml")
    }

    pub fn discovered_tools_path(&self) -> PathBuf {
        self.data_path("discovered_tools.yaml")
    }

    pub fn market_sources_path(&self) -> PathBuf {
        self.data_path("market_sources.yaml")
    }

    pub fn git_sources_resolution(&self) -> GitSourcesResolution {
        match self.mode {
            AppMode::Source => {
                let flat = self.data_root.join("git_sources.yaml");
                GitSourcesResolution {
                    path: flat.clone(),
                    flat_candidate: flat.clone(),
                    nested_candidate: flat,
                    conflict: false,
                }
            }
            AppMode::Installed => {
                let flat = self.data_root.join("git_sources.yaml");
                let nested = self.data_root.join("data").join("git_sources.yaml");
                let flat_exists = flat.is_file();
                let nested_exists = nested.is_file();
                let path = if flat_exists {
                    flat.clone()
                } else {
                    nested.clone()
                };
                GitSourcesResolution {
                    path,
                    flat_candidate: flat,
                    nested_candidate: nested,
                    conflict: flat_exists && nested_exists,
                }
            }
        }
    }

    pub fn git_sources_path(&self) -> PathBuf {
        self.git_sources_resolution().path
    }

    pub fn skill_versions_path(&self) -> PathBuf {
        self.data_path("skill_versions.json")
    }

    pub fn skill_upgrade_backups_dir(&self) -> PathBuf {
        self.data_dir("skill_backups")
    }

    pub fn dsh_profile_backups_dir(&self) -> PathBuf {
        self.data_dir("dsh_profile_backups")
    }

    pub fn ai_config_path(&self) -> PathBuf {
        self.data_path("ai_config.json")
    }

    pub fn ai_prefs_path(&self) -> PathBuf {
        self.data_path("ai_prefs.json")
    }

    pub fn ai_images_dir(&self) -> PathBuf {
        self.data_dir("ai_images")
    }

    pub fn model_specs_cache_path(&self) -> PathBuf {
        self.data_path("model_specs_cache.json")
    }

    pub fn github_token_path(&self) -> PathBuf {
        self.data_path("github_token")
    }

    pub fn webdav_config_path(&self) -> PathBuf {
        self.data_path("webdav_config.yaml")
    }

    pub fn webdav_credential_path(&self) -> PathBuf {
        self.data_path("webdav_credential")
    }

    pub fn operations_log_path(&self) -> PathBuf {
        self.data_path("operations.log")
    }

    pub fn click_log_path(&self) -> PathBuf {
        self.data_path("click_events.log")
    }

    pub fn last_snapshot_path(&self) -> PathBuf {
        self.data_path("last_snapshot.yaml")
    }

    pub fn ignored_changes_path(&self) -> PathBuf {
        self.data_path("ignored_changes.yaml")
    }

    pub fn state_path(&self) -> PathBuf {
        self.data_path("state.yaml")
    }

    pub fn cleanup_state_path(&self) -> PathBuf {
        self.data_path("skill_cleanup_state.yaml")
    }

    pub fn shared_rules_path(&self) -> PathBuf {
        self.data_path("shared_rules.md")
    }

    pub fn shared_rules_settings_path(&self) -> PathBuf {
        self.data_path("shared_rules_settings.json")
    }

    pub fn market_avatars_dir(&self) -> PathBuf {
        self.data_dir("market_avatars")
    }

    pub fn market_check_cache_path(&self) -> PathBuf {
        self.data_path("market_check_cache.json")
    }

    pub fn market_descriptions_path(&self) -> PathBuf {
        self.data_path("market_descriptions.json")
    }

    pub fn market_featured_path(&self) -> PathBuf {
        self.data_path("market_featured.json")
    }

    pub fn mcp_market_featured_path(&self) -> PathBuf {
        self.data_path("mcp_market_featured.json")
    }

    pub fn mcp_market_index_path(&self) -> PathBuf {
        self.data_path("mcp_market_index.json")
    }

    pub fn dsh_market_catalog_path(&self) -> PathBuf {
        self.data_path("dsh_market_catalog.json")
    }

    pub fn report_path(&self) -> PathBuf {
        match self.mode {
            AppMode::Source => self.repo_root.join("scan-report.md"),
            AppMode::Installed => self.data_root.join("scan-report.md"),
        }
    }

    pub fn transaction_log_dir(&self) -> PathBuf {
        self.data_dir("transactions")
    }

    pub fn locales_dir(&self) -> PathBuf {
        self.data_dir("locales")
    }

    pub fn resource_dir(&self) -> &Path {
        &self.resource_dir
    }

    pub fn skill_workspace_paths(&self, unified_dir: PathBuf) -> SkillWorkspacePaths {
        SkillWorkspacePaths::new(unified_dir)
    }

    fn data_path(&self, name: &str) -> PathBuf {
        self.data_root.join(name)
    }

    fn data_dir(&self, name: &str) -> PathBuf {
        self.data_root.join(name)
    }
}

/// `SMS_DEV=1` only affects debug/test builds; release ignores it with a warning.
pub fn effective_mode(
    requested: AppMode,
    sms_dev: Option<&str>,
    debug_build: bool,
) -> (AppMode, Option<String>) {
    if sms_dev == Some("1") {
        if debug_build {
            (AppMode::Source, None)
        } else {
            (
                requested,
                Some("SMS_DEV=1 ignored in release builds".to_string()),
            )
        }
    } else {
        (requested, None)
    }
}

fn default_repo_root() -> PathBuf {
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    dunce::canonicalize(&candidate).unwrap_or(candidate)
}

fn default_resource_dir() -> PathBuf {
    default_repo_root().join("resources")
}

/// Resolve an installed resource directory from the executable layout.
///
/// Bundled CLIs live in `<resource_dir>/binaries/`, while the macOS GUI
/// executable lives in `Contents/MacOS` and uses `Contents/Resources`.
pub fn resource_dir_for_executable(executable: &Path) -> Option<PathBuf> {
    let executable_dir = executable.parent()?;
    if executable_dir.as_os_str().is_empty() {
        return None;
    }
    let name = executable_dir.file_name()?.to_string_lossy();
    if name.eq_ignore_ascii_case("binaries") {
        return executable_dir
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf);
    }
    if name.eq_ignore_ascii_case("macos") {
        return executable_dir
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(|contents| contents.join("Resources"));
    }
    Some(executable_dir.to_path_buf())
}

fn current_executable_resource_dir() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let executable = dunce::canonicalize(&executable).unwrap_or(executable);
    resource_dir_for_executable(&executable)
}

pub trait PathDialog: Send + Sync {
    fn pick(&self, request: &SelectPathRequest) -> Result<Option<PathBuf>, AppError>;
}

#[doc(hidden)]
pub struct FakePathDialog {
    responses: Mutex<VecDeque<Result<Option<PathBuf>, AppError>>>,
}

impl FakePathDialog {
    pub fn new() -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
        }
    }

    pub fn push_path(&self, path: PathBuf) {
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(Ok(Some(path)));
    }

    pub fn push_cancel(&self) {
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(Ok(None));
    }

    pub fn push_error(&self, error: AppError) {
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(Err(error));
    }
}

impl Default for FakePathDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl PathDialog for FakePathDialog {
    fn pick(&self, _request: &SelectPathRequest) -> Result<Option<PathBuf>, AppError> {
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or(Ok(None))
    }
}

#[derive(Debug, Clone)]
struct PathGrantRecord {
    path: PathBuf,
    scope: PathScope,
    mode: PathGrantMode,
    expires_at: DateTime<Utc>,
}

pub struct PathGrantRegistry {
    ttl: Duration,
    clock: Arc<dyn Clock>,
    nonce: [u8; 16],
    grants: Mutex<HashMap<String, PathGrantRecord>>,
}

impl PathGrantRegistry {
    pub fn new(ttl: Duration, clock: Arc<dyn Clock>) -> Self {
        let mut nonce = [0_u8; 16];
        OsRng.fill_bytes(&mut nonce);
        Self {
            ttl,
            clock,
            nonce,
            grants: Mutex::new(HashMap::new()),
        }
    }

    pub fn select_with(
        &self,
        dialog: &dyn PathDialog,
        request: SelectPathRequest,
    ) -> Result<SelectPathResponse, AppError> {
        match dialog.pick(&request)? {
            Some(path) => Ok(SelectPathResponse {
                selected: Some(self.issue(path, &request)?),
            }),
            None => Ok(SelectPathResponse { selected: None }),
        }
    }

    pub fn issue(
        &self,
        dialog_path: PathBuf,
        request: &SelectPathRequest,
    ) -> Result<SelectedPath, AppError> {
        let path = canonicalize_grant_path(&dialog_path, request.mode)?;
        let expires_at = self
            .clock
            .now()
            .checked_add_signed(self.ttl_chrono())
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "token ttl overflow"))?;
        let mut random = [0_u8; 24];
        OsRng.fill_bytes(&mut random);
        let token_value = format!("pg1_{}_{}", hex::encode(self.nonce), hex::encode(random));
        let token = PathGrantToken::from_registry_value(token_value.clone());
        let label = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("selected")
            .to_string();
        {
            let mut grants = self
                .grants
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = self.clock.now();
            grants.retain(|_, record| record.expires_at > now);
            grants.insert(
                token_value,
                PathGrantRecord {
                    path,
                    scope: request.scope,
                    mode: request.mode,
                    expires_at,
                },
            );
        }
        Ok(SelectedPath {
            token,
            scope: request.scope,
            label,
            expires_at,
        })
    }

    pub fn resolve(
        &self,
        token: &PathGrantToken,
        expected_scope: PathScope,
        expected_mode: PathGrantMode,
    ) -> Result<PolicyPath, AppError> {
        let mut grants = self
            .grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = self.clock.now();
        let Some(record) = grants.get(token.as_str()).cloned() else {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "unknown or already consumed path grant",
            ));
        };
        if record.expires_at <= now {
            grants.remove(token.as_str());
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "path grant has expired",
            ));
        }
        if record.scope != expected_scope || record.mode != expected_mode {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "path grant scope or mode does not match",
            ));
        }
        Ok(PolicyPath::from_backend_path(record.path))
    }

    pub fn consume(&self, token: &PathGrantToken) -> Result<(), AppError> {
        let mut grants = self
            .grants
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = self.clock.now();
        let Some(record) = grants.get(token.as_str()).cloned() else {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "unknown or already consumed path grant",
            ));
        };
        if record.expires_at <= now {
            grants.remove(token.as_str());
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "path grant has expired",
            ));
        }
        grants.remove(token.as_str());
        Ok(())
    }

    fn ttl_chrono(&self) -> chrono::Duration {
        chrono::Duration::from_std(self.ttl).unwrap_or_else(|_| chrono::Duration::days(365))
    }
}

fn canonicalize_grant_path(path: &Path, mode: PathGrantMode) -> Result<PathBuf, AppError> {
    if !path.is_absolute() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "selected path must be absolute",
        ));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "selected path must not contain parent traversal",
        ));
    }
    let lexical = absolute_lexical(path)?;
    if is_forbidden_root(&lexical) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "selected path is a forbidden system root",
        ));
    }
    let canonical = match mode {
        PathGrantMode::Directory => {
            let canonical = canonicalize(&lexical).map_err(|_| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "selected directory does not exist",
                )
            })?;
            if !canonical.is_dir() {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "selected path is not a directory",
                ));
            }
            canonical
        }
        PathGrantMode::File => {
            if std::fs::symlink_metadata(&lexical).is_ok() {
                let canonical = canonicalize(&lexical).map_err(|_| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "selected file cannot be resolved",
                    )
                })?;
                if !canonical.is_file() {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "selected path is not a regular file",
                    ));
                }
                canonical
            } else {
                let parent = lexical.parent().ok_or_else(|| {
                    AppError::new(ErrorCode::InvalidArgument, "selected file has no parent")
                })?;
                let canonical_parent = canonicalize(parent).map_err(|_| {
                    AppError::new(
                        ErrorCode::InvalidArgument,
                        "selected file parent directory does not exist",
                    )
                })?;
                let name = lexical.file_name().ok_or_else(|| {
                    AppError::new(ErrorCode::InvalidArgument, "selected file has no name")
                })?;
                canonical_parent.join(name)
            }
        }
    };
    if is_forbidden_root(&canonical) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "selected path resolves to a forbidden system root",
        ));
    }
    Ok(canonical)
}

fn is_forbidden_root(path: &Path) -> bool {
    if path.parent().is_none() {
        return true;
    }
    #[cfg(unix)]
    {
        const FORBIDDEN: &[&str] = &[
            "/etc", "/usr", "/bin", "/sbin", "/System", "/dev", "/proc", "/sys",
        ];
        if FORBIDDEN
            .iter()
            .any(|root| path == Path::new(*root) || path.starts_with(*root))
        {
            return true;
        }
    }
    #[cfg(windows)]
    {
        let text = path.to_string_lossy().to_ascii_lowercase();
        if text.starts_with("c:\\windows")
            || text.starts_with("c:\\program files")
            || text.starts_with("c:\\program files (x86)")
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_directory_components() {
        let roots = AllowedRoots::new([PathBuf::from("/tmp")]);
        let policy = PathPolicy::new(roots, SymlinkPolicy::RejectSymlink);
        let error = policy
            .validate(Path::new("/tmp/../etc/passwd"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }
}
