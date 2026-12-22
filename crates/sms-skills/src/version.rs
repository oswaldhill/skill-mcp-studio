use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{
    AtomicFileStore, AtomicWriteOptions, CancellationToken, FileMode, HttpClient, HttpRequest,
};
use walkdir::WalkDir;

use crate::discover::is_reserved_skill_dir;
use crate::frontmatter::{read_skill_frontmatter, split_frontmatter, SkillFrontmatter};

pub const DEFAULT_GITHUB_API_BASE: &str = "https://api.github.com";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PrereleaseIdentifier>,
}

impl Ord for SemanticVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => self.prerelease.cmp(&other.prerelease),
                },
            )
    }
}

impl PartialOrd for SemanticVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrereleaseIdentifier {
    Numeric(u64),
    Text(String),
}

impl Ord for PrereleaseIdentifier {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(left), Self::Numeric(right)) => left.cmp(right),
            (Self::Numeric(_), Self::Text(_)) => Ordering::Less,
            (Self::Text(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Text(left), Self::Text(right)) => left.cmp(right),
        }
    }
}

impl PartialOrd for PrereleaseIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionRecord {
    pub version: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub installed_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

pub type VersionRecords = BTreeMap<String, VersionRecord>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRecordAction {
    Install,
    Upgrade,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedSource {
    pub source_type: String,
    pub source_id: String,
    pub local_version: String,
    pub homepage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WellKnownVersionCheck {
    pub local_hash: String,
    pub lock_hash: String,
    pub hash_match: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionCheckRow {
    pub name: String,
    pub source_type: String,
    pub source_id: String,
    pub local_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub detail: String,
    pub can_auto_update: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VersionCheckReport {
    pub total: usize,
    pub checked: usize,
    pub updatable: usize,
    pub git_updatable: usize,
    pub up_to_date: usize,
    pub unknown_source: usize,
    pub skills: Vec<VersionCheckRow>,
}

pub fn parse_version(value: &str) -> Option<SemanticVersion> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let trimmed = trimmed.trim_start_matches(['v', 'V']);
    let core_and_pre = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, prerelease_text) = match core_and_pre.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (core_and_pre, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut numbers = [0u64; 3];
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        numbers[index] = part.parse().ok()?;
    }
    let mut prerelease = Vec::new();
    if let Some(pre) = prerelease_text {
        if pre.is_empty() {
            return None;
        }
        for identifier in pre.split('.') {
            if identifier.is_empty()
                || !identifier
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return None;
            }
            if identifier.bytes().all(|byte| byte.is_ascii_digit()) {
                let number = identifier.parse().ok()?;
                prerelease.push(PrereleaseIdentifier::Numeric(number));
            } else {
                prerelease.push(PrereleaseIdentifier::Text(identifier.to_string()));
            }
        }
    }
    Some(SemanticVersion {
        major: numbers[0],
        minor: numbers[1],
        patch: numbers[2],
        prerelease,
    })
}

pub fn version_key(value: &str) -> Vec<u64> {
    parse_version(value)
        .map(|version| vec![version.major, version.minor, version.patch])
        .unwrap_or_else(|| vec![0])
}

pub fn compare_versions(left: &str, right: &str) -> Ordering {
    match (parse_version(left), parse_version(right)) {
        (Some(left), Some(right)) => left.cmp(&right),
        _ => left.trim().cmp(right.trim()),
    }
}

pub fn is_newer(remote: &str, local: &str) -> bool {
    if remote.trim().is_empty() {
        return false;
    }
    if local.trim().is_empty() {
        return true;
    }
    match (parse_version(remote), parse_version(local)) {
        (Some(remote), Some(local)) => remote > local,
        _ => remote.trim() != local.trim(),
    }
}

pub fn version_lt(left: &str, right: &str) -> bool {
    match (parse_version(left), parse_version(right)) {
        (Some(left), Some(right)) => left < right,
        _ => left.trim() != right.trim(),
    }
}

pub fn parse_frontmatter(skill_dir: &Path) -> SkillFrontmatter {
    read_skill_frontmatter(&skill_dir.join("SKILL.md"))
}

pub fn get_marketplace_version(marketplace_path: &Path) -> String {
    let file = if marketplace_path.is_file() {
        marketplace_path.to_path_buf()
    } else {
        marketplace_path.join("SKILL.md")
    };
    read_skill_frontmatter(&file).version
}

pub fn compute_skill_hash(skill_dir: &Path) -> String {
    compute_skill_hash_with_unreadable(skill_dir).0
}

pub fn compute_skill_hash_with_unreadable(skill_dir: &Path) -> (String, usize) {
    let mut files = Vec::new();
    let skill_md = skill_dir.join("SKILL.md");
    if skill_md.exists() {
        files.push(skill_md);
    }
    let references = skill_dir.join("references");
    if references.is_dir() {
        for entry in WalkDir::new(&references).follow_links(false) {
            let Ok(entry) = entry else {
                continue;
            };
            if entry.file_type().is_file() {
                files.push(entry.path().to_path_buf());
            }
        }
    }
    files.sort();
    let mut hasher = Sha256::new();
    let mut unreadable = 0usize;
    for path in files {
        match fs::read(&path) {
            Ok(bytes) => hasher.update(&bytes),
            Err(_) => {
                unreadable += 1;
                hasher.update(b"\0unreadable\0");
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    hasher.update(name.as_bytes());
                }
            }
        }
    }
    let digest = hasher.finalize();
    let hash = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    (hash, unreadable)
}

pub fn check_well_known_version(
    _skill_name: &str,
    skill_dir: &Path,
    lock_entry: &serde_json::Map<String, Value>,
) -> WellKnownVersionCheck {
    let local_hash = compute_skill_hash(skill_dir);
    let lock_hash = lock_entry
        .get("computedHash")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    WellKnownVersionCheck {
        local_hash: local_hash.chars().take(12).collect(),
        lock_hash: lock_hash.chars().take(12).collect(),
        hash_match: local_hash == lock_hash,
    }
}

pub fn detect_source(
    skill_name: &str,
    skill_dir: &Path,
    lock_data: &Value,
    marketplace_dir: &Path,
) -> DetectedSource {
    let frontmatter = parse_frontmatter(skill_dir);
    let fields = raw_frontmatter_fields(skill_dir);
    let local_version = frontmatter.version.clone();
    let homepage = frontmatter.homepage.clone();
    let marketplace_path = marketplace_dir.join(skill_name);
    if marketplace_path.is_dir() {
        return DetectedSource {
            source_type: "marketplace".to_string(),
            source_id: marketplace_path.to_string_lossy().into_owned(),
            local_version,
            homepage,
            lock_hash: None,
        };
    }
    if let Some(entry) = lock_data
        .get("skills")
        .and_then(Value::as_object)
        .and_then(|skills| skills.get(skill_name))
    {
        let lock_entry = entry.as_object().cloned().unwrap_or_default();
        return DetectedSource {
            source_type: "well-known".to_string(),
            source_id: lock_entry
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            local_version,
            homepage,
            lock_hash: lock_entry
                .get("computedHash")
                .and_then(Value::as_str)
                .map(str::to_string),
        };
    }
    if let Some(repo) = extract_github_repo(&homepage) {
        return DetectedSource {
            source_type: "github".to_string(),
            source_id: repo,
            local_version,
            homepage,
            lock_hash: None,
        };
    }
    let repo_field = fields
        .get("repository")
        .or_else(|| fields.get("source_url"))
        .map(String::as_str)
        .unwrap_or_default();
    if let Some(repo) = extract_github_repo(repo_field) {
        return DetectedSource {
            source_type: "github".to_string(),
            source_id: repo,
            local_version,
            homepage: repo_field.to_string(),
            lock_hash: None,
        };
    }
    DetectedSource {
        source_type: "unknown".to_string(),
        source_id: String::new(),
        local_version,
        homepage,
        lock_hash: None,
    }
}

fn raw_frontmatter_fields(skill_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(bytes) = fs::read(skill_dir.join("SKILL.md")) else {
        return out;
    };
    let end = bytes.len().min(crate::frontmatter::FRONTMATTER_READ_LIMIT);
    let text = String::from_utf8_lossy(&bytes[..end]);
    let Some((frontmatter, _)) = split_frontmatter(&text) else {
        return out;
    };
    for line in frontmatter.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if !key.is_empty() && !key.contains([' ', '\t']) {
            out.entry(key.to_string())
                .or_insert_with(|| value.trim().trim_matches(['"', '\'']).to_string());
        }
    }
    out
}

fn extract_github_repo(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let marker = "github.com";
    let index = trimmed.to_ascii_lowercase().find(marker)?;
    let mut rest = &trimmed[index + marker.len()..];
    rest = rest.trim_start_matches(['/', ':']);
    let mut segments = rest.split(['/', '#', '?']);
    let owner = segments.next()?.trim();
    let repo = segments.next()?.trim();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if repo.is_empty() {
        return None;
    }
    if !valid_identifier(owner) || !valid_identifier(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

pub async fn fetch_github_latest_version(
    http: &dyn HttpClient,
    api_base: &str,
    repo: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    let (version, _status) = remote_latest_version(http, api_base, repo, cancel).await;
    version
}

async fn remote_latest_version(
    http: &dyn HttpClient,
    api_base: &str,
    repo: &str,
    cancel: &CancellationToken,
) -> (Option<String>, &'static str) {
    if !valid_repo(repo) {
        return (None, "unavailable");
    }
    let base = api_base.trim_end_matches('/');
    let release_url = format!("{base}/repos/{repo}/releases/latest");
    let (data, status) = http_get_json(http, &release_url, cancel).await;
    if matches!(status, 403 | 429) {
        return (None, "rate_limited");
    }
    if let Some(tag) = data
        .as_ref()
        .and_then(|value| value.get("tag_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        return (Some(strip_v_prefix(tag)), "ok");
    }
    let tags_url = format!("{base}/repos/{repo}/tags?per_page=1");
    let (tags, status) = http_get_json(http, &tags_url, cancel).await;
    if matches!(status, 403 | 429) {
        return (None, "rate_limited");
    }
    let tag = tags
        .as_ref()
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(|item| item.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(strip_v_prefix);
    match tag {
        Some(tag) => (Some(tag), "ok"),
        None => (None, "unavailable"),
    }
}

fn valid_repo(repo: &str) -> bool {
    let mut parts = repo.split('/');
    let owner = parts.next().unwrap_or_default();
    let name = parts.next().unwrap_or_default();
    parts.next().is_none() && valid_identifier(owner) && valid_identifier(name)
}

fn strip_v_prefix(value: &str) -> String {
    value.trim_start_matches(['v', 'V']).to_string()
}

async fn http_get_json(
    http: &dyn HttpClient,
    url: &str,
    cancel: &CancellationToken,
) -> (Option<Value>, u16) {
    let Ok(parsed) = url.parse() else {
        return (None, 0);
    };
    let mut request = HttpRequest::get(parsed);
    request.timeout = Duration::from_secs(20);
    request.max_bytes = 2 * 1024 * 1024;
    if let Ok(value) = "skill-mcp-studio".parse() {
        request.headers.insert("User-Agent", value);
    }
    if let Ok(value) = "application/vnd.github+json".parse() {
        request.headers.insert("Accept", value);
    }
    let response = match http.send(request, cancel.clone()).await {
        Ok(response) => response,
        Err(_) => return (None, 0),
    };
    if response.status != 200 {
        return (None, response.status);
    }
    (serde_json::from_slice(&response.body).ok(), 200)
}

pub async fn check_all_versions(
    paths: &AppPaths,
    unified_dir: &Path,
    http: &dyn HttpClient,
    api_base: &str,
    cancel: &CancellationToken,
) -> VersionCheckReport {
    let marketplace_dir = paths
        .user_home()
        .join(".workbuddy")
        .join("skills-marketplace")
        .join("skills");
    check_all_versions_with_marketplace(
        paths,
        unified_dir,
        &marketplace_dir,
        http,
        api_base,
        cancel,
    )
    .await
}

pub async fn check_all_versions_with_marketplace(
    paths: &AppPaths,
    unified_dir: &Path,
    marketplace_dir: &Path,
    http: &dyn HttpClient,
    api_base: &str,
    cancel: &CancellationToken,
) -> VersionCheckReport {
    let lock_data = load_version_lock(paths, unified_dir);
    let cached_versions = load_version_records(paths);
    let mut names = Vec::new();
    if let Ok(entries) = fs::read_dir(unified_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || is_reserved_skill_dir(&name) || !entry.path().is_dir() {
                continue;
            }
            names.push(name);
        }
    }
    names.sort();

    let mut report = VersionCheckReport::default();
    for name in names {
        let skill_dir = unified_dir.join(&name);
        let source = detect_source(&name, &skill_dir, &lock_data, marketplace_dir);
        let local_version = if source.local_version.trim().is_empty() {
            cached_versions
                .get(&name)
                .map(|record| record.version.clone())
                .unwrap_or_default()
        } else {
            source.local_version.clone()
        };
        let mut latest_version = String::new();
        let mut has_update = false;
        let detail;
        let mut can_auto_update = false;
        match source.source_type.as_str() {
            "marketplace" => {
                report.checked += 1;
                latest_version = get_marketplace_version(Path::new(&source.source_id));
                if is_newer(&latest_version, &local_version) {
                    has_update = true;
                    report.updatable += 1;
                    detail = format!(
                        "Marketplace 有更新: {} → {latest_version}",
                        if local_version.is_empty() {
                            "无"
                        } else {
                            &local_version
                        }
                    );
                } else if !local_version.is_empty()
                    && !latest_version.is_empty()
                    && local_version != latest_version
                {
                    detail =
                        format!("本地版本更新: {local_version} (marketplace: {latest_version})");
                    report.up_to_date += 1;
                } else {
                    detail = format!(
                        "已是最新 ({})",
                        if local_version.is_empty() {
                            "无版本号"
                        } else {
                            &local_version
                        }
                    );
                    report.up_to_date += 1;
                }
            }
            "github" => {
                report.checked += 1;
                match fetch_github_latest_version(http, api_base, &source.source_id, cancel).await {
                    Some(remote) => {
                        latest_version = remote;
                        if is_newer(&latest_version, &local_version) {
                            has_update = true;
                            report.updatable += 1;
                            detail = format!(
                                "GitHub 有更新: {} → {latest_version}",
                                if local_version.is_empty() {
                                    "无"
                                } else {
                                    &local_version
                                }
                            );
                        } else {
                            detail = format!(
                                "已是最新 ({})",
                                if local_version.is_empty() {
                                    &latest_version
                                } else {
                                    &local_version
                                }
                            );
                            report.up_to_date += 1;
                        }
                    }
                    None => {
                        detail = format!("GitHub 无 release/tag ({})", source.source_id);
                        report.unknown_source += 1;
                    }
                }
            }
            "well-known" => {
                report.checked += 1;
                let lock_entry = lock_data
                    .get("skills")
                    .and_then(Value::as_object)
                    .and_then(|skills| skills.get(&name))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let check = check_well_known_version(&name, &skill_dir, &lock_entry);
                latest_version = "hash-check".to_string();
                if check.hash_match {
                    detail = format!("hash 一致 ({})", check.local_hash);
                    report.up_to_date += 1;
                } else {
                    detail = format!(
                        "hash 不匹配 (本地: {}, 记录: {})",
                        check.local_hash, check.lock_hash
                    );
                    has_update = true;
                    can_auto_update = true;
                    report.updatable += 1;
                    report.git_updatable += 1;
                }
            }
            _ => {
                detail = "未知来源，无法检查".to_string();
                report.unknown_source += 1;
            }
        }
        if has_update && source.source_type == "well-known" {
            can_auto_update = true;
        }
        report.skills.push(VersionCheckRow {
            name: name.clone(),
            source_type: source.source_type,
            source_id: source.source_id,
            local_version,
            latest_version,
            has_update,
            detail,
            can_auto_update,
        });
    }
    report.total = report.skills.len();
    report
}

fn load_version_lock(paths: &AppPaths, unified_dir: &Path) -> Value {
    let primary = unified_dir.join("skills-lock.json");
    let fallback = crate::provenance::default_lock_path(paths.home_root());
    let path = if primary.is_file() { primary } else { fallback };
    fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

pub fn format_version_report(report: &VersionCheckReport) -> String {
    let mut lines = vec![
        String::new(),
        "=".repeat(80),
        "  Skill 全网版本检查报告".to_string(),
        "=".repeat(80),
        String::new(),
        format!("  📊 总计 {} 个 skill:", report.total),
        format!("     ├─ 🔍 已检查: {}", report.checked),
        format!("     ├─ ✅ 已是最新: {}", report.up_to_date),
        format!(
            "     ├─ 🔄 可更新:   {}（其中 {} 个可自动更新）",
            report.updatable, report.git_updatable
        ),
        format!("     └─ ❓ 未知来源: {}", report.unknown_source),
        String::new(),
    ];
    for row in report.skills.iter().filter(|row| row.has_update) {
        lines.push(format!(
            "  {} | 本地 {} | 最新 {} | {} | {}",
            row.name,
            if row.local_version.is_empty() {
                "(无)"
            } else {
                &row.local_version
            },
            if row.latest_version.is_empty() {
                "(无)"
            } else {
                &row.latest_version
            },
            row.source_type,
            row.detail
        ));
    }
    lines.push("=".repeat(80));
    lines.join("\n")
}

pub fn format_version_report_markdown(report: &VersionCheckReport) -> String {
    let mut lines = vec![
        "## 🔄 Skill 全网版本检查".to_string(),
        String::new(),
        format!("- 总计: **{}** 个 skill", report.total),
        format!("- 已检查: **{}**", report.checked),
        format!("- 已是最新: **{}**", report.up_to_date),
        format!("- 可更新: **{}**", report.updatable),
        format!("- 未知来源: **{}**", report.unknown_source),
        String::new(),
    ];
    if report.skills.iter().any(|row| row.has_update) {
        lines.push("### 可更新的 Skill".to_string());
        lines.push(String::new());
        lines.push("| Skill | 本地版本 | 最新版本 | 来源 | 详情 |".to_string());
        lines.push("|-------|---------|---------|------|------|".to_string());
        for row in report.skills.iter().filter(|row| row.has_update) {
            lines.push(format!(
                "| {} | {} | {} | {} | {} |",
                row.name, row.local_version, row.latest_version, row.source_type, row.detail
            ));
        }
    }
    lines.join("\n")
}

pub fn load_version_records(paths: &AppPaths) -> VersionRecords {
    load_version_records_at(&paths.skill_versions_path())
}

pub fn load_version_records_at(path: &Path) -> VersionRecords {
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    serde_json::from_slice::<VersionRecords>(&bytes).unwrap_or_default()
}

pub fn save_version_records(
    paths: &AppPaths,
    records: &VersionRecords,
    dry_run: bool,
) -> Result<Option<sms_foundation::WriteReceipt>, AppError> {
    let path = paths.skill_versions_path();
    let mut bytes = serde_json::to_vec_pretty(records).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot serialize skill versions: {error}"),
        )
    })?;
    bytes.push(b'\n');
    if dry_run {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot create skill versions directory: {error}"),
            )
        })?;
    }
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        &path,
        &bytes,
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(Some(receipt))
}

pub fn record_versions(
    paths: &AppPaths,
    skills_dir: &Path,
    names: &[String],
    source: Option<&str>,
    action: VersionRecordAction,
    now: DateTime<Utc>,
    dry_run: bool,
) -> Result<usize, AppError> {
    let mut records = load_version_records(paths);
    let now_text = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut written = 0usize;
    for name in names {
        let trimmed = name.trim();
        if trimmed.is_empty() || matches!(trimmed, "." | "..") || trimmed.contains(['/', '\\']) {
            continue;
        }
        let frontmatter = read_skill_frontmatter(&skills_dir.join(trimmed).join("SKILL.md"));
        let version = frontmatter.version.trim();
        if version.is_empty() {
            continue;
        }
        let previous = records.get(trimmed).cloned();
        let installed_at = match action {
            VersionRecordAction::Install => Some(now_text.clone()),
            VersionRecordAction::Upgrade => previous
                .as_ref()
                .and_then(|record| record.installed_at.clone())
                .or_else(|| Some(now_text.clone())),
        };
        let record_source = match action {
            VersionRecordAction::Install => source.map(str::to_string),
            VersionRecordAction::Upgrade => previous
                .as_ref()
                .and_then(|record| record.source.clone())
                .or_else(|| source.map(str::to_string)),
        };
        records.insert(
            trimmed.to_string(),
            VersionRecord {
                version: version.to_string(),
                source: record_source,
                installed_at,
                updated_at: Some(now_text.clone()),
            },
        );
        written += 1;
    }
    if written == 0 || dry_run {
        return Ok(written);
    }
    save_version_records(paths, &records, false)?;
    Ok(written)
}

pub fn read_skill_versions(
    skills_dir: &Path,
    names: &[String],
) -> BTreeMap<String, Option<String>> {
    names
        .iter()
        .map(|name| {
            let frontmatter = read_skill_frontmatter(&skills_dir.join(name).join("SKILL.md"));
            let version = frontmatter.version.trim();
            (
                name.clone(),
                (!version.is_empty()).then(|| version.to_string()),
            )
        })
        .collect()
}

pub fn skill_dir(app_paths: &AppPaths) -> PathBuf {
    app_paths.home_root().join(".skills-manager").join("skills")
}
