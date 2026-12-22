use std::fs;

use sms_skills::links::{classify_skill_state, skill_link_form_paths};
use sms_skills::migrate::{migrate_client_links, STAGING_MARKER};
use sms_skills::toggle::SkillClientTarget;
use tempfile::tempdir;

#[cfg(unix)]
use std::os::unix::fs::symlink;

#[cfg(unix)]
#[test]
fn migrates_root_symlink_to_per_skill_without_touching_repo() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    for name in ["alpha", "beta", "gamma"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(unified.join(name).join("SKILL.md"), "# skill\n").unwrap();
    }
    let client = temp.path().join("client");
    symlink(&unified, &client).unwrap();
    let tool = SkillClientTarget {
        name: "RootClient".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    let dry = migrate_client_links(&tool, &unified, true);
    assert_eq!(dry.status, "dry-run");
    assert_eq!(
        skill_link_form_paths(&client),
        sms_contracts::SkillLinkForm::Root
    );
    let migrated = migrate_client_links(&tool, &unified, false);
    assert_eq!(migrated.status, "migrated");
    assert_eq!(
        skill_link_form_paths(&client),
        sms_contracts::SkillLinkForm::PerSkill
    );
    assert!(!client.join(STAGING_MARKER).exists());
    for name in ["alpha", "beta", "gamma"] {
        assert_eq!(classify_skill_state(&client, &unified, name), "enabled");
        assert!(unified.join(name).join("SKILL.md").is_file());
    }
    assert_eq!(
        migrate_client_links(&tool, &unified, false).status,
        "unchanged"
    );
}

#[cfg(unix)]
#[test]
fn mixed_unsupported_and_empty_repo_are_refused() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    fs::create_dir_all(&unified).unwrap();
    let client = temp.path().join("client");
    symlink(&unified, &client).unwrap();
    let tool = SkillClientTarget {
        name: "RootClient".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    assert_eq!(migrate_client_links(&tool, &unified, false).status, "error");

    fs::create_dir_all(unified.join("alpha")).unwrap();
    let unsupported = SkillClientTarget {
        fix_supported: false,
        ..tool.clone()
    };
    assert_eq!(
        migrate_client_links(&unsupported, &unified, false).status,
        "unsupported"
    );
    fs::remove_file(&client).unwrap();
    fs::create_dir_all(&client).unwrap();
    fs::create_dir_all(client.join("real")).unwrap();
    assert_eq!(migrate_client_links(&tool, &unified, false).status, "skip");
}
