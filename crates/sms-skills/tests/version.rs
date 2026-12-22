use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};
use serde_json::json;
use sms_foundation::paths::{AppMode, AppPathInputs, AppPaths, PathPlatform};
use sms_foundation::{sha256_bytes, CancellationToken, ReqwestHttpClient};
use sms_skills::version::{
    check_all_versions, check_well_known_version, compare_versions, compute_skill_hash,
    detect_source, fetch_github_latest_version, format_version_report,
    format_version_report_markdown, get_marketplace_version, is_newer, load_version_records,
    parse_version, read_skill_versions, record_versions, save_version_records, version_key,
    VersionRecord, VersionRecordAction,
};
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

fn write_skill(root: &Path, name: &str, frontmatter: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        format!("---\n{frontmatter}\n---\n\nbody\n"),
    )
    .unwrap();
}

fn tree_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(root).follow_links(false) {
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_file() {
            let relative = entry.path().strip_prefix(root).unwrap().to_path_buf();
            out.push((relative, fs::read(entry.path()).unwrap_or_default()));
        }
    }
    out.sort();
    out
}

#[test]
fn semver_comparison_handles_numeric_prerelease_v_prefix_and_fallback() {
    assert!(is_newer("1.10.0", "1.2.0"));
    assert!(is_newer("v1.0.1", "v1.0"));
    assert!(!is_newer("1.0.0", "1.0.0"));
    assert!(!is_newer("1.0.0-beta", "1.0.0"));
    assert!(is_newer("1.0.0", "1.0.0-beta"));
    assert!(is_newer("1.0.0-beta.10", "1.0.0-beta.2"));
    assert!(is_newer("commit-b", "commit-a"));
    assert!(!is_newer("commit-a", "commit-a"));
    assert!(!is_newer("", "1.0.0"));
    assert!(is_newer("1.0.0", ""));
    assert_eq!(compare_versions("1.2.3", "v1.2.3"), Ordering::Equal);
    assert_eq!(compare_versions("1.0.0-beta", "1.0.0"), Ordering::Less);
    assert_eq!(version_key("v1.10.0"), vec![1, 10, 0]);
    assert_eq!(version_key("not-semver"), vec![0]);

    let parsed = parse_version("v1.2.3-beta.2+build.7").unwrap();
    assert_eq!((parsed.major, parsed.minor, parsed.patch), (1, 2, 3));
    assert_eq!(parsed.prerelease.len(), 2);
    assert!(parse_version("").is_none());
    assert!(parse_version("1..2").is_none());
    assert!(parse_version("1.2.3-").is_none());
}

#[test]
fn version_records_round_trip_dry_run_and_corrupt_cache_recovery() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = installed_paths(root);
    let skills_dir = root.join("skills");
    write_skill(&skills_dir, "demo", "name: demo\nversion: 2.0.0");
    write_skill(&skills_dir, "numeric", "name: numeric\nversion: 1.0");
    write_skill(&skills_dir, "noversion", "name: noversion");
    let names = vec![
        "demo".to_string(),
        "numeric".to_string(),
        "noversion".to_string(),
    ];

    let written = record_versions(
        &paths,
        &skills_dir,
        &names,
        Some("example/synthetic@demo"),
        VersionRecordAction::Install,
        fixed_now(),
        true,
    )
    .unwrap();
    assert_eq!(written, 2);
    assert!(!paths.skill_versions_path().exists());
    assert!(!paths.data_root().exists());

    let written = record_versions(
        &paths,
        &skills_dir,
        &names,
        Some("example/synthetic@demo"),
        VersionRecordAction::Install,
        fixed_now(),
        false,
    )
    .unwrap();
    assert_eq!(written, 2);
    let version_path = paths.skill_versions_path();
    assert!(version_path.is_file());
    assert!(version_path.ends_with("skill_versions.json"));
    let records = load_version_records(&paths);
    assert_eq!(records["demo"].version, "2.0.0");
    assert_eq!(records["numeric"].version, "1.0");
    assert_eq!(
        records["demo"].source.as_deref(),
        Some("example/synthetic@demo")
    );
    assert_eq!(
        records["demo"].installed_at.as_deref(),
        Some("2026-12-22T04:00:00Z")
    );
    assert!(!records.contains_key("noversion"));

    write_skill(&skills_dir, "demo", "name: demo\nversion: 2.1.0");
    let later = Utc.with_ymd_and_hms(2026, 12, 23, 4, 0, 0).unwrap();
    record_versions(
        &paths,
        &skills_dir,
        &["demo".to_string()],
        None,
        VersionRecordAction::Upgrade,
        later,
        false,
    )
    .unwrap();
    let upgraded = load_version_records(&paths);
    assert_eq!(upgraded["demo"].version, "2.1.0");
    assert_eq!(
        upgraded["demo"].installed_at.as_deref(),
        Some("2026-12-22T04:00:00Z")
    );
    assert_eq!(
        upgraded["demo"].updated_at.as_deref(),
        Some("2026-12-23T04:00:00Z")
    );
    assert_eq!(
        upgraded["demo"].source.as_deref(),
        Some("example/synthetic@demo")
    );
    assert!(fs::read_dir(paths.data_root())
        .unwrap()
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".bak-")));

    fs::write(&version_path, b"{not-json").unwrap();
    assert!(load_version_records(&paths).is_empty());
    record_versions(
        &paths,
        &skills_dir,
        &["demo".to_string()],
        Some("example/synthetic@demo"),
        VersionRecordAction::Install,
        later,
        false,
    )
    .unwrap();
    assert_eq!(load_version_records(&paths)["demo"].version, "2.1.0");

    let mut manual = BTreeMap::new();
    manual.insert(
        "demo".to_string(),
        VersionRecord {
            version: "3.0.0".to_string(),
            source: None,
            installed_at: None,
            updated_at: None,
        },
    );
    let before = fs::read(&version_path).unwrap();
    assert!(save_version_records(&paths, &manual, true)
        .unwrap()
        .is_none());
    assert_eq!(fs::read(&version_path).unwrap(), before);
    save_version_records(&paths, &manual, false).unwrap();
    assert_eq!(load_version_records(&paths)["demo"].version, "3.0.0");

    let versions = read_skill_versions(&skills_dir, &names);
    assert_eq!(versions["demo"], Some("2.1.0".to_string()));
    assert_eq!(versions["numeric"], Some("1.0".to_string()));
    assert_eq!(versions["noversion"], None);
}

#[test]
fn source_detection_hash_check_and_marketplace_version() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let unified = root.join("unified");
    write_skill(
        &unified,
        "market",
        "name: market\nversion: 1.0.0\nhomepage: https://github.com/example/synthetic",
    );
    let marketplace = root.join("marketplace");
    write_skill(&marketplace, "market", "name: market\nversion: 1.5.0");
    let detected = detect_source(
        "market",
        &unified.join("market"),
        &serde_json::Value::Null,
        &marketplace,
    );
    assert_eq!(detected.source_type, "marketplace");
    assert_eq!(detected.local_version, "1.0.0");
    assert_eq!(
        get_marketplace_version(&marketplace.join("market")),
        "1.5.0"
    );

    write_skill(
        &unified,
        "locked",
        "name: locked\nversion: 2.0.0\nhomepage: https://github.com/example/synthetic",
    );
    let local_hash = compute_skill_hash(&unified.join("locked"));
    let lock = json!({
        "skills": {
            "locked": {
                "source": "example.wellknown.invalid",
                "computedHash": local_hash
            }
        }
    });
    let detected = detect_source(
        "locked",
        &unified.join("locked"),
        &lock,
        &root.join("empty-marketplace"),
    );
    assert_eq!(detected.source_type, "well-known");
    assert_eq!(detected.source_id, "example.wellknown.invalid");
    let lock_entry = lock["skills"]["locked"].as_object().unwrap();
    let check = check_well_known_version("locked", &unified.join("locked"), lock_entry);
    assert!(check.hash_match);
    assert_eq!(check.local_hash.len(), 12);
    let mismatch =
        json!({"computedHash": "0000000000000000000000000000000000000000000000000000000000000000"});
    assert!(
        !check_well_known_version(
            "locked",
            &unified.join("locked"),
            mismatch.as_object().unwrap()
        )
        .hash_match
    );

    write_skill(
        &unified,
        "github",
        "name: github\nversion: 1.0.0\nhomepage: https://github.com/example/synthetic",
    );
    let detected = detect_source(
        "github",
        &unified.join("github"),
        &serde_json::Value::Null,
        &root.join("empty-marketplace"),
    );
    assert_eq!(detected.source_type, "github");
    assert_eq!(detected.source_id, "example/synthetic");

    write_skill(
        &unified,
        "repository",
        "name: repository\nversion: 1.0.0\nrepository: git@github.com:example/synthetic.git",
    );
    let detected = detect_source(
        "repository",
        &unified.join("repository"),
        &serde_json::Value::Null,
        &root.join("empty-marketplace"),
    );
    assert_eq!(detected.source_type, "github");
    assert_eq!(detected.source_id, "example/synthetic");

    write_skill(&unified, "unknown", "name: unknown\nversion: 1.0.0");
    let detected = detect_source(
        "unknown",
        &unified.join("unknown"),
        &serde_json::Value::Null,
        &root.join("empty-marketplace"),
    );
    assert_eq!(detected.source_type, "unknown");
    assert!(detected.source_id.is_empty());
}

#[test]
fn skill_hash_matches_concatenated_bytes_and_changes_with_content() {
    let temp = tempdir().unwrap();
    let skill = temp.path().join("hash-skill");
    write_skill(
        &temp.path().join(""),
        "hash-skill",
        "name: hash-skill\nversion: 1.0.0",
    );
    fs::create_dir_all(skill.join("references/nested")).unwrap();
    fs::write(skill.join("references/a.txt"), b"alpha").unwrap();
    fs::write(skill.join("references/nested/b.txt"), b"beta").unwrap();
    let mut paths = vec![
        skill.join("SKILL.md"),
        skill.join("references/a.txt"),
        skill.join("references/nested/b.txt"),
    ];
    paths.sort();
    let mut combined = Vec::new();
    for path in &paths {
        combined.extend_from_slice(&fs::read(path).unwrap());
    }
    let expected = sha256_bytes(&combined);
    let actual = compute_skill_hash(&skill);
    assert_eq!(actual, expected);
    fs::write(skill.join("references/a.txt"), b"changed").unwrap();
    assert_ne!(compute_skill_hash(&skill), actual);
}

#[tokio::test]
async fn http_version_check_uses_wiremock_and_does_not_write_files() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = installed_paths(root);
    let unified = root.join("unified");
    write_skill(
        &unified,
        "alpha",
        "name: alpha\nversion: 1.0.0\nhomepage: https://github.com/example/synthetic",
    );
    write_skill(
        &unified,
        "beta",
        "name: beta\nversion: 2.0.0\nhomepage: https://github.com/example/synthetic",
    );
    write_skill(&unified, "unknown", "name: unknown\nversion: 0.1.0");

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|request: &Request| match request.url.path() {
            "/repos/example/synthetic/releases/latest" => {
                ResponseTemplate::new(200).set_body_json(json!({"tag_name": "v2.0.0"}))
            }
            "/repos/example/tags-only/releases/latest" => ResponseTemplate::new(404),
            "/repos/example/tags-only/tags" => {
                ResponseTemplate::new(200).set_body_json(json!([{"name": "v1.5.0"}]))
            }
            "/repos/example/limited/releases/latest" => ResponseTemplate::new(403),
            _ => ResponseTemplate::new(404),
        })
        .mount(&server)
        .await;
    let http = ReqwestHttpClient::trusted();
    let cancel = CancellationToken::new();
    let before = tree_snapshot(&unified);
    let report = check_all_versions(&paths, &unified, &http, &server.uri(), &cancel).await;
    assert_eq!(report.total, 3);
    assert_eq!(report.checked, 2);
    assert_eq!(report.updatable, 1);
    assert_eq!(report.up_to_date, 1);
    assert_eq!(report.unknown_source, 1);
    let alpha = report
        .skills
        .iter()
        .find(|row| row.name == "alpha")
        .unwrap();
    assert!(alpha.has_update);
    assert_eq!(alpha.latest_version, "2.0.0");
    let beta = report.skills.iter().find(|row| row.name == "beta").unwrap();
    assert!(!beta.has_update);
    assert_eq!(beta.latest_version, "2.0.0");
    let unknown = report
        .skills
        .iter()
        .find(|row| row.name == "unknown")
        .unwrap();
    assert_eq!(unknown.source_type, "unknown");

    assert_eq!(
        fetch_github_latest_version(&http, &server.uri(), "example/tags-only", &cancel).await,
        Some("1.5.0".to_string())
    );
    assert_eq!(
        fetch_github_latest_version(&http, &server.uri(), "example/limited", &cancel).await,
        None
    );
    assert_eq!(tree_snapshot(&unified), before);
    assert!(!paths.skill_versions_path().exists());
    assert!(!server.received_requests().await.unwrap().is_empty());

    let text = format_version_report(&report);
    assert!(text.contains("总计 3 个 skill"));
    assert!(text.contains("alpha"));
    let markdown = format_version_report_markdown(&report);
    assert!(markdown.contains("| alpha | 1.0.0 | 2.0.0 | github |"));
}

#[tokio::test]
async fn version_report_uses_cached_skill_version_when_frontmatter_missing() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let paths = installed_paths(root);
    let unified = root.join("unified");
    fs::create_dir_all(unified.join("cached")).unwrap();
    fs::write(unified.join("cached/SKILL.md"), b"no frontmatter\n").unwrap();
    let records = BTreeMap::from([(
        "cached".to_string(),
        VersionRecord {
            version: "1.2.0".to_string(),
            source: None,
            installed_at: None,
            updated_at: None,
        },
    )]);
    save_version_records(&paths, &records, false).unwrap();
    write_skill(
        &unified,
        "market",
        "name: market\nversion: 1.0.0\nhomepage: https://github.com/example/synthetic",
    );
    let marketplace = paths
        .user_home()
        .join(".workbuddy/skills-marketplace/skills");
    write_skill(&marketplace, "market", "name: market\nversion: 1.3.0");

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(|_request: &Request| {
            ResponseTemplate::new(200).set_body_json(json!({"tag_name": "v2.0.0"}))
        })
        .mount(&server)
        .await;
    let http = ReqwestHttpClient::trusted();
    let report = check_all_versions(
        &paths,
        &unified,
        &http,
        &server.uri(),
        &CancellationToken::new(),
    )
    .await;
    let cached = report
        .skills
        .iter()
        .find(|row| row.name == "cached")
        .unwrap();
    assert_eq!(cached.local_version, "1.2.0");
    assert_eq!(cached.source_type, "unknown");
    let market = report
        .skills
        .iter()
        .find(|row| row.name == "market")
        .unwrap();
    assert_eq!(market.source_type, "marketplace");
    assert_eq!(market.latest_version, "1.3.0");
    assert!(market.has_update);
}
