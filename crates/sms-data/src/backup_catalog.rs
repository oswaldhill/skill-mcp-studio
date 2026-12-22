//! Catalog of backup sources owned by `sms-data`.
//!
//! Skill upgrade backups, skill workspace backups/trash and DSH profiles are
//! owned by their domain crates. They implement [`BackupSource`] and are
//! merged into this catalog by `sms-engine`; this crate never depends on those
//! domain crates.

use std::path::Path;
use std::sync::Arc;

use sms_contracts::{
    BackupSource, BackupSourceDescriptor, BackupSourceEntry, ConfigBackupEntry, ICloudBackupEntry,
};
use sms_foundation::paths::AppPaths;

pub const DATA_OWNED_SOURCE_IDS: [&str; 5] = [
    "config_backup",
    "config_export",
    "icloud",
    "webdav",
    "operations",
];

/// Source categories expected in the final `DataRecoveryOverview.sources`
/// after `sms-engine` merges the skill and DSH `BackupSource` implementations.
pub const ALL_SOURCE_IDS: [&str; 9] = [
    "config_backup",
    "config_export",
    "icloud",
    "webdav",
    "operations",
    "skill_backup",
    "skill_workspace_backup",
    "skill_workspace_trash",
    "dsh_profile",
];

#[derive(Debug, Clone, Default)]
pub struct BackupCatalog {
    sources: Vec<BackupSourceDescriptor>,
}

impl BackupCatalog {
    /// Build the catalog containing only sources owned by `sms-data`.
    pub fn new(paths: &AppPaths, icloud_backup_dir: Option<&Path>) -> Self {
        Self {
            sources: data_owned_sources(paths, icloud_backup_dir),
        }
    }

    pub fn from_sources(sources: Vec<BackupSourceDescriptor>) -> Self {
        Self { sources }
    }

    /// Merge descriptors supplied by skill/DSH domain implementations.
    ///
    /// Duplicate source-category IDs are ignored so an external implementation
    /// cannot replace a `sms-data` descriptor with a different safety profile.
    pub fn merge_sources(&mut self, sources: &[Arc<dyn BackupSource>]) {
        for source in sources {
            for descriptor in source.describe() {
                if !self
                    .sources
                    .iter()
                    .any(|existing| existing.id == descriptor.id)
                {
                    self.sources.push(descriptor);
                }
            }
        }
    }

    pub fn sources(&self) -> &[BackupSourceDescriptor] {
        &self.sources
    }

    pub fn into_sources(self) -> Vec<BackupSourceDescriptor> {
        self.sources
    }
}

impl BackupSource for BackupCatalog {
    fn describe(&self) -> Vec<BackupSourceDescriptor> {
        self.sources.clone()
    }
}

/// Descriptors for the five backup/recovery sources owned by `sms-data`.
pub fn data_owned_sources(
    paths: &AppPaths,
    icloud_backup_dir: Option<&Path>,
) -> Vec<BackupSourceDescriptor> {
    let icloud_path = icloud_backup_dir
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "iCloud Drive (macOS only)".to_string());

    vec![
        BackupSourceDescriptor {
            cloud_allowed: false,
            contains_secrets: true,
            cross_device_restore: false,
            id: "config_backup".to_string(),
            included_in_sync: false,
            key_location: "none".to_string(),
            label: "Client configuration backups".to_string(),
            path: "per-client config paths (*.bak-*)".to_string(),
            restore_kind: "config_backup".to_string(),
            retention: "manual".to_string(),
            scope: "config_backups".to_string(),
            sensitive: true,
        },
        BackupSourceDescriptor {
            cloud_allowed: true,
            contains_secrets: false,
            cross_device_restore: true,
            id: "config_export".to_string(),
            included_in_sync: false,
            key_location: "none".to_string(),
            label: "Redacted configuration export".to_string(),
            path: "user-selected path or macOS iCloud alias".to_string(),
            restore_kind: "config_bundle_import".to_string(),
            retention: "overwrite".to_string(),
            scope: "config_export".to_string(),
            sensitive: false,
        },
        BackupSourceDescriptor {
            cloud_allowed: true,
            contains_secrets: true,
            cross_device_restore: false,
            id: "icloud".to_string(),
            included_in_sync: true,
            key_location: "local_os_keychain".to_string(),
            label: "Encrypted iCloud backup".to_string(),
            path: icloud_path,
            restore_kind: "icloud".to_string(),
            retention: "keep=1".to_string(),
            scope: "icloud".to_string(),
            sensitive: true,
        },
        BackupSourceDescriptor {
            cloud_allowed: false,
            contains_secrets: false,
            cross_device_restore: false,
            id: "webdav".to_string(),
            included_in_sync: false,
            key_location: "none".to_string(),
            label: "WebDAV synchronization status".to_string(),
            path: paths.webdav_config_path().to_string_lossy().into_owned(),
            restore_kind: "none".to_string(),
            retention: "last_synced".to_string(),
            scope: "webdav".to_string(),
            sensitive: false,
        },
        BackupSourceDescriptor {
            cloud_allowed: false,
            contains_secrets: false,
            cross_device_restore: false,
            id: "operations".to_string(),
            included_in_sync: false,
            key_location: "none".to_string(),
            label: "Operation receipts".to_string(),
            path: paths.operations_log_path().to_string_lossy().into_owned(),
            restore_kind: "none".to_string(),
            retention: "jsonl_history".to_string(),
            scope: "operations".to_string(),
            sensitive: false,
        },
    ]
}

/// Convert listed configuration backups into overview entries while preserving
/// their stable `backup_id` values.
pub fn config_backup_source_entries(entries: &[ConfigBackupEntry]) -> Vec<BackupSourceEntry> {
    entries
        .iter()
        .map(|entry| BackupSourceEntry {
            backup_id: entry.backup_id.clone(),
            bytes: entry.size,
            cloud_allowed: false,
            contains_secrets: true,
            created_at: entry.mtime,
            cross_device_restore: false,
            included_in_sync: false,
            key_location: "none".to_string(),
            label: "Client configuration backup".to_string(),
            path: entry.path.clone(),
            restore_kind: "config_backup".to_string(),
            retention: "manual".to_string(),
            scope: "config_backups".to_string(),
            sensitive: true,
        })
        .collect()
}

/// Convert iCloud backup entries into the common overview entry shape.
pub fn icloud_source_entries(entries: &[ICloudBackupEntry]) -> Vec<BackupSourceEntry> {
    entries
        .iter()
        .map(|entry| BackupSourceEntry {
            backup_id: entry.backup_id.clone(),
            bytes: entry.size,
            cloud_allowed: true,
            contains_secrets: true,
            created_at: Some(entry.created_at),
            cross_device_restore: false,
            included_in_sync: true,
            key_location: "local_os_keychain".to_string(),
            label: "Encrypted iCloud backup".to_string(),
            path: entry.path.clone(),
            restore_kind: "icloud".to_string(),
            retention: "keep=1".to_string(),
            scope: "icloud".to_string(),
            sensitive: true,
        })
        .collect()
}
