use std::collections::BTreeMap;

use sms_audit::combined::{
    CombinedAuditResult, CombinedProbe, CombinedRecord, CombinedSummary, UnmanagedClient,
};
use sms_audit::gui_consistency::{
    required_record_fields, verify_snapshot, verify_snapshot_json, REQUIRED_RECORD_FIELDS,
};
use sms_audit::reports::{report_all_profiles, ReportFormat};
use sms_contracts::cleanup::SkillLinkForm;

fn result() -> CombinedAuditResult {
    CombinedAuditResult {
        capability_groups: vec!["memory".to_string()],
        endpoint: "https://mcp.example.com/mcp".to_string(),
        ok: true,
        probe: CombinedProbe {
            error: String::new(),
            initialize_ok: true,
            tool_names: vec!["memory_read".to_string()],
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
            capabilities: BTreeMap::from([("memory".to_string(), true)]),
            legacy_channels: Vec::new(),
            skill_states: BTreeMap::from([
                ("alpha".to_string(), "enabled".to_string()),
                ("beta".to_string(), "enabled".to_string()),
            ]),
            skills_enabled_count: 2,
            skills_total: 2,
            skill_link_form: SkillLinkForm::PerSkill,
            native_disabled_skills: Vec::new(),
            state: "green".to_string(),
            app_paths: Vec::new(),
            cli_paths: Vec::new(),
            config_paths: Vec::new(),
        }],
        skill_state_drift: Vec::new(),
        summary: CombinedSummary {
            attach_filter_applied: false,
            full_capabilities: 1,
            installed: 1,
            legacy_channels: 0,
            mcp_configured: 1,
            mcp_connected: 1,
            skill_state_consistent: true,
            skills_compliant: 1,
            unmanaged_mcp: 0,
        },
        unmanaged: Vec::<UnmanagedClient>::new(),
    }
}

fn snapshot_json() -> serde_json::Value {
    let text = report_all_profiles(&[result()], ReportFormat::Json, "p").unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn cli_json_is_consistent() {
    let text = report_all_profiles(&[result()], ReportFormat::Json, "p").unwrap();
    assert_eq!(verify_snapshot_json(&text), Vec::<String>::new());
    assert_eq!(verify_snapshot(&snapshot_json()), Vec::<String>::new());
}

#[test]
fn detects_state_annotation_drift() {
    let mut snapshot = snapshot_json();
    snapshot["results"][0]["records"][0]["state"] = serde_json::json!("red");
    let violations = verify_snapshot(&snapshot);
    assert!(
        violations
            .iter()
            .any(|violation| violation.contains("state=")),
        "{violations:?}"
    );
}

#[test]
fn detects_ok_drift() {
    let mut snapshot = snapshot_json();
    snapshot["results"][0]["ok"] = serde_json::json!(false);
    let violations = verify_snapshot(&snapshot);
    assert!(
        violations.iter().any(|violation| violation.contains("ok=")),
        "{violations:?}"
    );
}

#[test]
fn detects_every_missing_contract_field() {
    for field in REQUIRED_RECORD_FIELDS {
        let mut snapshot = snapshot_json();
        snapshot["results"][0]["records"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        let violations = verify_snapshot(&snapshot);
        assert!(
            violations.iter().any(|violation| violation.contains(field)),
            "field {field}: {violations:?}"
        );
    }
    assert_eq!(required_record_fields().len(), REQUIRED_RECORD_FIELDS.len());
}

#[test]
fn l5_fields_are_part_of_record_contract() {
    let mut snapshot = snapshot_json();
    snapshot["results"][0]["records"][0]
        .as_object_mut()
        .unwrap()
        .remove("skill_link_form");
    let violations = verify_snapshot(&snapshot);
    assert!(violations
        .iter()
        .any(|violation| violation.contains("skill_link_form")));
}

#[test]
fn missing_state_annotation_is_detected() {
    let mut snapshot = snapshot_json();
    snapshot["results"][0]["records"][0]
        .as_object_mut()
        .unwrap()
        .remove("state");
    let violations = verify_snapshot(&snapshot);
    assert!(violations
        .iter()
        .any(|violation| violation.contains("missing 'state' annotation")));
}

#[test]
fn invalid_json_reports_parse_error() {
    let violations = verify_snapshot_json("{not json");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].contains("invalid JSON"));
}

#[test]
fn schema_and_envelope_lists_are_required() {
    assert_eq!(
        verify_snapshot(&serde_json::json!(["not", "mapping"])),
        vec!["snapshot is not a mapping"]
    );
    let violations = verify_snapshot(&serde_json::json!({
        "schema_version": 2,
        "profiles": "bad",
        "results": []
    }));
    assert!(violations
        .iter()
        .any(|value| value.contains("schema_version")));
    assert!(violations
        .iter()
        .any(|value| value.contains("missing 'profiles' list")));
    let missing_results = verify_snapshot(&serde_json::json!({
        "schema_version": 1,
        "profiles": []
    }));
    assert!(missing_results
        .iter()
        .any(|value| value.contains("missing 'results' list")));
}

#[test]
fn unprobed_or_probe_failed_config_still_verifies_as_consistent() {
    let mut value = result();
    value.probe.error = "connect fail".to_string();
    value.records[0].mcp_initialize_ok = false;
    value.records[0].mcp_tools_list_ok = false;
    value.records[0].capabilities = BTreeMap::from([("memory".to_string(), false)]);
    let text = report_all_profiles(&[value], ReportFormat::Json, "p").unwrap();
    assert_eq!(verify_snapshot_json(&text), Vec::<String>::new());
    let snapshot: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(snapshot["results"][0]["records"][0]["state"], "green");
}
