mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use support::{snapshot_tree, write_file, TempDir};
use xtask::readme_stats;

fn seed_stats_workspace(root: &Path) {
    write_file(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"xtask\"]\nresolver = \"2\"\n",
    );
    write_file(
        root,
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        root,
        "crates/sms-alpha/Cargo.toml",
        "[package]\nname = \"sms-alpha\"\nversion = \"0.1.0\"\n",
    );
    write_file(
        root,
        "crates/sms-alpha/src/lib.rs",
        "#[cfg(test)]\nmod tests {\n    #[test]\n    fn one() {}\n    #[tokio::test]\n    async fn two() {}\n}\n",
    );
    write_file(
        root,
        "crates/sms-alpha/src/nested.rs",
        "pub fn nested() {}\n",
    );
    write_file(
        root,
        "crates/sms-alpha/tests/basic.rs",
        "#[test]\nfn three() {}\n#[test]\nfn four() {}\n",
    );
    write_file(
        root,
        "crates/sms-cli/Cargo.toml",
        "[package]\nname = \"sms-cli\"\nversion = \"0.1.0\"\n",
    );
    write_file(root, "crates/sms-cli/src/lib.rs", "pub fn run() {}\n");
    write_file(
        root,
        "crates/sms-cli/src/cli.rs",
        "pub const FLAGS: &[&str] = &[\"--alpha\", \"--beta\", \"--gamma\", \"--alpha\"];\n#[arg(long = \"delta\")]\nfn cli_flag() {}\n// \"--commented\"\n",
    );
    write_file(
        root,
        "gui/dashboard.html",
        "<button data-page=\"overview\"></button><button data-page=\"skills\"></button><button data-page=\"overview\"></button><section id=\"page-overview\"></section><section id=\"page-skills\"></section><section id=\"page-changes\"></section>\n",
    );
    write_file(
        root,
        "README.md",
        "# Stats\n\n\
crates <!--stats:workspace-crates-->0<!--/stats-->\n\
modules <!--stats:rust-modules-->0<!--/stats-->\n\
core <!--stats:core-modules-->0<!--/stats-->\n\
tests <!--stats:rust-tests-->0<!--/stats-->\n\
test-files <!--stats:test-files-->0<!--/stats-->\n\
flags <!--stats:cli-options-->0<!--/stats-->\n\
sidebar <!--stats:gui-pages-sidebar-->0<!--/stats-->\n\
total <!--stats:gui-pages-total-->0<!--/stats-->\n",
    );
}

fn expected_metrics() -> BTreeMap<String, usize> {
    BTreeMap::from([
        ("cli-options".to_string(), 4),
        ("core-modules".to_string(), 4),
        ("gui-pages-sidebar".to_string(), 2),
        ("gui-pages-total".to_string(), 3),
        ("rust-modules".to_string(), 4),
        ("rust-tests".to_string(), 4),
        ("test-files".to_string(), 1),
        ("workspace-crates".to_string(), 3),
    ])
}

#[test]
fn metrics_are_computed_from_rust_workspace_ui_and_tests() {
    let temp = TempDir::new("readme-metrics");
    seed_stats_workspace(temp.path());
    let metrics = readme_stats::collect_metrics(temp.path()).expect("collect metrics");
    assert_eq!(metrics, expected_metrics());
}

#[test]
fn check_reports_drift_without_writing_and_fix_updates_all_markers() {
    let temp = TempDir::new("readme-check");
    seed_stats_workspace(temp.path());
    let before = snapshot_tree(temp.path());

    let error = readme_stats::run(temp.path(), &["--check".to_string()])
        .expect_err("stale markers must fail check");
    assert!(error.contains("README"), "unexpected error: {error}");
    assert_eq!(snapshot_tree(temp.path()), before);

    readme_stats::run(temp.path(), &["--fix".to_string()]).expect("fix");
    let fixed = fs::read_to_string(temp.path().join("README.md")).expect("README");
    for (key, value) in expected_metrics() {
        let marker = format!("<!--stats:{key}-->{value}<!--/stats-->");
        assert!(fixed.contains(&marker), "missing updated marker {marker}");
    }
    readme_stats::run(temp.path(), &["--check".to_string()]).expect("in sync");
    readme_stats::run(temp.path(), &[]).expect("default mode is check");
}

#[test]
fn check_and_fix_reject_unknown_markers_without_writing() {
    let temp = TempDir::new("readme-unknown");
    seed_stats_workspace(temp.path());
    let mut readme = fs::read_to_string(temp.path().join("README.md")).expect("README");
    readme.push_str("\n<!--stats:mystery-->1<!--/stats-->\n");
    fs::write(temp.path().join("README.md"), &readme).expect("write README");
    let before = snapshot_tree(temp.path());

    assert!(readme_stats::run(temp.path(), &["--check".to_string()]).is_err());
    let error = readme_stats::run(temp.path(), &["--fix".to_string()])
        .expect_err("unknown markers must not be rewritten");
    assert!(error.contains("mystery"), "unexpected error: {error}");
    assert_eq!(snapshot_tree(temp.path()), before);
}

#[test]
fn missing_readme_or_markers_is_an_error() {
    let temp = TempDir::new("readme-missing");
    assert!(readme_stats::run(temp.path(), &["--check".to_string()]).is_err());
    write_file(temp.path(), "README.md", "# No markers\n");
    let error =
        readme_stats::run(temp.path(), &["--check".to_string()]).expect_err("markers are required");
    assert!(error.contains("marker") || error.contains("标记"));
}
