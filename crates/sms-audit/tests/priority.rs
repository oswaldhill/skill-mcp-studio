use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use sms_audit::combined::CombinedRecord;
use sms_audit::dashboard_states::{
    all_installed_compliant, classify_record, DashboardRecord, STATE_GREEN,
};
use sms_audit::priority::{
    build_priority_queue, get_priority_queue, priority_candidates, PriorityCache,
};
use sms_audit::snapshot::build_management_snapshot;
use sms_audit::snapshot::ManagementSnapshotBuilder;
use sms_config::bootstrap::InstallDetection;
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::commands::GetPriorityQueueRequest;
use sms_contracts::diagnostics::EndpointProbeResult;
use sms_contracts::snapshot::{ClientCandidate, ManagementSnapshot, SkillRow};
use sms_contracts::{AppError, AuditFinding, DiagnosticCheck, ErrorCode};

fn fixed_time() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn contains_cjk(text: &str) -> bool {
    text.chars()
        .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
}

fn installed() -> InstallDetection {
    InstallDetection {
        installed: true,
        install_state: "installed".to_string(),
        app_paths: vec!["/synthetic/Sample.app".to_string()],
        cli_paths: Vec::new(),
        config_paths: Vec::new(),
    }
}

fn config_only() -> InstallDetection {
    InstallDetection {
        installed: false,
        install_state: "config_only".to_string(),
        app_paths: Vec::new(),
        cli_paths: Vec::new(),
        config_paths: vec!["/synthetic/config.json".to_string()],
    }
}

fn snapshot_with_issues() -> ManagementSnapshot {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}
        },
        "mcp_tools": [{
            "name": "Alpha",
            "config_path": "~/alpha/mcp.json",
            "type": "AI Agent"
        }],
        "tools": [{
            "name": "Beta",
            "type": "AI IDE",
            "skills_paths": ["~/beta/skills"]
        }],
        "unified_skills_dir": "~/unified"
    });
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: Some("~/alpha/mcp.json".to_string()),
                name: "Alpha".to_string(),
                skills_paths: vec!["~/alpha/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "Beta".to_string(),
                skills_paths: vec!["~/beta/skills".to_string()],
                r#type: "AI IDE".to_string(),
            },
        ],
        skills: vec![SkillRow {
            description: None,
            enabled_clients: vec!["Alpha".to_string()],
            last_used: None,
            link_state: "per_skill".to_string(),
            name: "alpha".to_string(),
            path: "~/unified/alpha".to_string(),
        }],
    };
    let detections = BTreeMap::from([
        ("alpha".to_string(), installed()),
        ("beta".to_string(), config_only()),
    ]);
    let forms = BTreeMap::from([
        ("alpha".to_string(), SkillLinkForm::Mixed),
        ("beta".to_string(), SkillLinkForm::PerSkill),
    ]);
    let mut snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(detections)
        .with_skill_link_forms(forms)
        .with_generated_at(fixed_time())
        .build()
        .unwrap();
    snapshot.dsh.summary.broken = 2;
    snapshot.mcp.endpoint_status = vec![EndpointProbeResult {
        checked_at: Some(fixed_time()),
        error: Some("timeout".to_string()),
        http_status: None,
        key: "p1".to_string(),
        latency_ms: None,
        name: "Main".to_string(),
        state: "failed".to_string(),
    }];
    snapshot
}

fn cache_with_findings() -> PriorityCache {
    PriorityCache {
        audit_findings: vec![
            AuditFinding {
                detail: "mcp mismatch".to_string(),
                fixable: true,
                id: "mcp.audit".to_string(),
                layer: "L3 MCP".to_string(),
                severity: "error".to_string(),
                title: "MCP 配置异常".to_string(),
            },
            AuditFinding {
                detail: "warning detail".to_string(),
                fixable: false,
                id: "mcp.warn".to_string(),
                layer: "L4 Client".to_string(),
                severity: "warning".to_string(),
                title: "客户端提醒".to_string(),
            },
        ],
        diagnostics: vec![
            DiagnosticCheck {
                detail: "配置文件损坏".to_string(),
                fixable: false,
                id: "cfg.file".to_string(),
                layer: "L3 配置".to_string(),
                level: "fail".to_string(),
                title: "配置文件".to_string(),
            },
            DiagnosticCheck {
                detail: "正常".to_string(),
                fixable: false,
                id: "env.platform".to_string(),
                layer: "L1 环境".to_string(),
                level: "ok".to_string(),
                title: "操作系统".to_string(),
            },
        ],
    }
}

fn compliance_record() -> CombinedRecord {
    CombinedRecord {
        name: "Alpha".to_string(),
        installed: true,
        install_state: "installed".to_string(),
        install_evidence: vec!["cli".to_string()],
        skills_compliant: true,
        mcp_configured: true,
        configured_url: Some("https://mcp.example.com/mcp".to_string()),
        mcp_initialize_ok: false,
        mcp_tools_list_ok: false,
        capabilities: BTreeMap::new(),
        legacy_channels: Vec::new(),
        skill_states: BTreeMap::new(),
        skills_enabled_count: 0,
        skills_total: 0,
        skill_link_form: SkillLinkForm::PerSkill,
        native_disabled_skills: Vec::new(),
        state: STATE_GREEN.to_string(),
        app_paths: Vec::new(),
        cli_paths: Vec::new(),
        config_paths: Vec::new(),
    }
}

#[test]
fn priority_items_have_source_page_action_and_are_sorted() {
    let snapshot = snapshot_with_issues();
    let cache = cache_with_findings();
    let candidates = priority_candidates(&snapshot, &cache);
    let queue = build_priority_queue(&snapshot, &cache);
    assert_eq!(queue.items.len(), candidates.len());
    assert_eq!(queue.generated_at, snapshot.generated_at);
    assert!(!queue.items.is_empty());

    let ids: std::collections::BTreeSet<&str> =
        queue.items.iter().map(|item| item.id.as_str()).collect();
    for expected in [
        "mcp-missing:Alpha",
        "skills-links:Alpha",
        "agent-config-only:Beta",
        "dsh-broken",
        "endpoint-probe:p1",
        "audit:mcp.audit",
        "audit:mcp.warn",
        "diag:cfg.file",
    ] {
        assert!(ids.contains(expected), "missing priority item {expected}");
    }

    let allowed_pages = ["agents", "mcp", "skills", "dsh", "overview", "settings"];
    for item in &queue.items {
        assert!(allowed_pages.contains(&item.area.as_str()));
        assert!(!item.action.trim().is_empty());
        assert!(!item.title.trim().is_empty());
        assert!(!item.target.trim().is_empty());
    }

    let ranks: Vec<u8> = queue
        .items
        .iter()
        .map(|item| match item.severity.as_str() {
            "high" => 1,
            "medium" => 2,
            "low" => 3,
            _ => 9,
        })
        .collect();
    assert!(ranks.windows(2).all(|pair| pair[0] <= pair[1]));

    for pair in candidates.windows(2) {
        let left_rank = rank(&pair[0]);
        let right_rank = rank(&pair[1]);
        if left_rank == right_rank {
            assert!(pair[0].fixable || !pair[1].fixable);
        } else {
            assert!(left_rank < right_rank);
        }
    }

    let endpoint = queue
        .items
        .iter()
        .find(|item| item.id == "endpoint-probe:p1")
        .unwrap();
    assert_eq!(endpoint.severity, "low");
    assert_eq!(endpoint.area, "mcp");
}

#[test]
fn priority_copy_follows_the_snapshot_language() {
    let mut snapshot = snapshot_with_issues();
    snapshot.settings.language = "en".to_string();
    let queue = build_priority_queue(&snapshot, &PriorityCache::default());
    assert!(!queue.items.is_empty());
    for item in &queue.items {
        assert!(!contains_cjk(&item.title), "title: {}", item.title);
        assert!(!contains_cjk(&item.action), "action: {}", item.action);
    }
    assert!(queue
        .items
        .iter()
        .any(|item| item.title == "Complete MCP mounts for Alpha"));

    snapshot.settings.language = "zh".to_string();
    let zh_queue = build_priority_queue(&snapshot, &PriorityCache::default());
    assert!(zh_queue
        .items
        .iter()
        .any(|item| item.title == "补全 Alpha 的 MCP 挂载"));
}

fn rank(candidate: &sms_audit::priority::PriorityCandidate) -> u8 {
    match candidate.item.severity.as_str() {
        "high" => 1,
        "medium" => 2,
        "low" => 3,
        _ => 9,
    }
}

#[test]
fn priority_is_deterministic_and_deduplicates_ids() {
    let snapshot = snapshot_with_issues();
    let mut cache = cache_with_findings();
    cache.audit_findings.push(AuditFinding {
        detail: "duplicate".to_string(),
        fixable: false,
        id: "mcp.audit".to_string(),
        layer: "L3 MCP".to_string(),
        severity: "warning".to_string(),
        title: "duplicate".to_string(),
    });
    let first = build_priority_queue(&snapshot, &cache);
    let second = build_priority_queue(&snapshot, &cache);
    assert_eq!(first, second);
    assert_eq!(
        first
            .items
            .iter()
            .filter(|item| item.id == "audit:mcp.audit")
            .count(),
        1
    );
    let item = first
        .items
        .iter()
        .find(|item| item.id == "audit:mcp.audit")
        .unwrap();
    assert_eq!(item.severity, "high");
    assert!(item.action.contains("修复"));
}

#[test]
fn endpoint_probe_failure_does_not_change_config_compliance() {
    let snapshot = snapshot_with_issues();
    let dashboard = DashboardRecord {
        name: "Alpha".to_string(),
        installed: true,
        skills_compliant: true,
        mcp_configured: true,
        legacy_channels: Vec::new(),
    };
    assert_eq!(classify_record(&dashboard), STATE_GREEN);
    let record = compliance_record();
    let combined = sms_audit::combined::CombinedAuditResult {
        capability_groups: Vec::new(),
        endpoint: "https://mcp.example.com/mcp".to_string(),
        ok: true,
        probe: sms_audit::combined::CombinedProbe {
            error: "timeout".to_string(),
            initialize_ok: false,
            tool_names: Vec::new(),
            tools_list_ok: false,
        },
        profile: "p1".to_string(),
        records: vec![record],
        skill_state_drift: Vec::new(),
        summary: sms_audit::combined::CombinedSummary {
            attach_filter_applied: false,
            full_capabilities: 0,
            installed: 1,
            legacy_channels: 0,
            mcp_configured: 1,
            mcp_connected: 0,
            skill_state_consistent: true,
            skills_compliant: 1,
            unmanaged_mcp: 0,
        },
        unmanaged: Vec::new(),
    };
    assert!(all_installed_compliant(&combined));
    let queue = build_priority_queue(&snapshot, &PriorityCache::default());
    let endpoint = queue
        .items
        .iter()
        .find(|item| item.id == "endpoint-probe:p1")
        .unwrap();
    assert_eq!(endpoint.severity, "low");
    assert_eq!(classify_record(&dashboard), STATE_GREEN);
}

#[test]
fn not_probed_endpoints_and_ghosts_do_not_create_priority_items() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {"p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}},
        "mcp_tools": [{"name": "Ghost", "config_path": "~/ghost/mcp.json"}],
        "tools": []
    });
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: Some("~/ghost/mcp.json".to_string()),
            name: "Ghost".to_string(),
            skills_paths: Vec::new(),
            r#type: "AI Agent".to_string(),
        }],
        skills: Vec::new(),
    };
    let snapshot = build_management_snapshot(
        ManagementSnapshotBuilder::from_scan(config, scan)
            .with_install_detections(BTreeMap::from([(
                "ghost".to_string(),
                InstallDetection::default(),
            )]))
            .with_generated_at(fixed_time()),
    )
    .unwrap();
    assert_eq!(snapshot.mcp.endpoint_status[0].state, "not_run");
    let queue = build_priority_queue(&snapshot, &PriorityCache::default());
    assert!(queue.items.is_empty());
}

#[test]
fn get_priority_queue_validates_cached_profile() {
    let snapshot = snapshot_with_issues();
    let cache = PriorityCache::default();
    let ok = get_priority_queue(
        &snapshot,
        &cache,
        &GetPriorityQueueRequest {
            profile: Some("p1".to_string()),
        },
    )
    .unwrap();
    assert_eq!(ok, build_priority_queue(&snapshot, &cache));
    let error = get_priority_queue(
        &snapshot,
        &cache,
        &GetPriorityQueueRequest {
            profile: Some("p2".to_string()),
        },
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    let _: AppError = error;
}
