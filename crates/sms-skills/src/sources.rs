use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sms_config::{
    load_git_sources as load_config_git_sources, save_git_sources as save_config_git_sources,
    YamlWriteResult,
};
use sms_contracts::snapshot::{
    GitOperationSummary, GitSourceDiscovery, GitSourceItem, GitSourceResult, GitSourcesResult,
    GitSourcesView,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::{AppPaths, GitSourcesResolution};
use sms_foundation::{
    build_npx_skills_args, validate_npx_skills_fallback, CancellationToken, EnvPolicy,
    ProcessOutput, ProcessRunner, ProcessSpec,
};
use walkdir::WalkDir;

pub use sms_foundation::SKILLS_PACKAGE_SPEC;

pub const SKILLS_NPM_REGISTRY: &str = "https://registry.npmjs.org/";
pub const SKILLS_NPM_INTEGRITY: &str =
    "sha512-m0OKHHFiRXwI5D3TpzeBT8Fvt8fVumEcyLIS05gvN5IVDQ3f2zfbfPxPeBQDRC+7jHNnPks9+1N5P5HHWG+a9Q==";

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "__pycache__",
    "dist",
    "build",
    ".venv",
    "venv",
    "_trash",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSourceEntry {
    pub id: String,
    pub label: String,
    pub path: String,
    pub enabled: bool,
    pub primary: bool,
}

impl GitSourceEntry {
    pub fn from_value(value: &Value) -> Result<Self, AppError> {
        let object = value.as_object().ok_or_else(|| {
            AppError::new(ErrorCode::ConfigError, "Git source entry must be an object")
        })?;
        let path = object
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if path.is_empty() {
            return Err(AppError::new(
                ErrorCode::ConfigError,
                "Git source entry is missing path",
            ));
        }
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| derive_id(Path::new(&path)));
        let label = object
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        Ok(Self {
            id,
            label,
            path,
            enabled: object
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            primary: object
                .get("primary")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    pub fn to_value(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_string(), Value::String(self.id.clone()));
        object.insert("label".to_string(), Value::String(self.label.clone()));
        object.insert("path".to_string(), Value::String(self.path.clone()));
        object.insert("enabled".to_string(), Value::Bool(self.enabled));
        if self.primary {
            object.insert("primary".to_string(), Value::Bool(true));
        }
        Value::Object(object)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSourceSaveResult {
    pub action: String,
    pub entry: Option<GitSourceEntry>,
    pub write: YamlWriteResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitSkillsDiscovery {
    pub top_level: Vec<String>,
    pub nested: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitSourceInspect {
    pub path: String,
    pub exists: bool,
    pub is_repo: bool,
    pub branch: String,
    pub head: String,
    pub remote: String,
    pub dirty: bool,
    pub dirty_files: usize,
    pub ahead: u32,
    pub behind: u32,
    pub upstream: String,
    pub skill_count: u32,
    pub nested_count: u32,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatusFile {
    pub code: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommitStatus {
    pub ok: bool,
    pub path: String,
    pub branch: String,
    pub dirty: bool,
    pub files: Vec<GitStatusFile>,
    pub counts: BTreeMap<String, usize>,
    pub total: usize,
    pub error: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitPullMode {
    FfOnly,
    Merge,
}

impl GitPullMode {
    pub fn parse(value: &str) -> Result<Self, AppError> {
        match value {
            "ff-only" | "ff_only" | "ffonly" => Ok(Self::FfOnly),
            "merge" => Ok(Self::Merge),
            _ => Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("unknown git pull mode: {value}"),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::FfOnly => "ff-only",
            Self::Merge => "merge",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitSyncOptions {
    pub remote: String,
    pub pull_mode: GitPullMode,
    pub dry_run: bool,
    pub only: Vec<String>,
    pub message: String,
    pub refresh: bool,
}

impl Default for GitSyncOptions {
    fn default() -> Self {
        Self {
            remote: "origin".to_string(),
            pull_mode: GitPullMode::FfOnly,
            dry_run: false,
            only: Vec::new(),
            message: String::new(),
            refresh: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RepoSnapshot {
    pub ok: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub upstream_time: Option<String>,
    pub changed: BTreeSet<String>,
    pub dirty: BTreeSet<String>,
    pub error: String,
    pub stale: bool,
    pub stale_reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpgradeFailure {
    pub failure: String,
    pub fallback_args: Vec<String>,
}

pub fn git_sources_resolution(paths: &AppPaths) -> GitSourcesResolution {
    paths.git_sources_resolution()
}

pub fn load_git_sources(paths: &AppPaths) -> Result<Vec<GitSourceEntry>, AppError> {
    let values = load_config_git_sources(paths)?;
    values.iter().map(GitSourceEntry::from_value).collect()
}

pub fn save_git_sources(
    paths: &AppPaths,
    sources: &[GitSourceEntry],
    dry_run: bool,
) -> Result<YamlWriteResult, AppError> {
    let values: Vec<Value> = sources.iter().map(GitSourceEntry::to_value).collect();
    save_config_git_sources(paths, &values, dry_run)
}

pub fn derive_id(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("source")
        .to_string()
}

pub fn primary_source(sources: &[GitSourceEntry]) -> Option<&GitSourceEntry> {
    sources.iter().find(|source| source.primary)
}

pub fn unified_dir_from_sources(paths: &AppPaths, sources: &[GitSourceEntry]) -> PathBuf {
    if let Some(primary) = primary_source(sources) {
        if !primary.path.trim().is_empty() {
            return PathBuf::from(&primary.path);
        }
    }
    paths.home_root().join(".skills-manager").join("skills")
}

fn normalize_source_path(paths: &AppPaths, raw: &Path) -> PathBuf {
    let text = raw.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return PathBuf::new();
    }
    if trimmed == "~" {
        return paths.user_home().to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return paths.user_home().join(rest);
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        path
    } else {
        std::path::absolute(&path).unwrap_or(path)
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[allow(clippy::too_many_arguments)]
pub async fn add_source(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    target: &Path,
    source_id: Option<&str>,
    label: Option<&str>,
    enabled: bool,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GitSourceSaveResult, AppError> {
    let resolved = normalize_source_path(paths, target);
    if resolved.as_os_str().is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "Git source path is empty",
        ));
    }
    if !resolved.is_dir() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("directory does not exist: {}", resolved.display()),
        ));
    }
    if !is_git_repo(runner, &resolved, cancel).await {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!("not a git repository: {}", resolved.display()),
        ));
    }
    let id = source_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_id(&resolved));
    if id.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "cannot derive git source id; provide source_id explicitly",
        ));
    }
    let mut sources = load_git_sources(paths)?;
    let resolved_text = path_string(&resolved);
    if let Some(existing) = sources.iter().find(|source| source.id == id) {
        let message = if normalize_source_path(paths, Path::new(&existing.path)) == resolved {
            format!("directory is already registered as source {id}")
        } else {
            format!("source id {id} is already used by {}", existing.path)
        };
        return Err(AppError::new(ErrorCode::InvalidArgument, message));
    }
    let entry = GitSourceEntry {
        id: id.clone(),
        label: label
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&id)
            .to_string(),
        path: resolved_text,
        enabled,
        primary: false,
    };
    sources.push(entry.clone());
    let write = save_git_sources(paths, &sources, dry_run)?;
    Ok(GitSourceSaveResult {
        action: "added".to_string(),
        entry: Some(entry),
        write,
    })
}

pub fn remove_source(
    paths: &AppPaths,
    source_id: &str,
    dry_run: bool,
) -> Result<Option<YamlWriteResult>, AppError> {
    let mut sources = load_git_sources(paths)?;
    let before = sources.len();
    sources.retain(|source| source.id != source_id);
    if sources.len() == before {
        return Ok(None);
    }
    save_git_sources(paths, &sources, dry_run).map(Some)
}

#[allow(clippy::too_many_arguments)]
pub async fn update_source(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    source_id: &str,
    label: Option<&str>,
    enabled: Option<bool>,
    new_path: Option<&Path>,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<Option<GitSourceSaveResult>, AppError> {
    let mut sources = load_git_sources(paths)?;
    let Some(index) = sources.iter().position(|source| source.id == source_id) else {
        return Ok(None);
    };
    if let Some(label) = label {
        sources[index].label = label.trim().to_string();
    }
    if let Some(enabled) = enabled {
        sources[index].enabled = enabled;
    }
    if let Some(new_path) = new_path {
        let resolved = normalize_source_path(paths, new_path);
        if !resolved.is_dir() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("directory does not exist: {}", resolved.display()),
            ));
        }
        if !is_git_repo(runner, &resolved, cancel).await {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                format!("not a git repository: {}", resolved.display()),
            ));
        }
        sources[index].path = path_string(&resolved);
    }
    let entry = sources[index].clone();
    let write = save_git_sources(paths, &sources, dry_run)?;
    Ok(Some(GitSourceSaveResult {
        action: "updated".to_string(),
        entry: Some(entry),
        write,
    }))
}

pub fn set_primary_source(
    paths: &AppPaths,
    source_id: &str,
    dry_run: bool,
) -> Result<Option<GitSourceSaveResult>, AppError> {
    let mut sources = load_git_sources(paths)?;
    let Some(index) = sources.iter().position(|source| source.id == source_id) else {
        return Ok(None);
    };
    for (position, source) in sources.iter_mut().enumerate() {
        if position == index {
            source.primary = true;
            source.enabled = true;
        } else {
            source.primary = false;
        }
    }
    let entry = sources[index].clone();
    let write = save_git_sources(paths, &sources, dry_run)?;
    Ok(Some(GitSourceSaveResult {
        action: "set-primary".to_string(),
        entry: Some(entry),
        write,
    }))
}

pub async fn adopt_unified_dir(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    unified_dir: Option<&Path>,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GitSourceSaveResult, AppError> {
    let sources = load_git_sources(paths)?;
    if !sources.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!(
                "already configured with {} git source(s); automatic adoption skipped",
                sources.len()
            ),
        ));
    }
    let candidate = unified_dir
        .map(|path| normalize_source_path(paths, path))
        .unwrap_or_else(|| paths.home_root().join(".skills-manager").join("skills"));
    if !candidate.is_dir() || !is_git_repo(runner, &candidate, cancel).await {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            format!(
                "unified directory is not a git workspace: {}",
                candidate.display()
            ),
        ));
    }
    let id = derive_id(&candidate);
    let entry = GitSourceEntry {
        id,
        label: String::new(),
        path: path_string(&candidate),
        enabled: true,
        primary: true,
    };
    let mut entry = entry;
    if entry.label.is_empty() {
        entry.label = entry.id.clone();
    }
    let write = save_git_sources(paths, std::slice::from_ref(&entry), dry_run)?;
    Ok(GitSourceSaveResult {
        action: "adopted".to_string(),
        entry: Some(entry),
        write,
    })
}

async fn run_git(
    runner: &dyn ProcessRunner,
    cwd: &Path,
    args: &[String],
    timeout: Duration,
    cancel: &CancellationToken,
) -> (i32, String, String) {
    let mut spec = ProcessSpec::new("git");
    spec.args = args.to_vec();
    spec.cwd = Some(cwd.to_path_buf());
    spec.env = EnvPolicy::minimal();
    spec.timeout = timeout;
    match runner.run(spec, cancel.child_token()).await {
        Ok(output) => (
            output.status.unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ),
        Err(error) => (127, String::new(), error.message),
    }
}

fn git_args(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

fn first_line(text: &str) -> String {
    text.trim()
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

pub async fn is_git_repo(
    runner: &dyn ProcessRunner,
    path: &Path,
    cancel: &CancellationToken,
) -> bool {
    if !path.is_dir() {
        return false;
    }
    let (code, stdout, _stderr) = run_git(
        runner,
        path,
        &git_args(&["rev-parse", "--is-inside-work-tree"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    code == 0 && stdout.trim() == "true"
}

pub async fn is_repo(runner: &dyn ProcessRunner, path: &Path, cancel: &CancellationToken) -> bool {
    is_git_repo(runner, path, cancel).await
}

pub async fn current_branch(
    runner: &dyn ProcessRunner,
    path: &Path,
    cancel: &CancellationToken,
) -> String {
    let (code, stdout, _) = run_git(
        runner,
        path,
        &git_args(&["rev-parse", "--abbrev-ref", "HEAD"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code == 0 {
        stdout.trim().to_string()
    } else {
        String::new()
    }
}

pub async fn remote_url(
    runner: &dyn ProcessRunner,
    path: &Path,
    remote: &str,
    cancel: &CancellationToken,
) -> String {
    let args = vec![
        "remote".to_string(),
        "get-url".to_string(),
        remote.to_string(),
    ];
    let (code, stdout, _) = run_git(runner, path, &args, Duration::from_secs(20), cancel).await;
    if code == 0 {
        stdout.trim().to_string()
    } else {
        String::new()
    }
}

pub async fn head_commit(
    runner: &dyn ProcessRunner,
    path: &Path,
    short: bool,
    cancel: &CancellationToken,
) -> String {
    let mut args = vec!["rev-parse".to_string()];
    if short {
        args.push("--short".to_string());
    }
    args.push("HEAD".to_string());
    let (code, stdout, _) = run_git(runner, path, &args, Duration::from_secs(20), cancel).await;
    if code == 0 {
        stdout.trim().to_string()
    } else {
        String::new()
    }
}

pub fn discover_git_skills(path: &Path) -> GitSkillsDiscovery {
    let mut result = GitSkillsDiscovery::default();
    if !path.is_dir() {
        return result;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return result;
    };
    let mut top_names = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
            continue;
        }
        let full = entry.path();
        if !full.is_dir() {
            continue;
        }
        if full.join("SKILL.md").is_file() {
            result.top_level.push(name.clone());
        }
        top_names.push(name);
    }
    result.top_level.sort();
    top_names.sort();
    for top in top_names {
        if result.top_level.contains(&top) {
            continue;
        }
        let base = path.join(&top);
        let mut found = Vec::new();
        for entry in WalkDir::new(&base)
            .follow_links(false)
            .min_depth(1)
            .into_iter()
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                let name = entry.file_name().to_string_lossy();
                !name.starts_with('.') && !SKIP_DIRS.contains(&name.as_ref())
            })
            .flatten()
        {
            if entry.path().join("SKILL.md").is_file() {
                if let Ok(relative) = entry.path().strip_prefix(path) {
                    found.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        if !found.is_empty() {
            found.sort();
            result.nested.insert(top, found);
        }
    }
    result
}

pub async fn discover_git_source(
    runner: &dyn ProcessRunner,
    raw_path: &Path,
    cancel: &CancellationToken,
) -> GitSourceDiscovery {
    let path = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        std::path::absolute(raw_path).unwrap_or_else(|_| raw_path.to_path_buf())
    };
    let is_repo = is_git_repo(runner, &path, cancel).await;
    if !is_repo {
        return GitSourceDiscovery {
            branch: None,
            is_git_repo: false,
            path: path_string(&path),
            remote: None,
            skills: Vec::new(),
            suggested_id: None,
        };
    }
    let branch = current_branch(runner, &path, cancel).await;
    let remote = remote_url(runner, &path, "origin", cancel).await;
    GitSourceDiscovery {
        branch: (!branch.is_empty()).then_some(branch),
        is_git_repo: true,
        path: path_string(&path),
        remote: (!remote.is_empty()).then_some(remote),
        skills: discover_git_skills(&path).top_level,
        suggested_id: Some(derive_id(&path)),
    }
}

pub async fn inspect_source(
    runner: &dyn ProcessRunner,
    raw_path: &Path,
    count_skills: bool,
    cancel: &CancellationToken,
) -> GitSourceInspect {
    let path = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        std::path::absolute(raw_path).unwrap_or_else(|_| raw_path.to_path_buf())
    };
    let mut result = GitSourceInspect {
        path: path_string(&path),
        exists: path.is_dir(),
        is_repo: false,
        branch: String::new(),
        head: String::new(),
        remote: String::new(),
        dirty: false,
        dirty_files: 0,
        ahead: 0,
        behind: 0,
        upstream: String::new(),
        skill_count: 0,
        nested_count: 0,
        error: String::new(),
    };
    if !result.exists {
        result.error = "目录不存在".to_string();
        return result;
    }
    if !is_git_repo(runner, &path, cancel).await {
        result.error = "不是 git 仓库".to_string();
        return result;
    }
    result.is_repo = true;
    result.branch = current_branch(runner, &path, cancel).await;
    result.head = head_commit(runner, &path, true, cancel).await;
    result.remote = remote_url(runner, &path, "origin", cancel).await;

    let (code, status_out, _) = run_git(
        runner,
        &path,
        &git_args(&["status", "--porcelain"]),
        Duration::from_secs(30),
        cancel,
    )
    .await;
    if code == 0 {
        let lines = status_out
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count();
        result.dirty_files = lines;
        result.dirty = lines > 0;
    }
    let (code, upstream, _) = run_git(
        runner,
        &path,
        &git_args(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code == 0 && !upstream.trim().is_empty() {
        result.upstream = upstream.trim().to_string();
        let range = format!("HEAD...{}", result.upstream);
        let (code, counts, _) = run_git(
            runner,
            &path,
            &[
                "rev-list".to_string(),
                "--left-right".to_string(),
                "--count".to_string(),
                range,
            ],
            Duration::from_secs(20),
            cancel,
        )
        .await;
        if code == 0 {
            if let Some((ahead, behind)) = parse_ahead_behind(&counts) {
                result.ahead = ahead;
                result.behind = behind;
            }
        }
    }
    if count_skills {
        let found = discover_git_skills(&path);
        result.skill_count = u32::try_from(found.top_level.len()).unwrap_or(u32::MAX);
        result.nested_count =
            u32::try_from(found.nested.values().map(Vec::len).sum::<usize>()).unwrap_or(u32::MAX);
    }
    result
}

fn parse_ahead_behind(text: &str) -> Option<(u32, u32)> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 2 {
        return None;
    }
    Some((parts[0].parse().ok()?, parts[1].parse().ok()?))
}

pub async fn list_git_sources(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    include_disabled: bool,
    cancel: &CancellationToken,
) -> Result<GitSourcesView, AppError> {
    let entries = load_git_sources(paths)?;
    let mut items = Vec::new();
    for entry in entries {
        if !entry.enabled && !include_disabled {
            continue;
        }
        let inspect = inspect_source(runner, Path::new(&entry.path), true, cancel).await;
        items.push(GitSourceItem {
            ahead: inspect.ahead,
            behind: inspect.behind,
            branch: (!inspect.branch.is_empty()).then_some(inspect.branch),
            dirty: inspect.dirty,
            enabled: entry.enabled,
            id: entry.id,
            label: entry.label,
            last_checked_at: Some(Utc::now()),
            path: entry.path,
            remote: (!inspect.remote.is_empty()).then_some(inspect.remote),
            skills: inspect.skill_count,
        });
    }
    Ok(summarize_git_sources(items, None))
}

pub fn summarize_git_sources(
    sources: Vec<GitSourceItem>,
    auto_adopted: Option<GitSourceItem>,
) -> GitSourcesView {
    let total = sources.len();
    let enabled = sources.iter().filter(|item| item.enabled).count();
    let dirty = sources.iter().filter(|item| item.dirty).count();
    let ahead = sources.iter().filter(|item| item.ahead > 0).count();
    let behind = sources.iter().filter(|item| item.behind > 0).count();
    let skills = sources
        .iter()
        .map(|item| item.skills as usize)
        .sum::<usize>();
    GitSourcesView {
        ahead,
        auto_adopted,
        behind,
        dirty,
        enabled,
        skills,
        sources,
        total,
    }
}

pub async fn check_source(
    runner: &dyn ProcessRunner,
    source_id: &str,
    path: &Path,
    remote: &str,
    refresh: bool,
    cancel: &CancellationToken,
) -> GitSourceResult {
    let inspect = inspect_source(runner, path, false, cancel).await;
    if !inspect.exists || !inspect.is_repo {
        return git_result(
            source_id,
            false,
            "error",
            inspect.error,
            inspect.ahead,
            inspect.behind,
            inspect.dirty,
        );
    }
    let remote_url_value = remote_url(runner, path, remote, cancel).await;
    if remote_url_value.is_empty() {
        return git_result(
            source_id,
            false,
            "no-remote",
            format!("未配置远程「{remote}」（本地仓库无需同步）"),
            0,
            0,
            inspect.dirty,
        );
    }
    if refresh {
        let (code, _out, err) = run_git(
            runner,
            path,
            &[
                "fetch".to_string(),
                "--prune".to_string(),
                remote.to_string(),
            ],
            Duration::from_secs(180),
            cancel,
        )
        .await;
        if code != 0 {
            return git_result(
                source_id,
                false,
                "fetch-failed",
                format!("fetch 失败：{}", first_line(&err)),
                0,
                0,
                inspect.dirty,
            );
        }
    }
    let branch = current_branch(runner, path, cancel).await;
    let upstream = format!("{remote}/{branch}");
    let (code, _out, _err) = run_git(
        runner,
        path,
        &git_args(&["rev-parse", "--verify", &upstream]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code != 0 {
        return git_result(
            source_id,
            false,
            "no-upstream",
            format!("远端没有分支「{branch}」"),
            0,
            0,
            inspect.dirty,
        );
    }
    let range = format!("HEAD...{upstream}");
    let (code, counts, _err) = run_git(
        runner,
        path,
        &[
            "rev-list".to_string(),
            "--left-right".to_string(),
            "--count".to_string(),
            range,
        ],
        Duration::from_secs(20),
        cancel,
    )
    .await;
    let (ahead, behind) = if code == 0 {
        parse_ahead_behind(&counts).unwrap_or((0, 0))
    } else {
        (0, 0)
    };
    let (ok, state, message) = if behind == 0 && ahead == 0 {
        (true, "current", "已是最新".to_string())
    } else if behind > 0 && ahead == 0 {
        (true, "behind", format!("落后 {behind} 个提交（可快进）"))
    } else if ahead > 0 && behind == 0 {
        (true, "ahead", format!("领先 {ahead} 个提交（可推送）"))
    } else {
        (
            true,
            "diverged",
            format!("已分叉：领先 {ahead} / 落后 {behind}（需合并）"),
        )
    };
    git_result(source_id, ok, state, message, ahead, behind, inspect.dirty)
}

fn git_result(
    source_id: &str,
    ok: bool,
    state: &str,
    message: String,
    ahead: u32,
    behind: u32,
    dirty: bool,
) -> GitSourceResult {
    GitSourceResult {
        ahead,
        behind,
        dirty,
        id: source_id.to_string(),
        message,
        ok,
        state: state.to_string(),
    }
}

async fn dirty_lines(
    runner: &dyn ProcessRunner,
    path: &Path,
    cancel: &CancellationToken,
) -> Vec<String> {
    let (code, output, _) = run_git(
        runner,
        path,
        &git_args(&["status", "--porcelain"]),
        Duration::from_secs(30),
        cancel,
    )
    .await;
    if code != 0 {
        return Vec::new();
    }
    output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(str::to_string)
        .collect()
}

async fn rev_list_counts(
    runner: &dyn ProcessRunner,
    path: &Path,
    upstream: &str,
    cancel: &CancellationToken,
) -> Option<(u32, u32)> {
    let range = format!("HEAD...{upstream}");
    let (code, counts, _) = run_git(
        runner,
        path,
        &[
            "rev-list".to_string(),
            "--left-right".to_string(),
            "--count".to_string(),
            range,
        ],
        Duration::from_secs(20),
        cancel,
    )
    .await;
    (code == 0).then(|| parse_ahead_behind(&counts)).flatten()
}

pub async fn pull_source(
    runner: &dyn ProcessRunner,
    source_id: &str,
    path: &Path,
    remote: &str,
    mode: GitPullMode,
    dry_run: bool,
    cancel: &CancellationToken,
) -> GitSourceResult {
    if !path.is_dir() || !is_git_repo(runner, path, cancel).await {
        return git_result(
            source_id,
            false,
            "error",
            format!("不是 git 仓库：{}", path.display()),
            0,
            0,
            false,
        );
    }
    if remote_url(runner, path, remote, cancel).await.is_empty() {
        return git_result(
            source_id,
            false,
            "no-remote",
            "未配置远程，无需拉取".to_string(),
            0,
            0,
            false,
        );
    }
    let branch = current_branch(runner, path, cancel).await;
    if branch.is_empty() || branch == "HEAD" {
        return git_result(
            source_id,
            false,
            "detached",
            "处于 detached HEAD，拒绝拉取".to_string(),
            0,
            0,
            false,
        );
    }
    let upstream = format!("{remote}/{branch}");
    let dirty = dirty_lines(runner, path, cancel).await;
    if dry_run {
        let (ahead, behind) = rev_list_counts(runner, path, &upstream, cancel)
            .await
            .unwrap_or((0, 0));
        if !dirty.is_empty() {
            return git_result(
                source_id,
                false,
                "dirty",
                format!(
                    "工作区有 {} 个未提交改动，已拒绝拉取（请先提交或清理）",
                    dirty.len()
                ),
                ahead,
                behind,
                true,
            );
        }
        if ahead > 0 && mode == GitPullMode::FfOnly {
            return git_result(
                source_id,
                false,
                "diverged",
                format!(
                    "已分叉（领先 {ahead} / 落后 {behind}），快进模式拒绝；如需合并请用 --merge"
                ),
                ahead,
                behind,
                false,
            );
        }
        return git_result(
            source_id,
            true,
            "dry-run",
            format!(
                "将检查并拉取远端更新（{}，dry-run 不执行 fetch/merge）",
                mode.as_str()
            ),
            ahead,
            behind,
            false,
        );
    }

    let (code, _out, err) = run_git(
        runner,
        path,
        &[
            "fetch".to_string(),
            "--prune".to_string(),
            remote.to_string(),
        ],
        Duration::from_secs(180),
        cancel,
    )
    .await;
    if code != 0 {
        return git_result(
            source_id,
            false,
            "fetch-failed",
            format!("fetch 失败：{}", first_line(&err)),
            0,
            0,
            !dirty.is_empty(),
        );
    }
    let (ahead, behind) = rev_list_counts(runner, path, &upstream, cancel)
        .await
        .unwrap_or((0, 0));
    if behind == 0 {
        return git_result(
            source_id,
            true,
            "current",
            "已是最新，无需拉取".to_string(),
            ahead,
            0,
            !dirty.is_empty(),
        );
    }
    if !dirty.is_empty() {
        return git_result(
            source_id,
            false,
            "dirty",
            format!(
                "工作区有 {} 个未提交改动，已拒绝拉取（请先提交或清理）",
                dirty.len()
            ),
            ahead,
            behind,
            true,
        );
    }
    if ahead > 0 && mode == GitPullMode::FfOnly {
        return git_result(
            source_id,
            false,
            "diverged",
            format!("已分叉（领先 {ahead} / 落后 {behind}），快进模式拒绝；如需合并请用 --merge"),
            ahead,
            behind,
            false,
        );
    }
    let merge_args = if mode == GitPullMode::FfOnly {
        vec![
            "merge".to_string(),
            "--ff-only".to_string(),
            upstream.clone(),
        ]
    } else {
        vec![
            "merge".to_string(),
            "--no-edit".to_string(),
            upstream.clone(),
        ]
    };
    let (code, _out, err) =
        run_git(runner, path, &merge_args, Duration::from_secs(180), cancel).await;
    if code != 0 {
        let (conflict_code, conflicts, _) = run_git(
            runner,
            path,
            &git_args(&["diff", "--name-only", "--diff-filter=U"]),
            Duration::from_secs(30),
            cancel,
        )
        .await;
        let conflict_files: Vec<&str> = if conflict_code == 0 {
            conflicts
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect()
        } else {
            Vec::new()
        };
        if !conflict_files.is_empty() {
            return git_result(
                source_id,
                false,
                "conflict",
                format!("合并冲突，{} 个文件需手工解决", conflict_files.len()),
                ahead,
                behind,
                !dirty.is_empty(),
            );
        }
        return git_result(
            source_id,
            false,
            "merge-failed",
            format!("拉取失败：{}", first_line(&err)),
            ahead,
            behind,
            !dirty.is_empty(),
        );
    }
    git_result(
        source_id,
        true,
        "pulled",
        format!("已拉取 {behind} 个提交"),
        ahead,
        behind,
        false,
    )
}

pub async fn commit_status(
    runner: &dyn ProcessRunner,
    raw_path: &Path,
    cancel: &CancellationToken,
) -> GitCommitStatus {
    let path = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        std::path::absolute(raw_path).unwrap_or_else(|_| raw_path.to_path_buf())
    };
    if !is_git_repo(runner, &path, cancel).await {
        return GitCommitStatus {
            ok: false,
            path: path_string(&path),
            branch: String::new(),
            dirty: false,
            files: Vec::new(),
            counts: BTreeMap::new(),
            total: 0,
            error: format!("不是 git 仓库：{}", path.display()),
        };
    }
    let (code, output, err) = run_git(
        runner,
        &path,
        &git_args(&["status", "--porcelain"]),
        Duration::from_secs(30),
        cancel,
    )
    .await;
    if code != 0 {
        return GitCommitStatus {
            ok: false,
            path: path_string(&path),
            branch: String::new(),
            dirty: false,
            files: Vec::new(),
            counts: BTreeMap::new(),
            total: 0,
            error: format!("读取状态失败：{}", first_line(&err)),
        };
    }
    let lines: Vec<&str> = output
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let mut files = Vec::new();
    let mut counts = BTreeMap::new();
    for line in &lines {
        let bytes = line.as_bytes();
        if bytes.len() < 3 {
            continue;
        }
        let code = line[..2].to_string();
        let file_path = line[3..].to_string();
        files.push(GitStatusFile {
            code: code.clone(),
            path: file_path,
        });
        let category = if code == "??" {
            "untracked"
        } else if code.contains('R') {
            "renamed"
        } else if code.contains('A') {
            "added"
        } else if code.contains('D') {
            "deleted"
        } else {
            "modified"
        };
        *counts.entry(category.to_string()).or_insert(0) += 1;
    }
    GitCommitStatus {
        ok: true,
        path: path_string(&path),
        branch: current_branch(runner, &path, cancel).await,
        dirty: !lines.is_empty(),
        files,
        counts,
        total: lines.len(),
        error: String::new(),
    }
}

pub async fn commit_source(
    runner: &dyn ProcessRunner,
    source_id: &str,
    path: &Path,
    message: &str,
    dry_run: bool,
    cancel: &CancellationToken,
) -> GitSourceResult {
    let status = commit_status(runner, path, cancel).await;
    if !status.ok {
        return git_result(source_id, false, "error", status.error, 0, 0, false);
    }
    if !status.dirty {
        return git_result(
            source_id,
            true,
            "nothing-to-commit",
            "没有需要提交的改动".to_string(),
            0,
            0,
            false,
        );
    }
    let body = if message.trim().is_empty() {
        format!("chore: 同步技能改动（{} 个文件）", status.total)
    } else {
        message.trim().to_string()
    };
    if dry_run {
        return git_result(
            source_id,
            true,
            "dry-run",
            format!("将提交 {} 个文件", status.total),
            0,
            0,
            true,
        );
    }
    let (email_code, email, _) = run_git(
        runner,
        path,
        &git_args(&["config", "user.email"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    let (name_code, name, _) = run_git(
        runner,
        path,
        &git_args(&["config", "user.name"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if email_code != 0 || email.trim().is_empty() || name_code != 0 || name.trim().is_empty() {
        return git_result(
            source_id,
            false,
            "no-identity",
            "未配置 git 作者身份，无法提交（请先设置 user.name / user.email）".to_string(),
            0,
            0,
            true,
        );
    }
    let (code, _out, err) = run_git(
        runner,
        path,
        &git_args(&["add", "-A"]),
        Duration::from_secs(180),
        cancel,
    )
    .await;
    if code != 0 {
        return git_result(
            source_id,
            false,
            "add-failed",
            format!("暂存失败：{}", first_line(&err)),
            0,
            0,
            true,
        );
    }
    let (code, _out, err) = run_git(
        runner,
        path,
        &["commit".to_string(), "-m".to_string(), body],
        Duration::from_secs(180),
        cancel,
    )
    .await;
    if code != 0 {
        return git_result(
            source_id,
            false,
            "commit-failed",
            format!("提交失败：{}", first_line(&err)),
            0,
            0,
            true,
        );
    }
    let remaining = dirty_lines(runner, path, cancel).await.len();
    git_result(
        source_id,
        true,
        "committed",
        format!(
            "已提交 {} 个文件{}",
            status.total,
            if remaining == 0 {
                String::new()
            } else {
                format!("（仍有 {remaining} 个未提交项）")
            }
        ),
        0,
        0,
        remaining > 0,
    )
}

pub async fn push_source(
    runner: &dyn ProcessRunner,
    source_id: &str,
    path: &Path,
    remote: &str,
    dry_run: bool,
    cancel: &CancellationToken,
) -> GitSourceResult {
    if !path.is_dir() || !is_git_repo(runner, path, cancel).await {
        return git_result(
            source_id,
            false,
            "error",
            format!("不是 git 仓库：{}", path.display()),
            0,
            0,
            false,
        );
    }
    if remote_url(runner, path, remote, cancel).await.is_empty() {
        return git_result(
            source_id,
            false,
            "no-remote",
            "未配置远程，无法推送".to_string(),
            0,
            0,
            false,
        );
    }
    let branch = current_branch(runner, path, cancel).await;
    if branch.is_empty() || branch == "HEAD" {
        return git_result(
            source_id,
            false,
            "detached",
            "处于 detached HEAD，拒绝推送（请先切到分支）".to_string(),
            0,
            0,
            false,
        );
    }
    if !dry_run {
        let _ = run_git(
            runner,
            path,
            &[
                "fetch".to_string(),
                "--prune".to_string(),
                remote.to_string(),
            ],
            Duration::from_secs(180),
            cancel,
        )
        .await;
    }
    let upstream = format!("{remote}/{branch}");
    let (ahead, behind) = rev_list_counts(runner, path, &upstream, cancel)
        .await
        .unwrap_or((0, 0));
    if ahead == 0 {
        return git_result(
            source_id,
            true,
            "nothing-to-push",
            "没有需要推送的提交".to_string(),
            0,
            behind,
            false,
        );
    }
    if behind > 0 {
        return git_result(
            source_id,
            false,
            "behind",
            format!("远端有 {behind} 个本地没有的提交，请先拉取再推送"),
            ahead,
            behind,
            false,
        );
    }
    if dry_run {
        return git_result(
            source_id,
            true,
            "dry-run",
            format!("将推送 {ahead} 个提交到 {remote}/{branch}"),
            ahead,
            0,
            false,
        );
    }
    let (code, _out, err) = run_git(
        runner,
        path,
        &["push".to_string(), remote.to_string(), branch.clone()],
        Duration::from_secs(300),
        cancel,
    )
    .await;
    if code != 0 {
        return git_result(
            source_id,
            false,
            "push-failed",
            format!("推送失败：{}", first_line(&err)),
            ahead,
            0,
            false,
        );
    }
    git_result(
        source_id,
        true,
        "pushed",
        format!("已推送 {ahead} 个提交到 {remote}/{branch}"),
        ahead,
        0,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn clone_source(
    runner: &dyn ProcessRunner,
    url: &str,
    target: &Path,
    source_id: Option<&str>,
    branch: Option<&str>,
    depth: Option<u32>,
    dry_run: bool,
    cancel: &CancellationToken,
) -> GitSourceResult {
    let dest = if target.is_absolute() {
        target.to_path_buf()
    } else {
        std::path::absolute(target).unwrap_or_else(|_| target.to_path_buf())
    };
    let sid = source_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_id(&dest));
    if url.trim().is_empty() {
        return git_result(
            &sid,
            false,
            "error",
            "未指定仓库地址".to_string(),
            0,
            0,
            false,
        );
    }
    if dest.as_os_str().is_empty() {
        return git_result(
            &sid,
            false,
            "error",
            "未指定目标目录".to_string(),
            0,
            0,
            false,
        );
    }
    if dest.exists() {
        let non_empty = if dest.is_dir() {
            fs::read_dir(&dest)
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(true)
        } else {
            true
        };
        if non_empty {
            return git_result(
                &sid,
                false,
                "error",
                format!("目标目录已存在且非空：{}", dest.display()),
                0,
                0,
                false,
            );
        }
    }
    if dry_run {
        return git_result(
            &sid,
            true,
            "dry-run",
            format!("将 clone {url} → {}", dest.display()),
            0,
            0,
            false,
        );
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    if let Err(error) = fs::create_dir_all(parent) {
        return git_result(
            &sid,
            false,
            "error",
            format!("无法创建父目录：{error}"),
            0,
            0,
            false,
        );
    }
    let mut args = vec!["clone".to_string()];
    if let Some(branch) = branch.map(str::trim).filter(|value| !value.is_empty()) {
        args.push("--branch".to_string());
        args.push(branch.to_string());
    }
    if let Some(depth) = depth.filter(|depth| *depth > 0) {
        args.push("--depth".to_string());
        args.push(depth.to_string());
    }
    args.push(url.to_string());
    args.push(path_string(&dest));
    let (code, _out, err) = run_git(runner, parent, &args, Duration::from_secs(300), cancel).await;
    if code != 0 {
        return git_result(
            &sid,
            false,
            "error",
            format!("clone 失败：{}", first_line(&err)),
            0,
            0,
            false,
        );
    }
    git_result(
        &sid,
        true,
        "cloned",
        format!("已 clone 到 {}", dest.display()),
        0,
        0,
        false,
    )
}

pub async fn run_on_all(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    action: &str,
    options: &GitSyncOptions,
    cancel: &CancellationToken,
) -> Result<GitSourcesResult, AppError> {
    let entries = load_git_sources(paths)?;
    let mut results = Vec::new();
    for entry in entries {
        if !entry.enabled {
            continue;
        }
        if !options.only.is_empty() && !options.only.contains(&entry.id) {
            continue;
        }
        let path = Path::new(&entry.path);
        let result = match action {
            "check" => {
                check_source(
                    runner,
                    &entry.id,
                    path,
                    &options.remote,
                    options.refresh,
                    cancel,
                )
                .await
            }
            "pull" => {
                pull_source(
                    runner,
                    &entry.id,
                    path,
                    &options.remote,
                    options.pull_mode,
                    options.dry_run,
                    cancel,
                )
                .await
            }
            "push" => {
                push_source(
                    runner,
                    &entry.id,
                    path,
                    &options.remote,
                    options.dry_run,
                    cancel,
                )
                .await
            }
            "commit" => {
                commit_source(
                    runner,
                    &entry.id,
                    path,
                    &options.message,
                    options.dry_run,
                    cancel,
                )
                .await
            }
            _ => git_result(
                &entry.id,
                false,
                "error",
                format!("未知动作：{action}"),
                0,
                0,
                false,
            ),
        };
        results.push(result);
    }
    let ok = results.iter().filter(|result| result.ok).count();
    let summary = GitOperationSummary {
        failed: results.len() - ok,
        ok,
        total: results.len(),
    };
    Ok(GitSourcesResult {
        dry_run: options.dry_run,
        receipt: None,
        results,
        summary,
    })
}

pub async fn check_git_sources(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    id: Option<&str>,
    refresh: bool,
    cancel: &CancellationToken,
) -> Result<GitSourcesResult, AppError> {
    run_on_all(
        runner,
        paths,
        "check",
        &GitSyncOptions {
            only: id.map(str::to_string).into_iter().collect(),
            refresh,
            ..GitSyncOptions::default()
        },
        cancel,
    )
    .await
}

pub async fn pull_git_sources(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    id: Option<&str>,
    merge: bool,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GitSourcesResult, AppError> {
    run_on_all(
        runner,
        paths,
        "pull",
        &GitSyncOptions {
            only: id.map(str::to_string).into_iter().collect(),
            pull_mode: if merge {
                GitPullMode::Merge
            } else {
                GitPullMode::FfOnly
            },
            dry_run,
            ..GitSyncOptions::default()
        },
        cancel,
    )
    .await
}

pub async fn commit_git_sources(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    message: Option<&str>,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GitSourcesResult, AppError> {
    run_on_all(
        runner,
        paths,
        "commit",
        &GitSyncOptions {
            message: message.unwrap_or_default().to_string(),
            dry_run,
            ..GitSyncOptions::default()
        },
        cancel,
    )
    .await
}

pub async fn push_git_sources(
    runner: &dyn ProcessRunner,
    paths: &AppPaths,
    id: Option<&str>,
    dry_run: bool,
    cancel: &CancellationToken,
) -> Result<GitSourcesResult, AppError> {
    run_on_all(
        runner,
        paths,
        "push",
        &GitSyncOptions {
            only: id.map(str::to_string).into_iter().collect(),
            dry_run,
            ..GitSyncOptions::default()
        },
        cancel,
    )
    .await
}

pub async fn repo_snapshot(
    runner: &dyn ProcessRunner,
    unified_dir: &Path,
    known_skills: &[String],
    refresh: bool,
    cancel: &CancellationToken,
) -> RepoSnapshot {
    let known: BTreeSet<String> = known_skills.iter().cloned().collect();
    let mut snapshot = RepoSnapshot::default();
    if !is_repo(runner, unified_dir, cancel).await {
        snapshot.error = "统一库不是 git 工作区，不适用仓库形态判定".to_string();
        return snapshot;
    }
    let branch = current_branch(runner, unified_dir, cancel).await;
    if branch.is_empty() || branch == "HEAD" {
        snapshot.error = "工作区处于 detached HEAD，无法确定比对分支".to_string();
        return snapshot;
    }
    snapshot.branch = Some(branch.clone());
    let upstream = format!("origin/{branch}");
    if refresh {
        let (code, _out, err) = run_git(
            runner,
            unified_dir,
            &[
                "fetch".to_string(),
                "--quiet".to_string(),
                "origin".to_string(),
                branch,
            ],
            Duration::from_secs(30),
            cancel,
        )
        .await;
        if code != 0 {
            snapshot.stale = true;
            snapshot.stale_reason = format!("无法更新远端基准（{}）", first_line(&err));
        }
    }
    let (code, _out, _err) = run_git(
        runner,
        unified_dir,
        &git_args(&["rev-parse", "--verify", "--quiet", &upstream]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code != 0 {
        snapshot.error = format!("缺少比对基准 {upstream}（尚未 fetch 过该分支）");
        return snapshot;
    }
    let (code, upstream_time, _) = run_git(
        runner,
        unified_dir,
        &[
            "log".to_string(),
            "-1".to_string(),
            "--format=%cI".to_string(),
            upstream.clone(),
        ],
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code == 0 && !upstream_time.trim().is_empty() {
        snapshot.upstream_time = Some(upstream_time.trim().to_string());
    }
    let (code, diff, err) = run_git(
        runner,
        unified_dir,
        &[
            "diff".to_string(),
            "--name-only".to_string(),
            "HEAD".to_string(),
            upstream.clone(),
        ],
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code != 0 {
        snapshot.error = format!("对比 {upstream} 失败：{}", first_line(&err));
        return snapshot;
    }
    snapshot.changed = top_dirs_from_diff(
        &diff.lines().map(str::to_string).collect::<Vec<_>>(),
        &known,
    );
    let (code, status, _) = run_git(
        runner,
        unified_dir,
        &git_args(&["status", "--porcelain"]),
        Duration::from_secs(20),
        cancel,
    )
    .await;
    if code == 0 {
        let dirty_paths: Vec<String> = status
            .lines()
            .filter(|line| line.len() > 3)
            .map(|line| line[3..].to_string())
            .collect();
        let (kept, _dropped) = filter_machine_local(&dirty_paths);
        snapshot.dirty = top_dirs_from_diff(&kept, &known);
    }
    snapshot.upstream = Some(upstream);
    snapshot.ok = true;
    snapshot
}

pub fn classify_repo_skill(
    name: &str,
    snapshot: &RepoSnapshot,
) -> (String, String, Option<String>) {
    if !snapshot.ok {
        let error = if snapshot.error.is_empty() {
            "无法判定".to_string()
        } else {
            snapshot.error.clone()
        };
        return (
            "unknown".to_string(),
            format!("仓库形态来源：{error}"),
            None,
        );
    }
    let upstream = snapshot.upstream.as_deref().unwrap_or("上游分支");
    let branch = snapshot.branch.as_deref().unwrap_or("?");
    let mut base_note = if let Some(time) = &snapshot.upstream_time {
        format!("，基准 {time}")
    } else {
        "，基准提交时间未知".to_string()
    };
    if snapshot.stale {
        base_note.push_str(&format!(
            "；⚠ 基准可能过期：{}",
            if snapshot.stale_reason.is_empty() {
                "未能更新远端"
            } else {
                &snapshot.stale_reason
            }
        ));
    }
    let dirty_note = if snapshot.dirty.contains(name) {
        "；本地有未提交修改，同步前需先提交或还原（不影响版本结论）"
    } else {
        ""
    };
    if snapshot.changed.contains(name) {
        (
            "repo_outdated".to_string(),
            format!(
                "仓库形态来源（{branch}）：{upstream} 上该技能目录有新提交{base_note}；请在仓库里同步，不走市场升级{dirty_note}"
            ),
            snapshot.upstream_time.clone(),
        )
    } else {
        (
            "current".to_string(),
            format!("仓库形态来源（{branch}）：与 {upstream} 基准一致{base_note}{dirty_note}"),
            snapshot.upstream_time.clone(),
        )
    }
}

pub fn expand_rename(path: &str) -> Vec<String> {
    if let (Some(open), Some(close)) = (path.find('{'), path.find('}')) {
        if open < close {
            let prefix = &path[..open];
            let inside = &path[open + 1..close];
            let suffix = &path[close + 1..];
            if let Some((old, new)) = inside.split_once("=>") {
                return vec![
                    format!("{prefix}{}{suffix}", old.trim()),
                    format!("{prefix}{}{suffix}", new.trim()),
                ];
            }
        }
    }
    vec![path.to_string()]
}

fn is_machine_local(name: &str) -> bool {
    name == "_skillhub_meta.json"
        || name.contains(".bak-")
        || name.contains(".tmp-")
        || name.contains(".swp")
        || name.ends_with('~')
}

pub fn filter_machine_local(paths: &[String]) -> (Vec<String>, Vec<String>) {
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for raw in paths {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let variants = expand_rename(line);
        let is_local = variants.iter().any(|variant| {
            variant
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(is_machine_local)
        });
        if is_local {
            dropped.push(line.to_string());
        } else {
            kept.push(line.to_string());
        }
    }
    (kept, dropped)
}

pub fn top_dirs_from_diff(paths: &[String], known: &BTreeSet<String>) -> BTreeSet<String> {
    let mut hit = BTreeSet::new();
    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line = if trimmed.contains("=>") {
            resolve_rename(trimmed)
        } else {
            trimmed.to_string()
        };
        let top = line.split(['/', '\\']).next().unwrap_or_default();
        if known.contains(top) {
            hit.insert(top.to_string());
        }
    }
    hit
}

fn resolve_rename(line: &str) -> String {
    if let (Some(open), Some(close)) = (line.find('{'), line.find('}')) {
        if open < close {
            let prefix = &line[..open];
            let inside = &line[open + 1..close];
            let suffix = &line[close + 1..];
            let new_part = inside.rsplit("=>").next().unwrap_or(inside).trim();
            return format!("{prefix}{new_part}{suffix}");
        }
    }
    line.rsplit("=>").next().unwrap_or(line).trim().to_string()
}

pub fn build_npx_skills_process(program: &str, args: &[String]) -> Result<ProcessSpec, AppError> {
    validate_npx_skills_args(args)?;
    let mut spec = ProcessSpec::new(program);
    spec.args = build_npx_skills_args(args)?;
    spec.env = EnvPolicy::minimal();
    spec.timeout = Duration::from_secs(180);
    Ok(spec)
}

pub async fn run_npx_skills(
    runner: &dyn ProcessRunner,
    args: &[String],
    cancel: &CancellationToken,
) -> Result<ProcessOutput, AppError> {
    run_npx_skills_with_program(runner, "npx", args, cancel).await
}

pub async fn run_npx_skills_with_program(
    runner: &dyn ProcessRunner,
    program: &str,
    args: &[String],
    cancel: &CancellationToken,
) -> Result<ProcessOutput, AppError> {
    let spec = build_npx_skills_process(program, args)?;
    runner.run(spec, cancel.child_token()).await
}

pub fn validate_npx_skills_args(args: &[String]) -> Result<(), AppError> {
    let Some(command) = args.first() else {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "npx skills arguments cannot be empty",
        ));
    };
    for arg in args {
        if arg.is_empty()
            || arg.chars().any(char::is_control)
            || arg.chars().any(|ch| {
                matches!(
                    ch,
                    ';' | '|' | '&' | '`' | '$' | '<' | '>' | '"' | '\'' | '\\'
                )
            })
        {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "npx skills argument contains forbidden characters",
            ));
        }
    }
    match command.as_str() {
        "--help" | "-h" if args.len() == 1 => Ok(()),
        "find" => {
            if !matches!(args.len(), 2 | 4) || args[1].trim().is_empty() || args[1].starts_with('-')
            {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "npx skills find requires a query and optional --owner",
                ));
            }
            if args.len() == 4 {
                if args[2] != "--owner" || args[3].starts_with('-') {
                    return Err(AppError::new(
                        ErrorCode::InvalidArgument,
                        "npx skills find only supports --owner <name>",
                    ));
                }
                validate_owner(&args[3])?;
            }
            Ok(())
        }
        "list" => {
            for option in &args[1..] {
                if !matches!(option.as_str(), "-g" | "--global" | "--json") {
                    return Err(AppError::new(
                        ErrorCode::BlockedPolicy,
                        format!("unsupported npx skills list option: {option}"),
                    ));
                }
            }
            Ok(())
        }
        "add" => {
            if args.len() < 2 {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "npx skills add requires a source",
                ));
            }
            validate_install_source_value(&args[1])?;
            let mut index = 2usize;
            while index < args.len() {
                match args[index].as_str() {
                    "-l" | "--list" | "-g" | "--global" | "-y" | "--yes" => {
                        index += 1;
                    }
                    "--skill" | "--agent" => {
                        let Some(value) = args.get(index + 1) else {
                            return Err(AppError::new(
                                ErrorCode::InvalidArgument,
                                format!("{} requires a value", args[index]),
                            ));
                        };
                        validate_csv_value(value)?;
                        index += 2;
                    }
                    option => {
                        return Err(AppError::new(
                            ErrorCode::BlockedPolicy,
                            format!("unsupported npx skills add option: {option}"),
                        ));
                    }
                }
            }
            Ok(())
        }
        other => Err(AppError::new(
            ErrorCode::BlockedPolicy,
            format!("unsupported npx skills subcommand: {other}"),
        )),
    }
}

pub fn validate_npx_skills_update_args(args: &[String]) -> Result<(), AppError> {
    if args.first().map(String::as_str) != Some("update") {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            "only npx skills update is allowed for explicit upgrades",
        ));
    }
    let mut names = 0usize;
    for arg in &args[1..] {
        match arg.as_str() {
            "-g" | "--global" | "-y" | "--yes" => {}
            value if valid_slug(value) && !value.starts_with('-') => names += 1,
            _ => {
                return Err(AppError::new(
                    ErrorCode::BlockedPolicy,
                    format!("unsupported npx skills update argument: {arg}"),
                ));
            }
        }
    }
    if names == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "npx skills update requires at least one explicit skill name",
        ));
    }
    Ok(())
}

pub async fn run_npx_skills_update(
    runner: &dyn ProcessRunner,
    args: &[String],
    cancel: &CancellationToken,
) -> Result<ProcessOutput, AppError> {
    run_npx_skills_update_with_program(runner, "npx", args, cancel).await
}

pub async fn run_npx_skills_update_with_program(
    runner: &dyn ProcessRunner,
    program: &str,
    args: &[String],
    cancel: &CancellationToken,
) -> Result<ProcessOutput, AppError> {
    validate_npx_skills_update_args(args)?;
    let mut spec = ProcessSpec::new(program);
    spec.args = build_npx_skills_args(args)?;
    spec.env = EnvPolicy::minimal();
    spec.timeout = Duration::from_secs(1800);
    runner.run(spec, cancel.child_token()).await
}

fn validate_owner(owner: &str) -> Result<(), AppError> {
    if owner.is_empty()
        || owner.starts_with('-')
        || !owner
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "invalid npx skills owner",
        ));
    }
    Ok(())
}

fn validate_csv_value(value: &str) -> Result<(), AppError> {
    if value.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "empty npx skills option value",
        ));
    }
    for token in value.split(',') {
        if token.is_empty()
            || token.starts_with('-')
            || !token
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '*'))
        {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "invalid npx skills option value",
            ));
        }
    }
    Ok(())
}

pub fn validate_install_source_value(source: &str) -> Result<(), AppError> {
    let text = source.trim();
    if text.is_empty() || text != source {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "install source cannot be empty or contain surrounding whitespace",
        ));
    }
    if text.contains("://") || text.starts_with("git@") || text.starts_with("git+") {
        let normalized = text.strip_prefix("git+").unwrap_or(text);
        let (host, path) = if let Some(rest) = normalized.strip_prefix("ssh://git@") {
            rest.split_once('/').ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "GitHub SSH URL must include owner and repository",
                )
            })?
        } else if let Some(rest) = normalized.strip_prefix("git@") {
            let (host, path) = rest.split_once(':').ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "GitHub SSH source must use git@github.com:owner/repo",
                )
            })?;
            (host, path)
        } else {
            let rest = normalized
                .strip_prefix("https://")
                .or_else(|| normalized.strip_prefix("http://"))
                .ok_or_else(|| {
                    AppError::new(ErrorCode::InvalidArgument, "unsupported install URL scheme")
                })?;
            if rest.contains('@') {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "install URL must not contain userinfo",
                ));
            }
            let (host, path) = rest.split_once('/').ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    "GitHub URL must include owner and repository",
                )
            })?;
            (host, path)
        };
        if !matches!(
            host.to_ascii_lowercase().as_str(),
            "github.com" | "www.github.com" | "raw.githubusercontent.com"
        ) {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "only GitHub repository URLs are allowed",
            ));
        }
        let path = path.trim_matches('/');
        if path.contains('?') || path.contains('#') || path.contains("..") {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "GitHub URL must not contain query, fragment or traversal segments",
            ));
        }
        let segments: Vec<&str> = path.split('/').collect();
        if segments.len() < 2 {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "GitHub URL must include owner and repository",
            ));
        }
        let owner = segments[0];
        let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);
        if !valid_slug(owner) || !valid_slug(repo) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "invalid GitHub owner or repository",
            ));
        }
        if segments.len() > 2 {
            if segments[2] != "tree" || segments.len() < 4 {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "unsupported GitHub URL path",
                ));
            }
            if segments[3..].iter().any(|segment| !valid_slug(segment)) {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    "invalid GitHub subpath",
                ));
            }
        }
        return Ok(());
    }
    let mut parts = text.split('/');
    let owner = parts.next().unwrap_or_default();
    let repo_and_skill = parts.next().unwrap_or_default();
    if parts.next().is_some() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "package must be owner/repo or owner/repo@skill",
        ));
    }
    let mut skill_parts = repo_and_skill.split('@');
    let repo = skill_parts.next().unwrap_or_default();
    let skill = skill_parts.next();
    if skill_parts.next().is_some() || !valid_slug(owner) || !valid_slug(repo) {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "package must be owner/repo or owner/repo@skill",
        ));
    }
    if let Some(skill) = skill {
        if !valid_slug(skill) {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                "invalid skill name in package",
            ));
        }
    }
    Ok(())
}

fn valid_slug(value: &str) -> bool {
    !value.is_empty()
        && !matches!(value, "." | "..")
        && !value.starts_with('-')
        && !value.starts_with('.')
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

pub fn parse_upgrade_failure(stdout: &str) -> Result<UpgradeFailure, AppError> {
    let plain = strip_ansi_escape(stdout);
    if !plain.contains("cannot be checked automatically") {
        return Ok(UpgradeFailure::default());
    }
    let mut failed_lines = Vec::new();
    let mut hint = String::new();
    let mut fallback_args = Vec::new();
    for raw_line in plain.lines() {
        let line = raw_line.trim();
        if line.starts_with("To update:") {
            hint = line.to_string();
            let command = line.trim_start_matches("To update:").trim();
            if let Some(rest) = command.strip_prefix("npx skills ") {
                let args: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
                if !args.is_empty() {
                    validate_npx_skills_fallback(&args)?;
                    validate_npx_skills_args(&args)?;
                    fallback_args = args;
                }
            }
        } else if (line.starts_with('•') || line.starts_with('-') || line.starts_with('*'))
            && line.contains(" (")
        {
            failed_lines.push(line.to_string());
        }
    }
    let mut parts = vec!["以下技能无法自动更新（上游仓库私有/已迁移/已删除）：".to_string()];
    parts.extend(failed_lines.into_iter().map(|line| format!("  {line}")));
    if !hint.is_empty() {
        parts.push(format!(
            "修复建议：{}",
            hint.trim_start_matches("To update:").trim()
        ));
    }
    Ok(UpgradeFailure {
        failure: parts.join("\n"),
        fallback_args,
    })
}

fn strip_ansi_escape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 0x1b {
            index += 1;
            if index < bytes.len() && bytes[index] == b'[' {
                index += 1;
                while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                    index += 1;
                }
                if index < bytes.len() {
                    index += 1;
                }
            } else if index < bytes.len() && bytes[index] == b']' {
                index += 1;
                while index < bytes.len() {
                    if bytes[index] == 0x07 {
                        index += 1;
                        break;
                    }
                    if bytes[index] == 0x1b && index + 1 < bytes.len() && bytes[index + 1] == b'\\'
                    {
                        index += 2;
                        break;
                    }
                    index += 1;
                }
            } else if index < bytes.len() {
                index += 1;
            }
        } else if bytes[index] == b'\r' {
            out.push(b'\n');
            index += 1;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
