use std::fs;

use sms_skills::frontmatter::{
    infer_cli_kind, parse_frontmatter_text, split_frontmatter, update_frontmatter_metadata,
    SkillFrontmatter,
};
use tempfile::tempdir;

#[test]
fn parses_supported_frontmatter_fields_and_fallback_metadata() {
    let text = "---\n\
title: Sample Skill\n\
description: Short description\n\
version: 2.1\n\
requires_cli: true\n\
cli: sample-cli\n\
homepage: https://example.invalid/skill\n\
---\nbody\n";
    let parsed = parse_frontmatter_text(text);
    assert_eq!(parsed.name, "Sample Skill");
    assert_eq!(parsed.description, "Short description");
    assert_eq!(parsed.version, "2.1");
    assert_eq!(parsed.requires_cli, "true");
    assert_eq!(parsed.cli, "sample-cli");
    assert_eq!(parsed.homepage, "https://example.invalid/skill");

    let nested = "---\nmetadata:\n  short-description: From metadata\n  homepage: https://example.invalid/home\n---\n";
    let parsed = parse_frontmatter_text(nested);
    assert_eq!(parsed.description, "From metadata");
    assert_eq!(parsed.homepage, "https://example.invalid/home");
}

#[test]
fn invalid_or_absent_frontmatter_is_fail_open() {
    assert_eq!(
        parse_frontmatter_text("# no frontmatter"),
        SkillFrontmatter::default()
    );
    assert_eq!(
        parse_frontmatter_text("---\n: bad: yaml\n---\n"),
        SkillFrontmatter::default()
    );
    assert!(split_frontmatter("---\nunterminated").is_none());
}

#[test]
fn cli_inference_handles_bool_string_and_missing() {
    let fm = SkillFrontmatter {
        requires_cli: "true".to_string(),
        cli: "demo".to_string(),
        ..SkillFrontmatter::default()
    };
    assert!(infer_cli_kind(&fm).0);
    let fm = SkillFrontmatter {
        requires_cli: "tool-name".to_string(),
        ..SkillFrontmatter::default()
    };
    let (is_cli, cli, _) = infer_cli_kind(&fm);
    assert!(is_cli);
    assert_eq!(cli, "tool-name");
    assert!(!infer_cli_kind(&SkillFrontmatter::default()).0);
}

#[test]
fn update_is_atomic_backed_up_and_preserves_body() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("SKILL.md");
    let original = "---\nname: old\n# keep comment\ntitle: old\ndescription: old desc\n---\n\n# Body\nunchanged\n";
    fs::write(&path, original).unwrap();
    let dry = update_frontmatter_metadata(&path, Some("new"), Some("new desc"), true).unwrap();
    assert_eq!(dry.status, "dry-run");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    let updated = update_frontmatter_metadata(&path, Some("new"), Some("new desc"), false).unwrap();
    assert_eq!(updated.status, "ok");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("name: new"));
    assert!(text.contains("# keep comment"));
    assert!(text.contains("title: new"));
    assert!(text.contains("description: new desc"));
    assert!(text.ends_with("\n# Body\nunchanged\n"));
    assert!(std::path::Path::new(updated.backup.as_deref().unwrap()).is_file());
}
