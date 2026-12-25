use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeZone, Utc};
use sms_contracts::{
    AddClientRequest, ErrorCode, PathGrantMode, PathGrantToken, PathScope, SelectPathRequest,
    SetToolPathRequest, ToolPathValue, UpdateClientRequest,
};
use sms_foundation::paths::{
    effective_mode, resource_dir_for_executable, AppMode, AppPathInputs, AppPaths, FakePathDialog,
    PathGrantRegistry, PathPlatform, SkillWorkspacePaths,
};
use sms_foundation::test_env::scoped_tempdir as tempdir;
use sms_foundation::{AllowedRoots, Clock, FakeClock, PathPolicy, SymlinkPolicy};

fn policy_for(root: &Path, mode: SymlinkPolicy) -> PathPolicy {
    PathPolicy::new(AllowedRoots::new([root.to_path_buf()]), mode)
}

#[test]
fn allowed_roots_accept_inside_and_reject_outside() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(root.join("nested")).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let roots = AllowedRoots::new([root.clone()]);
    assert!(roots.contains(&root.join("nested/file.txt")));
    assert!(!roots.contains(&outside.join("file.txt")));

    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        let policy = policy_for(&root, mode);
        let inside = root.join("nested/file.txt");
        let validated = policy.validate(&inside).unwrap();
        assert_eq!(validated.as_path(), inside.as_path());

        let outside_error = policy.validate(&outside.join("file.txt")).unwrap_err();
        assert_eq!(outside_error.code, ErrorCode::BlockedPolicy);

        let relative_error = policy.validate(Path::new("relative/file.txt")).unwrap_err();
        assert_eq!(relative_error.code, ErrorCode::InvalidArgument);

        let traversal_error = policy
            .validate(&root.join("nested/../escape.txt"))
            .unwrap_err();
        assert_eq!(traversal_error.code, ErrorCode::BlockedPolicy);
    }
}

#[cfg(unix)]
#[test]
fn symlink_policies_reject_escapes_broken_links_and_parent_replacement() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    let root = temp.path().join("root");
    let subdir = root.join("subdir");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&subdir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let escape = root.join("escape");
    symlink(&outside, &escape).unwrap();
    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        let error = policy_for(&root, mode)
            .validate(&escape.join("file.txt"))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }

    let inside_link = root.join("inside-link");
    symlink(&subdir, &inside_link).unwrap();
    let reject_error = policy_for(&root, SymlinkPolicy::RejectSymlink)
        .validate(&inside_link.join("file.txt"))
        .unwrap_err();
    assert_eq!(reject_error.code, ErrorCode::BlockedPolicy);
    assert!(policy_for(&root, SymlinkPolicy::WriteTargetWithinRoots)
        .validate(&inside_link.join("file.txt"))
        .is_ok());

    let broken = root.join("broken");
    symlink(outside.join("missing"), &broken).unwrap();
    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        let error = policy_for(&root, mode).validate(&broken).unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
    }

    let target = subdir.join("file.txt");
    for mode in [
        SymlinkPolicy::RejectSymlink,
        SymlinkPolicy::WriteTargetWithinRoots,
    ] {
        let policy = policy_for(&root, mode);
        policy.validate(&target).unwrap();
        fs::remove_dir(&subdir).unwrap();
        symlink(&outside, &subdir).unwrap();
        let error = policy.validate(&target).unwrap_err();
        assert_eq!(error.code, ErrorCode::BlockedPolicy);
        fs::remove_file(&subdir).unwrap();
        fs::create_dir_all(&subdir).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn windows_reparse_point_targets_are_rejected() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("root");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let link = root.join("junction");
    sms_foundation::links::create_dir_link(&link, &outside).unwrap();
    let error = policy_for(&root, SymlinkPolicy::WriteTargetWithinRoots)
        .validate(&link.join("file.txt"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
}

#[test]
fn validate_existing_requires_an_existing_target() {
    let temp = tempdir().unwrap();
    let policy = policy_for(temp.path(), SymlinkPolicy::RejectSymlink);
    let error = policy
        .validate_existing(&temp.path().join("missing"))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    let existing = temp.path().join("file.txt");
    fs::write(&existing, b"ok").unwrap();
    assert!(policy.validate_existing(&existing).is_ok());
}

fn expand_parity_path(
    template: &str,
    repo: &Path,
    data: &Path,
    unified: &Path,
    resource: &Path,
) -> PathBuf {
    let template = template.split(" or ").next().unwrap_or(template);
    PathBuf::from(
        template
            .replace("<repo>", &repo.to_string_lossy())
            .replace("<data>", &data.to_string_lossy())
            .replace("<unified>", &unified.to_string_lossy())
            .replace("<resource_dir>", &resource.to_string_lossy()),
    )
}

fn actual_path_for_method(
    method: &str,
    paths: &AppPaths,
    workspace: &SkillWorkspacePaths,
) -> PathBuf {
    match method {
        "AppPaths::ai_config_path" => paths.ai_config_path(),
        "AppPaths::ai_images_dir" => paths.ai_images_dir(),
        "AppPaths::ai_prefs_path" => paths.ai_prefs_path(),
        "AppPaths::click_log_path" => paths.click_log_path(),
        "AppPaths::config_path" => paths.config_path(),
        "AppPaths::discovered_tools_path" => paths.discovered_tools_path(),
        "AppPaths::dsh_market_catalog_path" => paths.dsh_market_catalog_path(),
        "AppPaths::dsh_profile_backups_dir" => paths.dsh_profile_backups_dir(),
        "AppPaths::git_sources_path" => paths.git_sources_path(),
        "AppPaths::github_token_path" => paths.github_token_path(),
        "AppPaths::ignored_changes_path" => paths.ignored_changes_path(),
        "AppPaths::last_snapshot_path" => paths.last_snapshot_path(),
        "AppPaths::local_overrides_path" => paths.local_overrides_path(),
        "AppPaths::locales_dir" => paths.locales_dir(),
        "AppPaths::market_avatars_dir" => paths.market_avatars_dir(),
        "AppPaths::market_check_cache_path" => paths.market_check_cache_path(),
        "AppPaths::market_descriptions_path" => paths.market_descriptions_path(),
        "AppPaths::market_featured_path" => paths.market_featured_path(),
        "AppPaths::market_sources_path" => paths.market_sources_path(),
        "AppPaths::mcp_market_featured_path" => paths.mcp_market_featured_path(),
        "AppPaths::mcp_market_index_path" => paths.mcp_market_index_path(),
        "AppPaths::model_specs_cache_path" => paths.model_specs_cache_path(),
        "AppPaths::operations_log_path" => paths.operations_log_path(),
        "AppPaths::report_path" => paths.report_path(),
        "AppPaths::resource_dir" => paths.resource_dir().to_path_buf(),
        "AppPaths::shared_rules_path" => paths.shared_rules_path(),
        "AppPaths::shared_rules_settings_path" => paths.shared_rules_settings_path(),
        "AppPaths::skill_upgrade_backups_dir" => paths.skill_upgrade_backups_dir(),
        "AppPaths::cleanup_state_path" => paths.cleanup_state_path(),
        "AppPaths::skill_versions_path" => paths.skill_versions_path(),
        "SkillWorkspacePaths::backup_dir" => workspace.backup_dir(),
        "SkillWorkspacePaths::trash_dir" => workspace.trash_dir(),
        "AppPaths::state_path" => paths.state_path(),
        "AppPaths::transaction_log_dir" => paths.transaction_log_dir(),
        "AppPaths::webdav_config_path" => paths.webdav_config_path(),
        "AppPaths::webdav_credential_path" => paths.webdav_credential_path(),
        other => panic!("unknown parity path method: {other}"),
    }
}

#[test]
fn app_paths_match_all_36_matrix_entries_for_source_and_installed_platforms() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("parity")
        .join("data_paths.json");
    let parity: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(manifest).unwrap()).unwrap();
    let files = parity["v1_apppaths"]["files"].as_object().unwrap();
    assert_eq!(files.len(), 36);

    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let resource = repo.join("resources");
    let unified = home.join(".agents").join("skills");
    let local_app_data = temp.path().join("local-app-data");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&resource).unwrap();
    fs::create_dir_all(&local_app_data).unwrap();

    let source = AppPaths::detect(
        AppMode::Source,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(repo.clone()),
            resource_dir: Some(resource.clone()),
            local_app_data: Some(local_app_data.clone()),
            skill_home_root: Some(home.clone()),
        },
        home.clone(),
    );
    let workspace = source.skill_workspace_paths(unified.clone());
    for (name, entry) in files {
        let method = entry["method"].as_str().unwrap();
        let expected = expand_parity_path(
            entry["source"].as_str().unwrap(),
            &repo,
            &repo.join("data"),
            &unified,
            &resource,
        );
        assert_eq!(
            actual_path_for_method(method, &source, &workspace),
            expected,
            "source path mismatch for {name}"
        );
    }

    for (platform, data_root) in [
        (
            PathPlatform::MacOsLinux,
            home.join(".local").join("share").join("skill-mcp-studio"),
        ),
        (
            PathPlatform::Windows,
            local_app_data.join("skill-mcp-studio"),
        ),
    ] {
        let installed = AppPaths::detect(
            AppMode::Installed,
            AppPathInputs {
                platform,
                repo_root: Some(repo.clone()),
                resource_dir: Some(resource.clone()),
                local_app_data: Some(local_app_data.clone()),
                skill_home_root: Some(home.join("custom-home")),
            },
            home.clone(),
        );
        assert_eq!(installed.data_root(), data_root.as_path());
        assert_eq!(installed.home_root(), home.join("custom-home"));
        let workspace = installed.skill_workspace_paths(unified.clone());
        for (name, entry) in files {
            let method = entry["method"].as_str().unwrap();
            let template = match platform {
                PathPlatform::MacOsLinux => entry["installed_macos_linux"].as_str().unwrap(),
                PathPlatform::Windows => entry["installed_windows"].as_str().unwrap(),
            };
            let expected = expand_parity_path(template, &repo, &data_root, &unified, &resource);
            assert_eq!(
                actual_path_for_method(method, &installed, &workspace),
                expected,
                "installed {platform:?} path mismatch for {name}"
            );
        }
    }
}

#[test]
fn git_sources_keeps_flat_priority_and_reports_conflict_without_merging() {
    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let installed = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: None,
            resource_dir: None,
            local_app_data: None,
            skill_home_root: None,
        },
        home,
    );
    let flat = installed.data_root().join("git_sources.yaml");
    let nested = installed.data_root().join("data").join("git_sources.yaml");

    let absent = installed.git_sources_resolution();
    assert_eq!(absent.path, nested);
    assert!(!absent.conflict);

    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    fs::write(&nested, b"nested: true\n").unwrap();
    let nested_only = installed.git_sources_resolution();
    assert_eq!(nested_only.path, nested);
    assert!(!nested_only.conflict);
    assert_eq!(nested_only.flat_candidate, flat);

    fs::write(&flat, b"flat: true\n").unwrap();
    let both = installed.git_sources_resolution();
    assert_eq!(both.path, flat);
    assert!(both.conflict);
    assert_eq!(fs::read(&flat).unwrap(), b"flat: true\n");
    assert_eq!(fs::read(&nested).unwrap(), b"nested: true\n");
}

#[test]
fn app_paths_matrix_and_git_sources_flat_first() {
    app_paths_match_all_36_matrix_entries_for_source_and_installed_platforms();
    git_sources_keeps_flat_priority_and_reports_conflict_without_merging();
}

#[test]
fn installed_resource_dir_follows_bundled_executable_layout() {
    let install = Path::new("install-root");
    assert_eq!(
        resource_dir_for_executable(&install.join("binaries").join("skill-mcp-studio-cli.exe")),
        Some(install.to_path_buf())
    );
    assert_eq!(
        resource_dir_for_executable(&install.join("skill-mcp-studio-cli.exe")),
        Some(install.to_path_buf())
    );

    let contents = install.join("skill-mcp-studio.app").join("Contents");
    assert_eq!(
        resource_dir_for_executable(&contents.join("MacOS").join("skill-mcp-studio")),
        Some(contents.join("Resources"))
    );
    assert_eq!(
        resource_dir_for_executable(
            &contents
                .join("Resources")
                .join("binaries")
                .join("skill-mcp-studio-cli")
        ),
        Some(contents.join("Resources"))
    );
}

#[test]
fn cli_path_overrides_are_optional_and_leave_default_matrix_unchanged() {
    let temp = tempdir().unwrap();
    let base = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: Some(temp.path().join("repo")),
            resource_dir: Some(temp.path().join("resources")),
            local_app_data: None,
            skill_home_root: None,
        },
        temp.path().join("home"),
    );
    assert!(base.config_override().is_none());
    assert!(base.unified_dir_override().is_none());
    assert!(base.profile_override().is_none());
    assert!(base.dsh_home_override().is_none());

    let config = temp.path().join("custom.yaml");
    let unified = temp.path().join("unified");
    let dsh_home = temp.path().join("dsh");
    let overridden = base
        .clone()
        .with_config_override(Some(config.clone()))
        .with_unified_dir_override(Some(unified.clone()))
        .with_profile_override(Some("custom-profile".to_string()))
        .with_dsh_home_override(Some(dsh_home.clone()));
    assert_eq!(overridden.config_path(), config);
    assert_eq!(overridden.unified_dir_override(), Some(unified.as_path()));
    assert_eq!(overridden.profile_override(), Some("custom-profile"));
    assert_eq!(overridden.dsh_home_override(), Some(dsh_home.as_path()));
    // Overrides do not move the user's data root or other per-file paths.
    assert_eq!(overridden.data_root(), base.data_root());
    assert_eq!(overridden.last_snapshot_path(), base.last_snapshot_path());
}

#[test]
fn sms_dev_only_overrides_debug_and_skill_home_does_not_move_data_root() {
    let (debug_mode, debug_warning) = effective_mode(AppMode::Installed, Some("1"), true);
    assert_eq!(debug_mode, AppMode::Source);
    assert!(debug_warning.is_none());

    let (release_mode, release_warning) = effective_mode(AppMode::Installed, Some("1"), false);
    assert_eq!(release_mode, AppMode::Installed);
    assert!(release_warning.unwrap().contains("release"));

    let temp = tempdir().unwrap();
    let home = temp.path().join("home");
    let custom_home = temp.path().join("custom-agent-home");
    let paths = AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            repo_root: None,
            resource_dir: None,
            local_app_data: None,
            skill_home_root: Some(custom_home.clone()),
        },
        home.clone(),
    );
    assert_eq!(paths.user_home(), home.as_path());
    assert_eq!(paths.home_root(), custom_home.as_path());
    assert_eq!(
        paths.data_root(),
        home.join(".local").join("share").join("skill-mcp-studio")
    );
}

#[test]
fn path_grants_hide_paths_bind_scope_mode_ttl_and_support_dry_run_or_consume() {
    let temp = tempdir().unwrap();
    let dir = temp.path().join("chosen-directory");
    fs::create_dir_all(&dir).unwrap();
    let clock = Arc::new(FakeClock::new(
        Utc.with_ymd_and_hms(2026, 12, 22, 8, 0, 0).unwrap(),
    ));
    let registry = PathGrantRegistry::new(Duration::from_secs(60), clock.clone());
    let dialog = FakePathDialog::new();
    dialog.push_path(dir.clone());
    let request = SelectPathRequest {
        mode: PathGrantMode::Directory,
        scope: PathScope::UnifiedSkills,
        title: Some("Choose skills root".to_string()),
    };
    let response = registry.select_with(&dialog, request.clone()).unwrap();
    let selected = response.selected.unwrap();
    assert_eq!(selected.scope, PathScope::UnifiedSkills);
    assert_eq!(selected.label, "chosen-directory");
    assert_eq!(
        selected.expires_at,
        clock.now() + chrono::Duration::seconds(60)
    );
    let wire = serde_json::to_string(&selected).unwrap();
    assert!(!wire.contains(&dir.to_string_lossy().to_string()));

    let wrong_scope = registry
        .resolve(
            &selected.token,
            PathScope::ClientConfig,
            PathGrantMode::Directory,
        )
        .unwrap_err();
    assert_eq!(wrong_scope.code, ErrorCode::BlockedPolicy);
    let wrong_mode = registry
        .resolve(
            &selected.token,
            PathScope::UnifiedSkills,
            PathGrantMode::File,
        )
        .unwrap_err();
    assert_eq!(wrong_mode.code, ErrorCode::BlockedPolicy);

    let dry_run_path = registry
        .resolve(
            &selected.token,
            PathScope::UnifiedSkills,
            PathGrantMode::Directory,
        )
        .unwrap();
    assert_eq!(dry_run_path.as_path(), fs::canonicalize(&dir).unwrap());
    assert!(registry
        .resolve(
            &selected.token,
            PathScope::UnifiedSkills,
            PathGrantMode::Directory,
        )
        .is_ok());

    registry.consume(&selected.token).unwrap();
    let replay = registry
        .resolve(
            &selected.token,
            PathScope::UnifiedSkills,
            PathGrantMode::Directory,
        )
        .unwrap_err();
    assert_eq!(replay.code, ErrorCode::BlockedPolicy);

    dialog.push_path(dir.clone());
    let expiring = registry
        .select_with(&dialog, request.clone())
        .unwrap()
        .selected
        .unwrap();
    clock.advance(chrono::Duration::seconds(61));
    let expired = registry
        .resolve(
            &expiring.token,
            PathScope::UnifiedSkills,
            PathGrantMode::Directory,
        )
        .unwrap_err();
    assert_eq!(expired.code, ErrorCode::BlockedPolicy);

    let unknown = PathGrantToken::from_registry_value("pg1_unknown".to_string());
    let error = registry
        .resolve(&unknown, PathScope::UnifiedSkills, PathGrantMode::Directory)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::BlockedPolicy);
}

#[test]
fn select_path_cancel_and_dialog_errors_are_propagated() {
    let clock = Arc::new(FakeClock::new(Utc::now()));
    let registry = PathGrantRegistry::new(Duration::from_secs(30), clock);
    let dialog = FakePathDialog::new();
    dialog.push_cancel();
    let request = SelectPathRequest {
        mode: PathGrantMode::File,
        scope: PathScope::UserSelectedRoot,
        title: None,
    };
    let response = registry.select_with(&dialog, request).unwrap();
    assert!(response.selected.is_none());

    dialog.push_error(sms_contracts::AppError::new(
        ErrorCode::ExecutionError,
        "dialog unavailable",
    ));
    let error = registry
        .select_with(
            &dialog,
            SelectPathRequest {
                mode: PathGrantMode::File,
                scope: PathScope::UserSelectedRoot,
                title: None,
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ExecutionError);
}

#[test]
fn new_file_grants_require_existing_parent_and_reject_traversal_and_system_roots() {
    let temp = tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(Utc::now()));
    let registry = PathGrantRegistry::new(Duration::from_secs(30), clock);
    let file_request = SelectPathRequest {
        mode: PathGrantMode::File,
        scope: PathScope::ClientConfig,
        title: None,
    };

    let missing_parent = registry
        .issue(temp.path().join("missing-parent/file.json"), &file_request)
        .unwrap_err();
    assert_eq!(missing_parent.code, ErrorCode::InvalidArgument);

    let granted = registry
        .issue(temp.path().join("new-file.json"), &file_request)
        .unwrap();
    assert_eq!(granted.label, "new-file.json");

    let traversal = registry
        .issue(temp.path().join("child/../escape.json"), &file_request)
        .unwrap_err();
    assert_eq!(traversal.code, ErrorCode::BlockedPolicy);

    #[cfg(unix)]
    {
        let forbidden = registry
            .issue(PathBuf::from("/etc/passwd"), &file_request)
            .unwrap_err();
        assert_eq!(forbidden.code, ErrorCode::BlockedPolicy);
    }
}

#[test]
fn typed_requests_use_grant_tokens_and_restrict_tool_value_variants() {
    let add: AddClientRequest = serde_json::from_value(serde_json::json!({
        "app_bundles": ["pg1_token"],
        "client_type": "mcp",
        "commands": ["codex"],
        "config_path": "pg1_config",
        "config_paths": ["pg1_paths"],
        "dry_run": false,
        "mcp_attach": [],
        "mcp_format": "json",
        "mcp_key_path": ["mcpServers"],
        "name": "Example",
        "scan_dir": null,
        "skills_path": "pg1_skills"
    }))
    .unwrap();
    assert_eq!(add.app_bundles[0].as_str(), "pg1_token");
    let path_as_token = PathGrantToken::from_registry_value("/tmp/not-a-grant".to_string());
    let registry = PathGrantRegistry::new(
        Duration::from_secs(30),
        Arc::new(FakeClock::new(Utc::now())),
    );
    let rejected = registry
        .resolve(&path_as_token, PathScope::AppData, PathGrantMode::Directory)
        .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::BlockedPolicy);

    let update: UpdateClientRequest = serde_json::from_value(serde_json::json!({
        "app_bundles": ["pg1_bundle"],
        "commands": null,
        "config_paths": null,
        "dry_run": true,
        "mcp_config_path": null,
        "name": "Example",
        "scan_dir": null,
        "skills_path": "pg1_skills"
    }))
    .unwrap();
    assert_eq!(update.app_bundles.unwrap()[0].as_str(), "pg1_bundle");

    let set_tool: SetToolPathRequest = serde_json::from_value(serde_json::json!({
        "client": "Example",
        "dry_run": true,
        "field": "commands",
        "values": [{"command": "git"}, {"path": "pg1_path"}]
    }))
    .unwrap();
    assert!(matches!(set_tool.values[0], ToolPathValue::Command(_)));
    assert!(matches!(set_tool.values[1], ToolPathValue::Path(_)));
    assert!(
        serde_json::from_value::<SetToolPathRequest>(serde_json::json!({
            "client": "Example",
            "dry_run": false,
            "field": "paths",
            "values": ["/tmp/raw-path"]
        }))
        .is_err()
    );
}
