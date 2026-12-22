mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;
use support::{copy_dir_all, snapshot_tree, tree_sha256, workspace_root, TempDir};
use xtask::build_gui;

fn seed_gui(root: &Path) {
    let source = workspace_root().join("gui");
    copy_dir_all(&source.join("assets"), &root.join("gui").join("assets"))
        .expect("copy gui assets");
    fs::create_dir_all(root.join("gui")).expect("create gui dir");
    for name in ["dashboard.html", "popover.html"] {
        fs::copy(source.join(name), root.join("gui").join(name)).expect("copy gui source");
    }
}

fn fixture_root() -> std::path::PathBuf {
    workspace_root().join("fixtures").join("parity").join("gui")
}

fn seed_fixture_gui(root: &Path) {
    let fixture = fixture_root();
    let app_js = fs::read_to_string(fixture.join("app.js")).expect("read v0.60 app.js fixture");
    let dashboard =
        fs::read_to_string(fixture.join("dashboard.html")).expect("read v0.60 dashboard fixture");
    assert_eq!(
        dashboard.matches(build_gui::SCRIPT_TAG).count(),
        1,
        "v0.60 dashboard fixture must contain exactly one external script tag"
    );
    let mut inline_script = String::from("<script>");
    inline_script.push_str(&app_js);
    inline_script.push_str("</script>");
    let source_dashboard = dashboard.replacen(build_gui::SCRIPT_TAG, &inline_script, 1);
    fs::create_dir_all(root.join("gui")).expect("create fixture gui");
    fs::write(root.join("gui").join("dashboard.html"), source_dashboard)
        .expect("write reconstructed v0.60 dashboard");
    fs::copy(
        fixture.join("popover.html"),
        root.join("gui").join("popover.html"),
    )
    .expect("copy v0.60 popover fixture");
    copy_dir_all(&fixture.join("assets"), &root.join("gui").join("assets"))
        .expect("copy v0.60 asset fixtures");
}

#[test]
fn build_matches_byte_fixtures_and_is_deterministic() {
    let fixture_temp = TempDir::new("build-gui-fixture");
    seed_fixture_gui(fixture_temp.path());

    build_gui::build(fixture_temp.path()).expect("build v0.60 gui fixture");
    let first_tree = snapshot_tree(&fixture_temp.path().join("gui").join("dist"));
    let first_hash = tree_sha256(&fixture_temp.path().join("gui").join("dist"));

    let metadata: Value = serde_json::from_str(
        &fs::read_to_string(fixture_root().join("metadata.json")).expect("read gui metadata"),
    )
    .expect("parse gui metadata");
    let files = metadata["files"].as_array().expect("metadata files");
    assert_eq!(files.len(), 6);
    let expected_paths: BTreeSet<String> = files
        .iter()
        .map(|entry| entry["path"].as_str().expect("fixture path").to_string())
        .collect();
    assert_eq!(
        first_tree.keys().cloned().collect::<BTreeSet<_>>(),
        expected_paths
    );
    for entry in files {
        let relative = entry["path"].as_str().expect("fixture path");
        let expected = fs::read(fixture_root().join(relative)).expect("read expected fixture");
        let actual = fs::read(fixture_temp.path().join("gui").join("dist").join(relative))
            .expect("read built file");
        assert_eq!(actual, expected, "byte mismatch for {relative}");
        assert_eq!(
            actual.len() as u64,
            entry["bytes"].as_u64().expect("fixture byte count")
        );
        assert_eq!(
            xtask::privacy::sha256_hex(&actual),
            entry["sha256"].as_str().expect("fixture sha256")
        );
    }

    build_gui::build(fixture_temp.path()).expect("second fixture build gui");
    assert_eq!(
        snapshot_tree(&fixture_temp.path().join("gui").join("dist")),
        first_tree
    );
    assert_eq!(
        tree_sha256(&fixture_temp.path().join("gui").join("dist")),
        first_hash
    );

    let live_temp = TempDir::new("build-gui-live");
    seed_gui(live_temp.path());
    build_gui::build(live_temp.path()).expect("build live gui");
    let live_tree = snapshot_tree(&live_temp.path().join("gui").join("dist"));
    assert!(live_tree.contains_key("dashboard.html"));
    assert!(live_tree.contains_key("app.js"));
    assert!(live_tree.contains_key("popover.html"));
    assert!(live_tree.keys().any(|path| path.ends_with(".woff2")));
    build_gui::build(live_temp.path()).expect("second live build gui");
    assert_eq!(
        snapshot_tree(&live_temp.path().join("gui").join("dist")),
        live_tree
    );
    build_gui::run(live_temp.path(), &["--check".to_string()]).expect("live gui check");
}

#[test]
fn check_fails_on_drift_and_does_not_repair() {
    let temp = TempDir::new("build-gui-check");
    seed_gui(temp.path());
    build_gui::build(temp.path()).expect("initial build");
    build_gui::run(temp.path(), &["--check".to_string()]).expect("in-sync check");

    let app_js = temp.path().join("gui").join("dist").join("app.js");
    let original = fs::read(&app_js).expect("read app.js");
    let mut drifted = original.clone();
    drifted.extend_from_slice(b"\n// drift\n");
    fs::write(&app_js, &drifted).expect("write drift");

    let error =
        build_gui::run(temp.path(), &["--check".to_string()]).expect_err("drift must fail --check");
    assert!(error.contains("check") || error.contains("同步") || error.contains("drift"));
    assert_eq!(fs::read(&app_js).expect("read drifted app.js"), drifted);

    build_gui::build(temp.path()).expect("rebuild");
    assert_eq!(fs::read(&app_js).expect("read repaired app.js"), original);
    build_gui::run(temp.path(), &["--check".to_string()]).expect("repaired check");
}

#[test]
fn missing_referenced_asset_fails() {
    let temp = TempDir::new("build-gui-missing");
    seed_gui(temp.path());
    fs::remove_file(
        temp.path()
            .join("gui")
            .join("assets")
            .join("fonts")
            .join("ibmplexmono-latin-400.woff2"),
    )
    .expect("remove referenced font");

    let error = build_gui::build(temp.path()).expect_err("missing asset must fail");
    assert!(
        error.contains("assets/fonts/ibmplexmono-latin-400.woff2"),
        "unexpected error: {error}"
    );
    assert!(!temp.path().join("gui").join("dist").exists());
}

#[test]
fn popover_referenced_asset_is_also_validated() {
    let temp = TempDir::new("build-gui-popover-missing");
    seed_gui(temp.path());
    let popover = temp.path().join("gui").join("popover.html");
    let mut html = fs::read_to_string(&popover).expect("read popover");
    html.push_str("\n<link rel=\"stylesheet\" href=\"assets/missing.css\">\n");
    fs::write(&popover, html).expect("write popover");

    let error = build_gui::build(temp.path()).expect_err("missing popover asset must fail");
    assert!(
        error.contains("assets/missing.css"),
        "unexpected error: {error}"
    );
    assert!(!temp.path().join("gui").join("dist").exists());
}

#[test]
fn prepare_only_runs_available_build_gui() {
    let temp = TempDir::new("prepare");
    seed_gui(temp.path());

    xtask::run_in(temp.path(), vec!["prepare".to_string()]).expect("prepare");
    assert!(temp
        .path()
        .join("gui")
        .join("dist")
        .join("dashboard.html")
        .is_file());
    assert!(temp
        .path()
        .join("gui")
        .join("dist")
        .join("assets")
        .join("fonts")
        .is_dir());
}

#[test]
fn build_gui_rejects_unknown_arguments() {
    let temp = TempDir::new("build-gui-args");
    seed_gui(temp.path());
    assert!(build_gui::run(temp.path(), &["--wat".to_string()]).is_err());
}
