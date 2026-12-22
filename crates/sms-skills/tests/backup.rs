use std::fs;
use std::thread;
use std::time::Duration;

use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_skills::backup::{
    backup_workspace_skill, export_workspace_skill, list_upgrade_backups, prune_upgrade_backups,
    rename_workspace_skill_meta, restore_upgrade_backup, soft_delete_workspace_skill, tree_hash,
    upgrade_backup_skill, upgrade_backup_stats, DEFAULT_BACKUP_KEEP,
};
use tempfile::tempdir;

fn installed_paths(root: &std::path::Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Installed,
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

fn make_skill(root: &std::path::Path, name: &str, content: &str) {
    fs::create_dir_all(root.join(name)).unwrap();
    fs::write(root.join(name).join("SKILL.md"), content).unwrap();
}

#[test]
fn workspace_backup_export_soft_delete_and_rename() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    make_skill(
        &unified,
        "sample",
        "---\nname: old\ndescription: old\n---\n\nbody\n",
    );
    let backup = backup_workspace_skill(&unified, "sample", false);
    assert_eq!(backup.status, "ok");
    assert!(std::path::Path::new(&backup.backup).is_dir());
    let dry = backup_workspace_skill(&unified, "sample", true);
    assert_eq!(dry.status, "dry-run");

    let export = export_workspace_skill(&unified, "sample", false);
    assert_eq!(export.status, "ok");
    assert!(std::path::Path::new(&export.path).is_file());

    let rename =
        rename_workspace_skill_meta(&unified, "sample", Some("new"), Some("new desc"), false);
    assert_eq!(rename.status, "ok");
    let text = fs::read_to_string(unified.join("sample/SKILL.md")).unwrap();
    assert!(text.contains("name: new"));
    assert!(text.ends_with("\n\nbody\n"));

    let deleted = soft_delete_workspace_skill(&unified, "sample", false);
    assert_eq!(deleted.status, "ok");
    assert!(!unified.join("sample").exists());
    assert!(std::path::Path::new(&deleted.path).is_dir());
    assert!(std::path::Path::new(&deleted.backup).is_dir());
}

#[test]
fn tree_hash_ignores_mtime_and_upgrade_backup_deduplicates_and_prunes() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let unified = temp.path().join("unified");
    make_skill(&unified, "s", "# v1\n");
    let hash1 = tree_hash(&unified.join("s")).unwrap();
    thread::sleep(Duration::from_millis(10));
    fs::write(unified.join("s/SKILL.md"), "# v1\n").unwrap();
    let hash2 = tree_hash(&unified.join("s")).unwrap();
    assert_eq!(hash1, hash2);

    let first = upgrade_backup_skill(&paths, &unified, "s", DEFAULT_BACKUP_KEEP);
    assert_eq!(first.status, "ok");
    let second = upgrade_backup_skill(&paths, &unified, "s", DEFAULT_BACKUP_KEEP);
    assert_eq!(second.status, "skipped");

    for version in 2..=4 {
        fs::write(unified.join("s/SKILL.md"), format!("# v{version}\n")).unwrap();
        let result = upgrade_backup_skill(&paths, &unified, "s", 2);
        assert_eq!(result.status, "ok");
    }
    assert_eq!(list_upgrade_backups(&paths, "s").len(), 2);
    let stats = upgrade_backup_stats(&paths, 2);
    assert_eq!(stats.skills, 1);
    assert_eq!(stats.snapshots, 2);
    let dry = prune_upgrade_backups(&paths, 1, true);
    assert_eq!(dry.removed, 1);
    assert_eq!(list_upgrade_backups(&paths, "s").len(), 2);
    let pruned = prune_upgrade_backups(&paths, 1, false);
    assert_eq!(pruned.status, "ok");
    assert_eq!(list_upgrade_backups(&paths, "s").len(), 1);
}

#[test]
fn upgrade_keep_default_and_override() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let unified = temp.path().join("unified");
    make_skill(&unified, "s", "# v1\n");
    assert_eq!(DEFAULT_BACKUP_KEEP, 1);

    let first = upgrade_backup_skill(&paths, &unified, "s", DEFAULT_BACKUP_KEEP);
    assert_eq!(first.status, "ok");
    fs::write(unified.join("s/SKILL.md"), "# v2\n").unwrap();
    let second = upgrade_backup_skill(&paths, &unified, "s", DEFAULT_BACKUP_KEEP);
    assert_eq!(second.status, "ok");
    assert_eq!(
        list_upgrade_backups(&paths, "s").len(),
        DEFAULT_BACKUP_KEEP,
        "default keep=1 must prune the older upgrade backup"
    );

    fs::write(unified.join("s/SKILL.md"), "# v3\n").unwrap();
    let third = upgrade_backup_skill(&paths, &unified, "s", 2);
    assert_eq!(third.status, "ok");
    assert_eq!(
        list_upgrade_backups(&paths, "s").len(),
        2,
        "explicit keep=2 must override the default retention"
    );
}

#[test]
fn restore_upgrade_backup_saves_current_version_and_rejects_outside_path() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let unified = temp.path().join("unified");
    make_skill(&unified, "s", "# v1\n");
    let first = upgrade_backup_skill(&paths, &unified, "s", DEFAULT_BACKUP_KEEP);
    fs::write(unified.join("s/SKILL.md"), "# v2\n").unwrap();
    let bad = restore_upgrade_backup(&paths, &unified, "s", &temp.path().join("outside"), false);
    assert!(!bad.ok);
    let restored = restore_upgrade_backup(
        &paths,
        &unified,
        "s",
        std::path::Path::new(&first.path),
        false,
    );
    assert!(restored.ok);
    assert_eq!(
        fs::read_to_string(unified.join("s/SKILL.md")).unwrap(),
        "# v1\n"
    );
    assert!(restored.previous_saved_at.is_some());
}
