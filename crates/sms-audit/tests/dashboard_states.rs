use std::collections::{BTreeMap, BTreeSet};

use sms_audit::combined::{
    check_agents, format_combined_markdown, format_combined_report, has_group, prefer_url_entry,
    resolve_endpoint_profile, result_ok, result_ok_with_strict, CombinedAuditResult,
    CombinedCheckInput, CombinedCheckOptions, CombinedProbe, CombinedRecord, CombinedSummary,
    EndpointProfile, MapMcpInspector, McpInspection, NoMcpInspector, UnmanagedClient,
};
use sms_audit::dashboard_states::{
    all_installed_compliant, classify_record, classify_result, DashboardRecord, STATE_GRAY,
    STATE_GREEN, STATE_RED, STATE_YELLOW,
};
use sms_config::bootstrap::InstallDetection;
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::snapshot::{ClientCandidate, SkillRow};

fn dashboard(installed: bool, skills: bool, mcp: bool, legacy: &[&str]) -> DashboardRecord {
    DashboardRecord {
        name: "Sample Client".to_string(),
        installed,
        skills_compliant: skills,
        mcp_configured: mcp,
        legacy_channels: legacy.iter().map(|value| (*value).to_string()).collect(),
    }
}

fn combined_record(
    name: &str,
    installed: bool,
    skills: bool,
    mcp: bool,
    legacy: &[&str],
) -> CombinedRecord {
    CombinedRecord {
        name: name.to_string(),
        installed,
        install_state: if installed { "installed" } else { "none" }.to_string(),
        install_evidence: vec!["cli".to_string()],
        skills_compliant: skills,
        mcp_configured: mcp,
        configured_url: Some("https://mcp.example.com/mcp".to_string()),
        mcp_initialize_ok: false,
        mcp_tools_list_ok: false,
        capabilities: BTreeMap::from([("memory".to_string(), false)]),
        legacy_channels: legacy.iter().map(|value| (*value).to_string()).collect(),
        skill_states: BTreeMap::from([("alpha".to_string(), "enabled".to_string())]),
        skills_enabled_count: 1,
        skills_total: 1,
        skill_link_form: SkillLinkForm::PerSkill,
        native_disabled_skills: Vec::new(),
        state: STATE_GREEN.to_string(),
        app_paths: Vec::new(),
        cli_paths: Vec::new(),
        config_paths: Vec::new(),
    }
}

fn combined_result(
    records: Vec<CombinedRecord>,
    unmanaged: Vec<UnmanagedClient>,
) -> CombinedAuditResult {
    CombinedAuditResult {
        capability_groups: vec!["memory".to_string()],
        endpoint: "https://mcp.example.com/mcp".to_string(),
        ok: true,
        probe: CombinedProbe::default(),
        profile: "p".to_string(),
        records,
        skill_state_drift: Vec::new(),
        summary: CombinedSummary {
            attach_filter_applied: false,
            full_capabilities: 0,
            installed: 1,
            legacy_channels: 0,
            mcp_configured: 1,
            mcp_connected: 0,
            skill_state_consistent: true,
            skills_compliant: 1,
            unmanaged_mcp: unmanaged.len(),
        },
        unmanaged,
    }
}

fn detection(installed: bool, state: &str) -> InstallDetection {
    InstallDetection {
        installed,
        install_state: state.to_string(),
        app_paths: Vec::new(),
        cli_paths: if installed {
            vec!["/synthetic/bin/sample".to_string()]
        } else {
            Vec::new()
        },
        config_paths: Vec::new(),
    }
}

#[test]
fn classify_record_covers_green_yellow_red_gray() {
    assert_eq!(
        classify_record(&dashboard(true, true, true, &[])),
        STATE_GREEN
    );
    assert_eq!(
        classify_record(&dashboard(true, true, true, &["legacy-a"])),
        STATE_YELLOW
    );
    assert_eq!(
        classify_record(&dashboard(true, false, true, &[])),
        STATE_RED
    );
    assert_eq!(
        classify_record(&dashboard(true, true, false, &[])),
        STATE_RED
    );
    assert_eq!(
        classify_record(&dashboard(false, false, false, &[])),
        STATE_GRAY
    );
}

#[test]
fn probe_and_capability_fields_do_not_change_config_state() {
    let record = CombinedRecord {
        mcp_initialize_ok: false,
        mcp_tools_list_ok: false,
        capabilities: BTreeMap::from([("memory".to_string(), false)]),
        ..combined_record("Sample Client", true, true, true, &[])
    };
    let result = combined_result(vec![record.clone()], Vec::new());
    let classification = classify_result(&result);
    assert_eq!(classification.records["Sample Client"], STATE_GREEN);
    assert!(result_ok(&result));
    assert!(all_installed_compliant(&result));

    let mut failed_probe = result.clone();
    failed_probe.probe.error = "connect fail".to_string();
    assert!(result_ok(&failed_probe));
    assert!(all_installed_compliant(&failed_probe));
}

#[test]
fn all_installed_compliant_matches_result_ok_across_cases() {
    let cases = vec![
        (
            vec![combined_record("A", true, true, true, &[])],
            Vec::<UnmanagedClient>::new(),
        ),
        (
            vec![combined_record("A", true, false, true, &[])],
            Vec::new(),
        ),
        (
            vec![combined_record("A", true, true, false, &[])],
            Vec::new(),
        ),
        (
            vec![combined_record("A", true, true, true, &["legacy"])],
            Vec::new(),
        ),
        (
            vec![combined_record("A", false, false, false, &[])],
            Vec::new(),
        ),
        (
            vec![combined_record("A", true, true, true, &[])],
            vec![UnmanagedClient {
                name: "Orphan".to_string(),
                paths: vec!["~/orphan/skills".to_string()],
                skills_compliant: true,
            }],
        ),
    ];
    for (records, unmanaged) in cases {
        let result = combined_result(records, unmanaged);
        assert_eq!(result_ok(&result), all_installed_compliant(&result));
    }
}

#[test]
fn classify_result_reports_record_states_and_unmanaged_names() {
    let result = combined_result(
        vec![
            combined_record("Green", true, true, true, &[]),
            combined_record("Yellow", true, true, true, &["legacy"]),
            combined_record("Red", true, false, true, &[]),
            combined_record("Gray", false, true, true, &[]),
        ],
        vec![UnmanagedClient {
            name: "Orphan".to_string(),
            paths: Vec::new(),
            skills_compliant: true,
        }],
    );
    let classified = classify_result(&result);
    assert_eq!(classified.records["Green"], STATE_GREEN);
    assert_eq!(classified.records["Yellow"], STATE_YELLOW);
    assert_eq!(classified.records["Red"], STATE_RED);
    assert_eq!(classified.records["Gray"], STATE_GRAY);
    assert_eq!(classified.unmanaged, vec!["Orphan"]);
}

#[test]
fn result_ok_checks_config_and_strict_skill_state_only() {
    let mut result = combined_result(
        vec![combined_record("Sample Client", true, true, true, &[])],
        Vec::new(),
    );
    result.summary.skill_state_consistent = false;
    assert!(result_ok(&result));
    assert!(!result_ok_with_strict(&result, true));

    result.unmanaged.push(UnmanagedClient {
        name: "Orphan".to_string(),
        paths: Vec::new(),
        skills_compliant: true,
    });
    assert!(!result_ok(&result));
}

#[test]
fn combined_check_agents_applies_attach_filter_and_reports_unmanaged() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {
                "name": "Main",
                "url": "https://mcp.example.com/mcp",
                "required_capabilities": {"memory": ["read"]}
            },
            "p2": {
                "name": "Secondary",
                "url": "https://mcp.example.com/alt",
                "required_capabilities": {}
            }
        },
        "mcp_tools": [
            {
                "name": "Client A",
                "config_path": "~/a/mcp.json",
                "mcp_attach": ["p1"],
                "skills_paths": ["~/a/skills"]
            },
            {
                "name": "Client B",
                "config_path": "~/b/mcp.json",
                "skills_paths": ["~/b/skills"]
            }
        ],
        "tools": []
    });
    let discovered = vec![serde_json::json!({
        "name": "Extra Auto",
        "config_path": "~/extra/mcp.json",
        "auto_discovered": true
    })];
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: Some("~/a/mcp.json".to_string()),
                name: "Client A".to_string(),
                skills_paths: vec!["~/a/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: Some("~/b/mcp.json".to_string()),
                name: "Client B".to_string(),
                skills_paths: vec!["~/b/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "Orphan".to_string(),
                skills_paths: vec!["~/orphan/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
        ],
        skills: vec![
            SkillRow {
                description: None,
                enabled_clients: vec!["Client A".to_string(), "Client B".to_string()],
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "alpha".to_string(),
                path: "~/unified/alpha".to_string(),
            },
            SkillRow {
                description: None,
                enabled_clients: Vec::new(),
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "beta".to_string(),
                path: "~/unified/beta".to_string(),
            },
        ],
    };
    let detections = BTreeMap::from([
        ("clienta".to_string(), detection(true, "installed")),
        ("clientb".to_string(), detection(true, "installed")),
        ("orphan".to_string(), detection(true, "installed")),
    ]);
    let inspector = MapMcpInspector::new(BTreeMap::from([
        (
            "Client A".to_string(),
            McpInspection {
                configured_url: Some("https://mcp.example.com/mcp".to_string()),
                legacy_channels: Vec::new(),
                mcp_configured: true,
                observed_attach: vec!["p1".to_string()],
            },
        ),
        (
            "Client B".to_string(),
            McpInspection {
                configured_url: Some("https://mcp.example.com/mcp".to_string()),
                legacy_channels: Vec::new(),
                mcp_configured: true,
                observed_attach: vec!["p2".to_string()],
            },
        ),
    ]));
    let empty_attach = BTreeMap::new();
    let empty_forms = BTreeMap::new();
    let empty_compliance = BTreeMap::new();
    let empty_disabled = BTreeMap::new();
    let exempt: Vec<String> = Vec::new();
    let result = check_agents(CombinedCheckInput {
        config: &config,
        discovered_tools: &discovered,
        scan_result: &scan,
        install_detections: &detections,
        inspector: &inspector,
        probe: None,
        options: CombinedCheckOptions {
            endpoint_key: Some("p1".to_string()),
            live_probe: false,
            profile: None,
            strict_skill_state: false,
        },
        unmanaged_exempt: &exempt,
        observed_attach: &empty_attach,
        skill_link_forms: &empty_forms,
        skills_compliance: &empty_compliance,
        native_disabled: &empty_disabled,
    })
    .unwrap();

    let names: BTreeSet<&str> = result
        .records
        .iter()
        .map(|record| record.name.as_str())
        .collect();
    assert_eq!(names, ["Client A", "Client B"].into_iter().collect());
    assert!(result.summary.attach_filter_applied);
    assert_eq!(result.summary.installed, 2);
    assert_eq!(result.summary.skills_compliant, 2);
    assert_eq!(result.summary.mcp_configured, 2);
    assert_eq!(result.unmanaged.len(), 1);
    assert_eq!(result.unmanaged[0].name, "Orphan");
    assert_eq!(result.summary.unmanaged_mcp, 1);
    assert!(!result.ok);
    assert!(result.probe.error == "not probed");
    assert_eq!(
        result.records[0].capabilities.get("memory").copied(),
        Some(false)
    );
    assert_eq!(result.records[0].state, STATE_GREEN);
}

#[test]
fn combined_formatters_include_capabilities_summary_and_unmanaged() {
    let result = CombinedAuditResult {
        capability_groups: vec![
            "hermes_memory".to_string(),
            "tdai".to_string(),
            "hermes".to_string(),
        ],
        endpoint: "https://mcp.example.com/mcp".to_string(),
        ok: false,
        probe: CombinedProbe {
            error: String::new(),
            initialize_ok: true,
            tool_names: vec!["read".to_string()],
            tools_list_ok: true,
        },
        profile: "p".to_string(),
        records: vec![CombinedRecord {
            name: "Sample Client".to_string(),
            installed: true,
            install_state: "installed".to_string(),
            install_evidence: vec!["cli".to_string()],
            skills_compliant: true,
            mcp_configured: true,
            configured_url: Some("https://mcp.example.com/mcp".to_string()),
            mcp_initialize_ok: true,
            mcp_tools_list_ok: true,
            capabilities: BTreeMap::from([
                ("hermes".to_string(), true),
                ("hermes_memory".to_string(), true),
                ("tdai".to_string(), true),
            ]),
            legacy_channels: vec!["old-bridge".to_string()],
            skill_states: BTreeMap::from([("alpha".to_string(), "enabled".to_string())]),
            skills_enabled_count: 1,
            skills_total: 1,
            skill_link_form: SkillLinkForm::PerSkill,
            native_disabled_skills: Vec::new(),
            state: STATE_YELLOW.to_string(),
            app_paths: Vec::new(),
            cli_paths: vec!["/synthetic/bin/sample".to_string()],
            config_paths: Vec::new(),
        }],
        skill_state_drift: Vec::new(),
        summary: CombinedSummary {
            attach_filter_applied: false,
            full_capabilities: 1,
            installed: 1,
            legacy_channels: 1,
            mcp_configured: 1,
            mcp_connected: 1,
            skill_state_consistent: true,
            skills_compliant: 1,
            unmanaged_mcp: 1,
        },
        unmanaged: vec![UnmanagedClient {
            name: "Orphan".to_string(),
            paths: vec!["~/orphan/skills".to_string()],
            skills_compliant: false,
        }],
    };
    let markdown = format_combined_markdown(&result);
    assert!(markdown.contains("## IDE / Agent Unified MCP"));
    assert!(markdown.contains("Hermes memory | TDAI | Hermes"));
    assert!(markdown.contains("| Sample Client | True | True | True |"));
    assert!(markdown.contains("Orphan"));
    assert!(markdown.contains("old-bridge"));

    let report = format_combined_report(&result);
    assert!(report.contains("IDE/Agent Skills + Unified MCP Report"));
    assert!(report.contains("unmanaged=1"));
    assert!(report.contains("Sample Client"));
}

#[test]
fn endpoint_profile_and_helper_rules_are_stable() {
    let profile = EndpointProfile {
        key: "p1".to_string(),
        name: "Main".to_string(),
        url: "https://mcp.example.com/mcp".to_string(),
        transport: "streamable-http".to_string(),
        ..EndpointProfile::default()
    };
    assert_eq!(profile.key, "p1");
    assert!(has_group(
        &["read".to_string(), "write".to_string()],
        &["read".to_string()]
    ));
    assert!(!has_group(&["read".to_string()], &[]));
    let no_url = serde_json::json!({"key": "legacy"});
    let with_url = serde_json::json!({"key": "canonical", "url": "https://mcp.example.com/mcp/"});
    let chosen = prefer_url_entry(Some(no_url), Some(with_url.clone())).unwrap();
    assert_eq!(chosen, with_url);
}

#[test]
fn endpoint_profile_selection_rejects_unknown_explicit_and_named_profiles() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"},
            "p2": {"name": "Secondary", "url": "https://mcp.example.com/alt"}
        }
    });
    let by_key =
        resolve_endpoint_profile(&config, Some("p2"), None).expect("explicit key must resolve");
    assert_eq!(by_key.key, "p2");
    assert_eq!(by_key.name, "Secondary");

    let by_name =
        resolve_endpoint_profile(&config, None, Some("Secondary")).expect("name must resolve");
    assert_eq!(by_name.key, "p2");

    let unknown_key = resolve_endpoint_profile(&config, Some("missing"), Some("Secondary"))
        .expect_err("unknown explicit key must not fall back to profile name");
    assert_eq!(unknown_key.code, sms_contracts::ErrorCode::ConfigError);

    let unknown_name = resolve_endpoint_profile(&config, None, Some("Missing"))
        .expect_err("unknown named profile must not fall back to active profile");
    assert_eq!(unknown_name.code, sms_contracts::ErrorCode::ConfigError);
}

#[test]
fn invalid_mcp_attach_shape_is_rejected() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}
        },
        "mcp_tools": [{
            "name": "Sample Client",
            "config_path": "~/sample/mcp.json",
            "mcp_attach": "p1"
        }],
        "tools": []
    });
    let scan = ScanResult {
        clients: Vec::new(),
        skills: Vec::new(),
    };
    let detections = BTreeMap::new();
    let empty_attach = BTreeMap::new();
    let empty_forms = BTreeMap::new();
    let empty_compliance = BTreeMap::new();
    let empty_disabled = BTreeMap::new();
    let exempt: Vec<String> = Vec::new();
    let inspector = NoMcpInspector;
    let error = check_agents(CombinedCheckInput {
        config: &config,
        discovered_tools: &[],
        scan_result: &scan,
        install_detections: &detections,
        inspector: &inspector,
        probe: None,
        options: CombinedCheckOptions::default(),
        unmanaged_exempt: &exempt,
        observed_attach: &empty_attach,
        skill_link_forms: &empty_forms,
        skills_compliance: &empty_compliance,
        native_disabled: &empty_disabled,
    })
    .unwrap_err();
    assert_eq!(error.code, sms_contracts::ErrorCode::InvalidArgument);
}

#[test]
fn attach_filter_keeps_trunk_defaults_and_excludes_non_trunk_defaults() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"},
            "p2": {"name": "Other", "url": "https://mcp.example.com/other"}
        },
        "mcp_tools": [
            {"name": "Trunk Default", "config_path": "~/trunk/mcp.json"},
            {"name": "Trunk Explicit", "config_path": "~/explicit/mcp.json", "mcp_attach": ["p1"]}
        ],
        "tools": [
            {"name": "Tools Default", "skills_paths": ["~/tools/skills"]},
            {"name": "Tools Explicit", "mcp_attach": ["p1"], "skills_paths": ["~/tools2/skills"]}
        ]
    });
    let scan = ScanResult {
        clients: Vec::new(),
        skills: Vec::new(),
    };
    let detections = BTreeMap::new();
    let empty_attach = BTreeMap::new();
    let empty_forms = BTreeMap::new();
    let empty_compliance = BTreeMap::new();
    let empty_disabled = BTreeMap::new();
    let exempt: Vec<String> = Vec::new();
    let inspector = NoMcpInspector;
    let result = check_agents(CombinedCheckInput {
        config: &config,
        discovered_tools: &[],
        scan_result: &scan,
        install_detections: &detections,
        inspector: &inspector,
        probe: None,
        options: CombinedCheckOptions {
            endpoint_key: Some("p1".to_string()),
            ..CombinedCheckOptions::default()
        },
        unmanaged_exempt: &exempt,
        observed_attach: &empty_attach,
        skill_link_forms: &empty_forms,
        skills_compliance: &empty_compliance,
        native_disabled: &empty_disabled,
    })
    .unwrap();
    let names: BTreeSet<&str> = result
        .records
        .iter()
        .map(|record| record.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Tools Explicit", "Trunk Default", "Trunk Explicit"]
            .into_iter()
            .collect()
    );
    assert!(result.summary.attach_filter_applied);
}
