mod support;

use std::fs;
use std::path::Path;

use support::{snapshot_tree, write_file, TempDir};
use xtask::version::{self, BumpKind};

fn seed_version_workspace(root: &Path) {
    write_file(
        root,
        "version.json",
        "{\n  \"version\": \"0.60.0\",\n  \"build\": 247\n}\n",
    );
    write_file(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"src-tauri\", \"xtask\"]\nresolver = \"2\"\n\n[workspace.package]\nversion = \"0.60.0\"\nedition = \"2021\"\n",
    );
    write_file(
        root,
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"skill-mcp-studio\"\nversion = \"0.60.0\"\n\n[[package]]\nname = \"sms-demo\"\nversion = \"0.60.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"0.60.0\"\n\n[[package]]\nname = \"third-party\"\nversion = \"0.60.0\"\n",
    );
    write_file(
        root,
        "crates/sms-demo/Cargo.toml",
        "[package]\nname = \"sms-demo\"\nversion.workspace = true\n",
    );
    write_file(
        root,
        "src-tauri/Cargo.toml",
        "[package]\nname = \"skill-mcp-studio\"\nversion.workspace = true\nedition.workspace = true\n",
    );
    write_file(
        root,
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion.workspace = true\n",
    );
    write_file(
        root,
        "src-tauri/tauri.conf.json",
        "{\n  \"$schema\": \"https://schema.tauri.app/config/2\",\n  \"productName\": \"skill-mcp-studio\",\n  \"version\": \"0.60.0\"\n}\n",
    );
    write_file(
        root,
        "README.md",
        "# Demo\n\n<img src=\"https://img.shields.io/badge/version-v0.60.0-blue\">\n<img src=\"https://img.shields.io/badge/build-247-lightgrey\">\n\n标签示例：如 `v0.60.0`。\n",
    );
    write_file(
        root,
        "SECURITY.md",
        "仅支持最新发布版本（当前 `v0.60.0`）。\n",
    );
    write_file(
        root,
        "skill-mcp-studio-architecture.svg",
        "<svg><text>v0.60.0 (build 247)</text></svg>\n",
    );
    write_file(
        root,
        "gui/dashboard.html",
        "<!doctype html>\n<script>\n  app: { name: \"Skill MCP Studio\", version: \"0.60.0\", build: 247, build_number: 247, semver_ok: true, full: \"v0.60.0 (build 247)\" },\n</script>\n",
    );
    write_file(
        root,
        ".github/ISSUE_TEMPLATE/bug_report.md",
        "- 版本：如 `v0.60.0 build 247`\n",
    );
    write_file(
        root,
        "CHANGELOG.md",
        "# 变更日志\n\n## [Unreleased]\n\n待发布。\n\n## [v1.0.0] - 2026-12\n\n本版说明。\n\n## [v0.60.0] - 2026-12\n\n当前发布版本（build 247）。\n\n旧版说明。\n\n[Unreleased]: https://example.invalid/demo/compare/v0.60.0...HEAD\n[v0.60.0]: https://example.invalid/demo/releases/tag/v0.60.0\n",
    );
}

#[test]
fn semver_bumps_all_kinds_and_rejects_invalid_versions() {
    assert_eq!(
        version::bump_semver("1.2.3", BumpKind::Patch).expect("patch"),
        "1.2.4"
    );
    assert_eq!(
        version::bump_semver("1.2.3", BumpKind::Minor).expect("minor"),
        "1.3.0"
    );
    assert_eq!(
        version::bump_semver("1.2.3", BumpKind::Major).expect("major"),
        "2.0.0"
    );
    assert!(version::bump_semver("not-a-version", BumpKind::Patch).is_err());
}

#[test]
fn bump_major_updates_every_consumer_and_preserves_unrelated_lock_packages() {
    let temp = TempDir::new("version-bump");
    seed_version_workspace(temp.path());

    let outcome = version::bump(temp.path(), BumpKind::Major, false).expect("major bump succeeds");
    assert_eq!(outcome.old_version, "0.60.0");
    assert_eq!(outcome.new_version, "1.0.0");
    assert_eq!(outcome.old_build, 247);
    assert_eq!(outcome.new_build, 248);
    assert!(!outcome.dry_run);

    let json: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(temp.path().join("version.json")).expect("version json"),
    )
    .expect("parse version json");
    assert_eq!(json["version"], "1.0.0");
    assert_eq!(json["build"], 248);

    let cargo = fs::read_to_string(temp.path().join("Cargo.toml")).expect("Cargo.toml");
    assert!(cargo.contains("[workspace.package]\nversion = \"1.0.0\""));
    assert!(cargo.contains("members = [\"crates/*\", \"src-tauri\", \"xtask\"]"));

    let lock = fs::read_to_string(temp.path().join("Cargo.lock")).expect("Cargo.lock");
    let expected_lock = "version = 4\n\n[[package]]\nname = \"skill-mcp-studio\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"sms-demo\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"xtask\"\nversion = \"1.0.0\"\n\n[[package]]\nname = \"third-party\"\nversion = \"0.60.0\"\n";
    assert_eq!(lock, expected_lock);

    let tauri_cargo =
        fs::read_to_string(temp.path().join("src-tauri/Cargo.toml")).expect("tauri Cargo.toml");
    assert!(tauri_cargo.contains("version.workspace = true"));
    let tauri_conf =
        fs::read_to_string(temp.path().join("src-tauri/tauri.conf.json")).expect("tauri conf");
    assert!(tauri_conf.contains("\"version\": \"1.0.0\""));

    let readme = fs::read_to_string(temp.path().join("README.md")).expect("README");
    assert!(readme.contains("badge/version-v1.0.0-blue"));
    assert!(readme.contains("badge/build-248-lightgrey"));
    assert!(readme.contains("`v1.0.0`"));

    assert!(fs::read_to_string(temp.path().join("SECURITY.md"))
        .expect("SECURITY")
        .contains("当前 `v1.0.0`"));
    assert!(
        fs::read_to_string(temp.path().join("skill-mcp-studio-architecture.svg"))
            .expect("SVG")
            .contains("v1.0.0 (build 248)")
    );

    let dashboard = fs::read_to_string(temp.path().join("gui/dashboard.html")).expect("dashboard");
    assert!(dashboard.contains("version: \"1.0.0\""));
    assert!(dashboard.contains("build: 248"));
    assert!(dashboard.contains("build_number: 248"));
    assert!(dashboard.contains("full: \"v1.0.0 (build 248)\""));

    let issue = fs::read_to_string(temp.path().join(".github/ISSUE_TEMPLATE/bug_report.md"))
        .expect("issue template");
    assert!(issue.contains("`v1.0.0 build 248`"));

    let changelog = fs::read_to_string(temp.path().join("CHANGELOG.md")).expect("CHANGELOG");
    assert!(changelog.contains("[Unreleased]: https://example.invalid/demo/compare/v1.0.0...HEAD"));
    assert!(
        changelog.contains("[v1.0.0]: https://example.invalid/demo/releases/tag/v1.0.0"),
        "{changelog}"
    );
    assert!(
        changelog.contains("## [v1.0.0] - 2026-12\n\n当前发布版本（build 248）。\n\n本版说明。")
    );
    assert!(changelog.contains("历史发布版本（build 247）。"));
    assert!(!changelog.contains("当前发布版本（build 247）。"));
}

#[test]
fn dry_run_is_zero_write_for_every_file() {
    let temp = TempDir::new("version-dry-run");
    seed_version_workspace(temp.path());
    let before = snapshot_tree(temp.path());

    let outcome = version::bump(temp.path(), BumpKind::Minor, true).expect("dry run");
    assert!(outcome.dry_run);
    assert_eq!(outcome.new_version, "0.61.0");
    assert!(!outcome.changed_files.is_empty());
    assert_eq!(snapshot_tree(temp.path()), before);

    xtask::run_in(
        temp.path(),
        vec![
            "bump-version".to_string(),
            "--bump".to_string(),
            "patch".to_string(),
            "--dry-run".to_string(),
        ],
    )
    .expect("cli dry run");
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn missing_or_invalid_bump_kind_fails() {
    let temp = TempDir::new("version-args");
    seed_version_workspace(temp.path());
    let before = snapshot_tree(temp.path());

    assert!(xtask::run_in(temp.path(), vec!["bump-version".to_string()]).is_err());
    assert!(xtask::run_in(
        temp.path(),
        vec![
            "bump-version".to_string(),
            "--bump".to_string(),
            "release".to_string(),
        ],
    )
    .is_err());
    assert!(xtask::run_in(
        temp.path(),
        vec![
            "bump-version".to_string(),
            "--bump".to_string(),
            "major".to_string(),
            "--unknown".to_string(),
        ],
    )
    .is_err());
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn missing_workspace_inheritance_fails_before_any_write() {
    let temp = TempDir::new("version-inherit");
    seed_version_workspace(temp.path());
    write_file(
        temp.path(),
        "src-tauri/Cargo.toml",
        "[package]\nname = \"skill-mcp-studio\"\nversion = \"0.60.0\"\n",
    );
    let before = snapshot_tree(temp.path());

    let error = version::bump(temp.path(), BumpKind::Major, false)
        .expect_err("explicit src-tauri version must fail inheritance validation");
    assert!(
        error.contains("workspace") || error.contains("version.workspace"),
        "unexpected error: {error}"
    );
    assert_eq!(snapshot_tree(temp.path()), before);
}
