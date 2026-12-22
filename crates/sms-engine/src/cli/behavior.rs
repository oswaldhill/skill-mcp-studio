//! Explicit action selection and dispatch priority derived from the frozen
//! v0.60 behavior manifest.

use super::args::ParsedArgs;

/// Coarse dispatch groups in the exact priority order recorded in
/// `parity/cli_behavior.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DispatchGroup {
    GitSources,
    EndpointsAuth,
    RulesToolPaths,
    McpInventoryRemoval,
    ManagementEndpointStatus,
    Version,
    ClientsSkills,
    MarketLocale,
    AiDiagnose,
    DshClickLog,
    MarketCommands,
    SkillRollbackBackups,
    WebDav,
    SkillUsageDshMergeAdvice,
    AllProfiles,
    FixSkillsPreview,
    IgnoredChanges,
    Settings,
    ConfigImportExport,
    ICloudBackup,
    MarketSourcesGithubToken,
    Snapshot,
    GenericFormatSnapshot,
    SkillTogglesAudits,
    MainPipeline,
}

/// Names in the exact order recorded by
/// `parity/cli_behavior.json.dispatch_priority.legacy_pre_format_order`.
pub fn parser_priority_names() -> Vec<String> {
    [
        "git_source_commands",
        "endpoints_and_auth",
        "rules_and_tool_paths",
        "mcp_inventory_and_removal",
        "management_and_endpoint_status",
        "version",
        "clients_and_skills",
        "market_and_locale",
        "ai_and_diagnose",
        "dsh_and_click_log",
        "market_commands",
        "skill_rollback_and_backups",
        "webdav",
        "skill_usage_and_dsh_and_merge_advice",
        "all_profiles",
        "fix_skills_json_preview",
        "ignored_changes",
        "settings",
        "config_import_export",
        "icloud_backup",
        "market_sources_and_github_token",
        "snapshot",
        "generic_format_snapshot",
        "skill_toggles_and_audits",
        "main_pipeline",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn any_flag(parsed: &ParsedArgs, flags: &[&str]) -> bool {
    flags.iter().any(|flag| parsed.has_flag(flag))
}

fn any_dest(parsed: &ParsedArgs, dests: &[&str]) -> bool {
    dests.iter().any(|dest| parsed.is_explicit(dest))
}

fn generic_format_snapshot(parsed: &ParsedArgs) -> bool {
    matches!(parsed.get_string("format"), Some("json" | "csv" | "md"))
}

/// Return the first matching explicit dispatch group. Help and version are
/// intentionally handled by `run_args` before this function is called.
pub fn dispatch_group(parsed: &ParsedArgs) -> DispatchGroup {
    if any_flag(
        parsed,
        &[
            "--list-git-sources",
            "--add-git-source",
            "--remove-git-source",
            "--clone-git-source",
            "--check-git-sources",
            "--pull-git-sources",
            "--push-git-sources",
            "--git-discover",
            "--set-primary-git-source",
            "--commit-git-sources",
            "--adopt-git-source",
        ],
    ) {
        return DispatchGroup::GitSources;
    }

    if any_flag(
        parsed,
        &[
            "--list-endpoints",
            "--add-endpoint",
            "--remove-endpoint",
            "--update-endpoint",
            "--test-endpoint",
            "--auth-secret-status",
            "--set-auth-secret",
            "--attach-endpoints",
        ],
    ) {
        return DispatchGroup::EndpointsAuth;
    }

    if any_flag(
        parsed,
        &[
            "--list-rules",
            "--read-rules",
            "--write-rules",
            "--shared-rules-audit",
            "--shared-rules-get",
            "--shared-rules-set",
            "--shared-rules-apply",
            "--shared-rules-toggle",
            "--set-tool-path",
            "--reset-tool-path",
            "--list-tool-paths",
        ],
    ) {
        return DispatchGroup::RulesToolPaths;
    }

    if any_flag(
        parsed,
        &[
            "--list-mcp-inventory",
            "--remove-mcp-entry",
            "--remove-mcp-class",
            "--remove-legacy-mcp",
            "--fix-mcp",
            "--mcp",
            "--probe-mcp",
            "--setup-all",
            "--cleanup-config",
        ],
    ) {
        return DispatchGroup::McpInventoryRemoval;
    }

    if any_flag(
        parsed,
        &["--management", "--endpoint-status", "--list-profiles"],
    ) {
        return DispatchGroup::ManagementEndpointStatus;
    }
    if any_flag(parsed, &["--version"]) {
        return DispatchGroup::Version;
    }

    if any_flag(
        parsed,
        &[
            "--add-client",
            "--update-client",
            "--add-defaults",
            "--remove-client",
            "--set-unified-dir",
            "--backup-skill",
            "--export-skill",
            "--rename-skill",
            "--delete-skill",
            "--uninstall-skill",
            "--prune-skill-lock",
            "--merge-skills",
        ],
    ) {
        return DispatchGroup::ClientsSkills;
    }

    if any_flag(
        parsed,
        &[
            "--list-languages",
            "--locale-bundle",
            "--locale-template",
            "--locale-import",
            "--set-language",
            "--mcp-market",
            "--mcp-market-install",
            "--dsh-market",
            "--dsh-plugin-install",
            "--dsh-plugin-uninstall",
        ],
    ) {
        return DispatchGroup::MarketLocale;
    }

    if any_flag(parsed, &["--diagnose"])
        || any_dest(
            parsed,
            &[
                "ai_status",
                "ai_set",
                "ai_base_url",
                "ai_api_key",
                "ai_model",
                "ai_enable",
                "ai_disable",
                "ai_models",
                "ai_test",
                "ai_advise",
                "ai_organize",
                "ai_feedback",
                "ai_vote",
                "ai_inventory",
                "ai_prefs",
                "ai_prefs_reset",
                "ai_history_clear",
                "ai_turn_extra",
                "ai_tools",
                "ai_images",
                "ai_inv_json",
                "ai_model_spec",
                "ai_spec_for",
                "ai_probe_model",
                "ai_confirm_tool",
            ],
        )
    {
        return DispatchGroup::AiDiagnose;
    }

    if any_flag(
        parsed,
        &["--dsh-profile-delete", "--dsh-profile-delete-preview"],
    ) || any_dest(parsed, &["click_log", "click_log_summary"])
    {
        return DispatchGroup::DshClickLog;
    }

    if any_flag(
        parsed,
        &["--market", "--market-featured", "--market-preview"],
    ) || any_dest(
        parsed,
        &[
            "skill_provenance",
            "market_install",
            "market_upgrade",
            "market_query",
            "market_skills",
            "market_agents",
            "market_owner",
        ],
    ) {
        return DispatchGroup::MarketCommands;
    }

    if any_flag(
        parsed,
        &[
            "--skill-rollback",
            "--list-skill-backups",
            "--prune-skill-backups",
            "--skill-backup-stats",
        ],
    ) {
        return DispatchGroup::SkillRollbackBackups;
    }

    if any_flag(
        parsed,
        &[
            "--set-webdav-url",
            "--set-webdav-credential",
            "--webdav-status",
            "--sync-webdav-push",
            "--sync-webdav-pull",
        ],
    ) {
        return DispatchGroup::WebDav;
    }

    if any_flag(
        parsed,
        &[
            "--skill-insight",
            "--dsh-plugins",
            "--skill-usage",
            "--merge-advice",
        ],
    ) {
        return DispatchGroup::SkillUsageDshMergeAdvice;
    }

    if any_flag(parsed, &["--all-profiles"]) {
        return DispatchGroup::AllProfiles;
    }

    if parsed.has_flag("--fix-skills") && parsed.is_explicit("format") {
        return DispatchGroup::FixSkillsPreview;
    }

    if any_flag(
        parsed,
        &[
            "--list-ignored",
            "--ignore-change",
            "--unignore-change",
            "--prune-ignored",
        ],
    ) {
        return DispatchGroup::IgnoredChanges;
    }

    if any_flag(parsed, &["--get-setting", "--set-setting"])
        || any_dest(parsed, &["set_active_profile", "set_auto_discover"])
    {
        return DispatchGroup::Settings;
    }

    if any_flag(
        parsed,
        &[
            "--export-config",
            "--import-config",
            "--list-config-backups",
            "--restore-config-backup",
        ],
    ) {
        return DispatchGroup::ConfigImportExport;
    }

    if any_flag(
        parsed,
        &[
            "--icloud-backup",
            "--list-icloud-backups",
            "--restore-icloud-backup",
            "--prune-icloud-backups",
            "--icloud-backup-status",
        ],
    ) {
        return DispatchGroup::ICloudBackup;
    }

    if any_flag(
        parsed,
        &[
            "--list-market-sources",
            "--set-market-source",
            "--remove-market-source",
            "--set-github-token",
            "--get-github-token",
        ],
    ) {
        return DispatchGroup::MarketSourcesGithubToken;
    }

    if any_flag(parsed, &["--snapshot"]) {
        return DispatchGroup::Snapshot;
    }

    if any_flag(
        parsed,
        &[
            "--skill-cleanup-preview",
            "--skill-cleanup-apply",
            "--skill-cleanup-snooze",
        ],
    ) {
        // Cleanup is a v1.0 explicit action and must not fall into the generic
        // format-snapshot route.
        return DispatchGroup::SkillTogglesAudits;
    }

    if any_flag(
        parsed,
        &[
            "--migrate-skill-links",
            "--enable-skill",
            "--disable-skill",
            "--audit-skill-states",
            "--list-skill-states",
            "--fix-skills",
            "--fix",
            "--skills",
            "--analyze",
            "--report",
            "--update",
            "--clean",
            "--push",
            "--sync",
            "--full",
            "--scan-only",
            "--discover",
        ],
    ) {
        return DispatchGroup::SkillTogglesAudits;
    }

    // Generic format snapshots are only a fallback when no explicit action is
    // present. v1.0 deliberately corrects the v0.60 ordering where `--format`
    // could intercept `--report` and other explicit commands.
    if generic_format_snapshot(parsed) {
        return DispatchGroup::GenericFormatSnapshot;
    }

    DispatchGroup::MainPipeline
}

/// True when the invocation selects an explicit action instead of a generic
/// snapshot/report fallback.
pub fn has_explicit_action(parsed: &ParsedArgs) -> bool {
    !matches!(
        dispatch_group(parsed),
        DispatchGroup::GenericFormatSnapshot | DispatchGroup::MainPipeline
    )
}

pub fn is_dry_run(parsed: &ParsedArgs) -> bool {
    parsed.dry_run()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::parse_args;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn explicit_action_beats_generic_format_snapshot() {
        let parsed = parse_args(&strings(&["--management", "--format", "json"])).unwrap();
        assert_eq!(
            dispatch_group(&parsed),
            DispatchGroup::ManagementEndpointStatus
        );
        assert!(has_explicit_action(&parsed));

        let generic = parse_args(&strings(&["--format", "json"])).unwrap();
        assert_eq!(
            dispatch_group(&generic),
            DispatchGroup::GenericFormatSnapshot
        );
        assert!(!has_explicit_action(&generic));
    }

    #[test]
    fn early_groups_follow_manifest_priority() {
        assert_eq!(
            dispatch_group(&parse_args(&strings(&["--list-git-sources", "--version"])).unwrap()),
            DispatchGroup::GitSources
        );
        assert_eq!(
            dispatch_group(&parse_args(&strings(&["--list-endpoints"])).unwrap()),
            DispatchGroup::EndpointsAuth
        );
        assert_eq!(
            dispatch_group(&parse_args(&strings(&["--skill-usage", "--format", "json"])).unwrap()),
            DispatchGroup::SkillUsageDshMergeAdvice
        );
        assert_eq!(
            dispatch_group(&parse_args(&strings(&["--fix-skills", "--format", "json"])).unwrap()),
            DispatchGroup::FixSkillsPreview
        );
    }

    #[test]
    fn cleanup_actions_are_explicit_v1_commands() {
        for flag in [
            "--skill-cleanup-preview",
            "--skill-cleanup-apply",
            "--skill-cleanup-snooze",
        ] {
            let args = if flag == "--skill-cleanup-snooze" {
                strings(&[flag, "dismiss", "--format", "json"])
            } else {
                strings(&[flag, "--format", "json"])
            };
            let parsed = parse_args(&args).unwrap();
            assert_eq!(dispatch_group(&parsed), DispatchGroup::SkillTogglesAudits);
            assert!(has_explicit_action(&parsed));
        }
    }
}
