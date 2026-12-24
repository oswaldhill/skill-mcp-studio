use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sms_audit::changes::{
    compute_changes, format_change_report, load_previous_state, save_current_state,
};
use sms_audit::snapshot::{get_snapshot, ManagementSnapshotBuilder};
use sms_config::bootstrap::InstallDetection;
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::commands::GetSnapshotRequest;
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

fn fixed_time() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-22T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn installed_detection() -> InstallDetection {
    InstallDetection {
        installed: true,
        install_state: "installed".to_string(),
        app_paths: vec!["/synthetic/Sample.app".to_string()],
        cli_paths: Vec::new(),
        config_paths: Vec::new(),
    }
}

fn config_only_detection() -> InstallDetection {
    InstallDetection {
        installed: false,
        install_state: "config_only".to_string(),
        app_paths: Vec::new(),
        cli_paths: Vec::new(),
        config_paths: vec!["/synthetic/config.json".to_string()],
    }
}

fn sample_config() -> serde_json::Value {
    serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {
                "name": "Main",
                "url": "https://mcp.example.com/mcp",
                "transport": "streamable-http",
                "required_capabilities": {"memory": ["read"]}
            }
        },
        "mcp_tools": [
            {
                "name": "Sample Client",
                "config_path": "~/does-not-exist/mcp.json",
                "format": "json",
                "type": "AI Agent"
            },
            {
                "name": "Ghost Client",
                "config_path": "~/ghost/mcp.json",
                "skills_paths": ["~/ghost/skills"],
                "type": "AI Agent"
            }
        ],
        "tools": [{
            "name": "Config Only",
            "type": "AI IDE",
            "skills_paths": ["~/config-only/skills"]
        }],
        "unified_skills_dir": "~/unified"
    })
}

fn sample_scan() -> ScanResult {
    ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: Some("~/does-not-exist/mcp.json".to_string()),
                name: "Sample Client".to_string(),
                skills_paths: vec!["~/does-not-exist/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "Config Only".to_string(),
                skills_paths: vec!["~/config-only/skills".to_string()],
                r#type: "AI IDE".to_string(),
            },
        ],
        skills: vec![
            SkillRow {
                description: Some("Alpha".to_string()),
                enabled_clients: vec!["Sample Client".to_string()],
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "alpha".to_string(),
                path: "~/unified/alpha".to_string(),
            },
            SkillRow {
                description: Some("Beta".to_string()),
                enabled_clients: Vec::new(),
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "beta".to_string(),
                path: "~/unified/beta".to_string(),
            },
        ],
    }
}

fn detections() -> BTreeMap<String, InstallDetection> {
    BTreeMap::from([
        ("Sample Client".to_string(), installed_detection()),
        ("Config Only".to_string(), config_only_detection()),
        ("Ghost Client".to_string(), InstallDetection::default()),
    ])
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

fn builder() -> ManagementSnapshotBuilder {
    ManagementSnapshotBuilder::from_scan(sample_config(), sample_scan())
        .with_install_detections(detections())
        .with_observed_attach(BTreeMap::from([(
            "Sample Client".to_string(),
            vec!["p1".to_string()],
        )]))
        .with_generated_at(fixed_time())
}

#[test]
fn overview_read_does_not_write() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    fs::create_dir_all(paths.last_snapshot_path().parent().unwrap()).unwrap();
    let sentinel = b"sentinel: keep-original\n";
    fs::write(paths.last_snapshot_path(), sentinel).unwrap();
    let before_bytes = fs::read(paths.last_snapshot_path()).unwrap();
    let before_modified = fs::metadata(paths.last_snapshot_path())
        .unwrap()
        .modified()
        .unwrap();
    let before_tree = tree(temp.path());
    std::thread::sleep(Duration::from_millis(20));

    let request = GetSnapshotRequest {
        only: Vec::new(),
        profile: None,
    };
    let snapshot = get_snapshot(&paths, &request, builder()).unwrap();
    assert_eq!(snapshot.schema_version, 1);
    assert_eq!(fs::read(paths.last_snapshot_path()).unwrap(), before_bytes);
    assert_eq!(
        fs::metadata(paths.last_snapshot_path())
            .unwrap()
            .modified()
            .unwrap(),
        before_modified
    );
    assert_eq!(tree(temp.path()), before_tree);

    let missing = app_paths(&temp.path().join("other"), AppMode::Source);
    let snapshot = get_snapshot(&missing, &request, builder()).unwrap();
    assert_eq!(snapshot.schema_version, 1);
    assert!(!missing.last_snapshot_path().exists());
}

#[test]
fn management_snapshot_uses_completed_scan_without_rescanning_or_probing() {
    let snapshot = builder().build().unwrap();
    assert_eq!(snapshot.schema_version, 1);
    assert_eq!(snapshot.generated_at, fixed_time());

    let agent_names: BTreeSet<&str> = snapshot
        .agents
        .iter()
        .map(|agent| agent.name.as_str())
        .collect();
    assert_eq!(
        agent_names,
        ["Config Only", "Ghost Client", "Sample Client"]
            .into_iter()
            .collect()
    );
    let ghost = snapshot
        .agents
        .iter()
        .find(|agent| agent.name == "Ghost Client")
        .unwrap();
    assert!(!ghost.installed);
    assert_eq!(ghost.install_state, "none");

    let mcp_names: BTreeSet<&str> = snapshot
        .mcp
        .clients
        .iter()
        .map(|client| client.name.as_str())
        .collect();
    assert_eq!(
        mcp_names,
        ["Config Only", "Sample Client"].into_iter().collect()
    );
    assert!(!snapshot
        .mcp
        .clients
        .iter()
        .any(|client| client.name == "Ghost Client"));
    assert_eq!(snapshot.mcp.endpoint_keys, vec!["p1"]);
    assert_eq!(snapshot.mcp.endpoint_status.len(), 1);
    assert_eq!(snapshot.mcp.endpoint_status[0].state, "not_run");
    assert!(snapshot.mcp.endpoint_status[0].checked_at.is_none());
    assert!(snapshot.mcp.endpoint_status[0].error.as_deref() == Some("not probed"));

    let skill_clients: BTreeSet<&str> = snapshot
        .skills
        .clients_states
        .iter()
        .map(|client| client.name.as_str())
        .collect();
    assert_eq!(
        skill_clients,
        ["Config Only", "Sample Client"].into_iter().collect()
    );
    assert_eq!(snapshot.skills.skill_count, 2);
    assert_eq!(snapshot.skills.skills, vec!["alpha", "beta"]);
    assert_eq!(snapshot.skills.unified_dir, "~/unified");

    let sample = snapshot
        .skills
        .clients_states
        .iter()
        .find(|client| client.name == "Sample Client")
        .unwrap();
    assert_eq!(sample.states["alpha"], "enabled");
    assert_eq!(sample.states["beta"], "disabled");
    assert_eq!(sample.skill_link_form, SkillLinkForm::PerSkill);
}

#[test]
fn client_rows_keep_name_states_and_add_skill_link_form() {
    let mut forms = BTreeMap::new();
    forms.insert("sampleclient".to_string(), SkillLinkForm::Root);
    let snapshot = builder().with_skill_link_forms(forms).build().unwrap();
    let row = snapshot
        .skills
        .clients_states
        .iter()
        .find(|client| client.name == "Sample Client")
        .unwrap();
    assert_eq!(row.name, "Sample Client");
    assert_eq!(row.skill_link_form, SkillLinkForm::Root);
    assert_eq!(row.states["alpha"], "enabled");
    assert_eq!(row.states["beta"], "disabled");

    let value = serde_json::to_value(row).unwrap();
    let object = value.as_object().unwrap();
    assert!(object.contains_key("name"));
    assert!(object.contains_key("states"));
    assert!(object.contains_key("skill_link_form"));
    assert_eq!(object["skill_link_form"], "root");
}

#[test]
fn observed_attach_populates_missing_and_undeclared_without_probes() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"},
            "p2": {"name": "Secondary", "url": "https://mcp.example.com/alt"}
        },
        "mcp_tools": [
            {
                "name": "Explicit Client",
                "config_path": "~/explicit/mcp.json",
                "mcp_attach": ["p1"]
            },
            {
                "name": "Default Client",
                "config_path": "~/default/mcp.json"
            }
        ],
        "tools": []
    });
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: Some("~/explicit/mcp.json".to_string()),
                name: "Explicit Client".to_string(),
                skills_paths: Vec::new(),
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: Some("~/default/mcp.json".to_string()),
                name: "Default Client".to_string(),
                skills_paths: Vec::new(),
                r#type: "AI Agent".to_string(),
            },
        ],
        skills: Vec::new(),
    };
    let install = BTreeMap::from([
        ("explicitclient".to_string(), installed_detection()),
        ("defaultclient".to_string(), installed_detection()),
    ]);
    let observed = BTreeMap::from([
        (
            "explicitclient".to_string(),
            vec!["p1".to_string(), "extra".to_string()],
        ),
        ("defaultclient".to_string(), Vec::new()),
    ]);
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(install)
        .with_observed_attach(observed)
        .build()
        .unwrap();
    let explicit = snapshot
        .mcp
        .clients
        .iter()
        .find(|client| client.name == "Explicit Client")
        .unwrap();
    assert_eq!(explicit.expected_attach, vec!["p1"]);
    assert!(explicit.missing_attach.is_empty());
    assert_eq!(explicit.undeclared_attach, vec!["extra"]);

    let default = snapshot
        .mcp
        .clients
        .iter()
        .find(|client| client.name == "Default Client")
        .unwrap();
    assert_eq!(default.expected_attach, vec!["p1", "p2"]);
    assert_eq!(default.missing_attach, vec!["p1", "p2"]);
    assert!(snapshot
        .mcp
        .endpoint_status
        .iter()
        .all(|status| status.state == "not_run" && status.checked_at.is_none()));
}

#[test]
fn manual_mcp_clients_without_config_path_have_no_expected_attach() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {"p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}},
        "mcp_tools": [{
            "name": "Manual Client",
            "mcp_support": true,
            "mcp_attach": ["p1"]
        }],
        "tools": []
    });
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: None,
            name: "Manual Client".to_string(),
            skills_paths: Vec::new(),
            r#type: "AI Agent".to_string(),
        }],
        skills: Vec::new(),
    };
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(BTreeMap::from([(
            "manualclient".to_string(),
            installed_detection(),
        )]))
        .build()
        .unwrap();
    let client = &snapshot.mcp.clients[0];
    assert!(client.supports_mcp);
    assert!(!client.auto_configurable);
    assert!(client.expected_attach.is_empty());
    assert!(client.missing_attach.is_empty());
}

#[test]
fn skills_panel_excludes_installed_clients_without_skills_paths() {
    let config = serde_json::json!({
        "mcp_tools": [
            {"name": "No Skills Client", "config_path": "~/none/mcp.json"},
            {"name": "Skills Client", "skills_paths": ["~/skills/skills"]}
        ],
        "tools": []
    });
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: Some("~/none/mcp.json".to_string()),
                name: "No Skills Client".to_string(),
                skills_paths: Vec::new(),
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "Skills Client".to_string(),
                skills_paths: vec!["~/skills/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
        ],
        skills: Vec::new(),
    };
    let detections = BTreeMap::from([
        ("noskillsclient".to_string(), installed_detection()),
        ("skillsclient".to_string(), installed_detection()),
    ]);
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(detections)
        .build()
        .unwrap();
    let names: Vec<&str> = snapshot
        .skills
        .clients_states
        .iter()
        .map(|client| client.name.as_str())
        .collect();
    assert_eq!(names, vec!["Skills Client"]);
}

#[test]
fn empty_profiles_and_legacy_unified_mcp_build_endpoint_lists() {
    let empty_scan = ScanResult {
        clients: Vec::new(),
        skills: Vec::new(),
    };
    let empty = ManagementSnapshotBuilder::from_scan(
        serde_json::json!({"profiles": [], "mcp_tools": [], "tools": []}),
        empty_scan.clone(),
    )
    .build()
    .unwrap();
    assert!(empty.mcp.endpoints.is_empty());
    assert!(empty.mcp.endpoint_status.is_empty());

    let legacy = ManagementSnapshotBuilder::from_scan(
        serde_json::json!({
            "unified_mcp": {
                "name": "Legacy Main",
                "url": "https://mcp.example.com/mcp"
            },
            "mcp_tools": [],
            "tools": []
        }),
        empty_scan,
    )
    .build()
    .unwrap();
    assert_eq!(legacy.mcp.endpoint_keys, vec!["Legacy Main"]);
    assert_eq!(legacy.mcp.endpoints[0].name, "Legacy Main");
    assert_eq!(legacy.mcp.endpoint_status[0].state, "not_run");
}

#[test]
fn settings_and_discovered_candidates_are_built_from_input() {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {"p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}},
        "mcp_tools": [{"name": "Sample Client"}],
        "tools": [],
        "unified_skills_dir": "~/unified",
        "settings": {
            "language": "en",
            "patrol_enabled": true,
            "patrol_interval_minutes": 15,
            "skill_usage_auto_refresh": true
        },
        "auto_discover": {"enabled": true, "scan_paths": ["~/.config/*/skills"]},
        "tool_paths": {"Sample Client": {"commands": "sample"}}
    });
    let scan = ScanResult {
        clients: vec![
            ClientCandidate {
                config_path: None,
                name: "Sample Client".to_string(),
                skills_paths: Vec::new(),
                r#type: "AI Agent".to_string(),
            },
            ClientCandidate {
                config_path: None,
                name: "Auto Candidate".to_string(),
                skills_paths: vec!["~/auto/skills".to_string()],
                r#type: "AI Agent".to_string(),
            },
        ],
        skills: Vec::new(),
    };
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(BTreeMap::new())
        .build()
        .unwrap();
    assert_eq!(snapshot.discovered_candidates.len(), 1);
    assert_eq!(snapshot.discovered_candidates[0].name, "Auto Candidate");
    assert_eq!(snapshot.settings.language, "en");
    assert!(snapshot.settings.auto_discover);
    assert!(snapshot.settings.patrol_enabled);
    assert_eq!(snapshot.settings.patrol_interval_minutes, 15);
    assert!(snapshot.settings.skill_usage_auto_refresh);
    assert_eq!(
        snapshot.settings.tool_paths["Sample Client"]["commands"],
        "sample"
    );
    let settings_json = serde_json::to_value(&snapshot.settings).unwrap();
    assert!(settings_json.get("github_token").is_some());
}

#[test]
fn get_snapshot_applies_profile_and_validates_only() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    let request = GetSnapshotRequest {
        only: vec!["agents".to_string(), "mcp".to_string()],
        profile: Some("p2".to_string()),
    };
    let snapshot = get_snapshot(&paths, &request, builder()).unwrap();
    assert_eq!(snapshot.active_profile, "p2");
    let invalid = GetSnapshotRequest {
        only: vec!["not-a-block".to_string()],
        profile: None,
    };
    assert_eq!(
        get_snapshot(&paths, &invalid, builder()).unwrap_err().code,
        ErrorCode::InvalidArgument
    );
}

#[test]
fn changes_tracker_preserves_bootstrap_tombstones_and_dry_run_is_zero_write() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    fs::create_dir_all(paths.data_root()).unwrap();
    fs::write(
        paths.state_path(),
        "deleted_default_clients:\n- Ghost Client\n",
    )
    .unwrap();
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: None,
            name: "Sample Client".to_string(),
            skills_paths: vec!["~/sample/skills".to_string()],
            r#type: "AI Agent".to_string(),
        }],
        skills: vec![SkillRow {
            description: None,
            enabled_clients: vec!["Sample Client".to_string()],
            last_used: None,
            link_state: "per_skill".to_string(),
            name: "alpha".to_string(),
            path: "~/unified/alpha".to_string(),
        }],
    };
    let before = tree(temp.path());
    assert!(save_current_state(&paths, &scan, true).unwrap().is_none());
    assert_eq!(tree(temp.path()), before);

    assert!(save_current_state(&paths, &scan, false).unwrap().is_some());
    let saved = load_previous_state(&paths);
    assert_eq!(saved.tools_count, 1);
    assert_eq!(saved.skills_count, 1);
    let raw =
        sms_config::yaml_doc::parse_yaml_tolerant(&fs::read_to_string(paths.state_path()).unwrap())
            .unwrap();
    assert_eq!(raw["deleted_default_clients"][0], "Ghost Client");

    let changed = ScanResult {
        clients: scan.clients.clone(),
        skills: vec![SkillRow {
            link_state: "root".to_string(),
            ..scan.skills[0].clone()
        }],
    };
    let report = compute_changes(&paths, &changed);
    assert!(!report.first_run);
    assert!(report.has_changes);
    let text = format_change_report(&report);
    assert!(text.contains("变更报告（Skills 扫描维度）"));
    assert!(text.contains("状态变化"));
}

#[test]
fn changes_tracker_records_every_skills_path_for_a_client() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path(), AppMode::Source);
    fs::create_dir_all(paths.data_root()).unwrap();
    let mut scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: None,
            name: "Sample Client".to_string(),
            skills_paths: vec![
                "~/sample/skills".to_string(),
                "~/sample/extra-skills".to_string(),
            ],
            r#type: "AI Agent".to_string(),
        }],
        skills: Vec::new(),
    };
    save_current_state(&paths, &scan, false).unwrap();
    assert_eq!(load_previous_state(&paths).tools_count, 2);

    scan.clients[0].skills_paths.pop();
    let report = compute_changes(&paths, &scan);
    assert!(report.has_changes);
    assert_eq!(report.removed_count, 1);
}

fn write_skill_dir(root: &Path, relative: &str, name: &str, description: &str, version: &str) {
    let directory = root.join(relative);
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: {description}\nversion: {version}\n---\n# {name}\n"
        ),
    )
    .unwrap();
}

#[test]
fn agent_snapshot_exposes_install_evidence_and_skill_stats() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    write_skill_dir(&unified, "alpha", "Alpha", "Alpha description", "1.0.0");
    write_skill_dir(&unified, "beta", "Beta", "Beta description", "2.0.0");
    let codex_skills = temp.path().join("home/.codex/skills");
    fs::create_dir_all(codex_skills.parent().unwrap()).unwrap();
    sms_skills::links::make_symlink(&codex_skills, &unified).unwrap();
    let config_file = temp.path().join("home/.codex/config.toml");
    fs::write(&config_file, "model = \"synthetic\"\n").unwrap();

    let skills_path = codex_skills.to_string_lossy().into_owned();
    let config_path = config_file.to_string_lossy().into_owned();
    let unified_text = unified.to_string_lossy().into_owned();
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {"p1": {"name": "Main", "url": "https://mcp.example.com/mcp"}},
        "mcp_tools": [{
            "name": "Codex",
            "type": "AI Agent",
            "config_path": config_path,
            "mcp_attach": ["p1"],
            "skills_paths": [skills_path]
        }],
        "tools": [],
        "unified_skills_dir": unified_text
    });
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: Some(config_path.clone()),
            name: "Codex".to_string(),
            skills_paths: vec![skills_path.clone()],
            r#type: "AI Agent".to_string(),
        }],
        skills: vec![
            SkillRow {
                description: Some("Alpha description".to_string()),
                enabled_clients: vec!["Codex".to_string()],
                last_used: None,
                link_state: "root".to_string(),
                name: "alpha".to_string(),
                path: unified.join("alpha").to_string_lossy().into_owned(),
            },
            SkillRow {
                description: Some("Beta description".to_string()),
                enabled_clients: vec!["Codex".to_string()],
                last_used: None,
                link_state: "root".to_string(),
                name: "beta".to_string(),
                path: unified.join("beta").to_string_lossy().into_owned(),
            },
        ],
    };
    let detection = InstallDetection {
        installed: true,
        install_state: "installed".to_string(),
        app_paths: vec!["/Applications/Codex.app".to_string()],
        cli_paths: vec!["/usr/local/bin/codex".to_string()],
        config_paths: vec![config_path.clone()],
    };
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(BTreeMap::from([("codex".to_string(), detection)]))
        .with_unified_dir(unified.to_string_lossy())
        .build()
        .unwrap();
    let value = serde_json::to_value(&snapshot.agents[0]).unwrap();
    assert_eq!(
        value["app_paths"],
        serde_json::json!(["/Applications/Codex.app"])
    );
    assert_eq!(
        value["cli_paths"],
        serde_json::json!(["/usr/local/bin/codex"])
    );
    assert_eq!(value["config_paths"], serde_json::json!([config_path]));
    assert_eq!(value["skills_dir_found"], serde_json::json!(true));
    assert_eq!(value["skills_total"], serde_json::json!(2));
    assert_eq!(value["skills_enabled_count"], serde_json::json!(2));
    assert_eq!(value["skills_compliant"], serde_json::json!(true));
    assert_eq!(value["skill_link_form"], serde_json::json!("root"));
    assert_eq!(value["is_agent"], serde_json::json!(true));
    assert_eq!(value["mcp_attach"], serde_json::json!(["p1"]));
    assert_eq!(value["has_explicit_attach"], serde_json::json!(true));
    assert_eq!(value["expanded_paths"], serde_json::json!([skills_path]));
}

#[test]
fn skills_snapshot_exposes_metadata_and_nesting() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    write_skill_dir(&unified, "alpha", "Alpha", "Alpha description", "1.2.3");
    write_skill_dir(
        &unified,
        "alpha/nested",
        "Nested",
        "Nested description",
        "0.1.0",
    );
    write_skill_dir(&unified, "beta", "Beta", "Beta description", "2.0.0");

    let config = serde_json::json!({
        "mcp_tools": [{
            "name": "Codex",
            "config_path": "~/codex/config.toml",
            "skills_paths": [unified.join("codex-skills").to_string_lossy()]
        }],
        "tools": [],
        "unified_skills_dir": unified.to_string_lossy()
    });
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: Some("~/codex/config.toml".to_string()),
            name: "Codex".to_string(),
            skills_paths: vec![unified.join("codex-skills").to_string_lossy().into_owned()],
            r#type: "AI Agent".to_string(),
        }],
        skills: vec![
            SkillRow {
                description: Some("Alpha description".to_string()),
                enabled_clients: vec!["Codex".to_string()],
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "alpha".to_string(),
                path: unified.join("alpha").to_string_lossy().into_owned(),
            },
            SkillRow {
                description: Some("Nested description".to_string()),
                enabled_clients: Vec::new(),
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "nested".to_string(),
                path: unified.join("alpha/nested").to_string_lossy().into_owned(),
            },
            SkillRow {
                description: Some("Beta description".to_string()),
                enabled_clients: Vec::new(),
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "beta".to_string(),
                path: unified.join("beta").to_string_lossy().into_owned(),
            },
        ],
    };
    let snapshot = ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(BTreeMap::from([(
            "codex".to_string(),
            installed_detection(),
        )]))
        .with_unified_dir(unified.to_string_lossy())
        .build()
        .unwrap();
    let value = serde_json::to_value(&snapshot.skills).unwrap();
    assert_eq!(
        value["skill_meta"]["alpha"]["description"],
        "Alpha description"
    );
    assert_eq!(value["skill_meta"]["alpha"]["version"], "1.2.3");
    assert_eq!(
        value["skill_meta"]["beta"]["description"],
        "Beta description"
    );
    assert_eq!(
        value["skill_nesting"]["alpha"],
        serde_json::json!(["alpha/nested"])
    );
    assert_eq!(
        value["nested_meta"]["alpha/nested"]["description"],
        "Nested description"
    );
}
