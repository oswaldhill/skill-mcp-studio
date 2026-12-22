use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use serde_json::{json, Value};
use sms_config::{set_market_source, MarketSource};
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::process::{ProcessSpec, ScriptedProcessSpec};
use sms_foundation::{
    CancellationToken, EnvPolicy, FakeClock, FakeHttpClient, FakeProcessRunner, ProcessRunner,
    ReqwestHttpClient, SystemProcessRunner,
};
use sms_skills::market::{
    classify_install_source, detect_backend, detect_conflicts, featured, invalidate_check_cache,
    list_installed, missing_registrations, parse_preview_skills, plan_install, plan_install_repo,
    plan_repo_preview, plan_upgrade, prune_missing_registrations, read_sources, strip_ansi,
    verify_installed, verify_removed, MarketOperationPlan, MarketUpdateState, SkillMarket,
};
use sms_skills::provenance::default_lock_path;
use sms_skills::version::{load_version_records, skill_dir};
use tempfile::tempdir;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn fixed_now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 22, 4, 0, 0)
        .single()
        .unwrap()
}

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

fn write_skill(skills_root: &Path, name: &str, frontmatter: &str) {
    let dir = skills_root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\n{frontmatter}\n---\n\nbody\n"),
    )
    .unwrap();
}

fn write_lock(paths: &AppPaths, payload: Value) {
    let lock = default_lock_path(paths.home_root());
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(lock, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
}

fn stdout_script(stdout: &str) -> ScriptedProcessSpec {
    ScriptedProcessSpec {
        stdout_chunks: vec![stdout.as_bytes().to_vec()],
        ..ScriptedProcessSpec::default()
    }
}

fn exit_script(code: i32, stdout: &str, stderr: &str) -> ScriptedProcessSpec {
    ScriptedProcessSpec {
        stdout_chunks: vec![stdout.as_bytes().to_vec()],
        stderr_chunks: vec![stderr.as_bytes().to_vec()],
        exit_status: code,
        ..ScriptedProcessSpec::default()
    }
}

async fn git(runner: &SystemProcessRunner, cwd: &Path, args: &[&str]) -> String {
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

async fn create_five_state_fixture(paths: &AppPaths) {
    let skills = skill_dir(paths);
    fs::create_dir_all(&skills).unwrap();
    let runner = SystemProcessRunner::new();
    git(&runner, &skills, &["init", "-q", "-b", "master"]).await;
    git(&runner, &skills, &["config", "user.name", "Tester"]).await;
    git(
        &runner,
        &skills,
        &["config", "user.email", "tester@example.invalid"],
    )
    .await;
    write_skill(&skills, "a_outdated", "name: a_outdated\nversion: 1.0.0");
    write_skill(&skills, "b_current", "name: b_current\nversion: 2.0.0");
    write_skill(&skills, "c_unknown", "name: c_unknown\nversion: 0.1.0");
    write_skill(&skills, "z_repo", "name: z_repo\nversion: 1.0.0");
    git(&runner, &skills, &["add", "-A"]).await;
    git(&runner, &skills, &["commit", "-q", "-m", "initial"]).await;
    let base = git(&runner, &skills, &["rev-parse", "HEAD"]).await;
    git(
        &runner,
        &skills,
        &["update-ref", "refs/remotes/origin/master", &base],
    )
    .await;
    write_skill(&skills, "z_repo", "name: z_repo\nversion: 1.1.0");
    git(&runner, &skills, &["add", "-A"]).await;
    git(
        &runner,
        &skills,
        &["commit", "-q", "-m", "upstream repo change"],
    )
    .await;
    let tip = git(&runner, &skills, &["rev-parse", "HEAD"]).await;
    git(
        &runner,
        &skills,
        &["update-ref", "refs/remotes/origin/master", &tip],
    )
    .await;
    git(&runner, &skills, &["reset", "-q", "--hard", &base]).await;

    write_lock(
        paths,
        json!({
            "version": 3,
            "skills": {
                "a_outdated": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "skillPath": "skills/a_outdated/SKILL.md",
                    "updatedAt": "2026-01-01T00:00:00Z"
                },
                "b_current": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "skillPath": "skills/b_current/SKILL.md",
                    "updatedAt": "2026-01-01T00:00:00Z"
                },
                "c_unknown": {
                    "source": null,
                    "sourceType": "local",
                    "updatedAt": "2026-01-01T00:00:00Z"
                },
                "ghost": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "skillPath": "skills/ghost/SKILL.md",
                    "updatedAt": "2026-01-01T00:00:00Z"
                }
            }
        }),
    );
}

#[tokio::test]
async fn market_sources_read_config_only_and_backend_uses_injected_runner() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let default_report = read_sources(&paths).unwrap();
    assert!(default_report.fallback);
    assert_eq!(
        default_report
            .view
            .sources
            .iter()
            .map(|source| source.id.as_str())
            .collect::<Vec<_>>(),
        vec!["skills-sh"]
    );
    assert!(default_report.view.sources[0].builtin);

    set_market_source(
        &paths,
        MarketSource {
            id: "synthetic-hub".to_string(),
            label: "Synthetic Hub".to_string(),
            kind: "github-repo".to_string(),
            url: Some("https://github.com/example/synthetic".to_string()),
            enabled: true,
        },
        false,
    )
    .unwrap();
    assert!(paths.market_sources_path().is_file());
    let configured = read_sources(&paths).unwrap();
    assert!(!configured.fallback);
    let ids: Vec<&str> = configured
        .view
        .sources
        .iter()
        .map(|source| source.id.as_str())
        .collect();
    assert_eq!(ids, vec!["skills-sh", "synthetic-hub"]);
    for forbidden in ["qwenwork", "enterprise", "mcp", "dsh"] {
        assert!(!ids.iter().any(|id| id.contains(forbidden)));
    }

    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(stdout_script("Usage: skills"));
    let http = Arc::new(FakeHttpClient::new());
    let clock = Arc::new(FakeClock::new(fixed_now()));
    let market = SkillMarket::new(paths.clone(), http.clone(), process.clone(), clock);
    let report = market
        .market_sources(&CancellationToken::new())
        .await
        .unwrap();
    let backend = report.backend.unwrap();
    assert!(backend.available);
    assert_eq!(backend.npx_path.as_deref(), Some("npx"));
    assert!(backend.reason.is_empty());
    assert_eq!(process.records().len(), 1);

    let missing = Arc::new(FakeProcessRunner::new());
    missing.push_script(exit_script(127, "", "npx not found"));
    let status = detect_backend(missing.as_ref(), &CancellationToken::new()).await;
    assert!(!status.available);
    assert!(status.reason.contains("npx"));
}

#[test]
fn install_classification_plans_preview_and_conflict_detection() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(&skill_dir(&paths), "alpha", "name: alpha\nversion: 1.0.0");

    let raw = concat!(
        "\x1b[38;5;102mInstall with\x1b[0m npx skills add <owner/repo@skill>\n\n",
        "\x1b[38;5;145mexample-owner/synthetic@alpha\x1b[0m \x1b[36m736.1K installs\x1b[0m\n",
        "\x1b[38;5;102m└ https://skills.example.invalid/example-owner/synthetic/alpha\x1b[0m\n"
    );
    let clean = strip_ansi(raw);
    assert!(!clean.contains('\u{1b}'));
    assert!(clean.contains("example-owner/synthetic@alpha 736.1K installs"));
    assert!(strip_ansi("hello world") == "hello world");

    for input in [
        "https://github.com/example/synthetic.git",
        "git@github.com:example/synthetic.git",
        "ssh://git@github.com/example/synthetic.git",
        "https://github.com/example/synthetic/tree/main/skills/demo",
    ] {
        let classified = classify_install_source(input);
        assert!(classified.ok, "{input}: {}", classified.reason);
        assert_eq!(classified.kind, "github");
        assert_eq!(classified.owner.as_deref(), Some("example"));
        assert_eq!(classified.repo.as_deref(), Some("synthetic"));
        assert_eq!(
            classified.canonical.as_deref(),
            Some("https://github.com/example/synthetic")
        );
    }
    assert_eq!(
        classify_install_source("https://github.com/example/synthetic/tree/main/skills/demo")
            .subpath,
        "skills/demo"
    );
    let package = classify_install_source("example/synthetic@demo");
    assert!(package.ok);
    assert_eq!(package.kind, "package");
    for rejected in [
        "",
        "https://example.invalid/example/synthetic",
        "example/synthetic --force",
        "https://github.com/example/synthetic/../escape",
    ] {
        let result = classify_install_source(rejected);
        assert!(!result.ok, "{rejected} should be rejected");
        assert_eq!(result.kind, "rejected");
    }

    let install = plan_install("example/synthetic@demo");
    assert!(install.ok);
    assert_eq!(
        install.argv,
        vec!["add", "example/synthetic@demo", "-g", "-y"]
    );
    let pinned = install.pinned_argv().unwrap();
    assert_eq!(&pinned[..2], ["-y", "skills@1.12.1"]);
    assert_eq!(&pinned[2..], install.argv.as_slice());

    let preview_plan = plan_repo_preview("https://github.com/example/synthetic.git");
    assert!(preview_plan.ok);
    assert_eq!(preview_plan.argv[0], "add");
    assert_eq!(preview_plan.argv[1], "https://github.com/example/synthetic");
    assert_eq!(preview_plan.argv[2], "-l");
    assert!(!plan_install_repo("https://github.com/example/synthetic", &[], false, &[]).ok);
    assert!(
        !plan_install_repo(
            "https://github.com/example/synthetic",
            &["alpha".to_string()],
            true,
            &[]
        )
        .ok
    );
    let repo_install = plan_install_repo(
        "https://github.com/example/synthetic",
        &["alpha".to_string(), "beta".to_string()],
        false,
        &["codex".to_string()],
    );
    assert!(repo_install.ok);
    assert!(repo_install.argv.contains(&"alpha,beta".to_string()));
    assert!(repo_install.argv.contains(&"codex".to_string()));

    let preview_raw = concat!(
        "\x1b[38;5;102m◇  Found 2 skills\x1b[0m\n",
        "│\n",
        "◇  Available Skills\n",
        "│\n",
        "│    alpha\n",
        "│      Synthetic description text\n",
        "│\n",
        "│    beta\n"
    );
    let preview = parse_preview_skills(&paths, preview_raw);
    assert!(preview.ok);
    assert_eq!(preview.declared_count, 2);
    assert_eq!(preview.parsed_count, 2);
    assert_eq!(preview.installed_count, 1);
    assert_eq!(preview.new_count, 1);
    assert!(preview.skills[0].installed);
    assert_eq!(
        preview.skills[0].description.as_deref(),
        Some("Synthetic description text")
    );
    assert!(!preview.skills[1].installed);

    let empty = parse_preview_skills(&paths, "   ");
    assert!(!empty.ok);
    assert!(!empty.reason.is_empty());
    let none = parse_preview_skills(&paths, "◇ Available Skills\n│\n");
    assert!(!none.ok);
    assert!(none.reason.contains("没有技能"));

    let conflicts = detect_conflicts(&paths, &["alpha".to_string(), "beta".to_string()]);
    assert!(conflicts.has_conflict);
    assert_eq!(conflicts.conflicts, vec!["alpha"]);
    assert_eq!(conflicts.missing, vec!["beta"]);
    let installed = verify_installed(&paths, &["alpha".to_string(), "beta".to_string()]);
    assert!(!installed.ok);
    assert_eq!(installed.present, vec!["alpha"]);
    assert_eq!(installed.missing, vec!["beta"]);
    let removed = verify_removed(&paths, &["alpha".to_string()]);
    assert!(!removed.ok);
    assert_eq!(removed.remaining, vec!["alpha"]);
}

#[tokio::test]
async fn search_preview_and_featured_use_injected_process_runner() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(&skill_dir(&paths), "alpha", "name: alpha\nversion: 1.0.0");
    let process = Arc::new(FakeProcessRunner::new());
    process.push_script(stdout_script(
        "a/one@first 10K installs\n└ https://skills.example.invalid/a/one/first\n\n\
         b/two@no-url 5K installs\n\n\
         c/three@third 1K installs\n└ https://skills.example.invalid/c/three/third\n",
    ));
    let http = Arc::new(FakeHttpClient::new());
    let clock = Arc::new(FakeClock::new(fixed_now()));
    let market = SkillMarket::new(paths.clone(), http.clone(), process.clone(), clock.clone());
    let search = market
        .search("react hooks", None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(search.results.len(), 3);
    assert_eq!(search.results[0].package, "a/one@first");
    assert_eq!(search.results[0].installs_count, 10_000);
    assert_eq!(
        search.results[0].url.as_deref(),
        Some("https://skills.example.invalid/a/one/first")
    );
    assert!(search.results[1].url.is_none());
    assert_eq!(search.results[2].package, "c/three@third");
    assert_eq!(process.records().len(), 1);

    process.push_script(exit_script(1, "", "boom"));
    let failed = market
        .search("x", None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(failed.results.is_empty());
    assert!(failed.reason.contains("boom"));

    let empty_process = Arc::new(FakeProcessRunner::new());
    let empty_market = SkillMarket::new(
        paths.clone(),
        http.clone(),
        empty_process.clone(),
        clock.clone(),
    );
    let empty = empty_market
        .search("   ", None, &CancellationToken::new())
        .await
        .unwrap();
    assert!(empty.results.is_empty());
    assert!(empty.reason.contains("为空"));
    assert!(empty_process.records().is_empty());

    process.push_script(stdout_script(
        "◇  Found 2 skills\n│    alpha\n│      First description\n│    beta\n",
    ));
    let preview = market
        .preview_install(
            "https://github.com/example/synthetic.git",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(preview.ok);
    assert_eq!(preview.source, "https://github.com/example/synthetic");
    assert_eq!(preview.installed_count, 1);
    assert_eq!(preview.new_count, 1);

    let featured_process = Arc::new(FakeProcessRunner::new());
    featured_process.push_script(stdout_script(
        "shared/kit@one 10K installs\n└ https://skills.example.invalid/shared/kit/one\n",
    ));
    featured_process.push_script(stdout_script(
        "shared/kit@one 20K installs\n└ https://skills.example.invalid/shared/kit/one\n\
         other/tools@two 5K installs\n└ https://skills.example.invalid/other/tools/two\n",
    ));
    featured_process.push_script(stdout_script("No skills found for \"agent\"\n"));
    let featured_market =
        SkillMarket::new(paths.clone(), http.clone(), featured_process.clone(), clock);
    let featured_report = featured(&featured_market, 10, true, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(featured_report.results.len(), 2);
    assert_eq!(featured_report.results[0].package, "shared/kit@one");
    assert_eq!(featured_report.results[0].installs_count, 20_000);
    assert_eq!(featured_report.unique, 2);
    assert!(!featured_report.cache_hit);
    assert_eq!(featured_process.records().len(), 3);
}

#[test]
fn upgrade_plans_reject_empty_and_path_traversal_names() {
    assert!(!plan_upgrade(&[]).ok);
    assert!(!plan_upgrade(&["../escape".to_string()]).ok);
    let plan = plan_upgrade(&[" alpha ".to_string(), "".to_string(), "beta".to_string()]);
    assert!(plan.ok);
    assert_eq!(plan.names, vec!["alpha", "beta"]);
    assert_eq!(plan.argv, vec!["update", "alpha", "beta", "-g", "-y"]);
}

#[tokio::test]
async fn dry_run_install_writes_nothing_and_real_install_records_version() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = installed_paths(root);
    let process = Arc::new(FakeProcessRunner::new());
    let http = Arc::new(FakeHttpClient::new());
    let clock = Arc::new(FakeClock::new(fixed_now()));
    let market = SkillMarket::new(paths.clone(), http, process.clone(), clock);
    let cancel = CancellationToken::new();

    let dry = market
        .install_market_skill("example/synthetic@demo", &[], false, true, &cancel)
        .await
        .unwrap();
    assert!(dry.ok);
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(&dry.command[..2], ["-y", "skills@1.12.1"]);
    assert!(dry.command.contains(&"add".to_string()));
    assert!(dry.command.contains(&"example/synthetic@demo".to_string()));
    assert!(process.records().is_empty());
    assert!(!paths.market_check_cache_path().exists());
    assert!(!paths.skill_versions_path().exists());
    assert!(!skill_dir(&paths).exists());

    let unconfirmed = market
        .install_market_skill("example/synthetic@demo", &[], false, false, &cancel)
        .await
        .unwrap();
    assert!(!unconfirmed.ok);
    assert!(process.records().is_empty());

    let invalid = market
        .install_market_skill("https://example.invalid/a/b", &[], true, true, &cancel)
        .await
        .unwrap();
    assert!(!invalid.ok);
    assert!(process.records().is_empty());

    write_skill(&skill_dir(&paths), "demo", "name: demo\nversion: 2.0.0");
    write_file(&paths.market_check_cache_path(), "{\"stale\":true}\n");
    process.push_script(stdout_script("installed demo\n"));
    let real = market
        .install_market_skill("example/synthetic@demo", &[], true, false, &cancel)
        .await
        .unwrap();
    assert!(real.ok);
    assert!(!real.dry_run);
    assert!(real.applied);
    assert_eq!(real.exit_code, Some(0));
    assert_eq!(real.verify.as_ref().unwrap().present, vec!["demo"]);
    assert_eq!(real.versions_written, 1);
    assert_eq!(process.records().len(), 1);
    let records = load_version_records(&paths);
    assert_eq!(records["demo"].version, "2.0.0");
    assert_eq!(
        records["demo"].source.as_deref(),
        Some("example/synthetic@demo")
    );
    assert!(!paths.market_check_cache_path().exists());

    let temp_missing = tempdir().unwrap();
    let missing_paths = installed_paths(temp_missing.path());
    let missing_process = Arc::new(FakeProcessRunner::new());
    missing_process.push_script(stdout_script("done\n"));
    let missing_market = SkillMarket::new(
        missing_paths.clone(),
        Arc::new(FakeHttpClient::new()),
        missing_process,
        Arc::new(FakeClock::new(fixed_now())),
    );
    let missing = missing_market
        .install_market_skill("example/synthetic@ghost", &[], true, false, &cancel)
        .await
        .unwrap();
    assert!(!missing.ok);
    assert!(missing.stderr.contains("未找到安装结果"));
    assert!(!missing_paths.skill_versions_path().exists());
}

#[tokio::test]
async fn five_states_and_one_hour_cache_force_and_damaged_cache_recovery() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = installed_paths(root);
    create_five_state_fixture(&paths).await;
    let http = Arc::new(FakeHttpClient::new());
    let push_remote_versions = || {
        http.push_response(200, "---\nname: a_outdated\nversion: 1.2.0\n---\n");
        http.push_response(200, "---\nname: b_current\nversion: 2.0.0\n---\n");
    };
    push_remote_versions();
    let process = Arc::new(SystemProcessRunner::new());
    let clock = Arc::new(FakeClock::new(fixed_now()));
    let market = SkillMarket::new(paths.clone(), http.clone(), process, clock.clone())
        .with_api_base("https://api.example.invalid")
        .with_raw_base("https://raw.example.invalid");
    let cancel = CancellationToken::new();

    let first = market
        .check_updates(None, false, false, &cancel)
        .await
        .unwrap();
    assert_eq!(first.kind, "market-check");
    assert_eq!(first.checked_at, fixed_now());
    assert!(!first.cache_hit);
    let by_name: BTreeMap<&str, &sms_skills::market::MarketUpdateRow> = first
        .updates
        .iter()
        .map(|row| (row.name.as_str(), row))
        .collect();
    assert_eq!(by_name["a_outdated"].state, MarketUpdateState::Outdated);
    assert_eq!(
        by_name["a_outdated"].remote_version.as_deref(),
        Some("1.2.0")
    );
    assert_eq!(by_name["b_current"].state, MarketUpdateState::Current);
    assert_eq!(by_name["c_unknown"].state, MarketUpdateState::Unknown);
    assert_eq!(by_name["ghost"].state, MarketUpdateState::Missing);
    assert_eq!(by_name["z_repo"].state, MarketUpdateState::RepoOutdated);
    assert!(by_name["z_repo"].note.contains("origin/master"));
    assert_eq!(first.summary.total, 5);
    assert_eq!(first.summary.outdated, 1);
    assert_eq!(first.summary.current, 1);
    assert_eq!(first.summary.unknown, 1);
    assert_eq!(first.summary.missing, 1);
    assert_eq!(first.summary.repo_outdated, 1);
    assert!(paths.market_check_cache_path().is_file());
    assert_eq!(http.requests().len(), 2);

    let cached = market
        .check_updates(None, false, false, &cancel)
        .await
        .unwrap();
    assert!(cached.cache_hit);
    assert_eq!(cached.updates.len(), 5);
    assert_eq!(http.requests().len(), 2);
    let filtered = market
        .check_updates(Some(&["ghost".to_string()]), false, false, &cancel)
        .await
        .unwrap();
    assert!(filtered.cache_hit);
    assert_eq!(filtered.updates.len(), 1);
    assert_eq!(filtered.updates[0].state, MarketUpdateState::Missing);
    assert_eq!(filtered.summary.total, 1);
    assert_eq!(filtered.summary.missing, 1);
    assert_eq!(http.requests().len(), 2);

    clock.advance(ChronoDuration::minutes(59));
    let within_ttl = market
        .check_updates(None, false, false, &cancel)
        .await
        .unwrap();
    assert!(within_ttl.cache_hit);
    assert_eq!(http.requests().len(), 2);

    clock.advance(ChronoDuration::minutes(2));
    push_remote_versions();
    let expired = market
        .check_updates(None, false, false, &cancel)
        .await
        .unwrap();
    assert!(!expired.cache_hit);
    assert_eq!(expired.summary.repo_outdated, 1);
    assert_eq!(http.requests().len(), 4);

    push_remote_versions();
    let forced = market
        .check_updates(None, true, false, &cancel)
        .await
        .unwrap();
    assert!(!forced.cache_hit);
    assert_eq!(http.requests().len(), 6);

    write_file(&paths.market_check_cache_path(), "{not-json");
    push_remote_versions();
    let recovered = market
        .check_updates(None, false, false, &cancel)
        .await
        .unwrap();
    assert!(!recovered.cache_hit);
    assert_eq!(http.requests().len(), 8);
    let cache_bytes = fs::read(paths.market_check_cache_path()).unwrap();
    let cache_value: Value = serde_json::from_slice(&cache_bytes).unwrap();
    assert_eq!(cache_value["kind"], "market-check");
    assert_eq!(cache_value["schema_version"], 1);
}

#[tokio::test]
async fn empty_rate_limited_and_well_known_checks_handle_cache_and_http_correctly() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(
        &skill_dir(&paths),
        "limited",
        "name: limited\nversion: 1.0.0",
    );
    write_lock(
        &paths,
        json!({
            "version": 3,
            "skills": {
                "limited": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git"
                }
            }
        }),
    );
    let http = FakeHttpClient::new();
    http.push_response(403, "{\"message\":\"API rate limit exceeded\"}");
    let market = SkillMarket::new(
        paths.clone(),
        Arc::new(http),
        Arc::new(FakeProcessRunner::new()),
        Arc::new(FakeClock::new(fixed_now())),
    )
    .with_api_base("https://api.example.invalid")
    .with_raw_base("https://raw.example.invalid");
    let report = market
        .check_updates(None, true, false, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.updates.len(), 1);
    assert_eq!(report.updates[0].state, MarketUpdateState::Unknown);
    assert!(report.summary.rate_limited);
    assert!(report.summary.hint.as_deref().unwrap().contains("60"));
    assert!(!paths.market_check_cache_path().exists());

    let empty_temp = tempdir().unwrap();
    let empty_paths = installed_paths(empty_temp.path());
    let empty_http = Arc::new(FakeHttpClient::new());
    let empty_market = SkillMarket::new(
        empty_paths.clone(),
        empty_http.clone(),
        Arc::new(FakeProcessRunner::new()),
        Arc::new(FakeClock::new(fixed_now())),
    );
    let empty = empty_market
        .check_updates(None, true, false, &CancellationToken::new())
        .await
        .unwrap();
    assert!(empty.updates.is_empty());
    assert_eq!(empty.summary.total, 0);
    assert!(empty.summary.hint.is_some());
    assert!(empty_http.requests().is_empty());
    assert!(!empty_paths.market_check_cache_path().exists());

    let wellknown_temp = tempdir().unwrap();
    let wellknown_paths = installed_paths(wellknown_temp.path());
    let wellknown_dir = skill_dir(&wellknown_paths).join("wk");
    fs::create_dir_all(&wellknown_dir).unwrap();
    fs::write(wellknown_dir.join("SKILL.md"), b"# local body\n").unwrap();
    write_lock(
        &wellknown_paths,
        json!({
            "version": 3,
            "skills": {
                "wk": {
                    "source": "wellknown.example.invalid",
                    "sourceType": "well-known",
                    "sourceBaseUrl": "https://wellknown.example.invalid"
                }
            }
        }),
    );
    let wellknown_http = FakeHttpClient::new();
    wellknown_http.push_response(200, "# remote changed body\n");
    let wellknown_market = SkillMarket::new(
        wellknown_paths.clone(),
        Arc::new(wellknown_http),
        Arc::new(FakeProcessRunner::new()),
        Arc::new(FakeClock::new(fixed_now())),
    );
    let wellknown = wellknown_market
        .check_updates(None, true, false, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(wellknown.updates.len(), 1);
    assert_eq!(wellknown.updates[0].state, MarketUpdateState::Outdated);
    assert_eq!(wellknown.updates[0].source_form, "wellknown");
    assert!(wellknown.updates[0].note.contains("well-known"));
    assert!(wellknown_paths.market_check_cache_path().is_file());
}

#[tokio::test]
async fn time_based_fallback_uses_commits_endpoint_through_injected_http() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(&skill_dir(&paths), "timed", "name: timed");
    write_lock(
        &paths,
        json!({
            "version": 3,
            "skills": {
                "timed": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "skillPath": "skills/timed/SKILL.md",
                    "updatedAt": "2026-01-01T00:00:00Z"
                }
            }
        }),
    );
    let http = Arc::new(FakeHttpClient::new());
    http.push_response(
        200,
        json!([{
            "commit": {
                "committer": {
                    "date": "2099-01-01T00:00:00Z"
                }
            }
        }])
        .to_string(),
    );
    let market = SkillMarket::new(
        paths,
        http.clone(),
        Arc::new(FakeProcessRunner::new()),
        Arc::new(FakeClock::new(fixed_now())),
    )
    .with_api_base("https://api.example.invalid")
    .with_raw_base("https://raw.example.invalid");
    let report = market
        .check_updates(None, true, false, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(report.updates.len(), 1);
    assert_eq!(report.updates[0].state, MarketUpdateState::Outdated);
    assert_eq!(report.updates[0].source_form, "github");
    assert_eq!(
        report.updates[0].remote_time.as_deref(),
        Some("2099-01-01T00:00:00Z")
    );
    assert!(report.updates[0].note.contains("按上游提交时间判定"));
    let requests = http.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].url.path().ends_with("/commits"));
}

#[tokio::test]
async fn wiremock_update_check_covers_raw_and_release_fallback_without_real_network() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    let skills = skill_dir(&paths);
    write_skill(&skills, "alpha", "name: alpha\nversion: 1.0.0");
    write_skill(&skills, "beta", "name: beta\nversion: 2.0.0");
    write_lock(
        &paths,
        json!({
            "version": 3,
            "skills": {
                "alpha": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git",
                    "skillPath": "skills/alpha/SKILL.md"
                },
                "beta": {
                    "source": "example/synthetic",
                    "sourceType": "github",
                    "sourceUrl": "https://github.com/example/synthetic.git"
                }
            }
        }),
    );
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| match request.url.path() {
            "/example/synthetic/HEAD/skills/alpha/SKILL.md" => ResponseTemplate::new(200)
                .set_body_string("---\nname: alpha\nversion: 1.2.0\n---\n"),
            "/repos/example/synthetic/releases/latest" => ResponseTemplate::new(404),
            "/repos/example/synthetic/tags" => {
                ResponseTemplate::new(200).set_body_json(json!([{"name": "v2.1.0"}]))
            }
            _ => ResponseTemplate::new(404),
        })
        .mount(&server)
        .await;
    let market = SkillMarket::new(
        paths.clone(),
        Arc::new(ReqwestHttpClient::trusted()),
        Arc::new(FakeProcessRunner::new()),
        Arc::new(FakeClock::new(fixed_now())),
    )
    .with_api_base(server.uri())
    .with_raw_base(server.uri());
    let report = market
        .check_updates(None, true, false, &CancellationToken::new())
        .await
        .unwrap();
    let by_name: BTreeMap<&str, &sms_skills::market::MarketUpdateRow> = report
        .updates
        .iter()
        .map(|row| (row.name.as_str(), row))
        .collect();
    assert_eq!(by_name["alpha"].state, MarketUpdateState::Outdated);
    assert_eq!(by_name["alpha"].remote_version.as_deref(), Some("1.2.0"));
    assert_eq!(by_name["beta"].state, MarketUpdateState::Outdated);
    assert_eq!(by_name["beta"].remote_version.as_deref(), Some("2.1.0"));
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests.iter().all(|request| {
        matches!(
            request.url.host_str(),
            Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
        )
    }));
    assert!(paths.market_check_cache_path().is_file());
}

#[tokio::test]
async fn missing_registration_prune_is_atomic_dry_run_zero_write_and_invalidates_cache() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(
        &skill_dir(&paths),
        "present",
        "name: present\nversion: 1.0.0",
    );
    let lock_path = default_lock_path(paths.home_root());
    let original = serde_json::to_vec_pretty(&json!({
        "version": 3,
        "dismissed": ["synthetic"],
        "skills": {
            "present": {
                "source": "example/synthetic",
                "updatedAt": "2026-01-01T00:00:00Z"
            },
            "ghost": {
                "source": "example/synthetic",
                "updatedAt": "2026-01-02T00:00:00Z"
            }
        }
    }))
    .unwrap();
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(&lock_path, &original).unwrap();
    write_file(&paths.market_check_cache_path(), "{\"stale\":true}\n");

    let listing = list_installed(&paths).unwrap();
    assert_eq!(listing.installed.len(), 2);
    assert!(listing
        .installed
        .iter()
        .any(|row| row.name == "ghost" && row.registered && !row.on_disk));
    let missing = missing_registrations(&paths).unwrap();
    assert_eq!(missing.registered, 2);
    assert_eq!(missing.names, vec!["ghost"]);

    let dry = prune_missing_registrations(&paths, true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert_eq!(dry.removed, 1);
    assert_eq!(dry.kept, 1);
    assert_eq!(dry.names, vec!["ghost"]);
    assert!(dry.backup.is_none());
    assert_eq!(fs::read(&lock_path).unwrap(), original);
    assert!(paths.market_check_cache_path().is_file());

    let real = prune_missing_registrations(&paths, false).unwrap();
    assert_eq!(real.status, "ok");
    assert_eq!(real.removed, 1);
    assert_eq!(real.kept, 1);
    assert!(real.verified);
    let backup = PathBuf::from(real.backup.as_ref().unwrap());
    assert!(backup.is_file());
    assert_eq!(fs::read(&backup).unwrap(), original);
    let updated: Value = serde_json::from_slice(&fs::read(&lock_path).unwrap()).unwrap();
    assert_eq!(updated["version"], 3);
    assert_eq!(updated["dismissed"], json!(["synthetic"]));
    assert!(updated["skills"].get("present").is_some());
    assert!(updated["skills"].get("ghost").is_none());
    assert!(!paths.market_check_cache_path().exists());

    let again = prune_missing_registrations(&paths, false).unwrap();
    assert_eq!(again.status, "nothing-to-prune");
    assert_eq!(again.removed, 0);
    assert!(!invalidate_check_cache(&paths) || !paths.market_check_cache_path().exists());
}

#[tokio::test]
async fn upgrade_dry_run_is_zero_write_and_fallback_only_runs_validated_add() {
    let temp = tempdir().unwrap();
    let paths = installed_paths(temp.path());
    write_skill(&skill_dir(&paths), "alpha", "name: alpha\nversion: 1.0.0");
    let process = Arc::new(FakeProcessRunner::new());
    let market = SkillMarket::new(
        paths.clone(),
        Arc::new(FakeHttpClient::new()),
        process.clone(),
        Arc::new(FakeClock::new(fixed_now())),
    );
    let cancel = CancellationToken::new();

    let dry = market
        .upgrade_market_skill(&["alpha".to_string()], false, true, &cancel)
        .await
        .unwrap();
    assert!(dry.ok);
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(&dry.command[..2], ["-y", "skills@1.12.1"]);
    assert!(dry.command.contains(&"update".to_string()));
    assert!(process.records().is_empty());
    assert!(!paths.skill_upgrade_backups_dir().exists());
    assert!(!paths.skill_versions_path().exists());

    process.push_script(stdout_script(
        "1 skill(s) cannot be checked automatically:\n\
           • alpha (Private or deleted repo)\n\
             To update: npx skills add https://github.com/example/synthetic.git -g -y\n",
    ));
    process.push_script(stdout_script("reinstalled alpha\n"));
    let upgraded = market
        .upgrade_market_skill(&["alpha".to_string()], true, false, &cancel)
        .await
        .unwrap();
    assert!(upgraded.ok);
    assert_eq!(upgraded.action, "upgrade-reinstall");
    assert!(upgraded.fallback.is_some());
    assert!(upgraded.backups.contains_key("alpha"));
    assert_eq!(upgraded.versions_written, 1);
    assert_eq!(process.records().len(), 2);
    assert_eq!(load_version_records(&paths)["alpha"].version, "1.0.0");

    let unsafe_temp = tempdir().unwrap();
    let unsafe_paths = installed_paths(unsafe_temp.path());
    write_skill(
        &skill_dir(&unsafe_paths),
        "alpha",
        "name: alpha\nversion: 1.0.0",
    );
    let unsafe_process = Arc::new(FakeProcessRunner::new());
    unsafe_process.push_script(stdout_script(
        "1 skill(s) cannot be checked automatically:\n\
           • alpha (gone)\n\
             To update: npx skills remove https://github.com/example/synthetic.git -g -y\n",
    ));
    let unsafe_market = SkillMarket::new(
        unsafe_paths.clone(),
        Arc::new(FakeHttpClient::new()),
        unsafe_process.clone(),
        Arc::new(FakeClock::new(fixed_now())),
    );
    let rejected = unsafe_market
        .upgrade_market_skill(&["alpha".to_string()], true, false, &cancel)
        .await
        .unwrap();
    assert!(!rejected.ok);
    assert!(rejected.reason.contains("回退命令被拒绝"));
    assert_eq!(unsafe_process.records().len(), 1);
    assert!(!unsafe_paths.skill_versions_path().exists());
}

#[test]
fn market_operation_plan_pins_npx_for_install_and_upgrade() {
    let install = MarketOperationPlan {
        ok: true,
        action: "install".to_string(),
        source: None,
        package: Some("example/synthetic@demo".to_string()),
        skills: Vec::new(),
        all_skills: false,
        agents: Vec::new(),
        names: Vec::new(),
        argv: vec![
            "add".to_string(),
            "example/synthetic@demo".to_string(),
            "-g".to_string(),
            "-y".to_string(),
        ],
        reason: String::new(),
        skipped_missing: Vec::new(),
    };
    assert_eq!(
        install.pinned_argv().unwrap(),
        vec![
            "-y",
            "skills@1.12.1",
            "add",
            "example/synthetic@demo",
            "-g",
            "-y"
        ]
    );
}
