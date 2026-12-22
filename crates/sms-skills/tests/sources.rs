use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::process::{ProcessSpec, ScriptedProcessSpec};
use sms_foundation::{
    CancellationToken, EnvPolicy, FakeProcessRunner, ProcessRunner, SystemProcessRunner,
};
use sms_skills::provenance::{provenance_payload, read_skills};
use sms_skills::sources::{
    add_source, build_npx_skills_process, check_git_sources, classify_repo_skill, clone_source,
    commit_git_sources, commit_source, commit_status, derive_id, discover_git_skills,
    discover_git_source, filter_machine_local, git_sources_resolution, inspect_source, is_git_repo,
    list_git_sources, load_git_sources, parse_upgrade_failure, primary_source, pull_source,
    push_git_sources, push_source, remote_url, remove_source, repo_snapshot, run_npx_skills,
    run_npx_skills_with_program, run_on_all, save_git_sources, set_primary_source,
    summarize_git_sources, top_dirs_from_diff, unified_dir_from_sources, update_source,
    validate_install_source_value, validate_npx_skills_args, GitPullMode, GitSyncOptions,
    SKILLS_NPM_INTEGRITY, SKILLS_NPM_REGISTRY, SKILLS_PACKAGE_SPEC,
};
use sms_skills::wellknown::compare_skill_with;
use tempfile::{tempdir, TempDir};

fn installed_paths(root: &Path) -> AppPaths {
    AppPaths::detect(
        AppMode::Installed,
        AppPathInputs {
            platform: PathPlatform::MacOsLinux,
            local_app_data: Some(root.join("local")),
            ..AppPathInputs::default()
        },
        root.join("home"),
    )
}

fn write_file(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

async fn git(runner: &dyn ProcessRunner, cwd: &Path, args: &[&str]) -> String {
    let mut spec = ProcessSpec::new("git");
    spec.args = args.iter().map(|arg| (*arg).to_string()).collect();
    spec.cwd = Some(cwd.to_path_buf());
    spec.env = EnvPolicy::minimal();
    spec.timeout = Duration::from_secs(60);
    let output = runner
        .run(spec, CancellationToken::new())
        .await
        .expect("git command executed");
    assert_eq!(
        output.status,
        Some(0),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

struct RepoPair {
    _temp: TempDir,
    bare: PathBuf,
    work: PathBuf,
}

impl RepoPair {
    async fn new() -> Self {
        let temp = tempdir().unwrap();
        let bare = temp.path().join("remote.git");
        let work = temp.path().join("work");
        let runner = SystemProcessRunner::new();
        git(
            &runner,
            temp.path(),
            &["init", "-q", "--bare", "-b", "master", "remote.git"],
        )
        .await;
        git(
            &runner,
            temp.path(),
            &["init", "-q", "-b", "master", "work"],
        )
        .await;
        git(&runner, &work, &["config", "user.name", "Tester"]).await;
        git(
            &runner,
            &work,
            &["config", "user.email", "tester@example.invalid"],
        )
        .await;
        write_file(&work.join("alpha/SKILL.md"), "# alpha v1\n");
        write_file(&work.join("beta/SKILL.md"), "# beta v1\n");
        write_file(&work.join("README.md"), "root readme\n");
        git(&runner, &work, &["add", "-A"]).await;
        git(&runner, &work, &["commit", "-q", "-m", "initial"]).await;
        let bare_text = bare.to_string_lossy().into_owned();
        git(&runner, &work, &["remote", "add", "origin", &bare_text]).await;
        git(&runner, &work, &["push", "-q", "-u", "origin", "master"]).await;
        git(&runner, &work, &["fetch", "-q", "origin"]).await;
        Self {
            _temp: temp,
            bare,
            work,
        }
    }

    async fn advance_remote(&self, added: &str) {
        let other = self._temp.path().join(format!("other-{}", added));
        let runner = SystemProcessRunner::new();
        let bare_text = self.bare.to_string_lossy().into_owned();
        let other_text = other.to_string_lossy().into_owned();
        git(
            &runner,
            self._temp.path(),
            &["clone", "-q", &bare_text, &other_text],
        )
        .await;
        git(&runner, &other, &["config", "user.name", "Remote Tester"]).await;
        git(
            &runner,
            &other,
            &["config", "user.email", "remote@example.invalid"],
        )
        .await;
        write_file(
            &other.join(format!("{added}/SKILL.md")),
            &format!("# {added} remote\n"),
        );
        git(&runner, &other, &["add", "-A"]).await;
        git(
            &runner,
            &other,
            &["commit", "-q", "-m", &format!("add {added}")],
        )
        .await;
        git(&runner, &other, &["push", "-q", "origin", "master"]).await;
    }
}

fn tree_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_file() {
            out.push((
                entry.path().strip_prefix(root).unwrap().to_path_buf(),
                fs::read(entry.path()).unwrap_or_default(),
            ));
        }
    }
    out.sort();
    out
}

#[test]
fn discover_skills_matches_top_level_and_nested_rules() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    write_file(&root.join("alpha/SKILL.md"), "# alpha");
    write_file(&root.join("container/nested/SKILL.md"), "# nested");
    write_file(&root.join("_trash/ignored/SKILL.md"), "# deleted");
    write_file(&root.join(".hidden/SKILL.md"), "# hidden");
    write_file(&root.join("node_modules/pkg/SKILL.md"), "# deps");
    fs::create_dir_all(root.join("empty-dir")).unwrap();
    let found = discover_git_skills(root);
    assert_eq!(found.top_level, vec!["alpha"]);
    assert_eq!(
        found.nested.get("container"),
        Some(&vec!["container/nested".to_string()])
    );
    assert!(!found.top_level.contains(&"_trash".to_string()));
    assert!(!found.top_level.contains(&".hidden".to_string()));
    assert!(!found.nested.contains_key("node_modules"));
}

#[tokio::test]
async fn git_source_registration_read_update_primary_and_conflict_resolution() {
    let pair = RepoPair::new().await;
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    assert_eq!(derive_id(&pair.work), "work");

    let dry = add_source(
        &runner,
        &paths,
        &pair.work,
        None,
        Some("Work"),
        true,
        true,
        &cancel,
    )
    .await
    .unwrap();
    assert!(dry.write.dry_run);
    assert!(!paths.git_sources_path().exists());

    let added = add_source(
        &runner,
        &paths,
        &pair.work,
        None,
        Some("Work"),
        true,
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(added.action, "added");
    assert_eq!(added.entry.as_ref().unwrap().id, "work");
    assert!(paths.git_sources_path().is_file());
    let sources = load_git_sources(&paths).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].path, pair.work.to_string_lossy());

    let duplicate = add_source(
        &runner, &paths, &pair.work, None, None, true, false, &cancel,
    )
    .await;
    assert!(duplicate.is_err());

    let updated = update_source(
        &runner,
        &paths,
        "work",
        Some("Renamed"),
        Some(false),
        None,
        false,
        &cancel,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(updated.entry.as_ref().unwrap().label, "Renamed");
    assert!(!updated.entry.as_ref().unwrap().enabled);

    let primary = set_primary_source(&paths, "work", false).unwrap().unwrap();
    assert!(primary.entry.as_ref().unwrap().primary);
    assert!(primary.entry.as_ref().unwrap().enabled);
    let sources = load_git_sources(&paths).unwrap();
    assert_eq!(primary_source(&sources).unwrap().id, "work");
    assert_eq!(
        unified_dir_from_sources(&paths, &sources),
        pair.work.to_path_buf()
    );

    let removed = remove_source(&paths, "work", false).unwrap().unwrap();
    assert!(!removed.dry_run);
    assert!(load_git_sources(&paths).unwrap().is_empty());
    assert!(pair.work.is_dir());

    let conflict_paths = installed_paths(temp.path());
    let flat = conflict_paths.data_root().join("git_sources.yaml");
    let nested = conflict_paths.data_root().join("data/git_sources.yaml");
    let flat_repo = pair.work.to_string_lossy();
    write_file(
        &flat,
        &format!(
            "schema_version: 1\nsources:\n  - id: flat\n    label: Flat\n    path: {flat_repo}\n    enabled: true\n"
        ),
    );
    write_file(
        &nested,
        &format!(
            "schema_version: 1\nsources:\n  - id: nested\n    label: Nested\n    path: {flat_repo}\n    enabled: true\n"
        ),
    );
    let resolution = git_sources_resolution(&conflict_paths);
    assert!(resolution.conflict);
    assert_eq!(resolution.path, flat);
    let loaded = load_git_sources(&conflict_paths).unwrap();
    assert_eq!(loaded[0].id, "flat");
}

#[tokio::test]
async fn git_inspect_pull_dirty_diverged_and_dry_run_are_worktree_safe() {
    let pair = RepoPair::new().await;
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    let discover = discover_git_source(&runner, &pair.work, &cancel).await;
    assert!(discover.is_git_repo);
    assert_eq!(discover.branch.as_deref(), Some("master"));
    assert_eq!(discover.skills, vec!["alpha", "beta"]);
    assert_eq!(discover.suggested_id.as_deref(), Some("work"));

    let inspect = inspect_source(&runner, &pair.work, true, &cancel).await;
    assert!(inspect.is_repo);
    assert_eq!(inspect.branch, "master");
    assert_eq!(inspect.upstream, "origin/master");
    assert_eq!(inspect.skill_count, 2);
    assert!(!inspect.dirty);
    assert_eq!(
        remote_url(&runner, &pair.work, "origin", &cancel).await,
        pair.bare.to_string_lossy()
    );

    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    add_source(
        &runner, &paths, &pair.work, None, None, true, false, &cancel,
    )
    .await
    .unwrap();
    let checked = check_git_sources(&runner, &paths, None, false, &cancel)
        .await
        .unwrap();
    assert_eq!(checked.summary.total, 1);
    assert_eq!(checked.summary.ok, 1);
    assert_eq!(checked.results[0].state, "current");

    pair.advance_remote("gamma").await;
    let behind = check_git_sources(&runner, &paths, None, true, &cancel)
        .await
        .unwrap();
    assert_eq!(behind.results[0].state, "behind");
    assert_eq!(behind.results[0].behind, 1);

    let before_tree = tree_snapshot(&pair.work);
    let before_head = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    let dry_pull = pull_source(
        &runner,
        "work",
        &pair.work,
        "origin",
        GitPullMode::FfOnly,
        true,
        &cancel,
    )
    .await;
    assert_eq!(dry_pull.state, "dry-run");
    assert_eq!(
        git(&runner, &pair.work, &["rev-parse", "HEAD"]).await,
        before_head
    );
    assert_eq!(tree_snapshot(&pair.work), before_tree);
    assert!(!pair.work.join("gamma").exists());

    let pulled = pull_source(
        &runner,
        "work",
        &pair.work,
        "origin",
        GitPullMode::FfOnly,
        false,
        &cancel,
    )
    .await;
    assert_eq!(pulled.state, "pulled");
    assert!(pair.work.join("gamma/SKILL.md").is_file());

    pair.advance_remote("delta").await;
    write_file(&pair.work.join("wip.txt"), "local work in progress");
    let dirty = pull_source(
        &runner,
        "work",
        &pair.work,
        "origin",
        GitPullMode::FfOnly,
        false,
        &cancel,
    )
    .await;
    assert_eq!(dirty.state, "dirty");
    assert!(pair.work.join("wip.txt").is_file());
    assert!(!pair.work.join("delta").exists());
    fs::remove_file(pair.work.join("wip.txt")).unwrap();

    pair.advance_remote("epsilon").await;
    write_file(&pair.work.join("local/SKILL.md"), "# local");
    git(&runner, &pair.work, &["add", "-A"]).await;
    git(&runner, &pair.work, &["commit", "-q", "-m", "local change"]).await;
    let diverged = pull_source(
        &runner,
        "work",
        &pair.work,
        "origin",
        GitPullMode::FfOnly,
        false,
        &cancel,
    )
    .await;
    assert_eq!(diverged.state, "diverged");
    assert!(pair.work.join("local/SKILL.md").is_file());
    assert!(!pair.work.join("epsilon").exists());

    let view = list_git_sources(&runner, &paths, true, &cancel)
        .await
        .unwrap();
    assert_eq!(view.total, 1);
    assert_eq!(view.enabled, 1);
    assert_eq!(view.sources[0].skills, 4);
    assert_eq!(summarize_git_sources(view.sources.clone(), None).total, 1);
}

#[tokio::test]
async fn commit_and_push_dry_run_have_zero_side_effects_then_real_operations_succeed() {
    let pair = RepoPair::new().await;
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    write_file(&pair.work.join("draft/SKILL.md"), "# draft");

    let before_head = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    let before_status = commit_status(&runner, &pair.work, &cancel).await;
    assert!(before_status.ok);
    assert!(before_status.dirty);
    assert!(before_status.counts.contains_key("untracked"));

    let dry_commit = commit_source(&runner, "work", &pair.work, "add draft", true, &cancel).await;
    assert_eq!(dry_commit.state, "dry-run");
    assert_eq!(
        git(&runner, &pair.work, &["rev-parse", "HEAD"]).await,
        before_head
    );
    assert!(commit_status(&runner, &pair.work, &cancel).await.dirty);

    let committed = commit_source(&runner, "work", &pair.work, "add draft", false, &cancel).await;
    assert_eq!(committed.state, "committed");
    assert_ne!(
        git(&runner, &pair.work, &["rev-parse", "HEAD"]).await,
        before_head
    );
    assert!(!commit_status(&runner, &pair.work, &cancel).await.dirty);

    let remote_before = git(&runner, &pair.bare, &["rev-parse", "master"]).await;
    let local_head = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    let dry_push = push_source(&runner, "work", &pair.work, "origin", true, &cancel).await;
    assert_eq!(dry_push.state, "dry-run");
    assert_eq!(dry_push.ahead, 1);
    assert_eq!(
        git(&runner, &pair.bare, &["rev-parse", "master"]).await,
        remote_before
    );

    let pushed = push_source(&runner, "work", &pair.work, "origin", false, &cancel).await;
    assert_eq!(pushed.state, "pushed");
    assert_eq!(
        git(&runner, &pair.bare, &["rev-parse", "master"]).await,
        local_head
    );

    let clone_target = pair._temp.path().join("cloned-after-push");
    let cloned = clone_source(
        &runner,
        &pair.bare.to_string_lossy(),
        &clone_target,
        Some("cloned"),
        None,
        Some(1),
        false,
        &cancel,
    )
    .await;
    assert_eq!(cloned.state, "cloned");
    assert!(clone_target.join("draft/SKILL.md").is_file());

    let dry_target = pair._temp.path().join("dry-clone");
    let dry_clone = clone_source(
        &runner,
        &pair.bare.to_string_lossy(),
        &dry_target,
        None,
        None,
        None,
        true,
        &cancel,
    )
    .await;
    assert_eq!(dry_clone.state, "dry-run");
    assert!(!dry_target.exists());
}

#[tokio::test]
async fn batch_commit_and_push_wrappers_respect_dry_run_and_custom_message() {
    let pair = RepoPair::new().await;
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    add_source(
        &runner,
        &paths,
        &pair.work,
        Some("work"),
        None,
        true,
        false,
        &cancel,
    )
    .await
    .unwrap();
    write_file(&pair.work.join("extra/SKILL.md"), "# extra");
    let head_before = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    let dry = commit_git_sources(&runner, &paths, Some("ignored dry message"), true, &cancel)
        .await
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.results[0].state, "dry-run");
    assert_eq!(
        git(&runner, &pair.work, &["rev-parse", "HEAD"]).await,
        head_before
    );

    let committed = commit_git_sources(
        &runner,
        &paths,
        Some("feat: custom message"),
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(committed.results[0].state, "committed");
    assert_eq!(
        git(&runner, &pair.work, &["log", "-1", "--pretty=%s"]).await,
        "feat: custom message"
    );
    let dry_push = push_git_sources(&runner, &paths, Some("work"), true, &cancel)
        .await
        .unwrap();
    assert_eq!(dry_push.results[0].state, "dry-run");
    assert_eq!(
        git(&runner, &pair.bare, &["rev-parse", "master"]).await,
        head_before
    );
    let pushed = push_git_sources(&runner, &paths, Some("work"), false, &cancel)
        .await
        .unwrap();
    assert_eq!(pushed.results[0].state, "pushed");

    let mut second = load_git_sources(&paths).unwrap();
    second.push(sms_skills::sources::GitSourceEntry {
        id: "disabled".to_string(),
        label: "Disabled".to_string(),
        path: pair.work.to_string_lossy().into_owned(),
        enabled: false,
        primary: false,
    });
    save_git_sources(&paths, &second, false).unwrap();
    let batch = run_on_all(
        &runner,
        &paths,
        "check",
        &GitSyncOptions {
            refresh: false,
            ..GitSyncOptions::default()
        },
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(batch.summary.total, 1);
    assert_eq!(batch.results[0].id, "work");
}

#[tokio::test]
async fn repo_snapshot_classifies_repo_outdated_current_unknown_and_filters_machine_local() {
    let pair = RepoPair::new().await;
    let runner = SystemProcessRunner::new();
    let cancel = CancellationToken::new();
    let known = vec!["alpha".to_string(), "beta".to_string()];
    let initial = repo_snapshot(&runner, &pair.work, &known, false, &cancel).await;
    assert!(initial.ok);
    assert_eq!(initial.upstream.as_deref(), Some("origin/master"));
    assert!(initial.changed.is_empty());
    assert_eq!(classify_repo_skill("alpha", &initial).0, "current");

    let base = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    write_file(&pair.work.join("alpha/SKILL.md"), "# alpha v2\n");
    git(&runner, &pair.work, &["add", "-A"]).await;
    git(
        &runner,
        &pair.work,
        &["commit", "-q", "-m", "upstream alpha"],
    )
    .await;
    let tip = git(&runner, &pair.work, &["rev-parse", "HEAD"]).await;
    git(
        &runner,
        &pair.work,
        &["update-ref", "refs/remotes/origin/master", &tip],
    )
    .await;
    git(&runner, &pair.work, &["reset", "-q", "--hard", &base]).await;
    let changed = repo_snapshot(&runner, &pair.work, &known, false, &cancel).await;
    assert!(changed.ok);
    assert!(changed.changed.contains("alpha"));
    assert!(!changed.changed.contains("beta"));
    let (state, note, remote_time) = classify_repo_skill("alpha", &changed);
    assert_eq!(state, "repo_outdated");
    assert!(note.contains("origin/master"));
    assert!(remote_time.is_some());
    assert_eq!(classify_repo_skill("beta", &changed).0, "current");

    git(
        &runner,
        &pair.work,
        &["update-ref", "refs/remotes/origin/master", &base],
    )
    .await;
    write_file(&pair.work.join("alpha/SKILL.md"), "# local dirty\n");
    let dirty = repo_snapshot(&runner, &pair.work, &known, false, &cancel).await;
    assert!(dirty.ok);
    assert!(dirty.dirty.contains("alpha"));
    let (state, note, _) = classify_repo_skill("alpha", &dirty);
    assert_eq!(state, "current");
    assert!(note.contains("未提交"));
    assert!(note.contains("不影响版本结论"));

    git(&runner, &pair.work, &["checkout", "--", "alpha/SKILL.md"]).await;
    git(
        &runner,
        &pair.work,
        &["update-ref", "-d", "refs/remotes/origin/master"],
    )
    .await;
    let missing = repo_snapshot(&runner, &pair.work, &known, false, &cancel).await;
    assert!(!missing.ok);
    assert!(missing.error.contains("origin/master"));
    assert_eq!(classify_repo_skill("alpha", &missing).0, "unknown");

    let (kept, dropped) = filter_machine_local(&[
        "alpha/_skillhub_meta.json".to_string(),
        "alpha/SKILL.md.bak-20261222".to_string(),
        "beta/real.md".to_string(),
        "gamma/{old.md => new.md}".to_string(),
    ]);
    assert_eq!(
        dropped,
        vec!["alpha/_skillhub_meta.json", "alpha/SKILL.md.bak-20261222"]
    );
    assert_eq!(kept, vec!["beta/real.md", "gamma/{old.md => new.md}"]);
    let known_set: BTreeSet<String> = ["alpha", "beta", "gamma"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let dirs = top_dirs_from_diff(
        &[
            "alpha/{old.md => new.md}".to_string(),
            "LICENSE".to_string(),
            "_core/x.md".to_string(),
            "alpha/SKILL.md".to_string(),
        ],
        &known_set,
    );
    assert_eq!(dirs, BTreeSet::from(["alpha".to_string()]));

    let plain = tempdir().unwrap();
    assert!(!is_git_repo(&runner, plain.path(), &cancel).await);
}

#[test]
fn npx_manifest_fixed_version_arguments_and_fallback_validation() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../parity/tool_versions.json")).unwrap();
    assert_eq!(manifest["npm"]["skills"]["spec"], SKILLS_PACKAGE_SPEC);
    assert_eq!(manifest["npm"]["skills"]["integrity"], SKILLS_NPM_INTEGRITY);
    assert_eq!(manifest["npm"]["skills"]["registry"], SKILLS_NPM_REGISTRY);
    assert_eq!(SKILLS_PACKAGE_SPEC, "skills@1.12.1");

    let args = vec!["find".to_string(), "react".to_string()];
    let spec = build_npx_skills_process("npx", &args).unwrap();
    assert_eq!(spec.program, "npx");
    assert_eq!(spec.args, vec!["-y", "skills@1.12.1", "find", "react"]);
    assert_eq!(spec.env, EnvPolicy::minimal());
    assert_eq!(spec.timeout, Duration::from_secs(180));

    for rejected in [
        vec!["check".to_string()],
        vec!["update".to_string()],
        vec!["remove".to_string(), "demo".to_string()],
        vec!["find".to_string(), "react;rm".to_string()],
        vec![
            "add".to_string(),
            "https://github.com/example/synthetic.git".to_string(),
            "--evil".to_string(),
        ],
        vec![
            "add".to_string(),
            "https://example.invalid/owner/repo".to_string(),
        ],
    ] {
        assert!(
            validate_npx_skills_args(&rejected).is_err(),
            "should reject {rejected:?}"
        );
    }
    for accepted in [
        vec!["find".to_string(), "react".to_string()],
        vec![
            "find".to_string(),
            "react".to_string(),
            "--owner".to_string(),
            "example-owner".to_string(),
        ],
        vec!["list".to_string(), "-g".to_string(), "--json".to_string()],
        vec![
            "add".to_string(),
            "https://github.com/example/synthetic.git".to_string(),
            "-g".to_string(),
            "-y".to_string(),
        ],
        vec![
            "add".to_string(),
            "example/synthetic@demo".to_string(),
            "--skill".to_string(),
            "*".to_string(),
            "--agent".to_string(),
            "codex,cursor".to_string(),
        ],
    ] {
        validate_npx_skills_args(&accepted).unwrap_or_else(|error| {
            panic!("should accept {accepted:?}: {error}");
        });
    }

    for valid in [
        "https://github.com/example/synthetic.git",
        "git@github.com:example/synthetic.git",
        "ssh://git@github.com/example/synthetic.git",
        "example/synthetic",
        "example/synthetic@demo",
    ] {
        validate_install_source_value(valid).unwrap_or_else(|error| {
            panic!("should accept {valid}: {error}");
        });
    }
    for invalid in [
        "",
        "https://example.invalid/example/synthetic",
        "https://github.com/example/synthetic?bad=1",
        "https://github.com/example/synthetic/../escape",
        "example/synthetic@../bad",
        "owner/repo/extra",
    ] {
        assert!(
            validate_install_source_value(invalid).is_err(),
            "should reject {invalid}"
        );
    }
}

#[tokio::test]
async fn injected_process_runner_parses_fallback_output_and_rejects_unsafe_commands() {
    let process = FakeProcessRunner::new();
    process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"found\n".to_vec()],
        ..ScriptedProcessSpec::default()
    });
    let output = run_npx_skills(
        &process,
        &["find".to_string(), "demo".to_string()],
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(output.status, Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "found\n");
    assert_eq!(process.records().len(), 1);

    let invalid = run_npx_skills(&process, &["check".to_string()], &CancellationToken::new()).await;
    assert!(invalid.is_err());
    assert_eq!(process.records().len(), 1);

    let valid_stdout = concat!(
        "\x1b[38;5;145mUpdating demo…\x1b[0m\n\n",
        "\x1b[38;5;102m1 skill(s) cannot be checked automatically:\x1b[0m\n",
        "  \x1b[38;5;145m•\x1b[0m demo \x1b[38;5;102m(Private or deleted repo)\x1b[0m\n",
        "    \x1b[38;5;102mTo update: \x1b[38;5;145mnpx skills add https://github.com/example/synthetic.git -g -y\x1b[0m\n"
    );
    let parsed = parse_upgrade_failure(valid_stdout).unwrap();
    assert!(parsed.failure.contains("demo"));
    assert!(parsed.failure.contains("Private or deleted repo"));
    assert_eq!(
        parsed.fallback_args,
        vec![
            "add",
            "https://github.com/example/synthetic.git",
            "-g",
            "-y"
        ]
    );
    let fallback_spec =
        build_npx_skills_process("npx", &parsed.fallback_args).expect("validated fallback");
    assert_eq!(fallback_spec.args[0], "-y");
    assert_eq!(fallback_spec.args[1], "skills@1.12.1");

    assert_eq!(
        parse_upgrade_failure("All skills up to date").unwrap(),
        Default::default()
    );
    assert_eq!(parse_upgrade_failure("").unwrap(), Default::default());
    for unsafe_hint in [
        "1 skill(s) cannot be checked automatically:\n  • demo (gone)\n    To update: npx skills remove https://github.com/example/synthetic.git\n",
        "1 skill(s) cannot be checked automatically:\n  • demo (gone)\n    To update: npx skills add https://example.invalid/example/synthetic -g -y\n",
        "1 skill(s) cannot be checked automatically:\n  • demo (gone)\n    To update: npx skills add https://github.com/example/synthetic.git -g --force\n",
    ] {
        assert!(parse_upgrade_failure(unsafe_hint).is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn npx_execution_exposes_sibling_node_directory_through_foundation() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempdir().unwrap();
    let bin = temp.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let node = bin.join("node");
    fs::write(&node, "#!/bin/sh\necho same-dir-node\n").unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o755)).unwrap();
    let npx = bin.join("npx");
    fs::write(&npx, "#!/bin/sh\necho \"args:$*\"\necho \"node:$(node)\"\n").unwrap();
    fs::set_permissions(&npx, fs::Permissions::from_mode(0o755)).unwrap();
    let runner = SystemProcessRunner::new();
    let output = run_npx_skills_with_program(
        &runner,
        &npx.to_string_lossy(),
        &["find".to_string(), "demo".to_string()],
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(output.status, Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("args:-y skills@1.12.1 find demo"));
    assert!(stdout.contains("node:same-dir-node"));
}

#[test]
fn provenance_and_well_known_helpers_use_temporary_lock_and_local_files() {
    let temp = tempdir().unwrap();
    let lock_path = temp.path().join(".skill-lock.json");
    write_file(
        &lock_path,
        &json!({
            "version": 3,
            "skills": {
                "alpha": {
                    "source": "example/synthetic",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "sourceType": "github",
                    "installedAt": "2026-12-01T00:00:00Z",
                    "updatedAt": "2026-12-02T00:00:00Z"
                },
                "beta": {
                    "source": "example/synthetic",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "sourceType": "github",
                    "installedAt": "2026-12-03T00:00:00Z",
                    "updatedAt": "2026-12-04T00:00:00Z"
                }
            }
        })
        .to_string(),
    );
    let rows = read_skills(&lock_path);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].name, "alpha");
    let payload = provenance_payload(&lock_path, Some(3));
    assert_eq!(payload.summary.recorded, 2);
    assert_eq!(payload.summary.unrecorded, Some(1));
    assert!(!payload.summary.complete.unwrap());

    let skill_dir = temp.path().join("alpha");
    write_file(&skill_dir.join("SKILL.md"), "# alpha\n");
    let local_bytes = fs::read(skill_dir.join("SKILL.md")).unwrap();
    let current = compare_skill_with("alpha", &skill_dir, "https://example.invalid", |_| {
        Some(local_bytes.clone())
    });
    assert_eq!(current.state, "current");
    let outdated = compare_skill_with("alpha", &skill_dir, "https://example.invalid", |_| {
        Some(b"# alpha v2\n".to_vec())
    });
    assert_eq!(outdated.state, "outdated");
    let unknown = compare_skill_with("alpha", &skill_dir, "https://example.invalid", |_| None);
    assert_eq!(unknown.state, "unknown");
}
