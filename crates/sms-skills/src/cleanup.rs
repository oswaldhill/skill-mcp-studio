use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sms_contracts::cleanup::{
    ApplyCleanupRequest, ApplyCleanupResult, CleanupClientGuidance, CleanupFilter, CleanupItem,
    CleanupPreview, CleanupPreviewSummary, ClientCleanupResult, ConfigView, CoverageQuality,
    PreviewRequest, SkillCleanupResult, SkillClientRow, SkillLinkForm, StateRevision, UndoAction,
    UsageCoverage, UsageReport, UsageSummary,
};
use sms_contracts::receipt::{
    OperationReceipt, OperationTargetReceipt, ReceiptStatus, RecoveryHint, RecoveryKind,
    Sensitivity, VerificationState,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::sha256_bytes;
use sms_foundation::CancellationToken;

use crate::cleanup_state;
use crate::toggle::{disable_skill, SkillClientTarget};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupPreviewOptions {
    pub now: DateTime<Utc>,
    pub filter: CleanupFilter,
    pub snoozed: bool,
}

pub trait UsageSource {
    fn scan_full(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(UsageReport, StateRevision), AppError>;
}

pub trait ClientStateSource {
    fn load_clients(&self) -> Result<(Vec<SkillClientRow>, StateRevision), AppError>;
}

pub trait ConfigSource {
    fn load_config(&self) -> Result<ConfigView, AppError>;
}

pub trait CleanupExecutor {
    fn apply_cleanup(
        &self,
        usage_source: &dyn UsageSource,
        client_source: &dyn ClientStateSource,
        unified_dir: &Path,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError>;
}

pub fn normalize_filter(value: Option<&str>) -> CleanupFilter {
    match value
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "never" => CleanupFilter::Never,
        "7" => CleanupFilter::Days7,
        "14" => CleanupFilter::Days14,
        "30" => CleanupFilter::Days30,
        "90" => CleanupFilter::Days90,
        _ => CleanupFilter::DEFAULT,
    }
}

pub fn filter_key(filter: CleanupFilter) -> &'static str {
    match filter {
        CleanupFilter::Never => "never",
        CleanupFilter::Days7 => "7",
        CleanupFilter::Days14 => "14",
        CleanupFilter::Days30 => "30",
        CleanupFilter::Days90 => "90",
    }
}

fn filter_days(filter: CleanupFilter) -> Option<u32> {
    match filter {
        CleanupFilter::Never => None,
        CleanupFilter::Days7 => Some(7),
        CleanupFilter::Days14 => Some(14),
        CleanupFilter::Days30 => Some(30),
        CleanupFilter::Days90 => Some(90),
    }
}

pub fn preview_skill_cleanup(
    paths: &AppPaths,
    usage: &UsageReport,
    clients: &[SkillClientRow],
    request: &PreviewRequest,
) -> Result<CleanupPreview, AppError> {
    let state = cleanup_state::load_state(paths)?;
    Ok(build_cleanup_preview(
        usage,
        clients,
        &CleanupPreviewOptions {
            now: request.now,
            filter: request.filter,
            snoozed: state.dismissed,
        },
    ))
}

pub fn build_cleanup_preview(
    usage: &UsageReport,
    clients: &[SkillClientRow],
    options: &CleanupPreviewOptions,
) -> CleanupPreview {
    let usage_revision = compute_usage_revision(usage);
    let clients_revision = compute_clients_revision(clients);
    build_cleanup_preview_with_revisions(
        usage,
        clients,
        options,
        &usage_revision,
        &clients_revision,
    )
}

pub fn build_cleanup_preview_with_revisions(
    usage: &UsageReport,
    clients: &[SkillClientRow],
    options: &CleanupPreviewOptions,
    usage_revision: &str,
    clients_revision: &str,
) -> CleanupPreview {
    let mut sorted_clients: Vec<SkillClientRow> = clients
        .iter()
        .filter(|client| client.install_state != "none" && !client.skills_paths.is_empty())
        .cloned()
        .collect();
    sorted_clients.sort_by(|left, right| left.name.cmp(&right.name));
    let guidance: Vec<CleanupClientGuidance> = sorted_clients.iter().map(client_guidance).collect();
    let guidance_by_name: BTreeMap<&str, &CleanupClientGuidance> = guidance
        .iter()
        .map(|item| (item.name.as_str(), item))
        .collect();
    let mut universe: BTreeSet<String> = usage.summary.installed_names.iter().cloned().collect();
    if usage.summary.installed_names.is_empty() {
        universe.extend(usage.skills.keys().cloned());
        for client in &sorted_clients {
            universe.extend(client.states.keys().cloned());
        }
    }
    let mut items = Vec::new();
    let mut used_unknown_time = Vec::new();
    for name in universe {
        let enabled_clients: Vec<String> = sorted_clients
            .iter()
            .filter(|client| client.states.get(&name).map(String::as_str) == Some("enabled"))
            .map(|client| client.name.clone())
            .collect();
        if enabled_clients.is_empty() {
            continue;
        }
        let actionable_clients: Vec<String> = sorted_clients
            .iter()
            .filter(|client| {
                client.states.get(&name).map(String::as_str) == Some("enabled")
                    && client.skill_link_form == SkillLinkForm::PerSkill
                    && client.fix_supported
            })
            .map(|client| client.name.clone())
            .collect();
        let blocked_clients: Vec<String> = sorted_clients
            .iter()
            .filter(|client| {
                client.states.get(&name).map(String::as_str) == Some("enabled")
                    && matches!(
                        client.skill_link_form,
                        SkillLinkForm::Root | SkillLinkForm::Mixed | SkillLinkForm::Unknown
                    )
                    && guidance_by_name
                        .get(client.name.as_str())
                        .is_some_and(|item| !item.actionable)
            })
            .map(|client| client.name.clone())
            .collect();
        let usage_row = usage.skills.get(&name);
        let used = usage_row.is_some_and(|row| row.used);
        let (reason, last_used, idle_days, eligible_filters) = if !used {
            ("never_used", None, None, CleanupFilter::VALUES.to_vec())
        } else {
            let timestamp = usage_row.and_then(|row| row.last_used_utc.or(row.last_used));
            let Some(timestamp) = timestamp else {
                used_unknown_time.push(name.clone());
                continue;
            };
            let seconds = (options.now - timestamp).num_seconds();
            let idle_days = if seconds <= 0 {
                0u32
            } else {
                u32::try_from(seconds / 86_400).unwrap_or(u32::MAX)
            };
            if idle_days < 7 {
                continue;
            }
            let mut eligible = Vec::new();
            for filter in [
                CleanupFilter::Days7,
                CleanupFilter::Days14,
                CleanupFilter::Days30,
                CleanupFilter::Days90,
            ] {
                if filter_days(filter).is_some_and(|threshold| threshold <= idle_days) {
                    eligible.push(filter);
                }
            }
            ("stale", Some(timestamp), Some(idle_days), eligible)
        };
        items.push(CleanupItem {
            name: name.clone(),
            reason: reason.to_string(),
            last_used,
            idle_days,
            eligible_filters,
            enabled_count: enabled_clients.len(),
            enabled_clients,
            actionable_clients,
            actionable_links: 0,
            blocked_clients,
            total_clients: sorted_clients.len(),
        });
        if let Some(item) = items.last_mut() {
            item.actionable_links = item.actionable_clients.len();
        }
    }
    items.sort_by(|left, right| {
        (
            left.reason != "never_used",
            std::cmp::Reverse(left.idle_days.unwrap_or(0)),
            left.name.as_str(),
        )
            .cmp(&(
                right.reason != "never_used",
                std::cmp::Reverse(right.idle_days.unwrap_or(0)),
                right.name.as_str(),
            ))
    });
    used_unknown_time.sort();
    used_unknown_time.dedup();
    let mut summary_by_filter = BTreeMap::new();
    for filter in CleanupFilter::VALUES {
        summary_by_filter.insert(
            filter_key(filter).to_string(),
            summarize_for_filter(&items, filter),
        );
    }
    let summary = summary_by_filter
        .get(filter_key(options.filter))
        .cloned()
        .unwrap_or_else(zero_summary);
    let warnings = usage_warnings(&usage.coverage, &used_unknown_time);
    let preview_revision =
        compute_preview_revision(usage_revision, clients_revision, options.snoozed, &items);
    CleanupPreview {
        kind: "skill-cleanup-preview".to_string(),
        ok: true,
        preview_revision,
        filter: options.filter,
        default_filter: CleanupFilter::DEFAULT,
        source: usage.source.clone(),
        now: options.now,
        coverage: usage.coverage.clone(),
        warnings,
        used_unknown_time,
        snoozed: options.snoozed,
        default_selection_allowed: usage.coverage.quality == CoverageQuality::Sufficient,
        summary,
        summary_by_filter,
        items,
        clients: guidance,
        generated_at: options.now,
    }
}

pub fn eligible_items(preview: &CleanupPreview, filter: CleanupFilter) -> Vec<&CleanupItem> {
    preview
        .items
        .iter()
        .filter(|item| item.eligible_filters.contains(&filter))
        .collect()
}

fn summarize_for_filter(items: &[CleanupItem], filter: CleanupFilter) -> CleanupPreviewSummary {
    let mut summary = zero_summary();
    for item in items
        .iter()
        .filter(|item| item.eligible_filters.contains(&filter))
    {
        summary.total += 1;
        if item.reason == "never_used" {
            summary.never += 1;
        } else {
            summary.stale += 1;
        }
        if item.actionable_links > 0 {
            summary.actionable_skills += 1;
            summary.actionable_links += item.actionable_links;
        }
        if !item.blocked_clients.is_empty() {
            summary.blocked_skills += 1;
        }
    }
    summary
}

fn zero_summary() -> CleanupPreviewSummary {
    CleanupPreviewSummary {
        actionable_links: 0,
        actionable_skills: 0,
        blocked_skills: 0,
        never: 0,
        stale: 0,
        total: 0,
    }
}

fn client_guidance(client: &SkillClientRow) -> CleanupClientGuidance {
    let actionable = client.skill_link_form == SkillLinkForm::PerSkill && client.fix_supported;
    let migrate_command = if client.skill_link_form == SkillLinkForm::Root && client.fix_supported {
        Some(format!(
            "skill-mcp-studio-cli --migrate-skill-links --client \"{}\"",
            client.name.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    } else {
        None
    };
    let manual_steps = match client.skill_link_form {
        SkillLinkForm::Root if !client.fix_supported => vec![
            "该客户端不支持自动迁移，请在客户端外手工整理为 per-skill 链接".to_string(),
            "重新运行清理预览确认可操作链接".to_string(),
        ],
        SkillLinkForm::Mixed => vec![
            "先备份该客户端的技能目录".to_string(),
            "把逐技能链接与共享目录链接整理为单一 per-skill 形态".to_string(),
            "重新运行清理预览确认可操作链接".to_string(),
        ],
        SkillLinkForm::Unknown => vec![
            "确认该客户端的技能目录链接形态".to_string(),
            "重新运行清理预览确认可操作链接".to_string(),
        ],
        _ => Vec::new(),
    };
    CleanupClientGuidance {
        name: client.name.clone(),
        skill_link_form: client.skill_link_form,
        fix_supported: client.fix_supported,
        actionable,
        migrate_command,
        manual_steps,
    }
}

fn usage_warnings(coverage: &UsageCoverage, used_unknown_time: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    if coverage.scanned_files == 0 || coverage.parsed_files == 0 {
        warnings.push("no_session_logs".to_string());
    }
    if coverage.parsed_files > 0 && coverage.valid_timestamp_records == 0 {
        warnings.push("no_valid_usage_timestamps".to_string());
    }
    if coverage.quality == CoverageQuality::Partial
        || coverage.invalid_lines > 0
        || coverage.scan_errors > 0
    {
        warnings.push("partial_usage_logs".to_string());
    }
    if !used_unknown_time.is_empty() {
        warnings.push("missing_usage_timestamps".to_string());
    }
    warnings
}

#[derive(Serialize)]
struct UsageDigest<'a> {
    coverage: &'a UsageCoverage,
    skills: Vec<UsageSkillDigest<'a>>,
    summary: &'a UsageSummary,
    tool_calls: usize,
}

#[derive(Serialize)]
struct UsageSkillDigest<'a> {
    browse: usize,
    edit: usize,
    first_used: Option<DateTime<Utc>>,
    last_edit: Option<DateTime<Utc>>,
    last_used: Option<DateTime<Utc>>,
    load: usize,
    name: &'a str,
    sessions: usize,
    tools: &'a BTreeMap<String, u64>,
    used: bool,
}

pub fn compute_usage_revision(usage: &UsageReport) -> String {
    let digest = UsageDigest {
        coverage: &usage.coverage,
        skills: usage
            .skills
            .values()
            .map(|skill| UsageSkillDigest {
                browse: skill.browse,
                edit: skill.edit,
                first_used: skill.first_used,
                last_edit: skill.last_edit,
                last_used: skill.last_used_utc.or(skill.last_used),
                load: skill.load,
                name: &skill.name,
                sessions: skill.sessions,
                tools: &skill.tools,
                used: skill.used,
            })
            .collect(),
        summary: &usage.summary,
        tool_calls: usage.tool_calls,
    };
    canonical_sha256(&digest)
}

#[derive(Serialize)]
struct ClientDigest {
    fix_supported: bool,
    install_state: String,
    name: String,
    skill_link_form: SkillLinkForm,
    skills_paths: Vec<String>,
    states: BTreeMap<String, String>,
}

pub fn compute_clients_revision(clients: &[SkillClientRow]) -> String {
    let mut rows = clients.to_vec();
    rows.sort_by(|left, right| left.name.cmp(&right.name));
    let digest: Vec<ClientDigest> = rows
        .into_iter()
        .map(|client| ClientDigest {
            fix_supported: client.fix_supported,
            install_state: client.install_state,
            name: client.name,
            skill_link_form: client.skill_link_form,
            skills_paths: client
                .skills_paths
                .into_iter()
                .map(|path| format!("sha256:{}", sha256_bytes(path.as_bytes())))
                .collect(),
            states: client.states,
        })
        .collect();
    canonical_sha256(&digest)
}

#[derive(Serialize)]
struct EligibleDigestItem<'a> {
    name: &'a str,
    reason: &'a str,
    last_used: Option<DateTime<Utc>>,
    idle_days: Option<u32>,
    eligible_filters: &'a [CleanupFilter],
    actionable_clients: &'a [String],
    blocked_clients: &'a [String],
    actionable_links: usize,
}

pub fn compute_preview_revision(
    usage_revision: &str,
    clients_revision: &str,
    snoozed: bool,
    items: &[CleanupItem],
) -> String {
    let mut sorted: Vec<&CleanupItem> = items.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    let digest: Vec<EligibleDigestItem<'_>> = sorted
        .into_iter()
        .map(|item| EligibleDigestItem {
            name: &item.name,
            reason: &item.reason,
            last_used: item.last_used,
            idle_days: item.idle_days,
            eligible_filters: &item.eligible_filters,
            actionable_clients: &item.actionable_clients,
            blocked_clients: &item.blocked_clients,
            actionable_links: item.actionable_links,
        })
        .collect();
    let eligible_digest = canonical_sha256(&digest);
    let input = format!(
        "skill-cleanup-preview:v1\n{usage_revision}\n{clients_revision}\n{snoozed}\n{eligible_digest}"
    );
    sha256_bytes(input.as_bytes())
}

fn canonical_sha256<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    sha256_bytes(&bytes)
}

pub struct DefaultCleanupExecutor {
    paths: AppPaths,
    now: Option<DateTime<Utc>>,
}

impl DefaultCleanupExecutor {
    pub fn new(paths: AppPaths) -> Self {
        Self { paths, now: None }
    }

    pub fn with_now(mut self, now: DateTime<Utc>) -> Self {
        self.now = Some(now);
        self
    }

    fn run(
        &self,
        usage_source: &dyn UsageSource,
        client_source: &dyn ClientStateSource,
        unified_dir: &Path,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError> {
        if cancel.is_cancelled() {
            return Err(AppError::new(
                ErrorCode::ExecutionError,
                "skill cleanup cancelled",
            ));
        }
        let requested = validate_requested_names(&request.skill_names)?;
        let (usage, usage_revision) = usage_source.scan_full(cancel)?;
        let (clients, clients_revision) = client_source.load_clients()?;
        let state = cleanup_state::load_state(&self.paths)?;
        let now = self.now.unwrap_or_else(Utc::now);
        let options = CleanupPreviewOptions {
            now,
            filter: request.filter,
            snoozed: state.dismissed,
        };
        let usage_digest = if usage_revision.usage.is_empty() {
            compute_usage_revision(&usage)
        } else {
            usage_revision.usage.clone()
        };
        let clients_digest = if clients_revision.clients.is_empty() {
            compute_clients_revision(&clients)
        } else {
            clients_revision.clients.clone()
        };
        let preview = build_cleanup_preview_with_revisions(
            &usage,
            &clients,
            &options,
            &usage_digest,
            &clients_digest,
        );
        let state_changed_since_preview = if let Some(expected) = &request.expected_preview_revision
        {
            if expected != &preview.preview_revision {
                return Err(AppError::new(
                    ErrorCode::StalePreview,
                    "技能清理预览已过期，请重新预览",
                ));
            }
            Some(false)
        } else {
            None
        };
        let eligible = eligible_items(&preview, request.filter);
        for name in &requested {
            let Some(item) = eligible.iter().find(|item| &item.name == name) else {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("技能 {name:?} 不在当前筛选的可执行候选中"),
                ));
            };
            if item.actionable_links == 0 {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    format!("技能 {name:?} 没有可操作的技能链接"),
                ));
            }
        }
        let rows: BTreeMap<String, SkillClientRow> = clients
            .iter()
            .map(|client| (client.name.clone(), client.clone()))
            .collect();
        let guide_by_name: BTreeMap<String, CleanupClientGuidance> = preview
            .clients
            .iter()
            .map(|guide| (guide.name.clone(), guide.clone()))
            .collect();
        let mut results = Vec::new();
        for name in &requested {
            let item = preview
                .items
                .iter()
                .find(|item| &item.name == name)
                .expect("validated above");
            let mut client_results = Vec::new();
            for client_name in &item.actionable_clients {
                let row = rows.get(client_name).expect("client row exists");
                let target = SkillClientTarget {
                    name: row.name.clone(),
                    skills_paths: row.skills_paths.clone(),
                    fix_supported: row.fix_supported,
                };
                let toggle = disable_skill(&target, name, unified_dir, request.dry_run);
                let (status, reason, verification) = match toggle.status.as_str() {
                    "updated" => ("updated", String::new(), "verified"),
                    "unchanged" => ("unchanged", String::new(), "verified"),
                    "dry-run" => ("dry-run", String::new(), "planned"),
                    "skip" => ("blocked", "link_form_blocked".to_string(), "skipped"),
                    "unsupported" => ("unsupported", "unsupported".to_string(), "skipped"),
                    _ => ("error", toggle.message.clone(), "failed"),
                };
                let guide = guide_by_name.get(client_name);
                client_results.push(ClientCleanupResult {
                    client: client_name.clone(),
                    status: status.to_string(),
                    reason,
                    message: toggle.message,
                    path: toggle.path,
                    verification: verification.to_string(),
                    migrate_command: guide.and_then(|guide| guide.migrate_command.clone()),
                    manual_steps: guide
                        .map(|guide| guide.manual_steps.clone())
                        .unwrap_or_default(),
                });
            }
            for client_name in &item.blocked_clients {
                let guide = guide_by_name.get(client_name);
                let row = rows.get(client_name);
                let form = guide
                    .map(|guide| guide.skill_link_form)
                    .or_else(|| row.map(|row| row.skill_link_form))
                    .unwrap_or(SkillLinkForm::Unknown);
                let reason = match form {
                    SkillLinkForm::Root => "root_form",
                    SkillLinkForm::Mixed => "mixed_form",
                    SkillLinkForm::Unknown => "unknown_form",
                    _ => "link_form_blocked",
                };
                let migrate_command = guide.and_then(|guide| guide.migrate_command.clone());
                let manual_steps = guide
                    .map(|guide| guide.manual_steps.clone())
                    .unwrap_or_default();
                let message = migrate_command
                    .clone()
                    .or_else(|| manual_steps.first().cloned())
                    .unwrap_or_else(|| "该客户端需要先迁移链接形态".to_string());
                client_results.push(ClientCleanupResult {
                    client: client_name.clone(),
                    status: "blocked".to_string(),
                    reason: reason.to_string(),
                    message,
                    path: row
                        .and_then(|row| row.skills_paths.first())
                        .cloned()
                        .unwrap_or_default(),
                    verification: "skipped".to_string(),
                    migrate_command,
                    manual_steps,
                });
            }
            let actionable_results: Vec<&ClientCleanupResult> = client_results
                .iter()
                .filter(|result| result.status != "blocked" && result.status != "unsupported")
                .collect();
            let errors = actionable_results
                .iter()
                .filter(|result| result.status == "error")
                .count();
            let updated = actionable_results
                .iter()
                .filter(|result| result.status == "updated")
                .count();
            let unchanged = actionable_results
                .iter()
                .filter(|result| result.status == "unchanged")
                .count();
            let all_dry = !actionable_results.is_empty()
                && actionable_results
                    .iter()
                    .all(|result| result.status == "dry-run");
            let status = if all_dry {
                "dry-run"
            } else if errors == 0 && updated > 0 {
                "updated"
            } else if errors == 0 && unchanged > 0 {
                "unchanged"
            } else if errors > 0 && (updated > 0 || unchanged > 0) {
                "partial"
            } else if errors > 0 {
                "error"
            } else {
                "skipped"
            };
            let verification = if all_dry {
                "planned"
            } else if errors > 0 {
                "failed"
            } else if status == "skipped" {
                "skipped"
            } else {
                "verified"
            };
            let undo_clients: Vec<String> = actionable_results
                .iter()
                .filter(|result| matches!(result.status.as_str(), "updated" | "unchanged"))
                .map(|result| result.client.clone())
                .collect();
            let undo_action = (!request.dry_run && !undo_clients.is_empty()).then(|| UndoAction {
                kind: "enable_skill".to_string(),
                skill: name.clone(),
                clients: undo_clients,
            });
            let blockers = client_results
                .iter()
                .filter(|result| result.status == "blocked")
                .count();
            let reason = actionable_results
                .iter()
                .filter(|result| result.status == "error")
                .map(|result| result.message.clone())
                .collect::<Vec<_>>()
                .join("; ");
            let message = if all_dry {
                format!("将关闭 {name} 的 {} 个客户端链接", actionable_results.len())
            } else if errors == 0 {
                format!(
                    "已处理 {name}：{} 个更新、{} 个未变化，{} 个客户端阻塞",
                    updated, unchanged, blockers
                )
            } else {
                format!("{name} 清理部分失败：{} 个错误", errors)
            };
            results.push(SkillCleanupResult {
                name: name.clone(),
                status: status.to_string(),
                reason,
                message,
                actionable_clients: item.actionable_clients.clone(),
                blocked_clients: item.blocked_clients.clone(),
                skill_body_retained: true,
                verification: verification.to_string(),
                undo_action,
                clients: client_results,
            });
        }
        let ok = !requested.is_empty()
            && results.iter().all(|result| {
                matches!(
                    result.status.as_str(),
                    "updated" | "unchanged" | "dry-run" | "skipped"
                )
            });
        let post = if request.dry_run {
            preview.clone()
        } else {
            let (new_clients, new_revision) = client_source.load_clients()?;
            let new_clients_digest = if new_revision.clients.is_empty() {
                compute_clients_revision(&new_clients)
            } else {
                new_revision.clients
            };
            build_cleanup_preview_with_revisions(
                &usage,
                &new_clients,
                &options,
                &usage_digest,
                &new_clients_digest,
            )
        };
        let receipt = build_receipt(&requested, &results, request.dry_run, ok, now);
        let summary = cleanup_summary(&results, &preview);
        Ok(ApplyCleanupResult {
            kind: "skill-cleanup-apply".to_string(),
            ok,
            dry_run: request.dry_run,
            filter: request.filter,
            preview_revision: preview.preview_revision,
            requested,
            summary,
            results,
            coverage: usage.coverage,
            warnings: preview.warnings,
            post_preview: Some(post),
            state_changed_since_preview,
            receipt,
        })
    }
}

impl CleanupExecutor for DefaultCleanupExecutor {
    fn apply_cleanup(
        &self,
        usage_source: &dyn UsageSource,
        client_source: &dyn ClientStateSource,
        unified_dir: &Path,
        request: &ApplyCleanupRequest,
        cancel: &CancellationToken,
    ) -> Result<ApplyCleanupResult, AppError> {
        self.run(usage_source, client_source, unified_dir, request, cancel)
    }
}

fn validate_requested_names(names: &[String]) -> Result<Vec<String>, AppError> {
    if names.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            "至少需要选择一个技能",
        ));
    }
    let mut requested = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::new(ErrorCode::InvalidArgument, "技能名不能为空"));
        }
        if !requested.iter().any(|existing| existing == name) {
            requested.push(name.to_string());
        }
    }
    Ok(requested)
}

fn cleanup_summary(results: &[SkillCleanupResult], preview: &CleanupPreview) -> serde_json::Value {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut blocked_links = 0usize;
    for result in results {
        *counts.entry(result.status.as_str()).or_default() += 1;
        blocked_links += result
            .clients
            .iter()
            .filter(|client| client.status == "blocked")
            .count();
    }
    serde_json::json!({
        "skills": results.len(),
        "updated": counts.get("updated").copied().unwrap_or(0),
        "unchanged": counts.get("unchanged").copied().unwrap_or(0),
        "dry_run": counts.get("dry-run").copied().unwrap_or(0),
        "partial": counts.get("partial").copied().unwrap_or(0),
        "error": counts.get("error").copied().unwrap_or(0),
        "blocked_links": blocked_links,
        "eligible_links": results.iter().map(|result| result.actionable_clients.len()).sum::<usize>(),
        "coverage_quality": preview.coverage.quality,
        "default_filter": preview.default_filter,
    })
}

fn receipt_target_status(status: &str) -> ReceiptStatus {
    match status {
        "updated" => ReceiptStatus::Succeeded,
        "unchanged" => ReceiptStatus::Unchanged,
        "dry-run" => ReceiptStatus::Planned,
        "blocked" => ReceiptStatus::Blocked,
        "error" | "partial" => ReceiptStatus::Failed,
        _ => ReceiptStatus::Blocked,
    }
}

fn receipt_verification(state: &str) -> VerificationState {
    match state {
        "verified" => VerificationState::Verified,
        "failed" => VerificationState::Failed,
        "planned" => VerificationState::Planned,
        _ => VerificationState::Skipped,
    }
}

fn build_receipt(
    requested: &[String],
    results: &[SkillCleanupResult],
    dry_run: bool,
    ok: bool,
    now: DateTime<Utc>,
) -> OperationReceipt {
    let mut targets = Vec::new();
    let mut changed = Vec::new();
    let mut undo_clients = BTreeSet::new();
    for result in results {
        if result.status == "updated" {
            changed.push(result.name.clone());
        }
        if let Some(undo) = &result.undo_action {
            undo_clients.extend(undo.clients.iter().cloned());
        }
        for client in &result.clients {
            let actionable = !matches!(client.status.as_str(), "blocked" | "unsupported");
            targets.push(OperationTargetReceipt {
                backup: None,
                changed: client.status == "updated",
                error: (client.status == "error")
                    .then(|| AppError::new(ErrorCode::ExecutionError, client.message.clone())),
                recovery: actionable.then(|| RecoveryHint {
                    clients: vec![client.client.clone()],
                    kind: RecoveryKind::EnableSkills,
                    message: Some("重新启用该客户端上的技能链接".to_string()),
                    path: None,
                    skill: Some(result.name.clone()),
                }),
                status: receipt_target_status(&client.status),
                target: format!("{}:{}", result.name, client.client),
                verification: receipt_verification(&client.verification),
            });
        }
    }
    let status = if dry_run {
        ReceiptStatus::Planned
    } else if !ok {
        if results.iter().any(|result| result.status == "updated") {
            ReceiptStatus::Partial
        } else {
            ReceiptStatus::Failed
        }
    } else if changed.is_empty() {
        ReceiptStatus::Unchanged
    } else {
        ReceiptStatus::Succeeded
    };
    let verification = if dry_run {
        VerificationState::Planned
    } else if ok {
        VerificationState::Verified
    } else {
        VerificationState::Failed
    };
    let recovery = (!undo_clients.is_empty()).then(|| RecoveryHint {
        clients: undo_clients.into_iter().collect(),
        kind: RecoveryKind::EnableSkills,
        message: Some("重新启用已关闭的技能链接".to_string()),
        path: None,
        skill: (requested.len() == 1).then(|| requested[0].clone()),
    });
    OperationReceipt {
        action: "skill_cleanup_apply".to_string(),
        backup: None,
        changed,
        id: uuid::Uuid::new_v4().to_string(),
        items: targets,
        occurred_at: now,
        recovery,
        sensitivity: Sensitivity::Public,
        status,
        targets: requested.to_vec(),
        verification,
    }
}
