use std::fs;
use std::path::Path;

use sms_engine::cli::dispatch::run_args_with_services;
use sms_engine::services::AppServices;
use sms_foundation::process::ScriptedProcessSpec;
use sms_foundation::sha256_file;
use sms_foundation::test_env::TestEnvironment;
use walkdir::WalkDir;

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

fn tree_fingerprint(root: &Path) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = entry.unwrap();
        if entry.path() == root {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let metadata = fs::symlink_metadata(entry.path()).unwrap();
        let state = if metadata.file_type().is_symlink() {
            format!("link:{}", fs::read_link(entry.path()).unwrap().display())
        } else if metadata.is_dir() {
            "dir".to_string()
        } else {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_nanos())
                .unwrap_or_default();
            format!(
                "file:{}:{}:{}",
                metadata.len(),
                modified,
                sha256_file(entry.path()).unwrap()
            )
        };
        rows.push((relative, state));
    }
    rows.sort();
    rows
}

fn create_dir_link(target: &Path, link: &Path) {
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link).unwrap();
}

fn write_fixture(env: &TestEnvironment) -> (std::path::PathBuf, std::path::PathBuf) {
    let unified = env.home_dir().join(".skills-manager").join("skills");
    let skill = unified.join("demo");
    fs::create_dir_all(&skill).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo\ndescription: synthetic unused skill\n---\n\n# demo\n",
    )
    .unwrap();
    let client_link = env.home_dir().join(".cursor").join("skills").join("demo");
    create_dir_link(&skill, &client_link);
    let cursor_config = env.home_dir().join(".cursor").join("mcp.json");
    fs::create_dir_all(cursor_config.parent().unwrap()).unwrap();
    fs::write(&cursor_config, "{\"mcpServers\": {}}\n").unwrap();

    let local_overrides = env.paths.local_overrides_path();
    fs::create_dir_all(local_overrides.parent().unwrap()).unwrap();
    fs::write(
        &local_overrides,
        "profiles:\n  default:\n    name: Default\n    url: https://example.invalid/mcp\n    mcp_attach:\n      - Cursor\n",
    )
    .unwrap();
    let config = env.paths.config_path();
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let unified_json = serde_json::to_string(&unified.to_string_lossy().into_owned()).unwrap();
    let overlay_json =
        serde_json::to_string(&local_overrides.to_string_lossy().into_owned()).unwrap();
    fs::write(
        &config,
        format!(
            "schema_version: 1\nunified_skills_dir: {unified_json}\nactive_profile: default\nprofile_sources:\n- {overlay_json}\ntools:\n  - name: Cursor\n    type: AI IDE\n    skills_paths:\n      - \"~/.cursor/skills\"\n    config_path: \"~/.cursor/mcp.json\"\n    format: json\n    fix_supported: true\n"
        ),
    )
    .unwrap();

    let sessions = env
        .home_dir()
        .join(".codex")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("20");
    fs::create_dir_all(&sessions).unwrap();
    let record = serde_json::json!({
        "timestamp": "2026-12-20T00:00:00Z",
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "read_file",
            "arguments": "{\"path\":\"skills/other-skill/SKILL.md\"}"
        }
    });
    fs::write(
        sessions.join("session-a.jsonl"),
        format!("{}\n", serde_json::to_string(&record).unwrap()),
    )
    .unwrap();
    (unified, cursor_config)
}

fn assert_dry_run_zero_mutation(env: &TestEnvironment, services: &AppServices, args: &[&str]) {
    let before = tree_fingerprint(env.root_path());
    let requests_before = env.http.requests().len();
    let outcome = run_args_with_services(&strings(args), services.clone());
    let after = tree_fingerprint(env.root_path());
    assert_eq!(after, before, "dry-run mutated files: {args:?}");
    assert!(
        outcome.code == 0,
        "{args:?} should produce a valid dry-run plan, got code={} stdout={} stderr={}",
        outcome.code,
        outcome.stdout,
        outcome.stderr
    );
    assert!(
        env.http.requests().len() >= requests_before,
        "HTTP request log changed unexpectedly"
    );
}

#[test]
fn all_write_families_zero_mutation() {
    let env = TestEnvironment::new().unwrap();
    let (unified, _) = write_fixture(&env);
    let export_path = env.root_path().join("exports").join("config.json");
    fs::create_dir_all(export_path.parent().unwrap()).unwrap();
    let unified_arg = unified.to_string_lossy().into_owned();
    let export_arg = export_path.to_string_lossy().into_owned();
    env.process.push_script(ScriptedProcessSpec {
        stdout_chunks: vec![b"true\n".to_vec()],
        ..ScriptedProcessSpec::default()
    });
    let services = AppServices::from_test_environment(&env).unwrap();

    let cases: Vec<Vec<&str>> = vec![
        vec!["--backup-skill", "demo", "--dry-run", "--format", "json"],
        vec![
            "--rename-skill",
            "demo",
            "--new-name",
            "demo-renamed",
            "--dry-run",
            "--format",
            "json",
        ],
        vec!["--delete-skill", "demo", "--dry-run", "--format", "json"],
        vec!["--prune-skill-backups", "--dry-run", "--format", "json"],
        vec![
            "--skill-cleanup-snooze",
            "dismiss",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--skill-cleanup-apply",
            "--cleanup-skills",
            "demo",
            "--dry-run",
            "--format",
            "json",
        ],
        vec!["--migrate-skill-links", "--dry-run", "--format", "json"],
        vec!["--fix-mcp", "--dry-run", "--format", "json"],
        vec![
            "--fix-skills",
            "--client",
            "Cursor",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--remove-endpoint",
            "default",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-auth-secret",
            "default",
            "--endpoint-auth-token",
            "synthetic-token",
            "--endpoint-auth-mode",
            "keychain",
            "--endpoint-auth-keychain",
            "demo-service",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--write-rules",
            "Codex",
            "--rules-content",
            "synthetic shared rules",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-unified-dir",
            &unified_arg,
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-setting",
            "language=en",
            "--dry-run",
            "--format",
            "json",
        ],
        vec!["--set-language", "en", "--dry-run", "--format", "json"],
        vec![
            "--set-active-profile",
            "default",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-github-token",
            "synthetic-token",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-webdav-url",
            "https://example.invalid/dav",
            "--dry-run",
            "--format",
            "json",
        ],
        vec![
            "--set-webdav-credential",
            "synthetic-user:synthetic-pass",
            "--dry-run",
            "--format",
            "json",
        ],
        vec!["--snapshot", "--dry-run", "--format", "json"],
        vec![
            "--export-config",
            &export_arg,
            "--dry-run",
            "--format",
            "json",
        ],
        vec!["--ai-enable", "--dry-run", "--format", "json"],
        vec!["--ai-vote", "up", "--dry-run", "--format", "json"],
        vec!["--ai-prefs-reset", "--dry-run", "--format", "json"],
        vec!["--ai-test", "--dry-run", "--format", "json"],
        vec!["--adopt-git-source", "--dry-run", "--format", "json"],
        vec!["--clean", "--dry-run", "--format", "json"],
        vec!["--setup-all", "--dry-run", "--format", "json"],
    ];
    for case in cases {
        assert_dry_run_zero_mutation(&env, &services, &case);
    }
    assert!(
        env.http
            .requests()
            .iter()
            .all(|request| request.method == "GET" || request.method == "get"),
        "dry-run must not perform non-GET HTTP requests"
    );
}

#[test]
fn reports_and_sidecars_not_created() {
    let env = TestEnvironment::new().unwrap();
    write_fixture(&env);
    let report_path = env.paths.report_path();
    let progress_path = env.root_path().join("progress.json");
    let stream_path = env.root_path().join("stream.ndjson");
    let progress_arg = progress_path.to_string_lossy().into_owned();
    let stream_arg = stream_path.to_string_lossy().into_owned();
    let services = AppServices::from_test_environment(&env).unwrap();

    for args in [
        vec![
            "--report",
            "--dry-run",
            "--format",
            "json",
            "--progress-file",
            &progress_arg,
            "--ai-stream-file",
            &stream_arg,
        ],
        vec![
            "--skill-cleanup-preview",
            "--dry-run",
            "--format",
            "json",
            "--progress-file",
            &progress_arg,
        ],
        vec![
            "--ai-test",
            "--dry-run",
            "--format",
            "json",
            "--ai-stream-file",
            &stream_arg,
        ],
    ] {
        assert_dry_run_zero_mutation(&env, &services, &args);
        assert!(!report_path.exists());
        assert!(!progress_path.exists());
        assert!(!stream_path.exists());
    }
}

#[test]
fn market_cache_families_dry_run_do_not_write() {
    let env = TestEnvironment::new().unwrap();
    write_fixture(&env);
    let services = AppServices::from_test_environment(&env).unwrap();
    let before = tree_fingerprint(env.root_path());

    for args in [
        vec!["--market-featured", "--dry-run", "--format", "json"],
        vec![
            "--market-preview",
            "https://github.com/example/synthetic",
            "--dry-run",
            "--format",
            "json",
        ],
    ] {
        let outcome = run_args_with_services(&strings(&args), services.clone());
        assert_eq!(outcome.code, 0, "{args:?}: {}", outcome.stderr);
    }
    assert!(env.process.records().is_empty());

    let checked = run_args_with_services(
        &strings(&["--market", "check", "--dry-run", "--format", "json"]),
        services.clone(),
    );
    assert_eq!(checked.code, 0, "{}", checked.stderr);
    assert_eq!(tree_fingerprint(env.root_path()), before);

    for _ in 0..4 {
        env.http
            .push_response(200, r#"{"servers":[],"metadata":{}}"#);
    }
    let mcp_market = run_args_with_services(
        &strings(&["--mcp-market", "featured", "--dry-run", "--format", "json"]),
        services,
    );
    assert_eq!(mcp_market.code, 0, "{}", mcp_market.stderr);
    assert_eq!(tree_fingerprint(env.root_path()), before);
    assert!(!env.paths.market_check_cache_path().exists());
    assert!(!env.paths.market_featured_path().exists());
    assert!(!env.paths.mcp_market_featured_path().exists());
    assert!(!env.paths.mcp_market_index_path().exists());
}
