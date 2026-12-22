use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::backup::soft_delete_workspace_skill;

const T1_MIN_LEN: usize = 40;
const JACCARD_MIN: f64 = 0.6;
const MAX_FOLD: usize = 20;

pub type MergeUsageMap = BTreeMap<String, (u64, u64, Option<DateTime<Utc>>)>;
pub type MergeInstalledMap = BTreeMap<String, (bool, Option<String>)>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeMeta {
    pub name: String,
    pub description: String,
    pub upstream: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub load: u64,
    #[serde(default)]
    pub sessions: u64,
    #[serde(default)]
    pub last_used: Option<DateTime<Utc>>,
    #[serde(default)]
    pub has_scripts: bool,
    #[serde(default)]
    pub has_license: bool,
    #[serde(default)]
    pub lock_coverage: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeMemberView {
    pub name: String,
    pub upstream: bool,
    pub load: u64,
    pub sessions: u64,
    pub last_used: Option<DateTime<Utc>>,
    pub has_scripts: bool,
    pub has_license: bool,
    pub lock_coverage: f64,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeGroup {
    pub id: String,
    pub rule: String,
    pub members: Vec<String>,
    pub keep: String,
    pub fold: Vec<String>,
    pub fold_into: Option<String>,
    pub evidence: String,
    pub rules_hit: Vec<String>,
    pub detail: Vec<MergeMemberView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeUpstreamGroup {
    pub rule: String,
    pub members: Vec<String>,
    pub evidence: String,
    pub sources: BTreeMap<String, Option<String>>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeRejection {
    pub kind: String,
    pub members: Vec<String>,
    pub rule: Option<String>,
    pub fold_into: Option<String>,
    pub fold_into_exists: Option<bool>,
    pub jaccard: Option<f64>,
    pub blocked_by: Vec<String>,
    pub verdict: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeSummary {
    pub scanned: usize,
    pub actionable_groups: usize,
    pub actionable_skills: usize,
    pub upstream_only_groups: usize,
    pub rejected_entries: usize,
    pub zero_touch_in_actionable: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeAdvice {
    pub source: String,
    pub since: Option<String>,
    pub scanned_skills: usize,
    pub usage_scanned_files: Option<usize>,
    pub actionable: Vec<MergeGroup>,
    pub upstream_only: Vec<MergeUpstreamGroup>,
    pub rejected: Vec<MergeRejection>,
    pub summary: MergeSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeFailure {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeExecStep {
    pub step: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeExecResult {
    pub status: String,
    pub message: String,
    pub keep: String,
    pub folded: Vec<String>,
    pub failed: Vec<MergeFailure>,
    pub steps: Vec<MergeExecStep>,
}

pub fn norm_desc(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect()
}

pub fn desc_tokens(text: &str) -> BTreeSet<String> {
    let low = text.to_lowercase();
    let mut tokens = BTreeSet::new();
    let mut ascii_run = String::new();
    let mut cjk_run: Vec<char> = Vec::new();
    let flush_ascii = |run: &mut String, out: &mut BTreeSet<String>| {
        if run.len() >= 3 {
            out.insert(run.clone());
        }
        run.clear();
    };
    let flush_cjk = |run: &mut Vec<char>, out: &mut BTreeSet<String>| {
        if run.len() == 1 {
            out.insert(run[0].to_string());
        } else if run.len() > 1 {
            for pair in run.windows(2) {
                out.insert(pair.iter().collect());
            }
        }
        run.clear();
    };
    for ch in low.chars() {
        if ch.is_ascii_lowercase() {
            flush_cjk(&mut cjk_run, &mut tokens);
            ascii_run.push(ch);
        } else {
            flush_ascii(&mut ascii_run, &mut tokens);
            if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
                cjk_run.push(ch);
            } else {
                flush_cjk(&mut cjk_run, &mut tokens);
            }
        }
    }
    flush_ascii(&mut ascii_run, &mut tokens);
    flush_cjk(&mut cjk_run, &mut tokens);
    tokens
}

pub fn name_tokens(name: &str) -> BTreeSet<String> {
    name.split('-')
        .filter(|part| part.chars().count() > 1)
        .map(str::to_string)
        .collect()
}

pub fn stem_name(name: &str) -> String {
    name.split('-')
        .map(|part| {
            if part.len() <= 4 {
                return part.to_string();
            }
            for suffix in ["ing", "ed", "s"] {
                if let Some(stem) = part.strip_suffix(suffix) {
                    return stem.to_string();
                }
            }
            part.to_string()
        })
        .collect::<Vec<_>>()
        .join("-")
}

fn substantive_set() -> BTreeSet<&'static str> {
    [
        "android",
        "ios",
        "vue",
        "react",
        "nodejs",
        concat!("py", "thon"),
        "frontend",
        "java",
        "kotlin",
        "swift",
        "web",
        "review",
        "oss",
        "openapi",
        "alerting",
        "promql",
        "opentelemetry",
        "bridge",
        "cli",
        "v1",
        "v2",
        "v3",
    ]
    .into_iter()
    .collect()
}

fn noise_suffixes() -> BTreeSet<&'static str> {
    [
        "skill", "skills", "unified", "unifier", "manager", "pro", "max", "tools", "core", "suite",
        "helper", "common",
    ]
    .into_iter()
    .collect()
}

pub fn substantive_tokens(name: &str) -> BTreeSet<String> {
    let substantive = substantive_set();
    name_tokens(name)
        .into_iter()
        .filter(|token| {
            substantive.contains(token.as_str()) || token.chars().any(|ch| ch.is_ascii_digit())
        })
        .collect()
}

pub fn jaccard(left: &BTreeSet<String>, right: &BTreeSet<String>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let intersection = left.intersection(right).count();
    let union = left.union(right).count();
    intersection as f64 / union as f64
}

pub fn alias_target(description: &str) -> Option<String> {
    if !description.contains("仅当") {
        return None;
    }
    let marker = "统一交由";
    let start = description.find(marker)? + marker.len();
    let rest = description[start..].trim_start();
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if !first.is_ascii_lowercase() {
        return None;
    }
    let mut end = first.len_utf8();
    for (index, ch) in chars {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' {
            end = index + ch.len_utf8();
        } else {
            break;
        }
    }
    Some(rest[..end].to_string())
}

fn family(name: &str) -> &str {
    name.split('-').next().unwrap_or(name)
}

type Hit = (u8, String, String, String, String);

fn collect_pairs(metas: &[MergeMeta]) -> (Vec<Hit>, Vec<MergeRejection>) {
    let by: BTreeMap<&str, &MergeMeta> = metas
        .iter()
        .map(|meta| (meta.name.as_str(), meta))
        .collect();
    let names: Vec<String> = by.keys().map(|name| (*name).to_string()).collect();
    let mut hits = Vec::new();
    let mut rejected = Vec::new();
    for name in &names {
        let meta = by[name.as_str()];
        let Some(target) = alias_target(&meta.description) else {
            continue;
        };
        if !by.contains_key(target.as_str()) {
            rejected.push(MergeRejection {
                kind: "dangling_alias".to_string(),
                members: vec![name.clone(), target.clone()],
                rule: Some("T2".to_string()),
                fold_into: Some(target.clone()),
                fold_into_exists: Some(false),
                jaccard: None,
                blocked_by: vec!["转发目标不存在".to_string()],
                verdict: format!("{name} 自称交由 {target} 处理，但 {target} 不在技能库中（悬空引用），不构成合并建议"),
            });
        } else {
            hits.push((
                2,
                "T2".to_string(),
                name.clone(),
                target.clone(),
                format!("自述转发壳：统一交由 {target} 处理"),
            ));
        }
    }
    for index in 0..names.len() {
        for other_index in index + 1..names.len() {
            let a = &names[index];
            let b = &names[other_index];
            let left = by[a.as_str()];
            let right = by[b.as_str()];
            let na = norm_desc(&left.description);
            let nb = norm_desc(&right.description);
            if na.chars().count() > T1_MIN_LEN && na == nb {
                hits.push((
                    1,
                    "T1".to_string(),
                    a.clone(),
                    b.clone(),
                    format!("描述归一后逐字相同（{} 字）", na.chars().count()),
                ));
                continue;
            }
            let similarity = jaccard(
                &desc_tokens(&left.description),
                &desc_tokens(&right.description),
            );
            if similarity >= JACCARD_MIN {
                let tokens: BTreeSet<String> =
                    name_tokens(a).union(&name_tokens(b)).cloned().collect();
                let blocked: Vec<String> = substantive_tokens(a)
                    .union(&substantive_tokens(b))
                    .filter(|token| tokens.contains(*token))
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let diff: BTreeSet<String> = name_tokens(a)
                    .symmetric_difference(&name_tokens(b))
                    .cloned()
                    .collect();
                let noise = noise_suffixes();
                if !blocked.is_empty() {
                    rejected.push(MergeRejection {
                        kind: "variant".to_string(),
                        members: vec![a.clone(), b.clone()],
                        rule: None,
                        fold_into: None,
                        fold_into_exists: None,
                        jaccard: Some((similarity * 1000.0).round() / 1000.0),
                        blocked_by: blocked,
                        verdict: "有意变体（版本/语言/实现面分册），不合并".to_string(),
                    });
                } else if !diff.is_empty()
                    && diff.iter().all(|token| noise.contains(token.as_str()))
                {
                    let diff_list: Vec<String> = diff.into_iter().collect();
                    hits.push((
                        4,
                        "T4".to_string(),
                        a.clone(),
                        b.clone(),
                        format!(
                            "描述高度相似（Jaccard={similarity:.2}）且名称差异仅为噪声后缀 {diff_list:?}"
                        ),
                    ));
                }
            }
        }
    }
    let mut stems: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in &names {
        stems.entry(stem_name(name)).or_default().push(name.clone());
    }
    for (stem, group) in stems {
        if group.len() < 2 {
            continue;
        }
        for index in 0..group.len() {
            for other_index in index + 1..group.len() {
                let a = &group[index];
                let b = &group[other_index];
                let all_tokens: BTreeSet<String> =
                    name_tokens(a).union(&name_tokens(b)).cloned().collect();
                let blocked: Vec<String> = substantive_tokens(a)
                    .union(&substantive_tokens(b))
                    .filter(|token| all_tokens.contains(*token))
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                if !blocked.is_empty() {
                    rejected.push(MergeRejection {
                        kind: "variant".to_string(),
                        members: vec![a.clone(), b.clone()],
                        rule: Some("T3".to_string()),
                        fold_into: None,
                        fold_into_exists: None,
                        jaccard: None,
                        blocked_by: blocked,
                        verdict: "名称词干相同但含实质限定词，按变体保留".to_string(),
                    });
                } else {
                    hits.push((
                        3,
                        "T3".to_string(),
                        a.clone(),
                        b.clone(),
                        format!("名称词干归一相同 → {stem}"),
                    ));
                }
            }
        }
    }
    (hits, rejected)
}

fn pick_keep(members: &[String], by: &BTreeMap<&str, &MergeMeta>) -> String {
    members
        .iter()
        .min_by(|left, right| {
            let a = by[left.as_str()];
            let b = by[right.as_str()];
            (
                std::cmp::Reverse(a.load),
                std::cmp::Reverse(a.description.chars().count()),
                !a.has_scripts,
                a.name.as_str(),
            )
                .cmp(&(
                    std::cmp::Reverse(b.load),
                    std::cmp::Reverse(b.description.chars().count()),
                    !b.has_scripts,
                    b.name.as_str(),
                ))
        })
        .cloned()
        .unwrap_or_default()
}

fn member_view(meta: &MergeMeta) -> MergeMemberView {
    MergeMemberView {
        name: meta.name.clone(),
        upstream: meta.upstream,
        load: meta.load,
        sessions: meta.sessions,
        last_used: meta.last_used,
        has_scripts: meta.has_scripts,
        has_license: meta.has_license,
        lock_coverage: meta.lock_coverage,
        source: meta.source.clone(),
    }
}

pub fn pairs_by_rules(
    metas: &[MergeMeta],
) -> (
    Vec<MergeGroup>,
    Vec<MergeUpstreamGroup>,
    Vec<MergeRejection>,
) {
    let by: BTreeMap<&str, &MergeMeta> = metas
        .iter()
        .map(|meta| (meta.name.as_str(), meta))
        .collect();
    let names: Vec<String> = by.keys().map(|name| (*name).to_string()).collect();
    let (hits, mut rejected) = collect_pairs(metas);
    let mut parent: BTreeMap<String, String> = names
        .iter()
        .map(|name| (name.clone(), name.clone()))
        .collect();
    fn find(parent: &mut BTreeMap<String, String>, node: &str) -> String {
        let current = parent
            .get(node)
            .cloned()
            .unwrap_or_else(|| node.to_string());
        if current == node {
            return current;
        }
        let root = find(parent, &current);
        parent.insert(node.to_string(), root.clone());
        root
    }
    let mut sorted_hits = hits.clone();
    sorted_hits.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    for hit in &sorted_hits {
        let left = find(&mut parent, &hit.2);
        let right = find(&mut parent, &hit.3);
        if left != right {
            parent.insert(left, right);
        }
    }
    let mut buckets: BTreeMap<String, Vec<Hit>> = BTreeMap::new();
    for hit in &hits {
        let root = find(&mut parent, &hit.2);
        buckets.entry(root).or_default().push(hit.clone());
    }
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in &names {
        let root = find(&mut parent, name);
        grouped.entry(root).or_default().push(name.clone());
    }
    let mut rows = Vec::new();
    let mut upstream_only = Vec::new();
    for (root, mut members) in grouped {
        if members.len() < 2 {
            continue;
        }
        members.sort();
        let group_hits = buckets.remove(&root).unwrap_or_default();
        let best = group_hits
            .iter()
            .min_by(|left, right| {
                (left.0, &left.1, &left.2, &left.3).cmp(&(right.0, &right.1, &right.2, &right.3))
            })
            .cloned()
            .expect("group formed by at least one hit");
        let rule = best.1.clone();
        let other = best.3.clone();
        let evidence = best.4.clone();
        let upstream_members: Vec<String> = members
            .iter()
            .filter(|name| by[name.as_str()].upstream)
            .cloned()
            .collect();
        let dangling = rejected.iter().any(|item| {
            item.kind == "dangling_alias"
                && item
                    .members
                    .first()
                    .is_some_and(|name| members.contains(name))
        });
        if dangling {
            continue;
        }
        let fold_into = (rule == "T2" && members.contains(&other)).then_some(other);
        if upstream_members.len() == members.len() {
            let sources = members
                .iter()
                .map(|name| (name.clone(), by[name.as_str()].source.clone()))
                .collect();
            upstream_only.push(MergeUpstreamGroup {
                rule,
                members,
                evidence,
                sources,
                note: "同属上游仓库登记项，升级会覆盖本地改动，合并交由上游处理".to_string(),
            });
            continue;
        }
        if !upstream_members.is_empty() {
            rejected.push(MergeRejection {
                kind: "mixed_source".to_string(),
                members: members.clone(),
                rule: Some(rule),
                fold_into: None,
                fold_into_exists: None,
                jaccard: None,
                blocked_by: vec!["上游与自持并存".to_string()],
                verdict: format!(
                    "跨来源并存（{} 有上游登记），需选边：改用上游版或自持一份，不归并",
                    upstream_members.join(", ")
                ),
            });
            continue;
        }
        let keep = fold_into
            .clone()
            .unwrap_or_else(|| pick_keep(&members, &by));
        let fold: Vec<String> = members
            .iter()
            .filter(|name| **name != keep)
            .cloned()
            .collect();
        let mut rules_hit: Vec<String> = group_hits.iter().map(|hit| hit.1.clone()).collect();
        rules_hit.sort();
        rules_hit.dedup();
        rows.push((
            members[0].clone(),
            members.clone(),
            MergeGroup {
                id: String::new(),
                rule,
                members: members.clone(),
                keep,
                fold,
                fold_into,
                evidence,
                rules_hit,
                detail: members
                    .iter()
                    .map(|name| member_view(by[name.as_str()]))
                    .collect(),
            },
        ));
    }
    rows.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    let mut actionable = Vec::new();
    for (index, (_, _, mut group)) in rows.into_iter().enumerate() {
        group.id = format!("grp-{:02}", index + 1);
        actionable.push(group);
    }
    actionable.sort_by(|left, right| left.id.cmp(&right.id));
    upstream_only.sort_by(|left, right| left.members[0].cmp(&right.members[0]));
    rejected.sort_by(|left, right| {
        left.members[0]
            .cmp(&right.members[0])
            .then_with(|| left.members.last().cmp(&right.members.last()))
            .then_with(|| left.kind.cmp(&right.kind))
    });
    (actionable, upstream_only, rejected)
}

fn frontmatter_description(path: &Path) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    let frontmatter = crate::frontmatter::parse_frontmatter_text(&text);
    frontmatter
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn load_metas(skills_dir: &Path) -> Vec<MergeMeta> {
    let names = crate::discover::repo_skill_names(skills_dir);
    names
        .into_iter()
        .filter(|name| skills_dir.join(name).join("SKILL.md").is_file())
        .map(|name| {
            let directory = skills_dir.join(&name);
            let description = frontmatter_description(&directory.join("SKILL.md"));
            let entries: BTreeSet<String> = fs::read_dir(&directory)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            MergeMeta {
                name,
                description,
                upstream: false,
                source: None,
                load: 0,
                sessions: 0,
                last_used: None,
                has_scripts: entries.contains("scripts") || entries.contains("references"),
                has_license: entries.iter().any(|entry| {
                    entry.to_uppercase().starts_with("LICENSE")
                        || entry.to_uppercase().starts_with("COPYING")
                }),
                lock_coverage: 0.0,
            }
        })
        .collect()
}

fn apply_meta_overrides(
    metas: &mut [MergeMeta],
    usage: Option<&MergeUsageMap>,
    installed: Option<&MergeInstalledMap>,
) {
    let mut families: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for meta in metas.iter() {
        families
            .entry(family(&meta.name).to_string())
            .or_default()
            .push(meta.name.clone());
    }
    for meta in metas.iter_mut() {
        if let Some(installed) = installed {
            if let Some((registered, source)) = installed.get(&meta.name) {
                meta.upstream = *registered;
                meta.source = source.clone();
            }
        }
        if let Some(usage) = usage {
            if let Some((load, sessions, last_used)) = usage.get(&meta.name) {
                meta.load = *load;
                meta.sessions = *sessions;
                meta.last_used = *last_used;
            }
        }
        let members = families
            .get(family(&meta.name))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if !members.is_empty() {
            let registered = members
                .iter()
                .filter(|name| {
                    installed
                        .and_then(|map| map.get(*name))
                        .map(|(registered, _)| *registered)
                        .unwrap_or(false)
                })
                .count();
            meta.lock_coverage =
                ((registered as f64 / members.len() as f64) * 1000.0).round() / 1000.0;
        }
    }
}

pub fn scan_advice(
    skills_dir: &Path,
    usage: Option<&MergeUsageMap>,
    installed: Option<&MergeInstalledMap>,
) -> MergeAdvice {
    let mut metas = load_metas(skills_dir);
    apply_meta_overrides(&mut metas, usage, installed);
    let (actionable, upstream_only, rejected) = pairs_by_rules(&metas);
    let zero_touch = actionable
        .iter()
        .flat_map(|group| group.detail.iter())
        .filter(|member| member.load == 0)
        .map(|member| member.name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    MergeAdvice {
        source: "codex-sessions+skill-lock".to_string(),
        since: None,
        scanned_skills: metas.len(),
        usage_scanned_files: None,
        summary: MergeSummary {
            scanned: metas.len(),
            actionable_groups: actionable.len(),
            actionable_skills: actionable.iter().map(|group| group.members.len()).sum(),
            upstream_only_groups: upstream_only.len(),
            rejected_entries: rejected.len(),
            zero_touch_in_actionable: zero_touch,
        },
        actionable,
        upstream_only,
        rejected,
    }
}

fn err(message: impl Into<String>) -> MergeExecResult {
    MergeExecResult {
        status: "error".to_string(),
        message: message.into(),
        keep: String::new(),
        folded: Vec::new(),
        failed: Vec::new(),
        steps: Vec::new(),
    }
}

pub fn merge_group(
    keep: &str,
    fold: &[String],
    skills_dir: &Path,
    dry_run: bool,
    advice: Option<&MergeAdvice>,
) -> MergeExecResult {
    let keep = keep.trim();
    let fold: Vec<String> = fold
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    if keep.is_empty() {
        return err("缺少保留方技能名");
    }
    if fold.is_empty() {
        return err("缺少要归并的技能名");
    }
    if fold.iter().any(|name| name == keep) {
        return err(format!("保留方 {keep} 不能同时是要归并的技能"));
    }
    if fold.len() > MAX_FOLD {
        return err(format!(
            "一次最多归并 {MAX_FOLD} 个技能，本次请求 {} 个",
            fold.len()
        ));
    }
    let computed;
    let advice = if let Some(advice) = advice {
        advice
    } else {
        computed = scan_advice(skills_dir, None, None);
        &computed
    };
    let requested: BTreeSet<&str> = fold.iter().map(String::as_str).collect();
    let group = advice.actionable.iter().find(|group| {
        group.keep == keep
            && requested
                .iter()
                .all(|name| group.members.iter().any(|member| member == name))
    });
    let Some(_group) = group else {
        return err(format!(
            "该建议已不成立：{} 与 {} 此刻不再构成可执行合并组。可能技能库已变动，请重新统计后再看。未做任何改动。",
            keep,
            fold.join(", ")
        ));
    };
    for name in std::iter::once(&keep.to_string()).chain(fold.iter()) {
        if !skills_dir.join(name).is_dir() {
            return err(format!("未找到技能目录：{name}。未做任何改动。"));
        }
    }
    let mut steps = Vec::new();
    let mut folded = Vec::new();
    let mut failed = Vec::new();
    for name in &fold {
        let result = soft_delete_workspace_skill(skills_dir, name, dry_run);
        if matches!(result.status.as_str(), "ok" | "dry-run") {
            folded.push(name.clone());
            steps.push(MergeExecStep {
                step: format!("归并 {name}"),
                status: result.status.clone(),
                message: format!("备份 {}，移入 {}", result.backup, result.path),
            });
        } else {
            failed.push(MergeFailure {
                name: name.clone(),
                message: result.message.clone(),
            });
            steps.push(MergeExecStep {
                step: format!("归并 {name}"),
                status: "error".to_string(),
                message: result.message,
            });
        }
    }
    if !failed.is_empty() && !folded.is_empty() {
        return MergeExecResult {
            status: "error".to_string(),
            message: format!(
                "部分失败：已归并 {} 个，{} 个失败。保留方 {keep} 未改动。",
                folded.len(),
                failed.len()
            ),
            keep: keep.to_string(),
            folded,
            failed,
            steps,
        };
    }
    if !failed.is_empty() {
        return MergeExecResult {
            status: "error".to_string(),
            message: format!("归并失败，未改动任何技能（{} 个失败）。", failed.len()),
            keep: keep.to_string(),
            folded: Vec::new(),
            failed,
            steps,
        };
    }
    let verb = if dry_run { "将归并" } else { "已归并" };
    MergeExecResult {
        status: if dry_run { "dry-run" } else { "ok" }.to_string(),
        message: format!(
            "{verb} {} 个技能到 {keep}：{}（已备份到 _backup/ 并移入 _trash/，可恢复）",
            folded.len(),
            folded.join(", ")
        ),
        keep: keep.to_string(),
        folded,
        failed: Vec::new(),
        steps,
    }
}

pub fn merge_all(
    skills_dir: &Path,
    dry_run: bool,
    advice: Option<&MergeAdvice>,
) -> MergeExecResult {
    let computed;
    let advice = if let Some(advice) = advice {
        advice
    } else {
        computed = scan_advice(skills_dir, None, None);
        &computed
    };
    if advice.actionable.is_empty() {
        return MergeExecResult {
            status: "ok".to_string(),
            message: "当前没有可执行合并组。".to_string(),
            keep: String::new(),
            folded: Vec::new(),
            failed: Vec::new(),
            steps: Vec::new(),
        };
    }
    let mut all_folded = Vec::new();
    let mut all_failed = Vec::new();
    let mut steps = Vec::new();
    let mut ok_groups = 0usize;
    for group in &advice.actionable {
        let result = merge_group(&group.keep, &group.fold, skills_dir, dry_run, Some(advice));
        if matches!(result.status.as_str(), "ok" | "dry-run") {
            ok_groups += 1;
            all_folded.extend(result.folded);
        } else if result.failed.is_empty() {
            all_failed.push(MergeFailure {
                name: group.keep.clone(),
                message: result.message.clone(),
            });
        } else {
            all_failed.extend(result.failed);
        }
        steps.push(MergeExecStep {
            step: format!("合并组 {}", group.keep),
            status: result.status,
            message: result.message,
        });
    }
    if !all_failed.is_empty() && all_folded.is_empty() {
        return MergeExecResult {
            status: "error".to_string(),
            message: format!("全部失败：{} 个技能未能归并。", all_failed.len()),
            keep: String::new(),
            folded: Vec::new(),
            failed: all_failed,
            steps,
        };
    }
    let verb = if dry_run { "将归并" } else { "已归并" };
    let tail = if all_failed.is_empty() {
        String::new()
    } else {
        format!("，{} 个失败", all_failed.len())
    };
    MergeExecResult {
        status: if all_failed.is_empty() {
            if dry_run {
                "dry-run"
            } else {
                "ok"
            }
        } else {
            "error"
        }
        .to_string(),
        message: format!(
            "{verb} {} 个技能（{ok_groups} 组）{tail}。备份在 _backup/，原件在 _trash/。",
            all_folded.len()
        ),
        keep: String::new(),
        folded: all_folded,
        failed: all_failed,
        steps,
    }
}
