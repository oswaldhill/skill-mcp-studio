use std::collections::BTreeMap;
use std::fs;

use sms_skills::merge::{
    alias_target, desc_tokens, jaccard, merge_group, norm_desc, pairs_by_rules, scan_advice,
    stem_name, substantive_tokens, MergeMeta,
};
use tempfile::tempdir;

fn meta(name: &str, description: &str) -> MergeMeta {
    MergeMeta {
        name: name.to_string(),
        description: description.to_string(),
        upstream: false,
        source: None,
        load: 0,
        sessions: 0,
        last_used: None,
        has_scripts: false,
        has_license: false,
        lock_coverage: 0.0,
    }
}

const LONG_A: &str = "统一的 IMA OpenAPI 技能，支持笔记管理和知识库操作。当用户提到知识库、资料库、笔记、备忘录、记事，或者想要上传文件、添加网页到知识库、搜索知识库内容时，使用此 skill。即使用户没有明确说知识库或笔记，只要意图涉及文件上传到知识库、网页收藏、知识搜索、个人文档存取，也应触发此 skill。";

#[test]
fn normalization_stem_and_alias_detection() {
    assert_eq!(norm_desc("Foo, BAR!\n baz"), "foobarbaz");
    assert_eq!(stem_name("grafana-dashboards"), "grafana-dashboard");
    assert_eq!(stem_name("grafana-dashboarding"), "grafana-dashboard");
    assert_eq!(stem_name("grafana-oss"), "grafana-oss");
    assert!(substantive_tokens("sensteed-java8-standard").contains("java8"));
    assert_eq!(
        alias_target("仅当用户显式指定 lark-note 时使用，相关请求统一交由 lark-meeting 技能处理。")
            .as_deref(),
        Some("lark-meeting")
    );
    assert!(alias_target("搜索请统一交由 lark-drive 处理").is_none());
}

#[test]
fn advisor_groups_identical_descriptions_and_blocks_variants() {
    let mut a = meta("ima", LONG_A);
    let mut b = meta("ima-skill", LONG_A);
    a.load = 0;
    b.load = 7;
    let c = meta(
        "other",
        "Completely different operational instructions for a separate domain.",
    );
    let (actionable, upstream, rejected) = pairs_by_rules(&[a, b, c]);
    assert!(upstream.is_empty());
    assert!(rejected.is_empty());
    assert_eq!(actionable.len(), 1);
    assert_eq!(actionable[0].rule, "T1");
    assert_eq!(actionable[0].keep, "ima-skill");

    let std8 = meta("sensteed-java8-standard", "Apply or audit the Sensteed Java 8 microservice standard for Java 8, Spring Boot 2.7, Spring Cloud 2021, Maven, security, testing, observability, and deployment work.");
    let std17 = meta("sensteed-java17-standard", "Apply or audit the Sensteed Java 17 microservice standard for Java 17, Spring Boot 3.5, Spring Cloud 2025, Maven, security, testing, observability, and deployment work.");
    let (actionable, _, rejected) = pairs_by_rules(&[std8, std17]);
    assert!(actionable.is_empty());
    assert!(rejected.iter().any(|item| item.kind == "variant"));
    assert!(jaccard(&desc_tokens(LONG_A), &desc_tokens(LONG_A)) > 0.99);
}

#[test]
fn alias_shell_folds_into_declared_target_and_dangling_is_rejected() {
    let shell = meta(
        "lark-minutes",
        "仅当用户或上游配置显式指定 lark-minutes 时使用，相关请求统一交由 lark-meeting 技能处理。",
    );
    let mut target = meta(
        "lark-meeting",
        "会议管理技能：预约会议、查询列表、管理参会成员。",
    );
    target.load = 77;
    let (actionable, _, rejected) = pairs_by_rules(&[shell.clone(), target]);
    assert!(rejected.is_empty());
    assert_eq!(actionable[0].rule, "T2");
    assert_eq!(actionable[0].keep, "lark-meeting");
    assert_eq!(actionable[0].fold, vec!["lark-minutes"]);

    let (_, upstream, rejected) = pairs_by_rules(&[shell]);
    assert!(upstream.is_empty());
    assert_eq!(rejected[0].kind, "dangling_alias");
}

#[test]
fn merge_group_rejects_stale_and_moves_folded_to_trash_with_backup() {
    let temp = tempdir().unwrap();
    let unified = temp.path().join("unified");
    for name in ["ima", "ima-skill"] {
        fs::create_dir_all(unified.join(name)).unwrap();
        fs::write(
            unified.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {LONG_A}\n---\n"),
        )
        .unwrap();
    }
    let advice = scan_advice(&unified, None, None);
    assert_eq!(advice.actionable.len(), 1);
    let stale = merge_group("nope", &["ima".to_string()], &unified, false, Some(&advice));
    assert_eq!(stale.status, "error");
    assert!(unified.join("ima").is_dir());

    let keep = advice.actionable[0].keep.clone();
    let fold = advice.actionable[0].fold.clone();
    let dry = merge_group(&keep, &fold, &unified, true, Some(&advice));
    assert_eq!(dry.status, "dry-run");
    assert!(unified.join(&fold[0]).is_dir());

    let actual = merge_group(&keep, &fold, &unified, false, Some(&advice));
    assert_eq!(actual.status, "ok");
    assert!(unified.join(&keep).is_dir());
    assert!(!unified.join(&fold[0]).exists());
    assert!(fs::read_dir(unified.join("_trash"))
        .unwrap()
        .next()
        .is_some());
    assert!(fs::read_dir(unified.join("_backup"))
        .unwrap()
        .next()
        .is_some());

    let _: BTreeMap<String, String> = BTreeMap::new();
}
