use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::Value;
use sms_contracts::cleanup::{
    CoverageQuality, SkillUsage, SkillUsageRanking, UsageCoverage, UsageReport, UsageSummary,
};
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::CancellationToken;
use walkdir::WalkDir;

use crate::discover::repo_skill_names;

const WRITE_TOOLS: &[&str] = &[
    "apply_patch",
    "write",
    "write_file",
    "edit",
    "edit_file",
    "str_replace",
    "multi_edit",
    "notebook_edit",
    "fs_write",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsagePaths {
    pub session_dirs: Vec<PathBuf>,
    pub archived_dirs: Vec<PathBuf>,
    pub skills_dir: PathBuf,
}

impl UsagePaths {
    pub fn new(
        session_dirs: Vec<PathBuf>,
        archived_dirs: Vec<PathBuf>,
        skills_dir: PathBuf,
    ) -> Self {
        Self {
            session_dirs,
            archived_dirs,
            skills_dir,
        }
    }

    pub fn from_app_paths(paths: &AppPaths) -> Self {
        let codex_dir = paths.user_home().join(".codex");
        Self {
            session_dirs: vec![codex_dir.join("sessions")],
            archived_dirs: vec![codex_dir.join("archived_sessions")],
            skills_dir: paths.home_root().join(".skills-manager").join("skills"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageScanOptions {
    pub since: Option<String>,
    pub limit_files: Option<usize>,
    pub now: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageProgress {
    pub phase: String,
    pub done: usize,
    pub total: Option<usize>,
    pub pct: Option<u32>,
}

pub fn parse_timestamp(value: Option<&str>) -> Option<DateTime<Utc>> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|value| value.with_timezone(&Utc))
}

pub fn default_selection_allowed(coverage: &UsageCoverage) -> bool {
    coverage.quality == CoverageQuality::Sufficient
}

pub fn scan_usage(
    paths: &UsagePaths,
    cancel: &CancellationToken,
    progress: Option<&mut dyn FnMut(&UsageProgress)>,
) -> Result<UsageReport, AppError> {
    scan_usage_with_options(paths, &UsageScanOptions::default(), cancel, progress)
}

pub fn scan_usage_with_options(
    paths: &UsagePaths,
    options: &UsageScanOptions,
    cancel: &CancellationToken,
    mut progress: Option<&mut dyn FnMut(&UsageProgress)>,
) -> Result<UsageReport, AppError> {
    ensure_active(cancel)?;
    emit_progress(&mut progress, "收集会话文件", 0, None);
    ensure_active(cancel)?;

    let mut scan_errors = 0usize;
    let mut files = collect_jsonl_files(paths, cancel, &mut scan_errors)?;
    let mut dirs: Vec<String> = files
        .iter()
        .filter_map(|path| path.parent())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    dirs.sort();
    dirs.dedup();
    if let Some(limit) = options.limit_files {
        files.truncate(limit);
    }
    let scanned_files = files.len();

    let since = parse_since(options.since.as_deref())?;
    emit_progress(&mut progress, "扫描会话文件", 0, Some(scanned_files));
    ensure_active(cancel)?;

    let mut coverage = CoverageAccumulator::default();
    let mut state: BTreeMap<String, SkillUsageState> = BTreeMap::new();
    let mut tool_calls = 0usize;

    for (index, path) in files.iter().enumerate() {
        ensure_active(cancel)?;
        read_usage_file(
            path,
            &mut coverage,
            &mut state,
            &mut tool_calls,
            since.as_ref(),
            cancel,
        )?;
        emit_progress(
            &mut progress,
            "扫描会话文件",
            index + 1,
            Some(scanned_files),
        );
        ensure_active(cancel)?;
    }

    let mut coverage = coverage.finish(dirs, scan_errors);
    coverage.scanned_files = scanned_files;
    let generated_at = options.now.unwrap_or_else(Utc::now);
    let installed_names = repo_skill_names(&paths.skills_dir);
    let installed: BTreeSet<String> = installed_names.iter().cloned().collect();
    let mut skills_out = BTreeMap::new();
    for (name, state) in state {
        let used = state.load + state.browse + state.edit > 0;
        let idle_days = state
            .last_used
            .map(|last_used| idle_days(generated_at, last_used));
        let in_candidates = installed.contains(&name)
            && used
            && state.last_used.is_some()
            && idle_days.unwrap_or_default() >= 14;
        let reason = if !used {
            "never_used"
        } else if state.last_used.is_none() {
            "used_unknown_time"
        } else if idle_days.unwrap_or_default() >= 14 {
            "stale"
        } else {
            ""
        };
        skills_out.insert(
            name.clone(),
            SkillUsage {
                browse: state.browse,
                edit: state.edit,
                first_used: state.first_used,
                idle_days,
                in_candidates,
                last_edit: state.last_edit,
                last_used: state.last_used,
                last_used_utc: state.last_used,
                load: state.load,
                name,
                reason: reason.to_string(),
                sessions: state.sessions.len(),
                tools: state.tools,
                used,
            },
        );
    }
    let mut ranking: Vec<SkillUsageRanking> = skills_out
        .values()
        .map(|row| SkillUsageRanking {
            browse: row.browse,
            edit: row.edit,
            last_used: row.last_used,
            load: row.load,
            name: row.name.clone(),
            used: row.used,
        })
        .collect();
    ranking.sort_by(|left, right| {
        right
            .load
            .cmp(&left.load)
            .then_with(|| right.browse.cmp(&left.browse))
            .then_with(|| right.last_used.cmp(&left.last_used))
            .then_with(|| left.name.cmp(&right.name))
    });

    let mut loaded = 0usize;
    let mut used = 0usize;
    let mut browse_only = 0usize;
    let mut never_used = Vec::new();
    let mut unused_load = Vec::new();
    for name in &installed_names {
        match skills_out.get(name) {
            None => never_used.push(name.clone()),
            Some(row) => {
                if row.used {
                    used += 1;
                }
                if row.load > 0 {
                    loaded += 1;
                } else {
                    browse_only += 1;
                    unused_load.push(name.clone());
                }
            }
        }
    }
    let summary = UsageSummary {
        browse_only,
        installed: installed_names.len(),
        installed_names,
        loaded,
        never_used,
        unused_load,
        used,
    };
    emit_progress(&mut progress, "完成", scanned_files, Some(scanned_files));
    Ok(UsageReport {
        coverage,
        generated_at,
        ranking,
        since: since.map(|value| value.raw),
        skills: skills_out,
        source: "codex".to_string(),
        summary,
        tool_calls,
    })
}

#[derive(Debug, Clone)]
struct ParsedSince {
    raw: String,
    instant: DateTime<Utc>,
}

fn parse_since(value: Option<&str>) -> Result<Option<ParsedSince>, AppError> {
    let Some(raw) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if let Some(instant) = parse_timestamp(Some(raw)) {
        return Ok(Some(ParsedSince {
            raw: raw.to_string(),
            instant,
        }));
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        if let Some(naive) = date.and_hms_opt(0, 0, 0) {
            return Ok(Some(ParsedSince {
                raw: raw.to_string(),
                instant: Utc.from_utc_datetime(&naive),
            }));
        }
    }
    Err(AppError::new(
        ErrorCode::IncompatibleUsageSince,
        format!("invalid usage since timestamp: {raw}"),
    ))
}

#[derive(Default)]
struct CoverageAccumulator {
    earliest: Option<DateTime<Utc>>,
    latest: Option<DateTime<Utc>>,
    parsed_files: usize,
    valid_timestamp_records: usize,
    missing_timestamp_records: usize,
    invalid_lines: usize,
    scan_errors: usize,
}

impl CoverageAccumulator {
    fn observe_timestamp(&mut self, timestamp: Option<DateTime<Utc>>) {
        match timestamp {
            Some(timestamp) => {
                self.valid_timestamp_records += 1;
                self.earliest = Some(
                    self.earliest
                        .map_or(timestamp, |current| current.min(timestamp)),
                );
                self.latest = Some(
                    self.latest
                        .map_or(timestamp, |current| current.max(timestamp)),
                );
            }
            None => self.missing_timestamp_records += 1,
        }
    }

    fn finish(mut self, dirs: Vec<String>, scan_errors: usize) -> UsageCoverage {
        self.scan_errors += scan_errors;
        let total_records =
            self.valid_timestamp_records + self.missing_timestamp_records + self.invalid_lines;
        let invalid_line_ratio = if total_records == 0 {
            0.0
        } else {
            self.invalid_lines as f64 / total_records as f64
        };
        let quality = if self.parsed_files == 0 || self.valid_timestamp_records == 0 {
            CoverageQuality::Insufficient
        } else if self.scan_errors > 0
            || self.missing_timestamp_records > 0
            || invalid_line_ratio >= 0.05
        {
            CoverageQuality::Partial
        } else {
            CoverageQuality::Sufficient
        };
        UsageCoverage {
            dirs,
            earliest: self.earliest,
            invalid_line_ratio,
            invalid_lines: self.invalid_lines,
            latest: self.latest,
            missing_timestamp_records: self.missing_timestamp_records,
            parsed_files: self.parsed_files,
            quality,
            scan_errors: self.scan_errors,
            scanned_files: 0,
            total_records,
            valid_timestamp_records: self.valid_timestamp_records,
        }
    }
}

#[derive(Default)]
struct SkillUsageState {
    browse: usize,
    edit: usize,
    first_used: Option<DateTime<Utc>>,
    last_edit: Option<DateTime<Utc>>,
    last_used: Option<DateTime<Utc>>,
    load: usize,
    sessions: BTreeSet<String>,
    tools: BTreeMap<String, u64>,
}

fn collect_jsonl_files(
    paths: &UsagePaths,
    cancel: &CancellationToken,
    scan_errors: &mut usize,
) -> Result<Vec<PathBuf>, AppError> {
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for root in paths.session_dirs.iter().chain(paths.archived_dirs.iter()) {
        ensure_active(cancel)?;
        match std::fs::metadata(root) {
            Ok(metadata) => {
                if !metadata.is_dir() {
                    *scan_errors += 1;
                    continue;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                *scan_errors += 1;
                continue;
            }
        }
        for entry in WalkDir::new(root).follow_links(false) {
            ensure_active(cancel)?;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    *scan_errors += 1;
                    continue;
                }
            };
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_jsonl = entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(".jsonl"));
            if !is_jsonl {
                continue;
            }
            let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            if seen.insert(canonical) {
                files.push(path.to_path_buf());
            }
        }
    }
    files.sort();
    Ok(files)
}

fn read_usage_file(
    path: &Path,
    coverage: &mut CoverageAccumulator,
    state: &mut BTreeMap<String, SkillUsageState>,
    tool_calls: &mut usize,
    since: Option<&ParsedSince>,
    cancel: &CancellationToken,
) -> Result<(), AppError> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(_) => {
            coverage.scan_errors += 1;
            return Ok(());
        }
    };
    let session_key = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    let mut completed = true;
    loop {
        ensure_active(cancel)?;
        buffer.clear();
        let read = match reader.read_until(b'\n', &mut buffer) {
            Ok(read) => read,
            Err(_) => {
                coverage.scan_errors += 1;
                completed = false;
                break;
            }
        };
        if read == 0 {
            break;
        }
        let line = match std::str::from_utf8(&buffer) {
            Ok(line) => line.trim(),
            Err(_) => {
                coverage.invalid_lines += 1;
                continue;
            }
        };
        if line.is_empty() {
            continue;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                coverage.invalid_lines += 1;
                continue;
            }
        };
        let Some(record) = value.as_object() else {
            coverage.invalid_lines += 1;
            continue;
        };
        let timestamp = record
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|value| parse_timestamp(Some(value)));
        coverage.observe_timestamp(timestamp);

        let Some(payload_text) = usage_payload_text(record) else {
            continue;
        };
        if let Some(since) = since {
            let Some(timestamp) = timestamp else {
                continue;
            };
            if timestamp < since.instant {
                continue;
            }
        }
        *tool_calls += 1;
        let action = classify_tool(Some(payload_text.tool_name));
        for (skill_name, deep) in skills_touched(&payload_text.text) {
            let row = state.entry(skill_name).or_default();
            match action {
                ToolAction::Edit => {
                    row.edit += 1;
                    if let Some(timestamp) = timestamp {
                        row.last_edit = Some(
                            row.last_edit
                                .map_or(timestamp, |current| current.max(timestamp)),
                        );
                    }
                }
                ToolAction::Load if deep => row.load += 1,
                ToolAction::Load => row.browse += 1,
            }
            if let Some(timestamp) = timestamp {
                row.last_used = Some(
                    row.last_used
                        .map_or(timestamp, |current| current.max(timestamp)),
                );
                row.first_used = Some(
                    row.first_used
                        .map_or(timestamp, |current| current.min(timestamp)),
                );
            }
            row.sessions.insert(session_key.clone());
            *row.tools
                .entry(payload_text.tool_name.to_string())
                .or_default() += 1;
        }
    }
    if completed {
        coverage.parsed_files += 1;
    }
    Ok(())
}

struct UsagePayload<'a> {
    text: String,
    tool_name: &'a str,
}

fn usage_payload_text(record: &serde_json::Map<String, Value>) -> Option<UsagePayload<'_>> {
    if record.get("type").and_then(Value::as_str) != Some("response_item") {
        return None;
    }
    let payload = record.get("payload")?.as_object()?;
    let payload_type = payload.get("type").and_then(Value::as_str)?;
    let raw = match payload_type {
        "function_call" => payload.get("arguments")?,
        "custom_tool_call" => payload.get("input")?,
        _ => return None,
    };
    if raw.is_null() {
        return None;
    }
    let text = match raw {
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => serde_json::to_string(raw).ok()?,
        other => other.to_string(),
    };
    let text = text.replace("\\/", "/");
    if text.is_empty() || !text.contains("skills/") {
        return None;
    }
    let tool_name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("?");
    Some(UsagePayload { text, tool_name })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolAction {
    Load,
    Edit,
}

fn classify_tool(tool_name: Option<&str>) -> ToolAction {
    if tool_name.is_some_and(|name| WRITE_TOOLS.contains(&name)) {
        ToolAction::Edit
    } else {
        ToolAction::Load
    }
}

fn skills_touched(text: &str) -> Vec<(String, bool)> {
    let mut seen: BTreeMap<String, bool> = BTreeMap::new();
    for (offset, _) in text.match_indices("skills/") {
        let rest = &text[offset + "skills/".len()..];
        let name_len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
            .count();
        if name_len == 0 {
            continue;
        }
        let name = &rest[..name_len];
        if matches!(name, "." | "..") {
            continue;
        }
        let after_name = &rest[name_len..];
        let deep = after_name
            .strip_prefix('/')
            .and_then(|after_slash| after_slash.chars().next())
            .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '"' | '\'' | '\\'));
        let entry = seen.entry(name.to_string()).or_insert(false);
        if deep {
            *entry = true;
        }
    }
    seen.into_iter().collect()
}

fn idle_days(now: DateTime<Utc>, last_used: DateTime<Utc>) -> u32 {
    let seconds = (now - last_used).num_seconds();
    if seconds <= 0 {
        return 0;
    }
    u32::try_from(seconds / 86_400).unwrap_or(u32::MAX)
}

fn ensure_active(cancel: &CancellationToken) -> Result<(), AppError> {
    if cancel.is_cancelled() {
        return Err(AppError::new(
            ErrorCode::ExecutionError,
            "usage scan cancelled",
        ));
    }
    Ok(())
}

fn emit_progress(
    progress: &mut Option<&mut dyn FnMut(&UsageProgress)>,
    phase: &str,
    done: usize,
    total: Option<usize>,
) {
    let pct = total
        .filter(|total| *total > 0)
        .map(|total| (done.saturating_mul(100) / total).min(100) as u32);
    if let Some(callback) = progress.as_mut() {
        let event = UsageProgress {
            phase: phase.to_string(),
            done,
            total,
            pct,
        };
        (**callback)(&event);
    }
}
