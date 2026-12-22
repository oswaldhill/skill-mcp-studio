mod support;

use support::{snapshot_tree, write_file, TempDir};
use xtask::release_notes;

fn changelog() -> &'static str {
    "# 变更日志\n\n\
## [Unreleased]\n\n\
- 未发布内容\n\n\
## [v1.2.3] - 2026-12-22\n\n\
### 新增\n\n\
- 目标版本正文\n\n\
### 修复\n\n\
- 另一条正文\n\n\
## [v1.2.2] - 2026-12-01\n\n\
- 旧版本正文\n"
}

#[test]
fn extracts_exact_tag_section_and_stops_at_next_heading() {
    let body = release_notes::extract_section(changelog(), "v1.2.3").expect("section");
    assert_eq!(
        body,
        "### 新增\n\n- 目标版本正文\n\n### 修复\n\n- 另一条正文"
    );
    assert!(!body.contains("旧版本正文"));
    assert!(!body.contains("Unreleased"));
}

#[test]
fn missing_or_empty_section_fails() {
    let temp = TempDir::new("release-notes-empty");
    write_file(
        temp.path(),
        "CHANGELOG.md",
        "## [v1.2.3]\n\n\n## [v1.2.2]\n\n- old\n",
    );
    assert!(release_notes::extract_section(changelog(), "v9.9.9").is_err());
    assert!(release_notes::extract_section(changelog(), "v1.2.2").is_ok());
    let error = release_notes::run(temp.path(), &["--tag".to_string(), "v1.2.3".to_string()])
        .expect_err("empty body must fail");
    assert!(error.contains("空") || error.contains("empty"));
}

#[test]
fn run_is_read_only_and_validates_arguments() {
    let temp = TempDir::new("release-notes-readonly");
    write_file(temp.path(), "CHANGELOG.md", changelog());
    let before = snapshot_tree(temp.path());

    release_notes::run(temp.path(), &["--tag".to_string(), "v1.2.3".to_string()])
        .expect("extract release notes");
    assert_eq!(snapshot_tree(temp.path()), before);

    assert!(release_notes::run(temp.path(), &[]).is_err());
    assert!(release_notes::run(
        temp.path(),
        &[
            "--tag".to_string(),
            "v1.2.3".to_string(),
            "--wat".to_string()
        ]
    )
    .is_err());
    assert!(
        release_notes::run(temp.path(), &["--tag".to_string(), "bad tag".to_string()]).is_err()
    );
    assert!(release_notes::run(temp.path(), &["--help".to_string()]).is_ok());
}
