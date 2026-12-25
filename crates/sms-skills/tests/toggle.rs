use std::fs;

use sms_skills::links::{classify_skill_state, make_symlink};
use sms_skills::toggle::{disable_skill, enable_skill, SkillClientTarget};
use tempfile::tempdir;

fn setup(root: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let unified = root.join("unified");
    for name in ["alpha", "beta"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(unified.join(name).join("SKILL.md"), "# skill\n").unwrap();
    }
    let client = root.join("client");
    fs::create_dir_all(&client).unwrap();
    (unified, client)
}

#[test]
fn enable_disable_are_idempotent_and_dry_run_is_read_only() {
    let temp = tempdir().unwrap();
    let (unified, client) = setup(temp.path());
    let tool = SkillClientTarget {
        name: "Client".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    let dry = enable_skill(&tool, "alpha", &unified, true);
    assert_eq!(dry.status, "dry-run");
    assert!(!client.join("alpha").exists());
    let enabled = enable_skill(&tool, "alpha", &unified, false);
    assert_eq!(enabled.status, "updated");
    assert_eq!(classify_skill_state(&client, &unified, "alpha"), "enabled");
    assert_eq!(
        enable_skill(&tool, "alpha", &unified, false).status,
        "unchanged"
    );
    let dry_disable = disable_skill(&tool, "alpha", &unified, true);
    assert_eq!(dry_disable.status, "dry-run");
    assert!(client.join("alpha").exists());
    let disabled = disable_skill(&tool, "alpha", &unified, false);
    assert_eq!(disabled.status, "updated");
    assert_eq!(
        disable_skill(&tool, "alpha", &unified, false).status,
        "unchanged"
    );
    assert!(!client.join("alpha").exists());
    assert!(!fs::read_dir(&client).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with(".alpha.symlink-")
            || entry
                .file_name()
                .to_string_lossy()
                .starts_with("alpha.bak-")
    }));
}

#[test]
fn root_mixed_unsupported_and_external_real_directory_are_safe() {
    let temp = tempdir().unwrap();
    let (unified, client) = setup(temp.path());
    let tool = SkillClientTarget {
        name: "Client".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    fs::create_dir_all(client.join("real-skill")).unwrap();
    assert_eq!(enable_skill(&tool, "alpha", &unified, false).status, "skip");
    assert_eq!(
        disable_skill(&tool, "alpha", &unified, false).status,
        "skip"
    );

    let root_client = temp.path().join("root-client");
    make_symlink(&root_client, &unified).unwrap();
    let root_tool = SkillClientTarget {
        name: "Root".to_string(),
        skills_paths: vec![root_client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    assert_eq!(
        enable_skill(&root_tool, "alpha", &unified, false).status,
        "skip"
    );
    assert_eq!(
        disable_skill(&root_tool, "alpha", &unified, false).status,
        "skip"
    );

    let mixed = temp.path().join("mixed");
    fs::create_dir_all(&mixed).unwrap();
    make_symlink(&mixed.join("alpha"), &unified.join("alpha")).unwrap();
    fs::create_dir_all(mixed.join("real")).unwrap();
    let mixed_tool = SkillClientTarget {
        name: "Mixed".to_string(),
        skills_paths: vec![mixed.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    assert_eq!(
        enable_skill(&mixed_tool, "beta", &unified, false).status,
        "skip"
    );
    assert_eq!(
        disable_skill(&mixed_tool, "alpha", &unified, false).status,
        "skip"
    );

    let unsupported = SkillClientTarget {
        name: "No".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: false,
    };
    assert_eq!(
        enable_skill(&unsupported, "alpha", &unified, false).status,
        "unsupported"
    );
    let missing = SkillClientTarget {
        name: "NoPaths".to_string(),
        skills_paths: Vec::new(),
        fix_supported: true,
    };
    assert_eq!(
        enable_skill(&missing, "alpha", &unified, false).status,
        "error"
    );
}

#[test]
fn disable_removes_only_symlink_and_never_real_directory() {
    let temp = tempdir().unwrap();
    let (unified, client) = setup(temp.path());
    make_symlink(&client.join("alpha"), &unified.join("alpha")).unwrap();
    let tool = SkillClientTarget {
        name: "Client".to_string(),
        skills_paths: vec![client.to_string_lossy().into_owned()],
        fix_supported: true,
    };
    assert_eq!(
        disable_skill(&tool, "alpha", &unified, false).status,
        "updated"
    );
    assert!(unified.join("alpha").is_dir());

    fs::create_dir_all(client.join("beta").join("nested")).unwrap();
    let real_dir = client.join("beta");
    let result = disable_skill(&tool, "beta", &unified, false);
    assert!(matches!(
        result.status.as_str(),
        "skip" | "unchanged" | "error"
    ));
    assert!(real_dir.is_dir());
    assert!(real_dir.join("nested").is_dir());
}
