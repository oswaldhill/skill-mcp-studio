use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sms_config::registry::normalized_name;
use sms_contracts::cleanup::ScanResult;
use sms_contracts::{AppError, ErrorCode};
use sms_foundation::paths::AppPaths;
use sms_foundation::{sha256_bytes, AtomicFileStore, AtomicWriteOptions, BackupRecord, FileMode};

use crate::combined::{
    bool_text, capability_display_name, format_combined_markdown, CombinedAuditResult,
};
use crate::dashboard_states::classify_flags;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReportFormat {
    #[serde(rename = "table")]
    Table,
    #[serde(rename = "csv")]
    Csv,
    #[serde(rename = "json")]
    Json,
    #[serde(rename = "md")]
    Markdown,
}

impl ReportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::Csv => "csv",
            Self::Json => "json",
            Self::Markdown => "md",
        }
    }

    pub fn parse(value: &str) -> Result<Self, AppError> {
        Self::from_str(value)
    }
}

impl FromStr for ReportFormat {
    type Err = AppError;

    fn from_str(input: &str) -> Result<Self, Self::Err> {
        match input.trim().to_ascii_lowercase().as_str() {
            "table" => Ok(Self::Table),
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "md" | "markdown" => Ok(Self::Markdown),
            other => Err(AppError::new(
                ErrorCode::UnsupportedFormat,
                format!("unsupported report format: {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ScanReportRow {
    pub installed: bool,
    pub is_new: bool,
    pub note: String,
    pub path: String,
    pub status: String,
    pub target: Option<String>,
    pub tool_name: String,
    pub tool_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ScanReportData {
    pub new_tools_count: usize,
    pub rows: Vec<ScanReportRow>,
    pub unified_dir: String,
}

impl ScanReportData {
    pub fn from_scan_result(scan_result: &ScanResult, unified_dir: impl Into<String>) -> Self {
        let mut rows = Vec::new();
        for client in &scan_result.clients {
            let client_key = normalized_name(&client.name);
            let enabled_rows: Vec<&sms_contracts::snapshot::SkillRow> = scan_result
                .skills
                .iter()
                .filter(|skill| {
                    skill
                        .enabled_clients
                        .iter()
                        .any(|name| normalized_name(name) == client_key)
                })
                .collect();
            let enabled = !enabled_rows.is_empty();
            let bad_status = enabled_rows
                .iter()
                .map(|skill| skill.link_state.as_str())
                .find(|state| {
                    matches!(
                        *state,
                        "real_dir" | "wrong_link" | "broken_link" | "missing" | "unknown"
                    )
                });
            if client.skills_paths.is_empty() {
                rows.push(ScanReportRow {
                    installed: false,
                    is_new: false,
                    note: String::new(),
                    path: String::new(),
                    status: "missing".to_string(),
                    target: None,
                    tool_name: client.name.clone(),
                    tool_type: client.r#type.clone(),
                });
            } else {
                for path in &client.skills_paths {
                    rows.push(ScanReportRow {
                        installed: true,
                        is_new: false,
                        note: String::new(),
                        path: path.clone(),
                        status: if let Some(status) = bad_status {
                            status.to_string()
                        } else if enabled || scan_result.skills.is_empty() {
                            "correct".to_string()
                        } else {
                            "real_dir".to_string()
                        },
                        target: None,
                        tool_name: client.name.clone(),
                        tool_type: client.r#type.clone(),
                    });
                }
            }
        }
        Self {
            new_tools_count: 0,
            rows,
            unified_dir: unified_dir.into(),
        }
    }

    pub fn summary_counts(&self) -> BTreeMap<String, usize> {
        let mut summary = BTreeMap::new();
        summary.insert("total".to_string(), self.rows.len());
        for status in [
            "correct",
            "real_dir",
            "missing",
            "wrong_link",
            "broken_link",
            "skipped",
        ] {
            summary.insert(
                status.to_string(),
                self.rows.iter().filter(|row| row.status == status).count(),
            );
        }
        summary
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReportWriteOutcome {
    pub backup: Option<BackupRecord>,
    pub bytes: usize,
    pub dry_run: bool,
    pub path: PathBuf,
    pub sha256: String,
    pub verified: bool,
    pub written: bool,
}

pub fn render_scan_report(data: &ScanReportData, format: ReportFormat) -> Result<String, AppError> {
    match format {
        ReportFormat::Table => Ok(render_scan_table(data)),
        ReportFormat::Csv => render_scan_csv(data),
        ReportFormat::Json => render_scan_json(data),
        ReportFormat::Markdown => Ok(render_scan_markdown(data, None, None)),
    }
}

pub fn write_report_file(
    path: &Path,
    content: &str,
    dry_run: bool,
) -> Result<ReportWriteOutcome, AppError> {
    let bytes = content.as_bytes();
    let sha256 = sha256_bytes(bytes);
    if dry_run {
        return Ok(ReportWriteOutcome {
            backup: None,
            bytes: bytes.len(),
            dry_run: true,
            path: path.to_path_buf(),
            sha256,
            verified: false,
            written: false,
        });
    }
    ensure_parent(path)?;
    let receipt = AtomicFileStore::always().atomic_write_with_options(
        path,
        bytes,
        FileMode::Exact(0o644),
        AtomicWriteOptions { backup: true },
    )?;
    Ok(ReportWriteOutcome {
        backup: receipt.backup,
        bytes: bytes.len(),
        dry_run: false,
        path: receipt.path,
        sha256,
        verified: receipt.verified,
        written: true,
    })
}

pub fn write_report_with_paths(
    paths: &AppPaths,
    content: &str,
    dry_run: bool,
) -> Result<ReportWriteOutcome, AppError> {
    write_report_file(&paths.report_path(), content, dry_run)
}

pub fn write_scan_report(
    paths: &AppPaths,
    data: &ScanReportData,
    format: ReportFormat,
    dry_run: bool,
) -> Result<ReportWriteOutcome, AppError> {
    let content = render_scan_report(data, format)?;
    write_report_with_paths(paths, &content, dry_run)
}

pub fn write_markdown_report(
    paths: &AppPaths,
    data: &ScanReportData,
    combined: Option<&CombinedAuditResult>,
    frontmatter_audit: Option<&serde_json::Value>,
    dry_run: bool,
) -> Result<ReportWriteOutcome, AppError> {
    let content = render_scan_markdown(data, combined, frontmatter_audit);
    write_report_with_paths(paths, &content, dry_run)
}

pub fn report_all_profiles(
    results: &[CombinedAuditResult],
    format: ReportFormat,
    active_profile: &str,
) -> Result<String, AppError> {
    let annotated = annotate_states(results);
    match format {
        ReportFormat::Json => {
            let payload = serde_json::json!({
                "schema_version": 1,
                "generated_at": Utc::now().to_rfc3339(),
                "active_profile": active_profile,
                "profiles": annotated.iter().map(|result| result.profile.clone()).collect::<Vec<_>>(),
                "results": annotated,
            });
            serde_json::to_string_pretty(&payload)
                .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))
        }
        ReportFormat::Csv => render_multi_profile_csv(&annotated),
        ReportFormat::Table => Ok(render_multi_profile_table(&annotated)),
        ReportFormat::Markdown => Ok(render_multi_profile_markdown(&annotated)),
    }
}

pub fn annotate_states(results: &[CombinedAuditResult]) -> Vec<CombinedAuditResult> {
    results
        .iter()
        .map(|result| {
            let mut copy = result.clone();
            for record in &mut copy.records {
                record.state = classify_flags(
                    record.installed,
                    record.skills_compliant,
                    record.mcp_configured,
                    &record.legacy_channels,
                )
                .to_string();
            }
            copy
        })
        .collect()
}

fn render_scan_table(data: &ScanReportData) -> String {
    let summary = data.summary_counts();
    let mut lines = vec![
        String::new(),
        "=".repeat(100),
        "  Skills 统一化检查报告".to_string(),
        format!("  统一目录: {}", data.unified_dir),
    ];
    if data.new_tools_count > 0 {
        lines.push(format!("  新发现工具: {} 个", data.new_tools_count));
    }
    lines.extend([
        "=".repeat(100),
        String::new(),
        format!(
            "  {:<22} {:<20} {:<8} {:<40} {:<15}",
            "Tool", "类型", "安装", "Skills 路径", "状态"
        ),
        "-".repeat(100),
    ]);
    for row in &data.rows {
        let name = if row.is_new {
            format!("[new] {}", row.tool_name)
        } else {
            row.tool_name.clone()
        };
        lines.push(format!(
            "  {:<22} {:<20} {:<8} {:<40} {}",
            name,
            row.tool_type,
            bool_text(row.installed),
            row.path,
            status_label(&row.status)
        ));
    }
    lines.extend([
        String::new(),
        "-".repeat(100),
        format!(
            "  总计: {} 个路径",
            summary.get("total").copied().unwrap_or(0)
        ),
        format!("  正确: {}", summary.get("correct").copied().unwrap_or(0)),
        format!(
            "  真实目录（需修复）: {}",
            summary.get("real_dir").copied().unwrap_or(0)
        ),
        format!(
            "  跳过（工具自有）: {}",
            summary.get("skipped").copied().unwrap_or(0)
        ),
        format!("  缺失: {}", summary.get("missing").copied().unwrap_or(0)),
        format!(
            "  错误指向: {}",
            summary.get("wrong_link").copied().unwrap_or(0)
        ),
        String::new(),
        "=".repeat(100),
    ]);
    lines.join("\n")
}

fn render_scan_csv(data: &ScanReportData) -> Result<String, AppError> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer
        .write_record([
            "tool_name",
            "tool_type",
            "installed",
            "path",
            "status",
            "target",
            "note",
            "is_new",
        ])
        .map_err(csv_error)?;
    for row in &data.rows {
        writer
            .write_record([
                row.tool_name.as_str(),
                row.tool_type.as_str(),
                bool_text(row.installed),
                row.path.as_str(),
                row.status.as_str(),
                row.target.as_deref().unwrap_or(""),
                row.note.as_str(),
                bool_text(row.is_new),
            ])
            .map_err(csv_error)?;
    }
    let bytes = writer
        .into_inner()
        .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
    let text = String::from_utf8(bytes)
        .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

fn render_scan_json(data: &ScanReportData) -> Result<String, AppError> {
    let payload = serde_json::json!({
        "schema_version": 1,
        "unified_dir": data.unified_dir,
        "new_tools_count": data.new_tools_count,
        "summary": data.summary_counts(),
        "results": data.rows,
    });
    serde_json::to_string_pretty(&payload)
        .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))
}

fn render_scan_markdown(
    data: &ScanReportData,
    combined: Option<&CombinedAuditResult>,
    frontmatter_audit: Option<&serde_json::Value>,
) -> String {
    let summary = data.summary_counts();
    let mut lines = vec![
        "# Skills 统一化检查报告".to_string(),
        String::new(),
        format!("**统一目录**: `{}`", data.unified_dir),
        String::new(),
    ];
    if data.new_tools_count > 0 {
        lines.push(format!("**新发现工具**: {} 个", data.new_tools_count));
        lines.push(String::new());
    }
    lines.extend([
        "---".to_string(),
        String::new(),
        "## 统计摘要".to_string(),
        String::new(),
        format!(
            "- 总计: **{}** 个路径",
            summary.get("total").copied().unwrap_or(0)
        ),
        format!(
            "- 正确: **{}**",
            summary.get("correct").copied().unwrap_or(0)
        ),
        format!(
            "- 真实目录（需修复）: **{}**",
            summary.get("real_dir").copied().unwrap_or(0)
        ),
        format!(
            "- 跳过（工具自有技能目录）: **{}**",
            summary.get("skipped").copied().unwrap_or(0)
        ),
        format!(
            "- 缺失: **{}**",
            summary.get("missing").copied().unwrap_or(0)
        ),
        format!(
            "- 错误指向: **{}**",
            summary.get("wrong_link").copied().unwrap_or(0)
        ),
        String::new(),
        "---".to_string(),
        String::new(),
        "## 详细信息".to_string(),
        String::new(),
        "| 工具名称 | 类型 | 已安装 | Skills 路径 | 状态 | 目标/说明 |".to_string(),
        "|----------|------|--------|-------------|------|----------|".to_string(),
    ]);
    for row in &data.rows {
        let name = if row.is_new {
            format!("[new] {}", row.tool_name)
        } else {
            row.tool_name.clone()
        };
        let detail = match row.status.as_str() {
            "correct" => row
                .target
                .as_deref()
                .map(|target| format!("→ `{target}`"))
                .unwrap_or_else(|| "链接正确".to_string()),
            "wrong_link" => format!("错误指向: `{}`", row.target.as_deref().unwrap_or("-")),
            "real_dir" => "需要转换为 symlink".to_string(),
            "skipped" => format!("工具自有技能目录 {}", row.note),
            _ => "路径不存在".to_string(),
        };
        lines.push(format!(
            "| {} | {} | {} | `{}` | {} | {} |",
            name,
            row.tool_type,
            bool_text(row.installed),
            row.path,
            status_label(&row.status),
            detail
        ));
    }
    if let Some(frontmatter) = frontmatter_audit {
        lines.extend([
            String::new(),
            "---".to_string(),
            String::new(),
            format!(
                "```json\n{}\n```",
                serde_json::to_string_pretty(frontmatter).unwrap_or_default()
            ),
        ]);
    }
    if let Some(combined) = combined {
        lines.extend([
            String::new(),
            "---".to_string(),
            String::new(),
            format_combined_markdown(combined),
        ]);
    }
    if summary.get("real_dir").copied().unwrap_or(0) > 0
        || summary.get("wrong_link").copied().unwrap_or(0) > 0
    {
        lines.extend([
            String::new(),
            "## 修复命令".to_string(),
            String::new(),
            "```bash".to_string(),
            "# 预览修复（不实际修改）".to_string(),
            "skill-mcp-studio-cli --fix-skill-links --dry-run".to_string(),
            String::new(),
            "# 执行修复（备份 + 创建 symlink）".to_string(),
            "skill-mcp-studio-cli --fix-skill-links".to_string(),
            "```".to_string(),
        ]);
    }
    lines.push(String::new());
    lines.push("> 报告由 Skill MCP Studio 自动生成".to_string());
    lines.join("\n")
}

fn render_multi_profile_csv(results: &[CombinedAuditResult]) -> Result<String, AppError> {
    let groups = group_columns(results);
    let mut writer = csv::Writer::from_writer(Vec::new());
    let mut header = vec![
        "profile".to_string(),
        "client".to_string(),
        "installed".to_string(),
        "skills_compliant".to_string(),
        "mcp_configured".to_string(),
        "mcp_initialize_ok".to_string(),
        "mcp_tools_list_ok".to_string(),
    ];
    header.extend(groups.iter().cloned());
    header.push("legacy_channels".to_string());
    writer.write_record(&header).map_err(csv_error)?;
    for result in results {
        for row in record_rows(result, &groups) {
            writer.write_record(&row).map_err(csv_error)?;
        }
    }
    let bytes = writer
        .into_inner()
        .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
    let text = String::from_utf8(bytes)
        .map_err(|error| AppError::new(ErrorCode::ExecutionError, error.to_string()))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

fn render_multi_profile_table(results: &[CombinedAuditResult]) -> String {
    let groups = group_columns(results);
    let mut lines = vec![
        "=".repeat(100),
        "  跨 profile 汇总报告".to_string(),
        "=".repeat(100),
        String::new(),
    ];
    let mut header = vec![
        "profile".to_string(),
        "client".to_string(),
        "installed".to_string(),
        "skills_compliant".to_string(),
        "mcp_configured".to_string(),
        "mcp_initialize_ok".to_string(),
        "mcp_tools_list_ok".to_string(),
    ];
    header.extend(groups.iter().map(|group| capability_display_name(group)));
    header.push("legacy_channels".to_string());
    lines.push(format!("  {}", header.join(" | ")));
    lines.push(format!("  {}", "-".repeat(98)));
    for result in results {
        for row in record_rows(result, &groups) {
            lines.push(format!("  {}", row.join(" | ")));
        }
    }
    for result in results {
        if !result.ok {
            let suffix = if !result.probe.error.is_empty() {
                format!(" (probe: {})", result.probe.error)
            } else {
                String::new()
            };
            lines.push(format!("  profile {} 不合规{suffix}", result.profile));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn render_multi_profile_markdown(results: &[CombinedAuditResult]) -> String {
    let groups = group_columns(results);
    let mut header = vec![
        "Profile".to_string(),
        "Client".to_string(),
        "installed".to_string(),
        "skills_compliant".to_string(),
        "mcp_configured".to_string(),
        "mcp_initialize_ok".to_string(),
        "mcp_tools_list_ok".to_string(),
    ];
    header.extend(groups.iter().map(|group| capability_display_name(group)));
    header.push("legacy_channels".to_string());
    let mut lines = vec![
        "## 跨 profile 汇总".to_string(),
        String::new(),
        format!("| {} |", header.join(" | ")),
        format!("|{}", "---|".repeat(header.len())),
    ];
    for result in results {
        for row in record_rows(result, &groups) {
            lines.push(format!("| {} |", row.join(" | ")));
        }
    }
    lines.push(String::new());
    lines.join("\n")
}

fn group_columns(results: &[CombinedAuditResult]) -> Vec<String> {
    let mut columns = Vec::new();
    let mut seen = BTreeSet::new();
    for result in results {
        for group in &result.capability_groups {
            if seen.insert(group.clone()) {
                columns.push(group.clone());
            }
        }
        for record in &result.records {
            for group in record.capabilities.keys() {
                if seen.insert(group.clone()) {
                    columns.push(group.clone());
                }
            }
        }
    }
    columns
}

fn record_rows(result: &CombinedAuditResult, group_columns: &[String]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for record in &result.records {
        let mut row = vec![
            result.profile.clone(),
            record.name.clone(),
            bool_text(record.installed).to_string(),
            bool_text(record.skills_compliant).to_string(),
            bool_text(record.mcp_configured).to_string(),
            bool_text(record.mcp_initialize_ok).to_string(),
            bool_text(record.mcp_tools_list_ok).to_string(),
        ];
        for group in group_columns {
            if result.capability_groups.iter().any(|item| item == group) {
                row.push(
                    bool_text(record.capabilities.get(group).copied().unwrap_or(false)).to_string(),
                );
            } else {
                row.push(String::new());
            }
        }
        row.push(record.legacy_channels.join(";"));
        rows.push(row);
    }
    rows
}

fn status_label(status: &str) -> &'static str {
    match status {
        "correct" => "正确",
        "real_dir" => "真实目录",
        "missing" => "缺失",
        "wrong_link" => "错误指向",
        "broken_link" => "断链",
        "skipped" => "跳过",
        _ => "未知",
    }
}

fn csv_error(error: csv::Error) -> AppError {
    AppError::new(ErrorCode::ExecutionError, error.to_string())
}

fn ensure_parent(path: &Path) -> Result<(), AppError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || parent.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(parent).map_err(|error| {
        AppError::new(
            ErrorCode::ExecutionError,
            format!(
                "cannot create parent directory {}: {error}",
                parent.display()
            ),
        )
    })
}
