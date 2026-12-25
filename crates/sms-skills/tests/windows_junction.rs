#![cfg(windows)]

use std::fs;

use sms_contracts::SkillLinkForm;
use sms_foundation::paths::is_link_like;
use sms_skills::links::{
    classify_skill_state, is_symlink, make_symlink, read_link_target, remove_link,
    skill_link_form_paths,
};
use sms_skills::migrate::migrate_client_links;
use sms_skills::toggle::{disable_skill, enable_skill, SkillClientTarget};
use tempfile::tempdir;

fn setup() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified skills & 100%");
    for name in ["alpha", "beta"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(unified.join(name).join("SKILL.md"), "# skill\n").unwrap();
    }
    let client = temp.path().join("client skills & 100%");
    (temp, unified, client)
}

#[test]
fn windows_junction_has_no_admin_requirement_and_keeps_skill_semantics() {
    let (temp, unified, client) = setup();
    make_symlink(&client, &unified).unwrap();

    assert!(is_symlink(&client));
    assert!(is_link_like(&fs::symlink_metadata(&client).unwrap()));
    assert_eq!(skill_link_form_paths(&client), SkillLinkForm::Root);
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "enabled");
    assert_eq!(
        fs::canonicalize(read_link_target(&client).unwrap()).unwrap(),
        fs::canonicalize(&unified).unwrap()
    );

    let tool = SkillClientTarget {
        name: "RootClient".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    assert_eq!(
        migrate_client_links(&tool, &unified, false).status,
        "migrated"
    );
    assert_eq!(skill_link_form_paths(&client), SkillLinkForm::PerSkill);
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "enabled");
    assert_eq!(classify_skill_state(&client, &unified, "beta"), "enabled");
    assert!(!fs::read_dir(temp.path()).unwrap().flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.starts_with(".skill-migrate-") || name.starts_with("client.bak-")
    }));

    assert_eq!(
        disable_skill(&tool, "alpha", &unified, false).status,
        "updated"
    );
    assert!(!is_symlink(&client.join("alpha")));
    assert!(unified.join("alpha").join("SKILL.md").is_file());
    assert!(!fs::read_dir(&client).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("alpha.bak-")
    }));
    assert_eq!(
        enable_skill(&tool, "alpha", &unified, false).status,
        "updated"
    );
    assert!(is_symlink(&client.join("alpha")));
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "enabled");

    remove_link(&client.join("alpha")).unwrap();
    assert!(!client.join("alpha").exists());
}
