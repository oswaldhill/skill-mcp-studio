use std::fs;
use std::sync::Arc;

use chrono::Utc;
use sms_contracts::{
    BackupSource, BackupSourceDescriptor, BackupSourceEntry, ConfigBackupEntry, ICloudBackupEntry,
};
use sms_data::backup_catalog::{
    config_backup_source_entries, data_owned_sources, icloud_source_entries, BackupCatalog,
    ALL_SOURCE_IDS, DATA_OWNED_SOURCE_IDS,
};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};

fn temp_paths() -> (tempfile::TempDir, AppPaths) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let data = repo.join("data");
    let home = temp.path().join("home");
    let resources = repo.join("resources");
    for directory in [&repo, &data, &home, &resources] {
        fs::create_dir_all(directory).unwrap();
    }
    let paths = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo),
            resource_dir: Some(resources),
            local_app_data: None,
            skill_home_root: Some(home.clone()),
        },
        home,
    );
    (temp, paths)
}

fn external_source(descriptors: Vec<BackupSourceDescriptor>) -> Arc<dyn BackupSource> {
    struct FixtureSource(Vec<BackupSourceDescriptor>);
    impl BackupSource for FixtureSource {
        fn describe(&self) -> Vec<BackupSourceDescriptor> {
            self.0.clone()
        }
    }
    Arc::new(FixtureSource(descriptors))
}

fn descriptor(id: &str, scope: &str, restore_kind: &str) -> BackupSourceDescriptor {
    BackupSourceDescriptor {
        cloud_allowed: false,
        contains_secrets: false,
        cross_device_restore: false,
        id: id.to_string(),
        included_in_sync: false,
        key_location: "none".to_string(),
        label: id.to_string(),
        path: format!("synthetic/{id}"),
        restore_kind: restore_kind.to_string(),
        retention: "manual".to_string(),
        scope: scope.to_string(),
        sensitive: false,
    }
}

#[test]
fn catalog_owns_only_data_sources_and_preserves_recovery_matrix() {
    let (temp, paths) = temp_paths();
    let icloud_dir = temp.path().join("cloud");
    let catalog = BackupCatalog::new(&paths, Some(&icloud_dir));
    let sources = catalog.describe();
    assert_eq!(sources.len(), DATA_OWNED_SOURCE_IDS.len());
    for id in DATA_OWNED_SOURCE_IDS {
        assert!(sources.iter().any(|source| source.id == id), "missing {id}");
    }

    let config = sources
        .iter()
        .find(|source| source.id == "config_backup")
        .unwrap();
    assert_eq!(config.scope, "config_backups");
    assert_eq!(config.restore_kind, "config_backup");
    assert!(config.contains_secrets);
    assert!(!config.cloud_allowed);
    assert!(!config.included_in_sync);

    let export = sources
        .iter()
        .find(|source| source.id == "config_export")
        .unwrap();
    assert_eq!(export.scope, "config_export");
    assert_eq!(export.restore_kind, "config_bundle_import");
    assert!(!export.contains_secrets);
    assert!(export.cloud_allowed);
    assert!(export.cross_device_restore);

    let icloud = sources.iter().find(|source| source.id == "icloud").unwrap();
    assert_eq!(icloud.key_location, "local_os_keychain");
    assert!(icloud.contains_secrets);
    assert!(icloud.cloud_allowed);
    assert!(icloud.included_in_sync);
    assert!(!icloud.cross_device_restore);

    let webdav = sources.iter().find(|source| source.id == "webdav").unwrap();
    assert_eq!(webdav.restore_kind, "none");
    assert!(!webdav.contains_secrets);
    assert!(!webdav.cloud_allowed);

    let operations = sources
        .iter()
        .find(|source| source.id == "operations")
        .unwrap();
    assert_eq!(operations.restore_kind, "none");
    assert_eq!(operations.scope, "operations");

    // Credentials are exposed by dedicated status commands, never as backup sources.
    for source in sources {
        assert!(!matches!(
            source.id.as_str(),
            "github_token" | "auth_secret" | "ai_api_key" | "webdav_credential"
        ));
    }
}

#[test]
fn merge_sources_adds_skill_and_dsh_descriptors_without_duplicates() {
    let (temp, paths) = temp_paths();
    let icloud_dir = temp.path().join("cloud");
    let mut catalog = BackupCatalog::new(&paths, Some(&icloud_dir));
    let external = external_source(vec![
        descriptor("skill_backup", "skill_backups", "skill_backup"),
        descriptor(
            "skill_workspace_backup",
            "skill_workspace",
            "skill_workspace",
        ),
        descriptor(
            "skill_workspace_trash",
            "skill_workspace",
            "skill_workspace",
        ),
        descriptor("dsh_profile", "dsh_profile", "dsh_profile"),
        descriptor("icloud", "icloud", "icloud"), // must not replace own descriptor
    ]);
    catalog.merge_sources(std::slice::from_ref(&external));
    catalog.merge_sources(&[external]);
    let sources = catalog.describe();
    assert_eq!(sources.len(), ALL_SOURCE_IDS.len());
    for id in ALL_SOURCE_IDS {
        assert!(
            sources.iter().any(|source| source.id == id),
            "missing merged {id}"
        );
    }
    let icloud = sources.iter().find(|source| source.id == "icloud").unwrap();
    assert_eq!(icloud.key_location, "local_os_keychain");
    assert!(icloud.contains_secrets);
    let dsh = sources
        .iter()
        .find(|source| source.id == "dsh_profile")
        .unwrap();
    assert_eq!(dsh.restore_kind, "dsh_profile");
}

#[test]
fn config_and_icloud_entries_keep_stable_backup_ids() {
    let config_entries = vec![ConfigBackupEntry {
        backup_id: "config.yaml.bak-20260101-000000".to_string(),
        mtime: Some(Utc::now()),
        path: "synthetic/config.yaml.bak-20260101-000000".to_string(),
        size: 42,
        verified: true,
    }];
    let converted = config_backup_source_entries(&config_entries);
    assert_eq!(converted.len(), 1);
    assert_eq!(converted[0].backup_id, config_entries[0].backup_id);
    assert_eq!(converted[0].scope, "config_backups");
    assert_eq!(converted[0].restore_kind, "config_backup");
    assert_eq!(converted[0].bytes, 42);
    assert!(converted[0].contains_secrets);

    let icloud_entries = vec![ICloudBackupEntry {
        backup_id: "backup-20260101-000000.json".to_string(),
        created_at: Utc::now(),
        has_integrity: true,
        path: "synthetic/backup-20260101-000000.json".to_string(),
        schema_version: 2,
        size: 128,
    }];
    let converted = icloud_source_entries(&icloud_entries);
    assert_eq!(converted[0].backup_id, icloud_entries[0].backup_id);
    assert_eq!(converted[0].key_location, "local_os_keychain");
    assert!(!converted[0].cross_device_restore);
    assert!(converted[0].cloud_allowed);
}

#[test]
fn empty_backup_state_still_describes_all_data_sources() {
    let (temp, paths) = temp_paths();
    let sources = data_owned_sources(&paths, Some(&temp.path().join("cloud")));
    assert_eq!(sources.len(), DATA_OWNED_SOURCE_IDS.len());
    assert!(sources.iter().all(|source| !source.path.is_empty()));
    let _: Vec<BackupSourceEntry> = Vec::new();
}
