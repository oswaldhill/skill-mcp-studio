//! Skill marketplace sources, update checks and install plans.
//!
//! Marketplace configuration is read from `sms-config`; MCP Registry and DSH
//! catalogs are fixed upstreams owned by their own crates and are not exposed
//! here. All HTTP traffic goes through `sms_foundation::HttpClient`, all
//! subprocess calls go through `sms_foundation::ProcessRunner`, and persistent
//! writes use `AtomicFileStore`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sms_config::{
    load_market_sources as load_config_market_sources, MarketSource as ConfigMarketSource,
};
use sms_contracts::snapshot::{
    MarketSourceItem, MarketSourcesView, SkillMarketInstalledItem, SkillMarketInstalledView,
    SkillMarketItem, SkillMarketPage, SkillMarketPreview, SkillMarketPreviewItem, SkillUpdateCheck,
    SkillUpdateItem,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::permissions::remove_file_if_exists;
use sms_foundation::{
    build_npx_skills_args, AtomicFileStore, AtomicWriteOptions, CancellationToken, Clock,
    EnvPolicy, FileMode, HttpClient, HttpRequest, ProcessOutput, ProcessRunner, ProcessSpec,
};

use crate::discover::repo_skill_names;
use crate::frontmatter::{parse_frontmatter_text, read_skill_frontmatter};
use crate::provenance::default_lock_path;
use crate::sources::{
    classify_repo_skill, parse_upgrade_failure, repo_snapshot, run_npx_skills,
    run_npx_skills_update, run_npx_skills_with_program, validate_install_source_value,
    validate_npx_skills_args, validate_npx_skills_update_args,
};
use crate::version::{
    is_newer, load_version_records, record_versions, skill_dir, VersionRecordAction,
};
use crate::wellknown::{classify_source as classify_wellknown, compare_skill_with};

pub const MARKET_CHECK_CACHE_TTL_SECONDS: i64 = 60 * 60;
pub const MARKET_FEATURED_CACHE_TTL_SECONDS: i64 = 6 * 60 * 60;
pub const MARKET_GITHUB_API_BASE: &str = "https://api.github.com";
pub const MARKET_GITHUB_RAW_BASE: &str = "https://raw.githubusercontent.com";
pub const FEATURED_QUERIES: &[&str] = &["mcp", "skill", "agent"];
pub const MAX_AVATAR_BYTES: usize = 256 * 1024;

const CACHE_SCHEMA_VERSION: u32 = 1;
const MARKET_CHECK_KIND: &str = "market-check";
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const HTTP_MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const GITHUB_LIMIT_HINT: &str = "GitHub 未鉴权查询每小时 60 次；设 GITHUB_TOKEN 可提升配额";

fn is_false(value: &bool) -> bool {
    !*value
}

fn ensure_active(cancel: &CancellationToken) -> Result<(), AppError> {
    if cancel.is_cancelled() {
        return Err(AppError::new(
            ErrorCode::ExecutionError,
            "market operation cancelled",
        ));
    }
    Ok(())
}

fn clean_option(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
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

fn safe_skill_name(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty()
        && value == value.trim()
        && value.len() <= 255
        && valid_slug(value)
        && !value.contains(['/', '\\'])
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketBackendStatus {
    pub available: bool,
    pub npx_path: Option<String>,
    pub version: Option<String>,
    pub reason: String,
}

impl MarketBackendStatus {
    fn missing(reason: impl Into<String>) -> Self {
        Self {
            available: false,
            npx_path: None,
            version: None,
            reason: reason.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSourceIssue {
    pub id: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketSourcesReport {
    pub view: MarketSourcesView,
    pub fallback: bool,
    pub invalid: Vec<MarketSourceIssue>,
    pub backend: Option<MarketBackendStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledSkill {
    pub name: String,
    pub source: Option<String>,
    pub source_type: Option<String>,
    pub source_url: Option<String>,
    pub source_base_url: Option<String>,
    pub skill_path: Option<String>,
    pub installed_at: Option<String>,
    pub updated_at: Option<String>,
    pub folder_hash: Option<String>,
    pub on_disk: bool,
    pub registered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledSkillsReport {
    pub installed: Vec<InstalledSkill>,
    pub reason: String,
    pub lock_path: String,
}

impl InstalledSkillsReport {
    pub fn to_contract_view(&self) -> SkillMarketInstalledView {
        SkillMarketInstalledView {
            installed: self
                .installed
                .iter()
                .map(|row| SkillMarketInstalledItem {
                    name: row.name.clone(),
                    source: row.source.clone(),
                    updated_at: row
                        .updated_at
                        .as_deref()
                        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
                        .map(|value| value.with_timezone(&Utc)),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingRegistrations {
    pub lock_path: String,
    pub registered: usize,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneMissingRegistrationsResult {
    pub status: String,
    pub lock_path: String,
    pub removed: usize,
    pub kept: usize,
    pub names: Vec<String>,
    pub backup: Option<String>,
    pub dry_run: bool,
    pub sha256: Option<String>,
    pub verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketUpdateState {
    Outdated,
    Current,
    Unknown,
    Missing,
    RepoOutdated,
}

impl MarketUpdateState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Outdated => "outdated",
            Self::Current => "current",
            Self::Unknown => "unknown",
            Self::Missing => "missing",
            Self::RepoOutdated => "repo_outdated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketUpdateRow {
    pub name: String,
    pub state: MarketUpdateState,
    pub source_form: String,
    pub source: Option<String>,
    pub source_url: Option<String>,
    pub source_type: Option<String>,
    pub skill_path: Option<String>,
    pub local_version: Option<String>,
    pub remote_version: Option<String>,
    pub remote_time: Option<String>,
    pub note: String,
    pub stale: bool,
    pub registered: bool,
    pub on_disk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MarketUpdateSummary {
    pub total: usize,
    pub outdated: usize,
    pub current: usize,
    pub unknown: usize,
    pub missing: usize,
    pub repo_outdated: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rate_limited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketUpdateReport {
    pub kind: String,
    pub checked_at: DateTime<Utc>,
    pub cache_hit: bool,
    pub updates: Vec<MarketUpdateRow>,
    pub summary: MarketUpdateSummary,
}

impl MarketUpdateReport {
    pub fn to_skill_update_check(&self) -> SkillUpdateCheck {
        SkillUpdateCheck {
            checked_at: self.checked_at,
            errors: self.summary.hint.clone().into_iter().collect(),
            up_to_date: self.summary.current,
            updates: self
                .updates
                .iter()
                .filter(|row| row.state == MarketUpdateState::Outdated)
                .map(|row| SkillUpdateItem {
                    current: row.local_version.clone(),
                    latest: row
                        .remote_version
                        .clone()
                        .or_else(|| row.remote_time.clone()),
                    name: row.name.clone(),
                    source: row.source.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct MarketCheckCache {
    schema_version: u32,
    kind: String,
    checked_at: DateTime<Utc>,
    updates: Vec<MarketUpdateRow>,
    summary: MarketUpdateSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallSourceClassification {
    pub ok: bool,
    pub kind: String,
    pub source: String,
    pub host: Option<String>,
    pub owner: Option<String>,
    pub repo: Option<String>,
    pub subpath: String,
    pub canonical: Option<String>,
    pub package: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketOperationPlan {
    pub ok: bool,
    pub action: String,
    pub source: Option<String>,
    pub package: Option<String>,
    pub skills: Vec<String>,
    pub all_skills: bool,
    pub agents: Vec<String>,
    pub names: Vec<String>,
    pub argv: Vec<String>,
    pub reason: String,
    pub skipped_missing: Vec<String>,
}

impl MarketOperationPlan {
    pub fn pinned_argv(&self) -> Result<Vec<String>, AppError> {
        build_npx_skills_args(&self.argv)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictReport {
    pub conflicts: Vec<String>,
    pub missing: Vec<String>,
    pub has_conflict: bool,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyInstalledReport {
    pub ok: bool,
    pub present: Vec<String>,
    pub missing: Vec<String>,
    pub root: String,
    pub skipped: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyRemovedReport {
    pub ok: bool,
    pub removed: Vec<String>,
    pub remaining: Vec<String>,
    pub root: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketOperationOutcome {
    pub ok: bool,
    pub dry_run: bool,
    pub applied: bool,
    pub action: String,
    pub reason: String,
    pub command: Vec<String>,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub verify: Option<VerifyInstalledReport>,
    pub versions_written: usize,
    pub backups: BTreeMap<String, String>,
    pub fallback: Option<String>,
    pub plan: MarketOperationPlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSearchResult {
    pub package: String,
    pub installs: String,
    pub installs_count: u64,
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketSearchReport {
    pub results: Vec<MarketSearchResult>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketFeaturedReport {
    pub results: Vec<MarketSearchResult>,
    pub reason: String,
    pub queries: Vec<String>,
    pub unique: usize,
    pub failures: Vec<String>,
    pub cache_hit: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct FeaturedCache {
    schema_version: u32,
    fetched_at: DateTime<Utc>,
    results: Vec<MarketSearchResult>,
    queries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GitHubUrlParts {
    host: String,
    owner: String,
    repo: String,
    subpath: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteLookupStatus {
    Ok,
    RateLimited,
    NoCommits,
    Unavailable,
}

pub struct SkillMarket {
    paths: AppPaths,
    http: Arc<dyn HttpClient>,
    process: Arc<dyn ProcessRunner>,
    clock: Arc<dyn Clock>,
    api_base: String,
    raw_base: String,
    npx_program: String,
}

impl fmt::Debug for SkillMarket {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SkillMarket")
            .field("api_base", &self.api_base)
            .field("raw_base", &self.raw_base)
            .field("npx_program", &self.npx_program)
            .finish()
    }
}

impl SkillMarket {
    pub fn new(
        paths: AppPaths,
        http: Arc<dyn HttpClient>,
        process: Arc<dyn ProcessRunner>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            paths,
            http,
            process,
            clock,
            api_base: MARKET_GITHUB_API_BASE.to_string(),
            raw_base: MARKET_GITHUB_RAW_BASE.to_string(),
            npx_program: "npx".to_string(),
        }
    }

    pub fn with_api_base(mut self, base: impl Into<String>) -> Self {
        self.api_base = base.into().trim_end_matches('/').to_string();
        self
    }

    pub fn with_raw_base(mut self, base: impl Into<String>) -> Self {
        self.raw_base = base.into().trim_end_matches('/').to_string();
        self
    }

    pub fn with_npx_program(mut self, program: impl Into<String>) -> Self {
        self.npx_program = program.into();
        self
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn api_base(&self) -> &str {
        &self.api_base
    }

    pub fn raw_base(&self) -> &str {
        &self.raw_base
    }

    pub fn npx_program(&self) -> &str {
        &self.npx_program
    }

    pub fn cache_path(&self) -> PathBuf {
        self.paths.market_check_cache_path()
    }

    pub async fn detect_backend(&self, cancel: &CancellationToken) -> MarketBackendStatus {
        detect_backend_with_program(self.process.as_ref(), &self.npx_program, cancel).await
    }

    pub async fn market_sources(
        &self,
        cancel: &CancellationToken,
    ) -> Result<MarketSourcesReport, AppError> {
        let mut report = read_sources(&self.paths)?;
        report.backend = Some(self.detect_backend(cancel).await);
        Ok(report)
    }

    pub async fn search(
        &self,
        query: &str,
        owner: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<MarketSearchReport, AppError> {
        ensure_active(cancel)?;
        let query = query.trim();
        if query.is_empty() {
            return Ok(MarketSearchReport {
                results: Vec::new(),
                reason: "搜索词为空".to_string(),
            });
        }
        let mut args = vec!["find".to_string(), query.to_string()];
        if let Some(owner) = clean_option(owner) {
            args.push("--owner".to_string());
            args.push(owner);
        }
        let output = match run_npx_skills_with_program(
            self.process.as_ref(),
            &self.npx_program,
            &args,
            cancel,
        )
        .await
        {
            Ok(output) => output,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                return Ok(MarketSearchReport {
                    results: Vec::new(),
                    reason: error.message,
                });
            }
        };
        if output.status != Some(0) {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Ok(MarketSearchReport {
                results: Vec::new(),
                reason: if stderr.is_empty() {
                    format!("npx skills find 退出码 {}", output.status.unwrap_or(-1))
                } else {
                    stderr.chars().take(300).collect()
                },
            });
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let clean = strip_ansi(&stdout);
        let results = parse_search_results(&clean);
        if !results.is_empty() {
            return Ok(MarketSearchReport {
                results,
                reason: String::new(),
            });
        }
        let reason =
            parse_no_result_message(&clean).unwrap_or_else(|| "未找到匹配技能".to_string());
        Ok(MarketSearchReport {
            results: Vec::new(),
            reason,
        })
    }

    pub async fn search_page(
        &self,
        query: &str,
        owner: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<SkillMarketPage, AppError> {
        let report = self.search(query, owner, cancel).await?;
        let skills = skill_dir(&self.paths);
        let results = report
            .results
            .into_iter()
            .map(|row| {
                let (package_owner, name) = package_parts(&row.package);
                SkillMarketItem {
                    description: None,
                    installed: safe_skill_name(&name) && skills.join(&name).is_dir(),
                    installs: Some(row.installs_count),
                    latest_version: None,
                    name,
                    owner: owner
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_string)
                        .or(package_owner),
                    package: row.package,
                    source: "skills.sh".to_string(),
                    url: row.url,
                }
            })
            .collect::<Vec<_>>();
        let trimmed = query.trim();
        Ok(SkillMarketPage {
            cache_hit: false,
            query: (!trimmed.is_empty()).then(|| trimmed.to_string()),
            total: results.len(),
            results,
            source: "skills.sh".to_string(),
        })
    }

    pub async fn featured(
        &self,
        limit: usize,
        force: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketFeaturedReport, AppError> {
        self.featured_with_cache(limit, force, cancel, true).await
    }

    pub async fn featured_with_cache(
        &self,
        limit: usize,
        force: bool,
        cancel: &CancellationToken,
        persist_cache: bool,
    ) -> Result<MarketFeaturedReport, AppError> {
        ensure_active(cancel)?;
        if !force {
            if let Some(mut cached) = self.load_featured_cache(limit) {
                cached.cache_hit = true;
                return Ok(cached);
            }
        }
        if !persist_cache {
            return Ok(MarketFeaturedReport {
                results: Vec::new(),
                reason: "dry-run: npx skills search skipped".to_string(),
                queries: FEATURED_QUERIES
                    .iter()
                    .map(|item| (*item).to_string())
                    .collect(),
                unique: 0,
                failures: Vec::new(),
                cache_hit: false,
            });
        }
        let mut merged: BTreeMap<String, MarketSearchResult> = BTreeMap::new();
        let mut failures = Vec::new();
        for query in FEATURED_QUERIES {
            match self.search(query, None, cancel).await {
                Ok(payload) => {
                    if !payload.reason.is_empty() {
                        failures.push(format!("{query}: {}", payload.reason));
                    }
                    for row in payload.results {
                        let replace = merged
                            .get(&row.package)
                            .is_none_or(|current| row.installs_count > current.installs_count);
                        if replace {
                            merged.insert(row.package.clone(), row);
                        }
                    }
                }
                Err(error) => {
                    if cancel.is_cancelled() {
                        return Err(error);
                    }
                    failures.push(format!("{query}: {}", error.message));
                }
            }
        }
        let unique = merged.len();
        let mut rows: Vec<MarketSearchResult> = merged.into_values().collect();
        rows.sort_by(|left, right| {
            right
                .installs_count
                .cmp(&left.installs_count)
                .then_with(|| left.package.cmp(&right.package))
        });
        rows.truncate(limit);
        let reason = if rows.is_empty() {
            if failures.is_empty() {
                "没有可用的精选结果".to_string()
            } else {
                failures
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("；")
            }
        } else {
            String::new()
        };
        let report = MarketFeaturedReport {
            results: rows,
            reason,
            queries: FEATURED_QUERIES
                .iter()
                .map(|item| (*item).to_string())
                .collect(),
            unique,
            failures,
            cache_hit: false,
        };
        if persist_cache && !report.results.is_empty() {
            let _ = self.save_featured_cache(&report);
        }
        Ok(report)
    }

    pub async fn preview_install(
        &self,
        source: &str,
        cancel: &CancellationToken,
    ) -> Result<SkillMarketPreview, AppError> {
        ensure_active(cancel)?;
        let plan = plan_repo_preview(source);
        if !plan.ok {
            return Ok(rejected_preview(source.to_string(), plan.reason));
        }
        let output = match run_npx_skills_with_program(
            self.process.as_ref(),
            &self.npx_program,
            &plan.argv,
            cancel,
        )
        .await
        {
            Ok(output) => output,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                return Ok(rejected_preview(
                    plan.source.unwrap_or_else(|| source.to_string()),
                    error.message,
                ));
            }
        };
        if output.status != Some(0) {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Ok(rejected_preview(
                plan.source.unwrap_or_else(|| source.to_string()),
                if stderr.is_empty() {
                    format!("npx skills add 退出码 {}", output.status.unwrap_or(-1))
                } else {
                    stderr.chars().take(300).collect()
                },
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(parse_preview_skills_with_source(
            &self.paths,
            &stdout,
            plan.source.as_deref().unwrap_or(source),
        ))
    }

    pub async fn install_market_skill(
        &self,
        source: &str,
        skills: &[String],
        yes: bool,
        dry_run: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketOperationOutcome, AppError> {
        ensure_active(cancel)?;
        let classification = classify_install_source(source);
        let plan = if !classification.ok {
            rejected_plan("install", classification.reason)
        } else if classification.kind == "github" {
            let all_skills = skills.iter().any(|name| name.trim() == "*");
            if all_skills {
                plan_install_repo(&classification.source, &[], true, &[])
            } else {
                plan_install_repo(&classification.source, skills, false, &[])
            }
        } else {
            plan_install(&classification.source)
        };
        self.execute_plan(&plan, dry_run, yes, cancel).await
    }

    pub async fn upgrade_market_skill(
        &self,
        names: &[String],
        yes: bool,
        dry_run: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketOperationOutcome, AppError> {
        let plan = plan_upgrade(names);
        self.execute_plan(&plan, dry_run, yes, cancel).await
    }

    pub async fn execute_plan(
        &self,
        plan: &MarketOperationPlan,
        dry_run: bool,
        yes: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketOperationOutcome, AppError> {
        ensure_active(cancel)?;
        if !plan.ok {
            return Ok(rejected_outcome(plan, dry_run, plan.reason.clone()));
        }
        match plan.action.as_str() {
            "install" => {
                if let Err(error) = validate_npx_skills_args(&plan.argv) {
                    return Ok(rejected_outcome(plan, dry_run, error.message));
                }
                self.execute_install_plan(plan, dry_run, yes, cancel).await
            }
            "upgrade" => {
                if let Err(error) = validate_npx_skills_update_args(&plan.argv) {
                    return Ok(rejected_outcome(plan, dry_run, error.message));
                }
                self.execute_upgrade_plan(plan, dry_run, yes, cancel).await
            }
            other => Ok(rejected_outcome(
                plan,
                dry_run,
                format!("不支持执行该市场动作：{other}"),
            )),
        }
    }

    async fn execute_install_plan(
        &self,
        plan: &MarketOperationPlan,
        dry_run: bool,
        yes: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketOperationOutcome, AppError> {
        let command = plan.pinned_argv()?;
        if dry_run {
            return Ok(MarketOperationOutcome {
                ok: true,
                dry_run: true,
                applied: false,
                action: plan.action.clone(),
                reason: String::new(),
                command,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                verify: None,
                versions_written: 0,
                backups: BTreeMap::new(),
                fallback: None,
                plan: plan.clone(),
            });
        }
        if !yes {
            return Ok(rejected_outcome(
                plan,
                false,
                "安装需要显式确认（yes=true）".to_string(),
            ));
        }
        let output = match run_npx_skills(self.process.as_ref(), &plan.argv, cancel).await {
            Ok(output) => output,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                let mut outcome = rejected_outcome(plan, false, error.message.clone());
                outcome.command = command;
                outcome.applied = true;
                outcome.stderr = error.message;
                return Ok(outcome);
            }
        };
        let mut outcome = outcome_from_output(plan, command, output, true);
        let targets = install_target_names(plan);
        let verify = if plan.all_skills || (plan.skills.is_empty() && targets.is_empty()) {
            VerifyInstalledReport {
                ok: true,
                present: Vec::new(),
                missing: Vec::new(),
                root: skill_dir(&self.paths).to_string_lossy().into_owned(),
                skipped: Some("all-skills".to_string()),
            }
        } else {
            verify_installed(&self.paths, &targets)
        };
        if outcome.ok && !verify.ok {
            outcome.ok = false;
            outcome
                .stderr
                .push_str("\n命令成功但统一库中未找到安装结果");
        }
        outcome.verify = Some(verify);
        if outcome.ok {
            let source = plan.source.as_deref();
            outcome.versions_written = record_versions(
                &self.paths,
                &skill_dir(&self.paths),
                &targets,
                source,
                VersionRecordAction::Install,
                self.clock.now(),
                false,
            )
            .unwrap_or(0);
            invalidate_check_cache(&self.paths);
        }
        Ok(outcome)
    }

    async fn execute_upgrade_plan(
        &self,
        plan: &MarketOperationPlan,
        dry_run: bool,
        yes: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketOperationOutcome, AppError> {
        let command = plan.pinned_argv()?;
        if dry_run {
            return Ok(MarketOperationOutcome {
                ok: true,
                dry_run: true,
                applied: false,
                action: plan.action.clone(),
                reason: String::new(),
                command,
                exit_code: None,
                stdout: String::new(),
                stderr: String::new(),
                verify: None,
                versions_written: 0,
                backups: BTreeMap::new(),
                fallback: None,
                plan: plan.clone(),
            });
        }
        if !yes {
            return Ok(rejected_outcome(
                plan,
                false,
                "升级需要显式确认（yes=true）".to_string(),
            ));
        }
        let skills = skill_dir(&self.paths);
        let mut backups = BTreeMap::new();
        for name in &plan.names {
            let backup = crate::backup::upgrade_backup_skill(
                &self.paths,
                &skills,
                name,
                crate::backup::DEFAULT_BACKUP_KEEP,
            );
            if matches!(backup.status.as_str(), "ok" | "skipped") && !backup.path.is_empty() {
                backups.insert(name.clone(), backup.path);
            }
        }
        let output = match run_npx_skills_update(self.process.as_ref(), &plan.argv, cancel).await {
            Ok(output) => output,
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                let mut outcome = rejected_outcome(plan, false, error.message.clone());
                outcome.command = command;
                outcome.applied = true;
                outcome.stderr = error.message;
                outcome.backups = backups;
                return Ok(outcome);
            }
        };
        let mut outcome = outcome_from_output(plan, command, output, true);
        outcome.backups = backups;
        let mut effective_action = plan.action.clone();
        if outcome.ok {
            match parse_upgrade_failure(&outcome.stdout) {
                Err(error) => {
                    outcome.ok = false;
                    outcome.reason = format!("升级回退命令被拒绝：{}", error.message);
                }
                Ok(failure) if !failure.failure.is_empty() => {
                    if failure.fallback_args.is_empty() {
                        outcome.ok = false;
                        outcome.reason = "上游无法更新".to_string();
                        outcome.stderr.push('\n');
                        outcome.stderr.push_str(&failure.failure);
                    } else {
                        match run_npx_skills(self.process.as_ref(), &failure.fallback_args, cancel)
                            .await
                        {
                            Ok(fallback) if fallback.status == Some(0) => {
                                outcome.ok = true;
                                effective_action = "upgrade-reinstall".to_string();
                                outcome.fallback =
                                    Some("上游仓库迁移，已按建议自动重装到最新版".to_string());
                                outcome.stdout.push_str("\n[自动重装] ");
                                outcome
                                    .stdout
                                    .push_str(&String::from_utf8_lossy(&fallback.stdout));
                            }
                            Ok(fallback) => {
                                outcome.ok = false;
                                outcome.reason = "上游无法更新且自动重装失败".to_string();
                                outcome.stderr.push('\n');
                                outcome.stderr.push_str(&failure.failure);
                                outcome.stderr.push_str("\n自动重装也失败：");
                                outcome
                                    .stderr
                                    .push_str(&String::from_utf8_lossy(&fallback.stderr));
                            }
                            Err(error) if cancel.is_cancelled() => return Err(error),
                            Err(error) => {
                                outcome.ok = false;
                                outcome.reason = "上游无法更新且自动重装失败".to_string();
                                outcome.stderr.push('\n');
                                outcome.stderr.push_str(&error.message);
                            }
                        }
                    }
                }
                Ok(_) => {}
            }
        }
        outcome.action = effective_action.clone();
        let verify = verify_installed(&self.paths, &plan.names);
        if outcome.ok && !verify.ok {
            outcome.ok = false;
            outcome
                .stderr
                .push_str("\n命令成功但统一库中未找到升级结果");
        }
        outcome.verify = Some(verify);
        if outcome.ok {
            outcome.versions_written = record_versions(
                &self.paths,
                &skills,
                &plan.names,
                None,
                VersionRecordAction::Upgrade,
                self.clock.now(),
                false,
            )
            .unwrap_or(0);
            invalidate_check_cache(&self.paths);
        }
        Ok(outcome)
    }

    pub async fn check_updates(
        &self,
        only: Option<&[String]>,
        force: bool,
        refresh_repo: bool,
        cancel: &CancellationToken,
    ) -> Result<MarketUpdateReport, AppError> {
        self.check_updates_with_cache(only, force, refresh_repo, cancel, true)
            .await
    }

    pub async fn check_updates_with_cache(
        &self,
        only: Option<&[String]>,
        force: bool,
        refresh_repo: bool,
        cancel: &CancellationToken,
        persist_cache: bool,
    ) -> Result<MarketUpdateReport, AppError> {
        ensure_active(cancel)?;
        if !force {
            if let Some(report) = self.load_check_cache() {
                return Ok(apply_only_filter(report, only));
            }
        }

        let market_sources = read_sources(&self.paths)?;
        let github_source_enabled = market_sources
            .view
            .sources
            .iter()
            .any(|source| source.enabled && source.kind == "github-repo");
        let listing = list_installed(&self.paths)?;
        let cached_versions = load_version_records(&self.paths);
        let skills = skill_dir(&self.paths);
        let only_set: Option<BTreeSet<String>> = only
            .filter(|names| !names.is_empty())
            .map(|names| names.iter().cloned().collect());
        let selected_registered: Vec<&InstalledSkill> = listing
            .installed
            .iter()
            .filter(|row| {
                row.registered
                    && only_set
                        .as_ref()
                        .is_none_or(|wanted| wanted.contains(&row.name))
            })
            .collect();
        let selected_unregistered: Vec<String> = listing
            .installed
            .iter()
            .filter(|row| {
                row.on_disk
                    && !row.registered
                    && only_set
                        .as_ref()
                        .is_none_or(|wanted| wanted.contains(&row.name))
            })
            .map(|row| row.name.clone())
            .collect();

        let mut rows = Vec::new();
        let mut rate_limited = false;
        let mut any_github_source = false;

        for row in selected_registered.iter().copied() {
            if !row.on_disk {
                rows.push(MarketUpdateRow {
                    name: row.name.clone(),
                    state: MarketUpdateState::Missing,
                    source_form: "missing".to_string(),
                    source: row.source.clone(),
                    source_url: row.source_url.clone(),
                    source_type: row.source_type.clone(),
                    skill_path: row.skill_path.clone(),
                    local_version: None,
                    remote_version: None,
                    remote_time: None,
                    note: "lock 有登记但统一库中无此目录（安装已失效，无内容可升级；可重新安装或清理该登记）"
                        .to_string(),
                    stale: false,
                    registered: true,
                    on_disk: false,
                });
                continue;
            }
            let row_dir = skills.join(&row.name);
            let local_version = {
                let frontmatter = read_skill_frontmatter(&row_dir.join("SKILL.md"));
                clean_option(Some(&frontmatter.version)).or_else(|| {
                    cached_versions
                        .get(&row.name)
                        .map(|record| record.version.clone())
                        .and_then(|value| clean_option(Some(&value)))
                })
            };
            let skill_path = clean_option(row.skill_path.as_deref());
            let mut update = MarketUpdateRow {
                name: row.name.clone(),
                state: MarketUpdateState::Unknown,
                source_form: "unknown".to_string(),
                source: row.source.clone(),
                source_url: row.source_url.clone(),
                source_type: row.source_type.clone(),
                skill_path: skill_path.clone(),
                local_version: local_version.clone(),
                remote_version: None,
                remote_time: None,
                note: String::new(),
                stale: false,
                registered: true,
                on_disk: true,
            };

            let wellknown_record = json!({
                "sourceType": row.source_type,
                "source": row.source,
                "sourceBaseUrl": row.source_base_url,
            });
            let wellknown = classify_wellknown(&wellknown_record);
            if wellknown.kind == "wellknown" {
                update.source_form = "wellknown".to_string();
                let remote_body = if wellknown.base_url.is_empty() {
                    None
                } else {
                    let url = format!(
                        "{}/.well-known/skills/{}/SKILL.md",
                        wellknown.base_url.trim_end_matches('/'),
                        encode_path_segment(&row.name)
                    );
                    let (bytes, _status) =
                        http_get_bytes(self.http.as_ref(), &url, HTTP_MAX_JSON_BYTES, cancel).await;
                    bytes
                };
                let comparison =
                    compare_skill_with(&row.name, &row_dir, &wellknown.base_url, |_| remote_body);
                update.state = match comparison.state.as_str() {
                    "outdated" => MarketUpdateState::Outdated,
                    "current" => MarketUpdateState::Current,
                    _ => MarketUpdateState::Unknown,
                };
                update.note = format!("按 well-known 协议比对：{}", comparison.detail);
                rows.push(update);
                continue;
            }

            let owner_repo = parse_github_source(row.source_url.as_deref());
            if owner_repo.is_some() {
                any_github_source = true;
            }
            let local_time =
                if local_version.is_none() && owner_repo.is_some() && skill_path.is_some() {
                    local_skill_time(self.process.as_ref(), &skills, &row.name, row, cancel).await
                } else {
                    None
                };

            if local_version.is_none() {
                if let (Some((owner, repo)), Some(path), Some(local_time)) = (
                    owner_repo.as_ref(),
                    skill_path.as_deref(),
                    local_time.as_deref(),
                ) {
                    update.source_form = "github".to_string();
                    if rate_limited {
                        update.note = GITHUB_LIMIT_HINT.to_string();
                        rows.push(update);
                        continue;
                    }
                    let (remote_time, status) = remote_commit_time(
                        self.http.as_ref(),
                        &self.api_base,
                        owner,
                        repo,
                        Some(path),
                        cancel,
                    )
                    .await;
                    match status {
                        RemoteLookupStatus::RateLimited => {
                            rate_limited = true;
                            update.note = GITHUB_LIMIT_HINT.to_string();
                        }
                        RemoteLookupStatus::Ok
                            if remote_time.is_some()
                                && iso_time_lt(
                                    local_time,
                                    remote_time.as_deref().unwrap_or_default(),
                                ) =>
                        {
                            update.remote_time = remote_time;
                            update.state = MarketUpdateState::Outdated;
                            update.note = "按上游提交时间判定（本地无版本号）：该技能路径有新提交"
                                .to_string();
                        }
                        RemoteLookupStatus::Ok if remote_time.is_some() => {
                            update.remote_time = remote_time;
                            update.state = MarketUpdateState::Current;
                            update.note = "按上游提交时间判定（本地无版本号）：该技能路径无新提交"
                                .to_string();
                        }
                        _ => {
                            update.state = MarketUpdateState::Unknown;
                            update.note = "上游该路径无提交记录或查询失败".to_string();
                        }
                    }
                    rows.push(update);
                    continue;
                }
                update.note = "本地无版本号且无安装时间/路径信息，无法比对".to_string();
                rows.push(update);
                continue;
            }
            let Some((owner, repo)) = owner_repo else {
                update.note = "无 GitHub 来源信息，且不是 well-known 站点，无法比对".to_string();
                rows.push(update);
                continue;
            };
            if rate_limited {
                update.note = GITHUB_LIMIT_HINT.to_string();
                rows.push(update);
                continue;
            }

            update.source_form = "github".to_string();
            let mut remote: Option<String> = None;
            if let Some(path) = skill_path.as_deref() {
                remote = remote_skill_version(
                    self.http.as_ref(),
                    &self.raw_base,
                    &owner,
                    &repo,
                    path,
                    cancel,
                )
                .await;
            }
            let mut note = String::new();
            if remote.is_none() {
                let (tag, status) = remote_latest_version(
                    self.http.as_ref(),
                    &self.api_base,
                    &owner,
                    &repo,
                    cancel,
                )
                .await;
                match status {
                    RemoteLookupStatus::RateLimited => {
                        rate_limited = true;
                        update.note = GITHUB_LIMIT_HINT.to_string();
                        rows.push(update);
                        continue;
                    }
                    RemoteLookupStatus::Ok => {
                        remote = tag;
                        note = "按仓库 tag 判定（远端技能无 version 字段）".to_string();
                    }
                    _ => {
                        note = "远端无技能版本号、无 release/tag".to_string();
                    }
                }
            }
            update.remote_version = remote.clone();
            update.note = note;
            if let (Some(remote), Some(local)) = (remote.as_deref(), local_version.as_deref()) {
                update.state = if is_newer(remote, local) {
                    MarketUpdateState::Outdated
                } else {
                    MarketUpdateState::Current
                };
            } else {
                update.state = MarketUpdateState::Unknown;
            }
            rows.push(update);
        }

        if !selected_unregistered.is_empty() {
            let snapshot = repo_snapshot(
                self.process.as_ref(),
                &skills,
                &selected_unregistered,
                refresh_repo,
                cancel,
            )
            .await;
            for name in &selected_unregistered {
                let (state, note, remote_time) = classify_repo_skill(name, &snapshot);
                let state = match state.as_str() {
                    "repo_outdated" => MarketUpdateState::RepoOutdated,
                    "current" => MarketUpdateState::Current,
                    _ => MarketUpdateState::Unknown,
                };
                let frontmatter = read_skill_frontmatter(&skills.join(name).join("SKILL.md"));
                let local_version = clean_option(Some(&frontmatter.version)).or_else(|| {
                    cached_versions
                        .get(name)
                        .map(|record| record.version.clone())
                        .and_then(|value| clean_option(Some(&value)))
                });
                rows.push(MarketUpdateRow {
                    name: name.clone(),
                    state,
                    source_form: "repo".to_string(),
                    source: snapshot.ok.then(|| snapshot.upstream.clone()).flatten(),
                    source_url: None,
                    source_type: None,
                    skill_path: None,
                    local_version,
                    remote_version: None,
                    remote_time,
                    note,
                    stale: snapshot.stale,
                    registered: false,
                    on_disk: true,
                });
            }
        }

        rows.sort_by(|left, right| left.name.cmp(&right.name));
        let mut summary = summarize_updates(&rows, rate_limited);
        if rate_limited {
            summary.hint = Some(GITHUB_LIMIT_HINT.to_string());
        } else if !github_source_enabled && !any_github_source && rows.is_empty() {
            summary.hint = Some("无可用市场源且技能无来源信息；可在设置页配置市场源".to_string());
        }
        let report = MarketUpdateReport {
            kind: MARKET_CHECK_KIND.to_string(),
            checked_at: self.clock.now(),
            cache_hit: false,
            updates: rows,
            summary,
        };
        if persist_cache && only_set.is_none() && !rate_limited && !report.updates.is_empty() {
            let _ = self.save_check_cache(&report);
        }
        Ok(report)
    }

    fn load_check_cache(&self) -> Option<MarketUpdateReport> {
        let bytes = fs::read(self.paths.market_check_cache_path()).ok()?;
        let cache: MarketCheckCache = serde_json::from_slice(&bytes).ok()?;
        if cache.schema_version != CACHE_SCHEMA_VERSION || cache.kind != MARKET_CHECK_KIND {
            return None;
        }
        let now = self.clock.now();
        let age = now.signed_duration_since(cache.checked_at);
        if age < -ChronoDuration::minutes(5)
            || age > ChronoDuration::seconds(MARKET_CHECK_CACHE_TTL_SECONDS)
        {
            return None;
        }
        if cache.updates.is_empty() || cache.summary.rate_limited {
            return None;
        }
        let mut summary = summarize_updates(&cache.updates, false);
        summary.hint = cache.summary.hint;
        Some(MarketUpdateReport {
            kind: MARKET_CHECK_KIND.to_string(),
            checked_at: cache.checked_at,
            cache_hit: true,
            updates: cache.updates,
            summary,
        })
    }

    fn save_check_cache(&self, report: &MarketUpdateReport) -> Result<(), AppError> {
        let path = self.paths.market_check_cache_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create market cache directory: {error}"),
                )
            })?;
        }
        let cache = MarketCheckCache {
            schema_version: CACHE_SCHEMA_VERSION,
            kind: MARKET_CHECK_KIND.to_string(),
            checked_at: report.checked_at,
            updates: report.updates.clone(),
            summary: report.summary.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&cache).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize market check cache: {error}"),
            )
        })?;
        bytes.push(b'\n');
        AtomicFileStore::always().atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Exact(0o644),
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }

    fn load_featured_cache(&self, limit: usize) -> Option<MarketFeaturedReport> {
        let bytes = fs::read(self.paths.market_featured_path()).ok()?;
        let cache: FeaturedCache = serde_json::from_slice(&bytes).ok()?;
        if cache.schema_version != CACHE_SCHEMA_VERSION || cache.results.is_empty() {
            return None;
        }
        let age = self.clock.now().signed_duration_since(cache.fetched_at);
        if age < -ChronoDuration::minutes(5)
            || age > ChronoDuration::seconds(MARKET_FEATURED_CACHE_TTL_SECONDS)
        {
            return None;
        }
        let unique = cache.results.len();
        let mut results = cache.results;
        results.truncate(limit);
        Some(MarketFeaturedReport {
            results,
            reason: String::new(),
            queries: cache.queries,
            unique,
            failures: Vec::new(),
            cache_hit: true,
        })
    }

    fn save_featured_cache(&self, report: &MarketFeaturedReport) -> Result<(), AppError> {
        let path = self.paths.market_featured_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                AppError::new(
                    ErrorCode::ExecutionError,
                    format!("cannot create market featured cache directory: {error}"),
                )
            })?;
        }
        let cache = FeaturedCache {
            schema_version: CACHE_SCHEMA_VERSION,
            fetched_at: self.clock.now(),
            results: report.results.clone(),
            queries: report.queries.clone(),
        };
        let mut bytes = serde_json::to_vec_pretty(&cache).map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot serialize featured cache: {error}"),
            )
        })?;
        bytes.push(b'\n');
        AtomicFileStore::always().atomic_write_with_options(
            &path,
            &bytes,
            FileMode::Exact(0o644),
            AtomicWriteOptions { backup: false },
        )?;
        Ok(())
    }
}

pub async fn detect_backend(
    process: &dyn ProcessRunner,
    cancel: &CancellationToken,
) -> MarketBackendStatus {
    detect_backend_with_program(process, "npx", cancel).await
}

pub async fn featured(
    market: &SkillMarket,
    limit: usize,
    force: bool,
    cancel: &CancellationToken,
) -> Result<MarketFeaturedReport, AppError> {
    market.featured(limit, force, cancel).await
}

pub async fn detect_backend_with_program(
    process: &dyn ProcessRunner,
    program: &str,
    cancel: &CancellationToken,
) -> MarketBackendStatus {
    let args = vec!["--help".to_string()];
    match run_npx_skills_with_program(process, program, &args, cancel).await {
        Ok(output) if output.status == Some(0) => MarketBackendStatus {
            available: true,
            npx_path: Some(program.to_string()),
            version: None,
            reason: String::new(),
        },
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let reason = if stderr.is_empty() {
                format!("npx skills 不可用：退出码 {}", output.status.unwrap_or(-1))
            } else {
                format!(
                    "npx skills 不可用：{}",
                    stderr.chars().take(200).collect::<String>()
                )
            };
            MarketBackendStatus {
                available: false,
                npx_path: Some(program.to_string()),
                version: None,
                reason,
            }
        }
        Err(error) => MarketBackendStatus::missing(format!(
            "未找到 npx 或 npx skills 不可用：{}",
            error.message.chars().take(200).collect::<String>()
        )),
    }
}

pub fn read_sources(paths: &AppPaths) -> Result<MarketSourcesReport, AppError> {
    let (sources, fallback, invalid) = load_config_market_sources(paths)?;
    let items = sources
        .into_iter()
        .map(market_source_item)
        .collect::<Vec<_>>();
    Ok(MarketSourcesReport {
        view: MarketSourcesView { sources: items },
        fallback,
        invalid: invalid
            .into_iter()
            .map(|(id, message)| MarketSourceIssue { id, message })
            .collect(),
        backend: None,
    })
}

fn market_source_item(source: ConfigMarketSource) -> MarketSourceItem {
    let builtin = source.id == "skills-sh" && source.kind == "skills-sh";
    MarketSourceItem {
        builtin,
        enabled: source.enabled,
        id: source.id,
        kind: source.kind,
        label: source.label,
        url: source.url.unwrap_or_default(),
    }
}

pub fn list_installed(paths: &AppPaths) -> Result<InstalledSkillsReport, AppError> {
    let lock_path = default_lock_path(paths.home_root());
    let skills = skill_dir(paths);
    let lock_exists = lock_path.is_file();
    let lock = read_lock_payload(&lock_path);
    let registered = lock
        .get("skills")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let on_disk = repo_skill_names(&skills)
        .into_iter()
        .collect::<BTreeSet<_>>();
    let names = on_disk
        .iter()
        .cloned()
        .chain(registered.keys().cloned())
        .collect::<BTreeSet<_>>();
    let mut installed = Vec::new();
    for name in names {
        let meta = registered.get(&name).and_then(Value::as_object);
        let text = |key: &str| {
            meta.and_then(|object| object.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let folder_hash = text("skillFolderHash");
        installed.push(InstalledSkill {
            name: name.clone(),
            source: text("source"),
            source_type: text("sourceType"),
            source_url: text("sourceUrl"),
            source_base_url: text("sourceBaseUrl"),
            skill_path: text("skillPath"),
            installed_at: text("installedAt"),
            updated_at: text("updatedAt"),
            folder_hash,
            on_disk: on_disk.contains(&name),
            registered: registered.contains_key(&name),
        });
    }
    let reason = if lock_exists {
        String::new()
    } else {
        format!("未找到来源登记 {}；仅列出磁盘上的技能", lock_path.display())
    };
    Ok(InstalledSkillsReport {
        installed,
        reason,
        lock_path: lock_path.to_string_lossy().into_owned(),
    })
}

fn read_lock_payload(lock_path: &Path) -> Value {
    let Ok(bytes) = fs::read(lock_path) else {
        return json!({});
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
}

pub fn missing_registrations(paths: &AppPaths) -> Result<MissingRegistrations, AppError> {
    let listing = list_installed(paths)?;
    let registered = listing
        .installed
        .iter()
        .filter(|row| row.registered)
        .count();
    let names = listing
        .installed
        .iter()
        .filter(|row| row.registered && !row.on_disk)
        .map(|row| row.name.clone())
        .collect();
    Ok(MissingRegistrations {
        lock_path: listing.lock_path,
        registered,
        names,
    })
}

pub fn prune_missing_registrations(
    paths: &AppPaths,
    dry_run: bool,
) -> Result<PruneMissingRegistrationsResult, AppError> {
    let missing = missing_registrations(paths)?;
    let lock_path = PathBuf::from(&missing.lock_path);
    if missing.names.is_empty() {
        return Ok(PruneMissingRegistrationsResult {
            status: "nothing-to-prune".to_string(),
            lock_path: missing.lock_path,
            removed: 0,
            kept: missing.registered,
            names: Vec::new(),
            backup: None,
            dry_run,
            sha256: None,
            verified: false,
        });
    }
    let kept = missing.registered.saturating_sub(missing.names.len());
    if dry_run {
        return Ok(PruneMissingRegistrationsResult {
            status: "dry-run".to_string(),
            lock_path: missing.lock_path,
            removed: missing.names.len(),
            kept,
            names: missing.names,
            backup: None,
            dry_run: true,
            sha256: None,
            verified: false,
        });
    }
    let mut payload = read_lock_payload(&lock_path);
    let Some(skills) = payload.get_mut("skills").and_then(Value::as_object_mut) else {
        return Err(AppError::new(
            ErrorCode::SnapshotCorrupt,
            "skill lock is missing a skills object",
        ));
    };
    for name in &missing.names {
        skills.remove(name);
    }
    let mut bytes = serde_json::to_vec_pretty(&payload).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!("cannot serialize skill lock: {error}"),
        )
    })?;
    bytes.push(b'\n');
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        &lock_path,
        &bytes,
        FileMode::Preserve,
        AtomicWriteOptions { backup: true },
    )?;
    invalidate_check_cache(paths);
    Ok(PruneMissingRegistrationsResult {
        status: "ok".to_string(),
        lock_path: missing.lock_path,
        removed: missing.names.len(),
        kept,
        names: missing.names,
        backup: receipt.backup.map(|record| record.path),
        dry_run: false,
        sha256: Some(receipt.sha256),
        verified: receipt.verified,
    })
}

pub fn invalidate_check_cache(paths: &AppPaths) -> bool {
    remove_file_if_exists(&paths.market_check_cache_path()).is_ok()
}

pub fn classify_install_source(raw: &str) -> InstallSourceClassification {
    let text = raw.trim();
    if text.is_empty() {
        return rejected_classification("", "安装源为空");
    }
    if text.contains("://") || text.starts_with("git@") {
        if let Err(error) = validate_install_source_value(text) {
            return rejected_classification(text, error.message);
        }
        let parts = match parse_github_url_parts(text) {
            Ok(parts) => parts,
            Err(error) => return rejected_classification(text, error.message),
        };
        let canonical = format!("https://github.com/{}/{}", parts.owner, parts.repo);
        return InstallSourceClassification {
            ok: true,
            kind: "github".to_string(),
            source: text.to_string(),
            host: Some(parts.host),
            owner: Some(parts.owner),
            repo: Some(parts.repo),
            subpath: parts.subpath,
            canonical: Some(canonical),
            package: None,
            reason: String::new(),
        };
    }
    if let Err(error) = validate_install_source_value(text) {
        return rejected_classification(text, error.message);
    }
    InstallSourceClassification {
        ok: true,
        kind: "package".to_string(),
        source: text.to_string(),
        host: None,
        owner: None,
        repo: None,
        subpath: String::new(),
        canonical: None,
        package: Some(text.to_string()),
        reason: String::new(),
    }
}

fn rejected_classification(raw: &str, reason: impl Into<String>) -> InstallSourceClassification {
    InstallSourceClassification {
        ok: false,
        kind: "rejected".to_string(),
        source: raw.to_string(),
        host: None,
        owner: None,
        repo: None,
        subpath: String::new(),
        canonical: None,
        package: None,
        reason: reason.into(),
    }
}

fn parse_github_url_parts(text: &str) -> Result<GitHubUrlParts, AppError> {
    let normalized = text.strip_prefix("git+").unwrap_or(text);
    let (host, path) = if let Some(rest) = normalized.strip_prefix("ssh://git@") {
        rest.split_once('/')
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "无法解析 GitHub 仓库地址"))?
    } else if let Some(rest) = normalized.strip_prefix("git@") {
        rest.split_once(':')
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "无法解析 GitHub 仓库地址"))?
    } else {
        let (scheme, rest) = normalized
            .split_once("://")
            .ok_or_else(|| AppError::new(ErrorCode::InvalidArgument, "无法解析 GitHub 仓库地址"))?;
        if !matches!(scheme, "http" | "https") {
            return Err(AppError::new(
                ErrorCode::BlockedPolicy,
                "仅支持 HTTPS/SSH GitHub 仓库地址",
            ));
        }
        rest.split_once('/').ok_or_else(|| {
            AppError::new(ErrorCode::InvalidArgument, "GitHub URL 必须包含 owner/repo")
        })?
    };
    let host = host.to_ascii_lowercase();
    if !matches!(
        host.as_str(),
        "github.com" | "www.github.com" | "raw.githubusercontent.com"
    ) {
        return Err(AppError::new(
            ErrorCode::BlockedPolicy,
            format!("仅允许 github.com 地址，当前为 {host}"),
        ));
    }
    let path = path.trim_matches('/');
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "无法解析 owner/repo",
        ));
    }
    let owner = segments[0].trim();
    let repo = segments[1]
        .trim()
        .strip_suffix(".git")
        .unwrap_or(segments[1]);
    if !valid_slug(owner) || !valid_slug(repo) {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "owner/repo 不合法",
        ));
    }
    let subpath = if segments.len() >= 4 && segments[2] == "tree" {
        segments[4..].join("/")
    } else {
        String::new()
    };
    Ok(GitHubUrlParts {
        host,
        owner: owner.to_string(),
        repo: repo.to_string(),
        subpath,
    })
}

pub fn plan_install(package: &str) -> MarketOperationPlan {
    let text = package.trim();
    if text.is_empty() {
        return rejected_plan("install", "包名为空");
    }
    if let Err(error) = validate_install_source_value(text) {
        return rejected_plan("install", error.message);
    }
    MarketOperationPlan {
        ok: true,
        action: "install".to_string(),
        source: Some(text.to_string()),
        package: Some(text.to_string()),
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: Vec::new(),
        argv: vec![
            "add".to_string(),
            text.to_string(),
            "-g".to_string(),
            "-y".to_string(),
        ],
        reason: String::new(),
        skipped_missing: Vec::new(),
    }
}

pub fn plan_repo_preview(source: &str) -> MarketOperationPlan {
    let classification = classify_install_source(source);
    if !classification.ok {
        return rejected_plan("preview", classification.reason);
    }
    if classification.kind != "github" {
        return rejected_plan("preview", "预览仅适用于 GitHub 仓库地址");
    }
    let canonical = classification.canonical.unwrap_or(classification.source);
    MarketOperationPlan {
        ok: true,
        action: "preview".to_string(),
        source: Some(canonical.clone()),
        package: None,
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: Vec::new(),
        argv: vec!["add".to_string(), canonical, "-l".to_string()],
        reason: String::new(),
        skipped_missing: Vec::new(),
    }
}

/// Local-only preview plan for CLI dry-run: validates the source syntax and
/// returns a structured plan without starting npx or touching its cache.
pub fn preview_install_plan(source: &str) -> SkillMarketPreview {
    let plan = plan_repo_preview(source);
    if !plan.ok {
        return rejected_preview(source.to_string(), plan.reason);
    }
    SkillMarketPreview {
        declared_count: 0,
        installed_count: 0,
        new_count: 0,
        ok: true,
        parsed_count: 0,
        reason: "dry-run: npx skills preview skipped".to_string(),
        skills: Vec::new(),
        source: plan.source.unwrap_or_else(|| source.to_string()),
    }
}

pub fn plan_install_repo(
    source: &str,
    skills: &[String],
    all_skills: bool,
    agents: &[String],
) -> MarketOperationPlan {
    let classification = classify_install_source(source);
    if !classification.ok {
        return rejected_plan("install", classification.reason);
    }
    if classification.kind != "github" {
        return rejected_plan("install", "该入口仅用于 GitHub 仓库地址");
    }
    let clean_skills: Vec<String> = skills
        .iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if !clean_skills.is_empty() && all_skills {
        return rejected_plan("install", "不能同时指定具体技能与全部技能");
    }
    if clean_skills.is_empty() && !all_skills {
        return rejected_plan(
            "install",
            "未选择要安装的技能：请先预览并勾选，或显式选择全部",
        );
    }
    if clean_skills.iter().any(|name| !safe_skill_name(name)) {
        return rejected_plan("install", "技能名称不合法");
    }
    let clean_agents: Vec<String> = agents
        .iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if clean_agents.iter().any(|name| !valid_slug(name)) {
        return rejected_plan("install", "agent 名称不合法");
    }
    let canonical = classification.canonical.unwrap_or(classification.source);
    let mut argv = vec![
        "add".to_string(),
        canonical.clone(),
        "-g".to_string(),
        "-y".to_string(),
    ];
    if all_skills {
        argv.push("--skill".to_string());
        argv.push("*".to_string());
    } else {
        argv.push("--skill".to_string());
        argv.push(clean_skills.join(","));
    }
    if !clean_agents.is_empty() {
        argv.push("--agent".to_string());
        argv.push(clean_agents.join(","));
    }
    MarketOperationPlan {
        ok: true,
        action: "install".to_string(),
        source: Some(canonical),
        package: None,
        skills: clean_skills,
        all_skills,
        agents: clean_agents,
        names: Vec::new(),
        argv,
        reason: String::new(),
        skipped_missing: Vec::new(),
    }
}

pub fn plan_upgrade(names: &[String]) -> MarketOperationPlan {
    let clean: Vec<String> = names
        .iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if clean.is_empty() {
        return rejected_plan("upgrade", "未指定要升级的技能");
    }
    if clean.iter().any(|name| !safe_skill_name(name)) {
        return rejected_plan("upgrade", "技能名称不合法");
    }
    let mut argv = vec!["update".to_string()];
    argv.extend(clean.iter().cloned());
    argv.push("-g".to_string());
    argv.push("-y".to_string());
    MarketOperationPlan {
        ok: true,
        action: "upgrade".to_string(),
        source: None,
        package: None,
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: clean,
        argv,
        reason: String::new(),
        skipped_missing: Vec::new(),
    }
}

pub fn plan_uninstall(paths: &AppPaths, names: &[String]) -> MarketOperationPlan {
    let clean: Vec<String> = names
        .iter()
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect();
    if clean.is_empty() {
        return rejected_plan("uninstall", "未指定要卸载的技能（避免 npx 进入交互式选择）");
    }
    if clean.iter().any(|name| !safe_skill_name(name)) {
        return rejected_plan("uninstall", "技能名称不合法");
    }
    let probe = verify_installed(paths, &clean);
    if probe.present.is_empty() {
        return rejected_plan(
            "uninstall",
            format!("统一库里没有这些技能：{}", probe.missing.join("、")),
        );
    }
    let mut argv = vec!["remove".to_string()];
    argv.extend(probe.present.iter().cloned());
    argv.push("-g".to_string());
    argv.push("-y".to_string());
    MarketOperationPlan {
        ok: true,
        action: "uninstall".to_string(),
        source: None,
        package: None,
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: probe.present,
        argv,
        reason: String::new(),
        skipped_missing: probe.missing,
    }
}

fn rejected_plan(action: &str, reason: impl Into<String>) -> MarketOperationPlan {
    MarketOperationPlan {
        ok: false,
        action: action.to_string(),
        source: None,
        package: None,
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: Vec::new(),
        argv: Vec::new(),
        reason: reason.into(),
        skipped_missing: Vec::new(),
    }
}

pub fn detect_conflicts(paths: &AppPaths, names: &[String]) -> ConflictReport {
    let root = skill_dir(paths);
    let mut conflicts = Vec::new();
    let mut missing = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() {
            continue;
        }
        if safe_skill_name(name) && root.join(name).is_dir() {
            conflicts.push(name.to_string());
        } else {
            missing.push(name.to_string());
        }
    }
    ConflictReport {
        has_conflict: !conflicts.is_empty(),
        conflicts,
        missing,
        root: root.to_string_lossy().into_owned(),
    }
}

pub fn verify_installed(paths: &AppPaths, names: &[String]) -> VerifyInstalledReport {
    let root = skill_dir(paths);
    let mut present = Vec::new();
    let mut missing = Vec::new();
    for raw in names {
        let name = raw.trim();
        if safe_skill_name(name) && root.join(name).is_dir() {
            present.push(name.to_string());
        } else {
            missing.push(name.to_string());
        }
    }
    VerifyInstalledReport {
        ok: missing.is_empty(),
        present,
        missing,
        root: root.to_string_lossy().into_owned(),
        skipped: None,
    }
}

pub fn verify_removed(paths: &AppPaths, names: &[String]) -> VerifyRemovedReport {
    let root = skill_dir(paths);
    let mut removed = Vec::new();
    let mut remaining = Vec::new();
    for raw in names {
        let name = raw.trim();
        if safe_skill_name(name) && !root.join(name).exists() {
            removed.push(name.to_string());
        } else {
            remaining.push(name.to_string());
        }
    }
    VerifyRemovedReport {
        ok: remaining.is_empty(),
        removed,
        remaining,
        root: root.to_string_lossy().into_owned(),
    }
}

pub fn parse_preview_skills(paths: &AppPaths, raw: &str) -> SkillMarketPreview {
    parse_preview_skills_with_source(paths, raw, "skills.sh")
}

fn parse_preview_skills_with_source(
    paths: &AppPaths,
    raw: &str,
    source: &str,
) -> SkillMarketPreview {
    let text = strip_ansi(raw);
    if text.trim().is_empty() {
        return rejected_preview(source.to_string(), "仓库未返回技能列表".to_string());
    }
    let declared_count = parse_declared_skill_count(&text);
    let mut skills: Vec<SkillMarketPreviewItem> = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim_end();
        let Some((before, after)) = line.split_once('│') else {
            continue;
        };
        if !before.trim().is_empty() {
            continue;
        }
        let spaces = after.bytes().take_while(|byte| *byte == b' ').count();
        let content = after[spaces..].trim_end();
        if spaces == 4 && preview_skill_name(content) {
            skills.push(SkillMarketPreviewItem {
                description: None,
                installed: false,
                name: content.to_string(),
            });
        } else if spaces >= 6 && !content.trim().is_empty() {
            if let Some(last) = skills.last_mut() {
                if last.description.is_none() {
                    last.description = Some(content.to_string());
                }
            }
        }
    }
    if skills.is_empty() {
        return SkillMarketPreview {
            declared_count: declared_count.unwrap_or(0),
            installed_count: 0,
            new_count: 0,
            ok: false,
            parsed_count: 0,
            reason: "这个仓库里没有技能（需要带 SKILL.md 的目录）".to_string(),
            skills: Vec::new(),
            source: source.to_string(),
        };
    }
    let names: Vec<String> = skills.iter().map(|item| item.name.clone()).collect();
    let conflicts = detect_conflicts(paths, &names);
    let installed: BTreeSet<&str> = conflicts.conflicts.iter().map(String::as_str).collect();
    for item in &mut skills {
        item.installed = installed.contains(item.name.as_str());
    }
    let installed_count = skills.iter().filter(|item| item.installed).count();
    SkillMarketPreview {
        declared_count: declared_count.unwrap_or(0),
        installed_count,
        new_count: skills.len().saturating_sub(installed_count),
        ok: true,
        parsed_count: skills.len(),
        reason: String::new(),
        skills,
        source: source.to_string(),
    }
}

fn rejected_preview(source: String, reason: String) -> SkillMarketPreview {
    SkillMarketPreview {
        declared_count: 0,
        installed_count: 0,
        new_count: 0,
        ok: false,
        parsed_count: 0,
        reason,
        skills: Vec::new(),
        source,
    }
}

fn preview_skill_name(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn parse_declared_skill_count(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let index = lower.find("found")?;
    let mut parts = lower[index + "found".len()..].split_whitespace();
    let count = parts.next()?.parse::<usize>().ok()?;
    let label = parts.next()?;
    label.starts_with("skill").then_some(count)
}

pub fn parse_github_source(url: Option<&str>) -> Option<(String, String)> {
    let text = url?.trim();
    if text.is_empty() {
        return None;
    }
    let (host, path) = if let Some(rest) = text.strip_prefix("git@") {
        let (host, path) = rest.split_once(':')?;
        (host.to_string(), path.to_string())
    } else if let Some((scheme, rest)) = text.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "ssh"
        ) {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        (host.to_string(), path.to_string())
    } else {
        let path = text.strip_prefix("github.com/")?;
        ("github.com".to_string(), path.to_string())
    };
    let host = host.to_ascii_lowercase();
    if !matches!(host.as_str(), "github.com" | "www.github.com") {
        return None;
    }
    let path = path
        .split(['?', '#'])
        .next()
        .unwrap_or(&path)
        .trim_matches('/')
        .to_string();
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 {
        return None;
    }
    let owner = segments[0];
    let repo = segments[1].strip_suffix(".git").unwrap_or(segments[1]);
    if !valid_slug(owner) || !valid_slug(repo) {
        return None;
    }
    Some((owner.to_string(), repo.to_string()))
}

pub fn strip_ansi(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut stage = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            stage.push('\n');
        }
        let mut current = line;
        while let Some(position) = current.find("\x1b[1G") {
            current = &current[position + 5..];
        }
        stage.push_str(current);
    }
    let bytes = stage.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == 0x1b {
            index += 1;
            if index >= bytes.len() {
                break;
            }
            match bytes[index] {
                b'[' => {
                    index += 1;
                    while index < bytes.len() && !(0x40..=0x7e).contains(&bytes[index]) {
                        index += 1;
                    }
                    if index < bytes.len() {
                        index += 1;
                    }
                }
                b']' => {
                    index += 1;
                    while index < bytes.len() {
                        if bytes[index] == 0x07 {
                            index += 1;
                            break;
                        }
                        if bytes[index] == 0x1b
                            && index + 1 < bytes.len()
                            && bytes[index + 1] == b'\\'
                        {
                            index += 2;
                            break;
                        }
                        index += 1;
                    }
                }
                _ => index += 1,
            }
        } else if bytes[index] == b'\r' {
            out.push(b'\n');
            index += 1;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    let clean = String::from_utf8_lossy(&out);
    clean
        .lines()
        .filter(|line| {
            let trimmed =
                line.trim_start_matches(|ch: char| ch.is_whitespace() || is_spinner_char(ch));
            !(trimmed.starts_with("Fetching")
                || trimmed.starts_with("Cloning")
                || trimmed.starts_with("Updating"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_spinner_char(ch: char) -> bool {
    matches!(
        ch,
        '◐' | '◓'
            | '◑'
            | '◒'
            | '⠋'
            | '⠙'
            | '⠹'
            | '⠸'
            | '⠼'
            | '⠴'
            | '⠦'
            | '⠧'
            | '⠇'
            | '⠏'
    )
}

fn parse_search_results(clean: &str) -> Vec<MarketSearchResult> {
    let lines: Vec<&str> = clean.split('\n').collect();
    let mut results = Vec::new();
    for (index, raw_line) in lines.iter().enumerate() {
        let line = raw_line.trim();
        let Some((package, rest)) = split_search_entry(line) else {
            continue;
        };
        if !rest.to_ascii_lowercase().contains("install") {
            continue;
        }
        let url = lines
            .get(index + 1)
            .map(|next| next.trim())
            .and_then(|next| next.strip_prefix('└'))
            .map(str::trim)
            .filter(|candidate| {
                candidate.starts_with("https://") || candidate.starts_with("http://")
            })
            .map(str::to_string);
        results.push(MarketSearchResult {
            package: package.to_string(),
            installs_count: parse_installs_value(rest),
            installs: rest.to_string(),
            url,
        });
    }
    results
}

fn split_search_entry(line: &str) -> Option<(&str, &str)> {
    if line.is_empty() {
        return None;
    }
    let split = line.find(char::is_whitespace)?;
    let package = &line[..split];
    let (owner, rest) = package.split_once('/')?;
    let (repo, skill) = rest.split_once('@')?;
    if !valid_slug(owner) || !valid_slug(repo) || !valid_slug(skill) {
        return None;
    }
    let installs = line[split..].trim();
    if installs.is_empty() {
        return None;
    }
    Some((package, installs))
}

fn parse_installs_value(raw: &str) -> u64 {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let install_pos = lower.find("install").unwrap_or(lower.len());
    let prefix = trimmed[..install_pos].trim();
    let mut numeric = String::new();
    let mut suffix = None;
    for ch in prefix.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            numeric.push(ch);
        } else if ch.is_ascii_alphabetic() {
            suffix = Some(ch.to_ascii_uppercase());
            break;
        }
    }
    let Ok(number) = numeric.parse::<f64>() else {
        return 0;
    };
    let multiplier = match suffix {
        Some('K') => 1_000.0,
        Some('M') => 1_000_000.0,
        Some('B') => 1_000_000_000.0,
        _ => 1.0,
    };
    (number * multiplier).round().max(0.0) as u64
}

fn parse_no_result_message(clean: &str) -> Option<String> {
    let lower = clean.to_ascii_lowercase();
    let index = lower.find("no skills found")?;
    Some(
        clean[index..]
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
    )
}

fn package_parts(package: &str) -> (Option<String>, String) {
    let (owner, repo_skill) = package
        .split_once('/')
        .map(|(owner, rest)| (Some(owner.to_string()), rest))
        .unwrap_or((None, package));
    let name = repo_skill
        .rsplit_once('@')
        .map(|(_, name)| name)
        .unwrap_or(repo_skill);
    (owner, name.to_string())
}

fn install_target_names(plan: &MarketOperationPlan) -> Vec<String> {
    if !plan.skills.is_empty() {
        return plan.skills.clone();
    }
    if let Some(package) = plan.package.as_deref() {
        let name = package
            .rsplit_once('@')
            .map(|(_, name)| name)
            .or_else(|| package.rsplit_once('/').map(|(_, name)| name))
            .unwrap_or(package)
            .trim_end_matches(".git");
        return vec![name.to_string()];
    }
    Vec::new()
}

fn rejected_outcome(
    plan: &MarketOperationPlan,
    dry_run: bool,
    reason: String,
) -> MarketOperationOutcome {
    MarketOperationOutcome {
        ok: false,
        dry_run,
        applied: false,
        action: plan.action.clone(),
        reason,
        command: plan.pinned_argv().unwrap_or_default(),
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        verify: None,
        versions_written: 0,
        backups: BTreeMap::new(),
        fallback: None,
        plan: plan.clone(),
    }
}

fn outcome_from_output(
    plan: &MarketOperationPlan,
    command: Vec<String>,
    output: ProcessOutput,
    applied: bool,
) -> MarketOperationOutcome {
    MarketOperationOutcome {
        ok: output.status == Some(0),
        dry_run: false,
        applied,
        action: plan.action.clone(),
        reason: String::new(),
        command,
        exit_code: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        verify: None,
        versions_written: 0,
        backups: BTreeMap::new(),
        fallback: None,
        plan: plan.clone(),
    }
}

fn summarize_updates(rows: &[MarketUpdateRow], rate_limited: bool) -> MarketUpdateSummary {
    let mut summary = MarketUpdateSummary {
        total: rows.len(),
        rate_limited,
        ..MarketUpdateSummary::default()
    };
    for row in rows {
        match row.state {
            MarketUpdateState::Outdated => summary.outdated += 1,
            MarketUpdateState::Current => summary.current += 1,
            MarketUpdateState::Unknown => summary.unknown += 1,
            MarketUpdateState::Missing => summary.missing += 1,
            MarketUpdateState::RepoOutdated => summary.repo_outdated += 1,
        }
    }
    summary
}

fn apply_only_filter(report: MarketUpdateReport, only: Option<&[String]>) -> MarketUpdateReport {
    let Some(only) = only.filter(|names| !names.is_empty()) else {
        return report;
    };
    let wanted: BTreeSet<&str> = only.iter().map(String::as_str).collect();
    let updates = report
        .updates
        .into_iter()
        .filter(|row| wanted.contains(row.name.as_str()))
        .collect::<Vec<_>>();
    let mut summary = summarize_updates(&updates, report.summary.rate_limited);
    summary.hint = report.summary.hint;
    MarketUpdateReport {
        kind: report.kind,
        checked_at: report.checked_at,
        cache_hit: true,
        updates,
        summary,
    }
}

async fn http_get_bytes(
    http: &dyn HttpClient,
    url: &str,
    max_bytes: usize,
    cancel: &CancellationToken,
) -> (Option<Vec<u8>>, u16) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return (None, 0);
    }
    let Ok(parsed) = url.parse() else {
        return (None, 0);
    };
    let mut request = HttpRequest::get(parsed);
    request.timeout = HTTP_TIMEOUT;
    request.max_bytes = max_bytes;
    if let Ok(value) = "skill-mcp-studio".parse() {
        request.headers.insert("User-Agent", value);
    }
    let response = match http.send(request, cancel.clone()).await {
        Ok(response) => response,
        Err(_) => return (None, 0),
    };
    if response.status != 200 {
        return (None, response.status);
    }
    (Some(response.body.to_vec()), 200)
}

async fn http_get_json(
    http: &dyn HttpClient,
    url: &str,
    cancel: &CancellationToken,
) -> (Option<Value>, u16) {
    let (bytes, status) = http_get_bytes(http, url, HTTP_MAX_JSON_BYTES, cancel).await;
    let Some(bytes) = bytes else {
        return (None, status);
    };
    (serde_json::from_slice(&bytes).ok(), status)
}

async fn http_get_text(
    http: &dyn HttpClient,
    url: &str,
    cancel: &CancellationToken,
) -> (Option<String>, u16) {
    let (bytes, status) = http_get_bytes(http, url, HTTP_MAX_JSON_BYTES, cancel).await;
    let Some(bytes) = bytes else {
        return (None, status);
    };
    (Some(String::from_utf8_lossy(&bytes).into_owned()), status)
}

async fn remote_latest_version(
    http: &dyn HttpClient,
    api_base: &str,
    owner: &str,
    repo: &str,
    cancel: &CancellationToken,
) -> (Option<String>, RemoteLookupStatus) {
    let base = api_base.trim_end_matches('/');
    let release_url = format!("{base}/repos/{owner}/{repo}/releases/latest");
    let (data, status) = http_get_json(http, &release_url, cancel).await;
    if matches!(status, 403 | 429) {
        return (None, RemoteLookupStatus::RateLimited);
    }
    if let Some(tag) = data
        .as_ref()
        .and_then(|value| value.get("tag_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        return (Some(strip_v_prefix(tag)), RemoteLookupStatus::Ok);
    }
    let tags_url = format!("{base}/repos/{owner}/{repo}/tags?per_page=1");
    let (tags, status) = http_get_json(http, &tags_url, cancel).await;
    if matches!(status, 403 | 429) {
        return (None, RemoteLookupStatus::RateLimited);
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
        Some(tag) => (Some(tag), RemoteLookupStatus::Ok),
        None => (None, RemoteLookupStatus::Unavailable),
    }
}

async fn remote_skill_version(
    http: &dyn HttpClient,
    raw_base: &str,
    owner: &str,
    repo: &str,
    skill_path: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    let path = skill_path.trim().trim_start_matches('/');
    if path.is_empty() {
        return None;
    }
    let encoded = encode_url_path(path);
    let url = format!(
        "{}/{owner}/{repo}/HEAD/{encoded}",
        raw_base.trim_end_matches('/')
    );
    let (text, status) = http_get_text(http, &url, cancel).await;
    if status != 200 {
        return None;
    }
    let text = text?;
    let frontmatter = parse_frontmatter_text(&text);
    clean_option(Some(&frontmatter.version))
}

async fn remote_commit_time(
    http: &dyn HttpClient,
    api_base: &str,
    owner: &str,
    repo: &str,
    path: Option<&str>,
    cancel: &CancellationToken,
) -> (Option<String>, RemoteLookupStatus) {
    let base = api_base.trim_end_matches('/');
    let mut url = format!("{base}/repos/{owner}/{repo}/commits?per_page=1");
    if let Some(path) = path.map(str::trim).filter(|value| !value.is_empty()) {
        url.push_str("&path=");
        url.push_str(&encode_query_value(path));
    }
    let (data, status) = http_get_json(http, &url, cancel).await;
    if matches!(status, 403 | 429) {
        return (None, RemoteLookupStatus::RateLimited);
    }
    let Some(data) = data else {
        return (None, RemoteLookupStatus::Unavailable);
    };
    let Some(items) = data.as_array() else {
        return (None, RemoteLookupStatus::Unavailable);
    };
    let Some(first) = items.first() else {
        return (None, RemoteLookupStatus::NoCommits);
    };
    let commit = first.get("commit");
    let date = commit
        .and_then(|value| value.get("committer"))
        .and_then(|value| value.get("date"))
        .and_then(Value::as_str)
        .or_else(|| {
            commit
                .and_then(|value| value.get("author"))
                .and_then(|value| value.get("date"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    match date {
        Some(date) => (Some(date), RemoteLookupStatus::Ok),
        None => (None, RemoteLookupStatus::Unavailable),
    }
}

async fn local_skill_time(
    process: &dyn ProcessRunner,
    skills_dir: &Path,
    name: &str,
    row: &InstalledSkill,
    cancel: &CancellationToken,
) -> Option<String> {
    let skill_path = skills_dir.join(name);
    if !skill_path.is_dir() {
        return row.updated_at.clone().or_else(|| row.installed_at.clone());
    }
    let mut candidates = Vec::new();
    if skills_dir.join(".git").exists() {
        let mut spec = ProcessSpec::new("git");
        spec.args = vec![
            "log".to_string(),
            "-1".to_string(),
            "--format=%ct".to_string(),
            "--".to_string(),
            format!("{name}/"),
        ];
        spec.cwd = Some(skills_dir.to_path_buf());
        spec.env = EnvPolicy::minimal();
        spec.timeout = Duration::from_secs(10);
        if let Ok(output) = process.run(spec, cancel.child_token()).await {
            if output.status == Some(0) {
                let raw = String::from_utf8_lossy(&output.stdout);
                if let Ok(seconds) = raw.trim().parse::<i64>() {
                    if let Some(instant) = DateTime::<Utc>::from_timestamp(seconds, 0) {
                        candidates.push(instant.to_rfc3339_opts(SecondsFormat::Secs, true));
                    }
                }
            }
        }
    }
    if let Ok(metadata) = fs::metadata(skill_path.join("SKILL.md")) {
        if let Ok(modified) = metadata.modified() {
            let instant = DateTime::<Utc>::from(modified);
            candidates.push(instant.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        }
    }
    candidates
        .into_iter()
        .max()
        .or(row.updated_at.clone())
        .or_else(|| row.installed_at.clone())
}

fn iso_time_lt(left: &str, right: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(left),
        DateTime::parse_from_rfc3339(right),
    ) {
        (Ok(left), Ok(right)) => left < right,
        _ => left < right,
    }
}

fn strip_v_prefix(value: &str) -> String {
    value.trim_start_matches(['v', 'V']).to_string()
}

fn encode_path_segment(value: &str) -> String {
    encode_with_safe_bytes(value, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
    })
}

fn encode_url_path(path: &str) -> String {
    path.split('/')
        .map(encode_path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

fn encode_query_value(value: &str) -> String {
    encode_with_safe_bytes(value, |byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/')
    })
}

fn encode_with_safe_bytes<F>(value: &str, is_safe: F) -> String
where
    F: Fn(u8) -> bool,
{
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if is_safe(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}
