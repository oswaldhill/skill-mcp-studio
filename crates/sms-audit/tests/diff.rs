use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sms_audit::diff::{
    compare_snapshot, compare_snapshot_with_ignored, generate_snapshot_and_compare,
    get_snapshot_comparison, save_last_snapshot,
};
use sms_audit::ignored::{change_fingerprint, fingerprint_key, IgnoredEntry};
use sms_audit::snapshot::ManagementSnapshotBuilder;
use sms_config::bootstrap::InstallDetection;
use sms_contracts::cleanup::{ScanResult, SkillLinkForm};
use sms_contracts::commands::{GenerateSnapshotRequest, GetSnapshotRequest};
use sms_contracts::snapshot::{
    ClientCandidate, ManagementSnapshot, SkillRow, SnapshotChange, SnapshotComparisonStatus,
};
use sms_contracts::ErrorCode;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use tempfile::tempdir;

fn app_paths(root: &Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(root.join("repo")),
            resource_dir: Some(root.join("resources")),
            local_app_data: None,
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

fn base_snapshot() -> ManagementSnapshot {
    let config = serde_json::json!({
        "active_profile": "p1",
        "profiles": {
            "p1": {"name": "Main", "url": "https://mcp.example.com/mcp"},
            "p2": {"name": "Secondary", "url": "https://mcp.example.com/alt"}
        },
        "mcp_tools": [{
            "name": "Sample Client",
            "config_path": "~/sample/mcp.json",
            "mcp_attach": ["p1", "p2"],
            "type": "AI Agent"
        }],
        "tools": [],
        "unified_skills_dir": "~/unified"
    });
    let scan = ScanResult {
        clients: vec![ClientCandidate {
            config_path: Some("~/sample/mcp.json".to_string()),
            name: "Sample Client".to_string(),
            skills_paths: vec!["~/sample/skills".to_string()],
            r#type: "AI Agent".to_string(),
        }],
        skills: vec![
            SkillRow {
                description: None,
                enabled_clients: vec!["Sample Client".to_string()],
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
    let detections = BTreeMap::from([(
        "sampleclient".to_string(),
        InstallDetection {
            installed: true,
            install_state: "installed".to_string(),
            app_paths: vec!["/synthetic/Sample.app".to_string()],
            cli_paths: Vec::new(),
            config_paths: Vec::new(),
        },
    )]);
    ManagementSnapshotBuilder::from_scan(config, scan)
        .with_install_detections(detections)
        .with_observed_attach(BTreeMap::from([(
            "sampleclient".to_string(),
            vec!["p1".to_string(), "p2".to_string()],
        )]))
        .with_generated_at(fixed_time())
        .build()
        .unwrap()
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

fn get_request() -> GetSnapshotRequest {
    GetSnapshotRequest {
        only: Vec::new(),
        profile: None,
    }
}

#[test]
fn three_dimensions_and_is_first() {
    let base = base_snapshot();
    let first = compare_snapshot(None, &base);
    assert_eq!(first.status, SnapshotComparisonStatus::Fresh);
    assert!(first.is_first);
    assert!(!first.has_changes);
    assert_eq!(first.summary.agents, 0);
    assert_eq!(first.summary.mcp, 0);
    assert_eq!(first.summary.skills, 0);
    assert!(first.dimensions.agents.is_empty());
    assert!(first.dimensions.mcp.is_empty());
    assert!(first.dimensions.skills.is_empty());

    let mut current = base.clone();
    current.agents[0].installed = false;
    current.agents[0].install_state = "config_only".to_string();
    current.mcp.clients[0].observed_attach = vec!["p1".to_string()];
    current.skills.skills.push("gamma".to_string());
    current.skills.skill_count += 1;
    current.skills.clients_states[0]
        .states
        .insert("gamma".to_string(), "enabled".to_string());

    let comparison = compare_snapshot(Some(&base), &current);
    assert_eq!(comparison.status, SnapshotComparisonStatus::Changed);
    assert!(!comparison.is_first);
    assert!(comparison.has_changes);
    assert!(!comparison.dimensions.agents.is_empty());
    assert!(!comparison.dimensions.mcp.is_empty());
    assert!(!comparison.dimensions.skills.is_empty());
    assert_eq!(
        comparison.summary.agents,
        comparison.dimensions.agents.len()
    );
    assert_eq!(comparison.summary.mcp, comparison.dimensions.mcp.len());
    assert_eq!(
        comparison.summary.skills,
        comparison.dimensions.skills.len()
    );

    let dims = serde_json::to_value(&comparison.dimensions).unwrap();
    let keys: std::collections::BTreeSet<&str> = dims
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["agents", "mcp", "skills"].into_iter().collect());
    assert_eq!(dims.as_object().unwrap().len(), 3);
}

#[test]
fn unchanged_snapshot_only_changes_generated_timestamp() {
    let base = base_snapshot();
    let mut current = base.clone();
    current.generated_at = fixed_time() + chrono::Duration::hours(1);
    let comparison = compare_snapshot(Some(&base), &current);
    assert_eq!(comparison.status, SnapshotComparisonStatus::Unchanged);
    assert!(!comparison.is_first);
    assert!(!comparison.has_changes);
    assert_eq!(comparison.summary.agents, 0);
    assert_eq!(comparison.summary.mcp, 0);
    assert_eq!(comparison.summary.skills, 0);
}

#[test]
fn ignored_items_are_filtered_and_summary_is_recomputed() {
    let base = base_snapshot();
    let mut current = base.clone();
    current.mcp.clients[0].observed_attach = vec!["p1".to_string()];
    let ignored = vec![IgnoredEntry {
        dim: "mcp".to_string(),
        name: "Sample Client".to_string(),
        change_type: "mcp_removed".to_string(),
        ignored_at: fixed_time(),
    }];
    let raw = compare_snapshot(Some(&base), &current);
    assert!(raw.has_changes);
    let filtered = compare_snapshot_with_ignored(Some(&base), &current, &ignored);
    assert_eq!(filtered.status, SnapshotComparisonStatus::Unchanged);
    assert!(!filtered.has_changes);
    assert_eq!(filtered.summary.mcp, 0);

    let mut both = current.clone();
    both.skills.skills.push("gamma".to_string());
    let filtered = compare_snapshot_with_ignored(Some(&base), &both, &ignored);
    assert_eq!(filtered.status, SnapshotComparisonStatus::Changed);
    assert!(filtered.summary.mcp == 0);
    assert_eq!(filtered.summary.skills, 1);

    let left = SnapshotChange {
        detail: "old detail".to_string(),
        keys: vec!["a".to_string()],
        name: "Sample Client".to_string(),
        new: None,
        old: None,
        r#type: "mcp_removed".to_string(),
    };
    let right = SnapshotChange {
        detail: "new detail".to_string(),
        keys: vec!["b".to_string()],
        ..left.clone()
    };
    assert_eq!(
        change_fingerprint("mcp", &left),
        change_fingerprint("mcp", &right)
    );
    assert_eq!(
        change_fingerprint("mcp", &left),
        fingerprint_key("mcp", "Sample Client", "mcp_removed")
    );
    assert_ne!(
        change_fingerprint("mcp", &left),
        change_fingerprint("skills", &left)
    );
}

#[test]
fn corrupt_snapshot_not_treated_as_first() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    fs::create_dir_all(paths.last_snapshot_path().parent().unwrap()).unwrap();
    let corrupt = b"not: [valid-yaml";
    fs::write(paths.last_snapshot_path(), corrupt).unwrap();
    let before_modified = fs::metadata(paths.last_snapshot_path())
        .unwrap()
        .modified()
        .unwrap();
    let before_tree = tree(temp.path());
    std::thread::sleep(Duration::from_millis(20));
    let current = base_snapshot();

    let comparison = get_snapshot_comparison(&paths, &get_request(), &current).unwrap();
    assert_eq!(comparison.status, SnapshotComparisonStatus::Corrupt);
    assert!(!comparison.is_first);
    assert!(!comparison.has_changes);
    assert!(comparison
        .corrupt_reason
        .as_deref()
        .is_some_and(|reason| !reason.is_empty()));
    assert_eq!(fs::read(paths.last_snapshot_path()).unwrap(), corrupt);
    assert_eq!(
        fs::metadata(paths.last_snapshot_path())
            .unwrap()
            .modified()
            .unwrap(),
        before_modified
    );
    assert_eq!(tree(temp.path()), before_tree);

    for dry_run in [true, false] {
        let error = generate_snapshot_and_compare(
            &paths,
            &GenerateSnapshotRequest {
                dry_run,
                profile: None,
            },
            &current,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::SnapshotCorrupt);
        assert_eq!(fs::read(paths.last_snapshot_path()).unwrap(), corrupt);
        assert_eq!(tree(temp.path()), before_tree);
    }
    let save_error = save_last_snapshot(&paths, &current).unwrap_err();
    assert_eq!(save_error.code, ErrorCode::SnapshotCorrupt);
    assert_eq!(fs::read(paths.last_snapshot_path()).unwrap(), corrupt);
    assert_eq!(tree(temp.path()), before_tree);
}

#[test]
fn corrupt_snapshot_shapes_are_not_treated_as_empty() {
    for raw in ["", "- just\n- a\n- list\n", "{\"agents\": []}\n", "null\n"] {
        let temp = tempdir().unwrap();
        let paths = app_paths(temp.path());
        fs::create_dir_all(paths.last_snapshot_path().parent().unwrap()).unwrap();
        fs::write(paths.last_snapshot_path(), raw).unwrap();
        let comparison = get_snapshot_comparison(&paths, &get_request(), &base_snapshot()).unwrap();
        assert_eq!(
            comparison.status,
            SnapshotComparisonStatus::Corrupt,
            "raw={raw:?}"
        );
        assert!(!comparison.is_first);
        assert!(comparison.corrupt_reason.is_some());
    }
}

#[test]
fn read_comparison_and_dry_run_generation_never_write() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    let baseline = base_snapshot();
    let request = get_request();

    let first = get_snapshot_comparison(&paths, &request, &baseline).unwrap();
    assert_eq!(first.status, SnapshotComparisonStatus::Fresh);
    assert!(first.is_first);
    assert!(!first.has_changes);
    assert!(!paths.last_snapshot_path().exists());

    let dry = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: true,
            profile: None,
        },
        &baseline,
    )
    .unwrap();
    assert_eq!(dry.status, SnapshotComparisonStatus::Fresh);
    assert!(dry.is_first);
    assert!(!paths.last_snapshot_path().exists());
    assert!(!paths.data_root().exists());

    let written = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        },
        &baseline,
    )
    .unwrap();
    assert_eq!(written.status, SnapshotComparisonStatus::Fresh);
    assert!(paths.last_snapshot_path().is_file());

    let before_bytes = fs::read(paths.last_snapshot_path()).unwrap();
    let before_modified = fs::metadata(paths.last_snapshot_path())
        .unwrap()
        .modified()
        .unwrap();
    let before_tree = tree(temp.path());
    std::thread::sleep(Duration::from_millis(20));

    let unchanged = get_snapshot_comparison(&paths, &request, &baseline).unwrap();
    assert_eq!(unchanged.status, SnapshotComparisonStatus::Unchanged);
    assert!(!unchanged.has_changes);
    let unchanged_dry = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: true,
            profile: None,
        },
        &baseline,
    )
    .unwrap();
    assert_eq!(unchanged_dry.status, SnapshotComparisonStatus::Unchanged);

    let mut changed = baseline.clone();
    changed.skills.skills.push("gamma".to_string());
    let read_changed = get_snapshot_comparison(&paths, &request, &changed).unwrap();
    assert_eq!(read_changed.status, SnapshotComparisonStatus::Changed);
    let dry_changed = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: true,
            profile: None,
        },
        &changed,
    )
    .unwrap();
    assert_eq!(dry_changed.status, SnapshotComparisonStatus::Changed);

    assert_eq!(fs::read(paths.last_snapshot_path()).unwrap(), before_bytes);
    assert_eq!(
        fs::metadata(paths.last_snapshot_path())
            .unwrap()
            .modified()
            .unwrap(),
        before_modified
    );
    assert_eq!(tree(temp.path()), before_tree);
}

#[test]
fn explicit_generation_transitions_fresh_unchanged_and_changed() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    let base = base_snapshot();

    let fresh = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        },
        &base,
    )
    .unwrap();
    assert_eq!(fresh.status, SnapshotComparisonStatus::Fresh);
    assert!(fresh.is_first);

    let unchanged = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        },
        &base,
    )
    .unwrap();
    assert_eq!(unchanged.status, SnapshotComparisonStatus::Unchanged);
    assert!(!unchanged.is_first);

    let mut changed = base.clone();
    changed.agents[0].installed = false;
    changed.agents[0].install_state = "config_only".to_string();
    let result = generate_snapshot_and_compare(
        &paths,
        &GenerateSnapshotRequest {
            dry_run: false,
            profile: None,
        },
        &changed,
    )
    .unwrap();
    assert_eq!(result.status, SnapshotComparisonStatus::Changed);
    assert!(result.has_changes);
    let now = get_snapshot_comparison(&paths, &get_request(), &changed).unwrap();
    assert_eq!(now.status, SnapshotComparisonStatus::Unchanged);

    let backup_exists = fs::read_dir(paths.last_snapshot_path().parent().unwrap())
        .unwrap()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("last_snapshot.yaml.bak-")
        });
    assert!(backup_exists);
}

#[test]
fn fresh_skill_link_form_can_transition_without_extra_dimensions() {
    let base = base_snapshot();
    let mut changed = base.clone();
    changed.skills.clients_states[0].skill_link_form = SkillLinkForm::Root;
    let comparison = compare_snapshot(Some(&base), &changed);
    assert_eq!(comparison.summary.skills, 1);
    assert_eq!(
        comparison.dimensions.skills[0].r#type,
        "skill_link_form_changed"
    );
    assert_eq!(comparison.summary.agents, 0);
    assert_eq!(comparison.summary.mcp, 0);
}

#[test]
fn legacy_baseline_without_skill_link_form_does_not_report_field_migration_as_change() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    fs::create_dir_all(paths.last_snapshot_path().parent().unwrap()).unwrap();
    let baseline = serde_json::json!({
        "schema_version": 1,
        "agents": [{
            "name": "Sample Client",
            "installed": true,
            "install_state": "installed"
        }],
        "mcp": {
            "clients": [{
                "name": "Sample Client",
                "observed_attach": ["p1", "p2"]
            }]
        },
        "skills": {
            "skills": ["alpha", "beta"],
            "clients_states": [{
                "name": "Sample Client",
                "states": {"alpha": "enabled", "beta": "disabled"}
            }]
        }
    });
    let rendered = sms_config::yaml_doc::emit_yaml_deterministic(&baseline).unwrap();
    fs::write(paths.last_snapshot_path(), rendered).unwrap();

    let comparison = get_snapshot_comparison(&paths, &get_request(), &base_snapshot()).unwrap();
    assert_eq!(comparison.status, SnapshotComparisonStatus::Unchanged);
    assert!(!comparison.has_changes);
    assert!(comparison.dimensions.skills.is_empty());
}

#[test]
fn legacy_baseline_null_observed_attach_falls_back_to_inventory_keys() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    fs::create_dir_all(paths.last_snapshot_path().parent().unwrap()).unwrap();
    let baseline = serde_json::json!({
        "agents": [{
            "name": "Sample Client",
            "installed": true,
            "install_state": "installed"
        }],
        "mcp": {
            "clients": [{
                "name": "Sample Client",
                "observed_attach": null,
                "inventory_keys": ["p1", "p2"]
            }]
        },
        "skills": {
            "skills": ["alpha", "beta"],
            "clients_states": [{
                "name": "Sample Client",
                "states": {"alpha": "enabled", "beta": "disabled"}
            }]
        }
    });
    let rendered = sms_config::yaml_doc::emit_yaml_deterministic(&baseline).unwrap();
    fs::write(paths.last_snapshot_path(), rendered).unwrap();

    let comparison = get_snapshot_comparison(&paths, &get_request(), &base_snapshot()).unwrap();
    assert_eq!(comparison.status, SnapshotComparisonStatus::Unchanged);
    assert!(!comparison.has_changes);
}

#[test]
fn ignored_changes_round_trip_and_dry_run_is_read_only() {
    let temp = tempdir().unwrap();
    let paths = app_paths(temp.path());
    fs::create_dir_all(paths.data_root()).unwrap();
    let before = tree(temp.path());

    let dry = sms_audit::ignored::add_ignored(&paths, "mcp", "Sample Client", "mcp_removed", true)
        .unwrap();
    assert!(dry.changed);
    assert!(dry.receipt.is_none());
    assert!(!paths.ignored_changes_path().exists());
    assert_eq!(tree(temp.path()), before);

    let added =
        sms_audit::ignored::add_ignored(&paths, "mcp", "Sample Client", "mcp_removed", false)
            .unwrap();
    assert!(added.changed);
    assert!(added.receipt.is_some());
    assert_eq!(sms_audit::ignored::load_ignored(&paths).len(), 1);
    let again =
        sms_audit::ignored::add_ignored(&paths, "mcp", "Sample Client", "mcp_removed", false)
            .unwrap();
    assert!(!again.changed);
    assert!(again.receipt.is_none());

    let raw_diff = sms_contracts::snapshot::SnapshotDiff {
        agents: Vec::new(),
        mcp: Vec::new(),
        skills: Vec::new(),
    };
    let pruned = sms_audit::ignored::prune_ignored(&paths, &raw_diff, false).unwrap();
    assert!(pruned.changed);
    assert!(pruned.entries.is_empty());
    assert!(sms_audit::ignored::load_ignored(&paths).is_empty());
}
