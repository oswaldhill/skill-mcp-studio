//! DSH profile, plugin, market, backup and controlled-management services.

pub mod backup;
pub mod market;
pub mod plugins;
pub mod profile;

pub use backup::{
    BackupProfileResult, DshBackupStore, ProfileBackup, DSH_PROFILE_SOURCE_ID,
    DSH_PROFILE_SOURCE_KIND,
};
pub use market::{
    apply_plugin_plan, category_label, fetch_catalog, install_dsh_plugin, plan_install,
    plan_uninstall, pnpm_command_args, repo_key, summary_from_catalog_plugin, uninstall_dsh_plugin,
    validate_dsh_package_name, verify_sha256, DshMarketService, PluginAction, PluginPlan,
    CATALOG_PACKAGE, CATEGORY_LABELS, MARKET_SOURCE_LABEL,
};
pub use plugins::{
    classify_plugin, contains_sensitive_content, format_dsh_plugins_report, patch_stats,
    redact_sensitive_text, redact_with_known_secrets, scan_profile, scan_profiles,
    scan_with_filter, DshPaths, PluginKind, PluginState, BUILTIN_SCOPE, CORDIS_PATCH_FILE,
    NON_PROFILE_DIRS, PROTECTED_PROFILES,
};
pub use profile::{
    delete_dsh_profile, preview_delete_dsh_profile, validate_profile_name, DshProfileService,
};
