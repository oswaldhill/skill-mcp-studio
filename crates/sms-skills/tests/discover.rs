use std::collections::BTreeMap;
use std::fs;

use sms_skills::discover::{
    discover_skill_records, get_skills_summary, read_skill_meta, repo_skill_names,
    scan_skill_nesting, scan_skills_distribution,
};
use tempfile::tempdir;

#[test]
fn discovers_top_level_nested_and_excludes_reserved() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("skills");
    fs::create_dir_all(root.join("alpha")).unwrap();
    fs::write(
        root.join("alpha/SKILL.md"),
        "---\nname: Alpha\ndescription: first\ntitle: ignored\n---\nbody\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("container/nested")).unwrap();
    fs::write(
        root.join("container/nested/SKILL.md"),
        "---\ndescription: nested skill\n---\nbody\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("container/plain")).unwrap();
    fs::create_dir_all(root.join("_backup/ignored")).unwrap();
    fs::create_dir_all(root.join("_trash/ignored")).unwrap();
    fs::create_dir_all(root.join(".system")).unwrap();
    fs::write(
        root.join("_backup/ignored/SKILL.md"),
        "---\nname: ignored\n---\n",
    )
    .unwrap();

    let distribution = scan_skills_distribution(&root);
    assert_eq!(distribution.total_skills, 3);
    assert_eq!(distribution.skill_subdirs, 2);
    assert_eq!(distribution.dot_prefix_count, 1);
    assert!(!distribution.skill_names.contains(&"_backup".to_string()));
    assert!(!distribution.skill_names.contains(&"_trash".to_string()));
    assert_eq!(repo_skill_names(&root), vec!["alpha", "container"]);

    let nesting = scan_skill_nesting(&root);
    assert_eq!(
        nesting.get("container").unwrap(),
        &vec!["container/nested".to_string()]
    );

    let records = discover_skill_records(&root).unwrap();
    assert!(records
        .iter()
        .any(|record| record.name == "alpha" && !record.nested));
    assert!(records.iter().any(|record| record.relative_path.as_deref()
        == Some("container/nested")
        && record.nested));
    assert!(!records.iter().any(|record| record.name.contains("ignored")));
}

#[test]
fn metadata_and_summary_report_missing_and_duplicates() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("skills");
    for name in ["pdf-maker", "nano-pdf"] {
        fs::create_dir_all(root.join(name)).unwrap();
        fs::write(
            root.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name}\nversion: 1.2\n---\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(root.join("no-doc")).unwrap();

    let meta = read_skill_meta(&root, &["pdf-maker".to_string()]);
    assert_eq!(meta["pdf-maker"].version.as_deref(), Some("1.2"));
    assert_eq!(meta["pdf-maker"].name, "pdf-maker");

    let summary = get_skills_summary(&root);
    assert_eq!(summary.missing_skillmd, vec!["no-doc"]);
    assert!(summary
        .duplicates
        .iter()
        .any(|group| group.group == "关键词: pdf"));
    assert!(summary
        .suggestions
        .iter()
        .any(|line| line.contains("缺少 SKILL.md")));
}

#[test]
fn distribution_handles_missing_directory() {
    let temp = tempdir().unwrap();
    let summary = get_skills_summary(&temp.path().join("missing"));
    assert_eq!(summary.distribution.total_skills, 0);
    assert_eq!(summary.suggestions, vec!["skills 目录为空，暂无建议"]);
    let empty: BTreeMap<String, Vec<String>> = BTreeMap::new();
    assert!(empty.is_empty());
}
