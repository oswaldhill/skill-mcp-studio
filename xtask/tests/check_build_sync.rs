mod support;

use std::fs;

use support::{snapshot_tree, write_file, TempDir};
use xtask::{build_gui, check_build_sync, util};

const DASHBOARD: &str = "<!doctype html><html><script>window.value = 1;</script></html>\n";
const POPOVER: &str = "<!doctype html><html><body>popover</body></html>\n";

fn seed_gui(root: &std::path::Path) {
    write_file(root, "gui/dashboard.html", DASHBOARD);
    write_file(root, "gui/popover.html", POPOVER);
    write_file(root, "gui/assets/keep.txt", "asset\n");
}

#[test]
fn passes_when_dist_matches_sources_and_local_app_is_optional() {
    let temp = TempDir::new("build-sync-pass");
    seed_gui(temp.path());
    build_gui::build(temp.path()).expect("build dist");
    let before = snapshot_tree(temp.path());

    let report = check_build_sync::check(temp.path()).expect("check");
    assert!(report.ok, "{:?}", report.findings);
    assert!(report.findings.is_empty());
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn default_check_is_read_only_and_detects_source_drift() {
    let temp = TempDir::new("build-sync-drift");
    seed_gui(temp.path());
    build_gui::build(temp.path()).expect("build dist");
    write_file(
        temp.path(),
        "gui/dashboard.html",
        "<!doctype html><html><script>window.value = 2;</script></html>\n",
    );
    let before = snapshot_tree(temp.path());

    let report = check_build_sync::check(temp.path()).expect("check report");
    assert!(!report.ok);
    assert!(report.findings.iter().any(|item| item.contains("dist")));
    assert_eq!(snapshot_tree(temp.path()), before);
    assert!(check_build_sync::run(temp.path(), &[]).is_err());
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn fix_rebuilds_only_writable_dist_and_never_rewrites_stale_app() {
    let temp = TempDir::new("build-sync-fix");
    seed_gui(temp.path());
    build_gui::build(temp.path()).expect("build dist");

    let app = temp
        .path()
        .join("src-tauri/target/release/bundle/macos/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio");
    write_file(
        temp.path(),
        "src-tauri/target/release/bundle/macos/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio",
        b"stale-app",
    );
    util::set_mtime(&app, 1_000_000).expect("age app");
    let app_bytes = fs::read(&app).expect("read app");

    write_file(
        temp.path(),
        "gui/dashboard.html",
        "<!doctype html><html><script>window.value = 3;</script></html>\n",
    );
    let error = check_build_sync::run(temp.path(), &["--fix".to_string()])
        .expect_err("stale build artifact cannot be auto-rewritten");
    assert!(
        error.contains("构建产物") || error.contains("App"),
        "unexpected error: {error}"
    );
    assert_eq!(fs::read(&app).expect("read app after"), app_bytes);
    build_gui::check(temp.path()).expect("dist was rebuilt by --fix");
}

#[test]
fn arguments_are_strict() {
    let temp = TempDir::new("build-sync-args");
    assert!(check_build_sync::parse_args(&["--help".to_string()]).is_ok());
    assert!(check_build_sync::parse_args(&["--fix".to_string()]).is_ok());
    assert!(check_build_sync::parse_args(&["--check".to_string()]).is_err());
    assert!(check_build_sync::parse_args(&["--wat".to_string()]).is_err());
    assert!(check_build_sync::parse_args(&["--fix".to_string(), "--fix".to_string()]).is_err());
    assert!(check_build_sync::run(temp.path(), &["extra".to_string()]).is_err());
}
