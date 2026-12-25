use std::collections::BTreeMap;
use std::fs;

use sms_contracts::cleanup::{ConfigView, ScanResult};
use sms_contracts::snapshot::{ClientCandidate, SkillRow};
use sms_skills::links::{
    build_skill_client_rows, build_skill_client_rows_with_states, classify_skill_state,
    link_form_for_paths, make_symlink, read_skill_states, skill_link_form_paths,
    verify_disable_effective,
};
use tempfile::tempdir;

fn setup_repo(root: &std::path::Path) -> std::path::PathBuf {
    let unified = root.join("unified");
    for name in ["alpha", "beta"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(unified.join(name).join("SKILL.md"), "---\nname: x\n---\n").unwrap();
    }
    unified
}

#[test]
fn link_forms_cover_root_per_skill_mixed_unknown_and_na() {
    let temp = tempdir().unwrap();
    let unified = setup_repo(temp.path());
    let root_link = temp.path().join("root-link");
    make_symlink(&root_link, &unified).unwrap();
    assert_eq!(
        skill_link_form_paths(&root_link),
        sms_contracts::SkillLinkForm::Root
    );

    let empty = temp.path().join("empty");
    assert_eq!(
        skill_link_form_paths(&empty),
        sms_contracts::SkillLinkForm::PerSkill
    );
    fs::create_dir_all(&empty).unwrap();
    make_symlink(&empty.join("alpha"), &unified.join("alpha")).unwrap();
    assert_eq!(
        skill_link_form_paths(&empty),
        sms_contracts::SkillLinkForm::PerSkill
    );

    fs::create_dir_all(empty.join("real")).unwrap();
    assert_eq!(
        skill_link_form_paths(&empty),
        sms_contracts::SkillLinkForm::Mixed
    );
    fs::write(temp.path().join("file"), "x").unwrap();
    assert_eq!(
        skill_link_form_paths(&temp.path().join("file")),
        sms_contracts::SkillLinkForm::Unknown
    );
    assert_eq!(
        link_form_for_paths(&[], Some(&unified)),
        sms_contracts::SkillLinkForm::NotApplicable
    );
    assert_eq!(
        link_form_for_paths(&[root_link, empty], Some(&unified)),
        sms_contracts::SkillLinkForm::Mixed
    );
}

#[test]
fn state_classification_is_exact_and_native_disable_overrides() {
    let temp = tempdir().unwrap();
    let unified = setup_repo(temp.path());
    let client = temp.path().join("client");
    fs::create_dir_all(&client).unwrap();
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "disabled");
    make_symlink(&client.join("alpha"), &unified.join("alpha")).unwrap();
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "enabled");
    make_symlink(&client.join("beta"), &unified.join("alpha")).unwrap();
    assert_eq!(classify_skill_state(&client, &unified, "beta"), "disabled");
    assert_eq!(
        classify_skill_state(&client, &unified, "nope"),
        "not_in_repo"
    );
    fs::create_dir_all(unified.join(".hidden")).unwrap();
    fs::create_dir_all(unified.join("_backup")).unwrap();
    assert_eq!(
        classify_skill_state(&client, &unified, ".hidden"),
        "not_in_repo"
    );
    assert_eq!(
        classify_skill_state(&client, &unified, "_backup"),
        "not_in_repo"
    );
    assert_eq!(
        classify_skill_state(&client, &unified, "../outside"),
        "not_in_repo"
    );
    assert_eq!(
        classify_skill_state(&client, &unified, "alpha/SKILL.md"),
        "not_in_repo"
    );
    let states = read_skill_states(
        &client,
        &unified,
        &["alpha".to_string()].into_iter().collect(),
    );
    assert_eq!(states["alpha"], "disabled");
    assert_eq!(states["beta"], "disabled");
    assert!(!verify_disable_effective(&client, &unified, "beta"));

    let root_client = temp.path().join("root-client");
    make_symlink(&root_client, &unified).unwrap();
    assert_eq!(
        classify_skill_state(&root_client, &unified, "alpha"),
        "enabled"
    );
}

#[test]
fn build_skill_client_rows_uses_scan_result_without_rescanning() {
    let temp = tempdir().unwrap();
    let unified = setup_repo(temp.path());
    let client = temp.path().join("client");
    fs::create_dir_all(&client).unwrap();
    make_symlink(&client.join("alpha"), &unified.join("alpha")).unwrap();
    let config = ConfigView {
        active_profile: "p".to_string(),
        clients: vec![ClientCandidate {
            config_path: None,
            name: "Client".to_string(),
            skills_paths: vec![client.to_string_lossy().into_owned()],
            r#type: "AI Agent".to_string(),
        }],
        unified_skills_dir: Some(unified.to_string_lossy().into_owned()),
    };
    let scan = ScanResult {
        clients: Vec::new(),
        skills: vec![
            SkillRow {
                description: None,
                enabled_clients: vec!["Client".to_string()],
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "alpha".to_string(),
                path: unified.join("alpha").to_string_lossy().into_owned(),
            },
            SkillRow {
                description: None,
                enabled_clients: Vec::new(),
                last_used: None,
                link_state: "per_skill".to_string(),
                name: "beta".to_string(),
                path: unified.join("beta").to_string_lossy().into_owned(),
            },
        ],
    };
    let rows = build_skill_client_rows(&config, &scan, Some(&unified));
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].skill_link_form,
        sms_contracts::SkillLinkForm::PerSkill
    );
    assert_eq!(rows[0].states["alpha"], "enabled");
    assert_eq!(rows[0].states["beta"], "disabled");
    assert!(rows[0].fix_supported);
    let _: BTreeMap<String, String> = rows[0].states.clone();

    let detected_none = build_skill_client_rows_with_states(
        &config,
        &scan,
        Some(&unified),
        &BTreeMap::from([("client".to_string(), "none".to_string())]),
    );
    assert_eq!(detected_none[0].install_state, "none");
}
