use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use chrono::{TimeZone, Utc};
use sms_contracts::cleanup::{
    ApplyCleanupRequest, CleanupFilter, ConfigView, CoverageQuality, PreviewRequest,
    SetSnoozeRequest, SkillClientRow, SkillLinkForm, SkillUsage, SnoozeAction, StateRevision,
    UsageCoverage, UsageReport, UsageSummary,
};
use sms_contracts::{AppError, ErrorCode};
use sms_engine::CleanupService;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::CancellationToken;
use sms_skills::cleanup::{
    compute_usage_revision, ClientStateSource, ConfigSource, DefaultCleanupExecutor, UsageSource,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0).unwrap()
}

fn paths(root: &Path) -> AppPaths {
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

struct FakeUsage;

impl UsageSource for FakeUsage {
    fn scan_full(
        &self,
        _cancel: &CancellationToken,
    ) -> Result<(UsageReport, StateRevision), AppError> {
        let coverage = UsageCoverage {
            dirs: vec!["<tmp>/sessions".to_string()],
            earliest: Some(now() - chrono::Duration::days(30)),
            invalid_line_ratio: 0.0,
            invalid_lines: 0,
            latest: Some(now() - chrono::Duration::days(1)),
            missing_timestamp_records: 0,
            parsed_files: 1,
            quality: CoverageQuality::Sufficient,
            scan_errors: 0,
            scanned_files: 1,
            total_records: 10,
            valid_timestamp_records: 10,
        };
        let mut skills = BTreeMap::new();
        skills.insert(
            "unused-skill".to_string(),
            SkillUsage {
                browse: 0,
                edit: 0,
                first_used: None,
                idle_days: None,
                in_candidates: false,
                last_edit: None,
                last_used: None,
                last_used_utc: None,
                load: 0,
                name: "unused-skill".to_string(),
                reason: "never_used".to_string(),
                sessions: 0,
                tools: BTreeMap::new(),
                used: false,
            },
        );
        let report = UsageReport {
            coverage,
            generated_at: now(),
            ranking: Vec::new(),
            since: None,
            skills,
            source: "codex".to_string(),
            summary: UsageSummary {
                browse_only: 0,
                installed: 1,
                installed_names: vec!["unused-skill".to_string()],
                loaded: 0,
                never_used: vec!["unused-skill".to_string()],
                unused_load: Vec::new(),
                used: 0,
            },
            tool_calls: 0,
        };
        let revision = compute_usage_revision(&report);
        Ok((
            report,
            StateRevision {
                usage: revision.clone(),
                clients: revision,
            },
        ))
    }
}

struct FakeClients {
    skills_path: String,
}

impl ClientStateSource for FakeClients {
    fn load_clients(&self) -> Result<(Vec<SkillClientRow>, StateRevision), AppError> {
        let mut states = BTreeMap::new();
        states.insert("unused-skill".to_string(), "enabled".to_string());
        let rows = vec![SkillClientRow {
            fix_supported: true,
            install_state: "installed".to_string(),
            name: "codex".to_string(),
            skill_link_form: SkillLinkForm::PerSkill,
            skills_paths: vec![self.skills_path.clone()],
            states,
        }];
        Ok((
            rows,
            StateRevision {
                usage: String::new(),
                clients: String::new(),
            },
        ))
    }
}

struct FakeConfig {
    unified: String,
}

impl ConfigSource for FakeConfig {
    fn load_config(&self) -> Result<ConfigView, AppError> {
        Ok(ConfigView {
            active_profile: "default".to_string(),
            clients: Vec::new(),
            unified_skills_dir: Some(self.unified.clone()),
        })
    }
}

fn service(root: &Path) -> CleanupService {
    let paths = paths(root);
    let unified = root.join("skills");
    let skill_dir = unified.join("unused-skill");
    let client_skills = root.join("codex").join("skills");
    std::fs::create_dir_all(&unified).unwrap();
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::create_dir_all(&client_skills).unwrap();
    let link = client_skills.join("unused-skill");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&skill_dir, &link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&skill_dir, &link).unwrap();
    CleanupService::new(
        paths.clone(),
        Arc::new(FakeUsage),
        Arc::new(FakeClients {
            skills_path: client_skills.to_string_lossy().into_owned(),
        }),
        Arc::new(FakeConfig {
            unified: unified.to_string_lossy().into_owned(),
        }),
        Arc::new(DefaultCleanupExecutor::new(paths).with_now(now())),
    )
    .with_now(now())
}

#[test]
fn preview_reads_snoozed_state_and_filter_switch_keeps_revision() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());

    let first = service
        .preview_path(&PreviewRequest {
            filter: CleanupFilter::Days14,
            now: now(),
        })
        .unwrap();
    assert!(!first.snoozed);
    assert_eq!(first.preview_revision.len(), 64);

    let dismissed = service
        .set_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        })
        .unwrap();
    assert!(dismissed.changed);
    assert!(dismissed.state.dismissed);

    let seven = service
        .preview_path(&PreviewRequest {
            filter: CleanupFilter::Days7,
            now: now(),
        })
        .unwrap();
    let fourteen = service
        .preview_path(&PreviewRequest {
            filter: CleanupFilter::Days14,
            now: now(),
        })
        .unwrap();
    assert!(seven.snoozed);
    assert_eq!(seven.preview_revision, fourteen.preview_revision);
}

#[test]
fn apply_uses_context_revision_and_dry_run_never_writes() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let preview = service
        .preview_path(&PreviewRequest {
            filter: CleanupFilter::Days14,
            now: now(),
        })
        .unwrap();
    let result = service
        .apply_path(&ApplyCleanupRequest {
            dry_run: true,
            expected_preview_revision: Some(preview.preview_revision.clone()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["unused-skill".to_string()],
        })
        .unwrap();
    assert!(result.dry_run);
    assert!(result.ok);
    assert_eq!(result.state_changed_since_preview, Some(false));
    assert_eq!(result.results[0].status, "dry-run");

    let stale = service
        .apply_path(&ApplyCleanupRequest {
            dry_run: true,
            expected_preview_revision: Some("stale".to_string()),
            filter: CleanupFilter::Days14,
            skill_names: vec!["unused-skill".to_string()],
        })
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::StalePreview);
}

#[test]
fn snooze_dry_run_is_zero_write_and_restore_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let service = service(dir.path());
    let dry = service
        .set_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: true,
        })
        .unwrap();
    assert_eq!(dry.status, "dry-run");
    assert!(!Path::new(&dry.path).exists());

    service
        .set_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Dismiss,
            dry_run: false,
        })
        .unwrap();
    let restored = service
        .set_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Restore,
            dry_run: false,
        })
        .unwrap();
    assert!(restored.changed);
    let again = service
        .set_snooze(&SetSnoozeRequest {
            action: SnoozeAction::Restore,
            dry_run: false,
        })
        .unwrap();
    assert!(!again.changed);
    assert_eq!(again.status, "unchanged");
}
