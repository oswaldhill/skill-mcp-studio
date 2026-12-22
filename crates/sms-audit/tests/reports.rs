use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sms_audit::combined::{
    CombinedAuditResult, CombinedProbe, CombinedRecord, CombinedSummary, UnmanagedClient,
};
use sms_audit::reports::{
    render_scan_report, report_all_profiles, write_markdown_report, write_scan_report,
    ReportFormat, ScanReportData, ScanReportRow,
};
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::snapshot::{ClientCandidate, SkillRow};
use sms_contracts::ErrorCode;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn app_paths(root: &Path, mode: AppMode) -> AppPaths {
    AppPaths::detect(
        mode,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: Some(root.join("local")),
            skill_home_root: None,
        },
        root.join("home"),
    )
}

fn tree(root: &Path) -> Vec<(PathBuf, bool, u64)> {
    let mut entries = Vec::new();
    fn visit(root: &Path, current: &Path, out: &mut Vec<(PathBuf, bool, u64)>) {
        let Ok(read) = fs::read_dir(current) else {
            return;
        };
        let mut children: Vec<_> = read.flatten().map(|entry| entry.path()).collect();
        children.sort();
        for path in children {
            let metadata = fs::symlink_metadata(&path).unwrap();
            out.push((
                path.strip_prefix(root).unwrap().to_path_buf(),
                metadata.is_dir(),
                metadata.len(),
            ));
            if metadata.is_dir() {
                visit(root, &path, out);
            }
        }
    }
    visit(root, root, &mut entries);
    entries
}

fn scan_data() -> ScanReportData {
    ScanReportData {
        new_tools_count: 1,
        rows: vec![
            ScanReportRow {
                installed: true,
                is_new: false,
                note: String::new(),
                path: "~/sample/skills".to_string(),
                status: "correct".to_string(),
                target: Some("~/unified".to_string()),
                tool_name: "Sample Client".to_string(),
                tool_type: "AI Agent".to_string(),
            },
            ScanReportRow {
                installed: true,
                is_new: true,
                note: String::new(),
                path: "~/other/skills".to_string(),
                status: "real_dir".to_string(),
                target: None,
                tool_name: "Other Client".to_string(),
                tool_type: "AI IDE".to_string(),
            },
        ],
        unified_dir: "~/unified".to_string(),
    }
}

fn combined_result(
    profile: &str,
    groups: &[&str],
    ok: bool,
    unprobed: bool,
) -> CombinedAuditResult {
    let mut capabilities = BTreeMap::new();
    for group in groups {
        capabilities.insert((*group).to_string(), !unprobed);
    }
    let record = CombinedRecord {
        name: "Sample Client".to_string(),
        installed: true,
        install_state: "installed".to_string(),
        install_evidence: vec!["cli".to_string()],
        skills_compliant: true,
        mcp_configured: true,
        configured_url: Some("https://mcp.example.com/mcp".to_string()),
        mcp_initialize_ok: !unprobed,
        mcp_tools_list_ok: !unprobed,
        capabilities,
        legacy_channels: Vec::new(),
        skill_states: BTreeMap::from([("alpha".to_string(), "enabled".to_string())]),
        skills_enabled_count: 1,
        skills_total: 1,
        skill_link_form: SkillLinkForm::PerSkill,
        native_disabled_skills: Vec::new(),
        state: "yellow".to_string(),
        app_paths: Vec::new(),
        cli_paths: vec!["/synthetic/bin/sample".to_string()],
        config_paths: Vec::new(),
    };
    CombinedAuditResult {
        capability_groups: groups.iter().map(|group| (*group).to_string()).collect(),
        endpoint: "https://mcp.example.com/mcp".to_string(),
        ok,
        probe: CombinedProbe {
            error: if unprobed { "not probed" } else { "" }.to_string(),
            initialize_ok: !unprobed,
            tool_names: if unprobed {
                Vec::new()
            } else {
                vec!["read".to_string()]
            },
            tools_list_ok: !unprobed,
        },
        profile: profile.to_string(),
        records: vec![record],
        skill_state_drift: Vec::new(),
        summary: CombinedSummary {
            attach_filter_applied: false,
            full_capabilities: if unprobed { 0 } else { 1 },
            installed: 1,
            legacy_channels: 0,
            mcp_configured: 1,
            mcp_connected: if unprobed { 0 } else { 1 },
            skill_state_consistent: true,
            skills_compliant: 1,
            unmanaged_mcp: 0,
        },
        unmanaged: Vec::<UnmanagedClient>::new(),
    }
}

#[test]
fn installed_report_path_and_dry_run() {
    let temp = tempdir().unwrap();
    let source = app_paths(temp.path(), AppMode::Source);
    let installed = app_paths(temp.path(), AppMode::Installed);
    assert_eq!(
        source.report_path(),
        temp.path().join("repo/scan-report.md")
    );
    assert_eq!(
        installed.report_path(),
        temp.path()
            .join("home/.local/share/skill-mcp-studio/scan-report.md")
    );

    fs::create_dir_all(installed.report_path().parent().unwrap()).unwrap();
    let old = b"# Old report\n";
    fs::write(installed.report_path(), old).unwrap();
    let before_bytes = fs::read(installed.report_path()).unwrap();
    let before_modified = fs::metadata(installed.report_path())
        .unwrap()
        .modified()
        .unwrap();
    let before_tree = tree(temp.path());
    std::thread::sleep(Duration::from_millis(20));

    let dry = write_scan_report(&installed, &scan_data(), ReportFormat::Markdown, true).unwrap();
    assert!(dry.dry_run);
    assert!(!dry.written);
    assert!(dry.backup.is_none());
    assert_eq!(dry.path, installed.report_path());
    assert_eq!(fs::read(installed.report_path()).unwrap(), before_bytes);
    assert_eq!(
        fs::metadata(installed.report_path())
            .unwrap()
            .modified()
            .unwrap(),
        before_modified
    );
    assert_eq!(tree(temp.path()), before_tree);

    let real = write_scan_report(&installed, &scan_data(), ReportFormat::Markdown, false).unwrap();
    assert!(real.written);
    assert!(real.verified);
    let backup = real.backup.expect("overwrite must back up old report");
    assert_eq!(fs::read(&backup.path).unwrap(), old);
    let content = fs::read_to_string(installed.report_path()).unwrap();
    assert!(content.contains("# Skills 统一化检查报告"));
    assert!(content.contains("Sample Client"));

    let source_outcome =
        write_scan_report(&source, &scan_data(), ReportFormat::Table, false).unwrap();
    assert_eq!(source_outcome.path, source.report_path());
    assert!(source.report_path().is_file());
}

#[test]
fn report_supports_table_csv_json_and_markdown() {
    let data = scan_data();
    let table = render_scan_report(&data, ReportFormat::Table).unwrap();
    assert!(table.contains("Skills 统一化检查报告"));
    assert!(table.contains("Sample Client"));
    assert!(table.contains("正确"));

    let csv = render_scan_report(&data, ReportFormat::Csv).unwrap();
    let header = csv.lines().next().unwrap();
    assert_eq!(
        header,
        "tool_name,tool_type,installed,path,status,target,note,is_new"
    );
    assert!(csv.contains("Sample Client,AI Agent,True,~/sample/skills,correct"));

    let json = render_scan_report(&data, ReportFormat::Json).unwrap();
    let payload: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(payload["schema_version"], 1);
    assert_eq!(payload["unified_dir"], "~/unified");
    assert_eq!(payload["summary"]["total"], 2);
    assert_eq!(payload["results"].as_array().unwrap().len(), 2);

    let md = render_scan_report(&data, ReportFormat::Markdown).unwrap();
    assert!(md.contains("# Skills 统一化检查报告"));
    assert!(md.contains("| 工具名称 | 类型 | 已安装 | Skills 路径 | 状态 | 目标/说明 |"));
    assert!(md.contains("`~/sample/skills`"));

    assert_eq!(ReportFormat::parse("md").unwrap(), ReportFormat::Markdown);
    assert_eq!(
        ReportFormat::parse("xml").unwrap_err().code,
        ErrorCode::UnsupportedFormat
    );
}

#[test]
fn multi_profile_csv_union_groups_with_empty_cells() {
    let results = vec![
        combined_result("a", &["hermes_memory", "tdai"], true, false),
        combined_result("b", &[], true, false),
    ];
    let output = report_all_profiles(&results, ReportFormat::Csv, "a").unwrap();
    let lines: Vec<&str> = output.lines().collect();
    assert!(lines[0].contains("hermes_memory,tdai,"));
    assert_eq!(lines[2], "b,Sample Client,True,True,True,True,True,,,");
}

#[test]
fn multi_profile_json_annotates_state_and_keeps_unprobed_green() {
    let result = combined_result("a", &["hermes_memory"], true, true);
    let output = report_all_profiles(&[result], ReportFormat::Json, "a").unwrap();
    let payload: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(payload["schema_version"], 1);
    assert_eq!(payload["profiles"], serde_json::json!(["a"]));
    assert_eq!(payload["results"][0]["records"][0]["state"], "green");
    assert_eq!(payload["results"][0]["probe"]["error"], "not probed");
    assert_eq!(payload["results"][0]["ok"], true);
}

#[test]
fn multi_profile_table_and_markdown_render() {
    let results = vec![combined_result(
        "a",
        &["hermes_memory", "tdai"],
        true,
        false,
    )];
    let table = report_all_profiles(&results, ReportFormat::Table, "a").unwrap();
    assert!(table.contains("跨 profile 汇总报告"));
    assert!(table.contains("Hermes memory"));
    assert!(table.contains("TDAI"));
    let md = report_all_profiles(&results, ReportFormat::Markdown, "a").unwrap();
    assert!(md.contains("## 跨 profile 汇总"));
    assert!(md.contains("| Profile | Client |"));
}

#[test]
fn combined_mcp_state_is_written_to_the_same_report() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    let mut result = combined_result("a", &["hermes_memory", "tdai", "hermes"], true, false);
    result.records[0].legacy_channels = vec!["old-bridge".to_string()];
    result.summary.legacy_channels = 1;
    let outcome = write_markdown_report(&paths, &scan_data(), Some(&result), None, false).unwrap();
    assert!(outcome.written);
    let text = fs::read_to_string(paths.report_path()).unwrap();
    assert!(text.contains("## IDE / Agent Unified MCP"));
    assert!(text.contains("https://mcp.example.com/mcp"));
    assert!(text.contains("Hermes memory | TDAI | Hermes"));
    assert!(text.contains("| Sample Client | True | True | True |"));
    assert!(text.contains("old-bridge"));
}

#[test]
fn dry_run_markdown_report_writes_nothing() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Installed);
    let before = tree(temp.path());
    let outcome = write_markdown_report(&paths, &scan_data(), None, None, true).unwrap();
    assert!(outcome.dry_run);
    assert!(!outcome.written);
    assert!(outcome.backup.is_none());
    assert!(!paths.report_path().exists());
    assert_eq!(tree(temp.path()), before);
}

#[test]
fn scan_report_data_derives_rows_and_bad_link_status_from_completed_scan() {
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: None,
                name: "Sample Client".to_string(),
                skills_paths: vec!["~/sample/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "No Path Client".to_string(),
                skills_paths: Vec::new(),
                r#type: "AI IDE".to_string(),
            },
        ],
        skills: vec![SkillRow {
            description: None,
            enabled_clients: vec!["Sample Client".to_string()],
            last_used: None,
            link_state: "wrong_link".to_string(),
            name: "alpha".to_string(),
            path: "~/unified/alpha".to_string(),
        }],
    };
    let data = ScanReportData::from_scan_result(&scan, "~/unified");
    assert_eq!(data.rows.len(), 2);
    assert_eq!(data.rows[0].status, "wrong_link");
    assert_eq!(data.rows[1].status, "missing");
    assert_eq!(data.summary_counts()["wrong_link"], 1);
    assert_eq!(data.summary_counts()["missing"], 1);
}
