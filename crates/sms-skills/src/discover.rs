use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sms_contracts::{AppError, ErrorCode};
use walkdir::WalkDir;

use crate::frontmatter::{
    read_skill_frontmatter, read_skill_metadata, SkillFrontmatter, SkillMetadata,
};

pub fn is_reserved_skill_dir(name: &str) -> bool {
    matches!(name, "_backup" | "_trash")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRecord {
    pub name: String,
    pub directory_name: String,
    pub path: PathBuf,
    pub relative_path: Option<String>,
    pub nested: bool,
    pub has_skill_md: bool,
    pub frontmatter: SkillFrontmatter,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsDistribution {
    pub total_skills: usize,
    pub skill_subdirs: usize,
    pub dot_prefix_count: usize,
    pub categories: BTreeMap<String, Vec<String>>,
    pub skill_names: Vec<String>,
    pub has_skill_md: usize,
    pub no_skill_md: usize,
    pub subdirectories: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateSkillGroup {
    pub group: String,
    pub skills: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillsAnalysis {
    pub distribution: SkillsDistribution,
    pub duplicates: Vec<DuplicateSkillGroup>,
    pub missing_skillmd: Vec<String>,
    pub suggestions: Vec<String>,
}

pub fn repo_skill_names(unified_dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    let Ok(entries) = fs::read_dir(unified_dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || is_reserved_skill_dir(&name) {
            continue;
        }
        if entry.path().is_dir() {
            names.push(name);
        }
    }
    names.sort();
    names
}

pub fn scan_skills_distribution(unified_dir: &Path) -> SkillsDistribution {
    if !unified_dir.is_dir() {
        return SkillsDistribution {
            total_skills: 0,
            skill_subdirs: 0,
            dot_prefix_count: 0,
            categories: BTreeMap::new(),
            skill_names: Vec::new(),
            has_skill_md: 0,
            no_skill_md: 0,
            subdirectories: Vec::new(),
            error: Some("目录不存在".to_string()),
        };
    }
    let mut subdirs = Vec::new();
    let mut has_skill_md = 0usize;
    let mut no_skill_md = 0usize;
    let mut dot_prefix_count = 0usize;
    if let Ok(entries) = fs::read_dir(unified_dir) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if is_reserved_skill_dir(name) || !path.is_dir() {
                continue;
            }
            subdirs.push(name.to_string());
            if name.starts_with('.') {
                dot_prefix_count += 1;
            } else if path.join("SKILL.md").exists() {
                has_skill_md += 1;
            } else {
                no_skill_md += 1;
            }
        }
    }
    let mut categories: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in &subdirs {
        let category = if name.starts_with('.') {
            "系统/隐藏".to_string()
        } else if let Some((prefix, _)) = name.split_once('-') {
            format!("{prefix}-*")
        } else if let Some((prefix, _)) = name.split_once('_') {
            format!("{prefix}_*")
        } else {
            "其他".to_string()
        };
        categories.entry(category).or_default().push(name.clone());
    }
    SkillsDistribution {
        total_skills: subdirs.len(),
        skill_subdirs: subdirs.iter().filter(|name| !name.starts_with('.')).count(),
        dot_prefix_count,
        categories,
        skill_names: subdirs.clone(),
        has_skill_md,
        no_skill_md,
        subdirectories: subdirs,
        error: None,
    }
}

pub fn scan_skill_nesting(unified_dir: &Path) -> BTreeMap<String, Vec<String>> {
    let mut result = BTreeMap::new();
    if !unified_dir.is_dir() {
        return result;
    }
    let mut top_entries: Vec<PathBuf> = fs::read_dir(unified_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    top_entries.sort();
    for top_path in top_entries {
        let Some(top) = top_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if top.starts_with('.') || is_reserved_skill_dir(top) || !top_path.is_dir() {
            continue;
        }
        let mut nested = Vec::new();
        for entry in WalkDir::new(&top_path)
            .min_depth(1)
            .into_iter()
            .filter_entry(|entry| {
                entry.depth() == 0 || !entry.file_name().to_string_lossy().starts_with('.')
            })
            .flatten()
        {
            if !entry.file_type().is_dir() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(unified_dir) else {
                continue;
            };
            if relative.components().count() >= 2 && entry.path().join("SKILL.md").is_file() {
                nested.push(relative.to_string_lossy().replace('\\', "/"));
            }
        }
        if !nested.is_empty() {
            nested.sort();
            result.insert(top.to_string(), nested);
        }
    }
    result
}

pub fn discover_skill_records(unified_dir: &Path) -> Result<Vec<SkillRecord>, AppError> {
    let root = fs::canonicalize(unified_dir).unwrap_or_else(|_| unified_dir.to_path_buf());
    let mut records = Vec::new();
    let mut top_paths: Vec<PathBuf> = fs::read_dir(&root)
        .map_err(|error| {
            AppError::new(
                ErrorCode::ExecutionError,
                format!("cannot read skills directory: {error}"),
            )
        })?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    top_paths.sort();
    for path in top_paths {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.starts_with('.') || is_reserved_skill_dir(name) || !path.is_dir() {
            continue;
        }
        let has_skill_md = path.join("SKILL.md").is_file();
        let frontmatter = if has_skill_md {
            read_skill_frontmatter(&path.join("SKILL.md"))
        } else {
            SkillFrontmatter::default()
        };
        records.push(SkillRecord {
            name: name.to_string(),
            directory_name: name.to_string(),
            path: path.clone(),
            relative_path: None,
            nested: false,
            has_skill_md,
            frontmatter,
        });
    }
    let nesting = scan_skill_nesting(&root);
    for rels in nesting.values() {
        for relative in rels {
            let path = root.join(relative);
            let directory_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(relative)
                .to_string();
            let frontmatter = read_skill_frontmatter(&path.join("SKILL.md"));
            records.push(SkillRecord {
                name: if frontmatter.name.is_empty() {
                    directory_name.clone()
                } else {
                    frontmatter.name.clone()
                },
                directory_name,
                path,
                relative_path: Some(relative.clone()),
                nested: true,
                has_skill_md: true,
                frontmatter,
            });
        }
    }
    Ok(records)
}

pub fn read_skill_meta(
    unified_dir: &Path,
    skill_names: &[String],
) -> BTreeMap<String, SkillMetadata> {
    let mut out = BTreeMap::new();
    for name in skill_names {
        let path = unified_dir.join(name).join("SKILL.md");
        out.insert(name.clone(), read_skill_metadata(&path));
    }
    out
}

pub fn read_nested_meta(
    unified_dir: &Path,
    nesting: &BTreeMap<String, Vec<String>>,
) -> BTreeMap<String, SkillMetadata> {
    let mut out = BTreeMap::new();
    for rels in nesting.values() {
        for relative in rels {
            let path = unified_dir.join(relative).join("SKILL.md");
            let mut metadata = read_skill_metadata(&path);
            if metadata.name.is_empty() {
                metadata.name = relative.rsplit('/').next().unwrap_or(relative).to_string();
            }
            out.insert(relative.clone(), metadata);
        }
    }
    out
}

pub fn find_duplicates(skill_names: &[String]) -> Vec<DuplicateSkillGroup> {
    let mut keyword_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in skill_names {
        if name.starts_with('.') {
            continue;
        }
        let parts = name
            .to_lowercase()
            .split(['-', '_'])
            .map(str::to_string)
            .collect::<Vec<_>>();
        for part in parts {
            if part.len() >= 3 && !matches!(part.as_str(), "and" | "the" | "for" | "with" | "to") {
                keyword_groups.entry(part).or_default().push(name.clone());
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut output = Vec::new();
    for (keyword, names) in keyword_groups {
        let unique: Vec<String> = names
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if unique.len() < 2 {
            continue;
        }
        let group_key = unique.join("|");
        if !seen.insert(group_key) {
            continue;
        }
        output.push(DuplicateSkillGroup {
            group: format!("关键词: {keyword}"),
            skills: unique,
            reason: format!("共享关键词 '{keyword}'，可能功能重叠"),
        });
    }
    output
}

pub fn find_skills_without_skillmd(unified_dir: &Path) -> Vec<String> {
    let mut missing = Vec::new();
    let Ok(entries) = fs::read_dir(unified_dir) else {
        return missing;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || is_reserved_skill_dir(&name) || !entry.path().is_dir() {
            continue;
        }
        if !entry.path().join("SKILL.md").exists() {
            missing.push(name);
        }
    }
    missing.sort();
    missing
}

pub fn generate_suggestions(
    distribution: &SkillsDistribution,
    duplicates: &[DuplicateSkillGroup],
    missing_skillmd: &[String],
) -> Vec<String> {
    let mut suggestions = vec![format!(
        "当前 skills 总数: {}（实际技能: {}，系统/隐藏: {}）",
        distribution.total_skills, distribution.skill_subdirs, distribution.dot_prefix_count
    )];
    if missing_skillmd.is_empty() {
        suggestions.push("✅ 所有技能均包含 SKILL.md".to_string());
    } else if missing_skillmd.len() <= 5 {
        suggestions.push(format!(
            "⚠️ 以下 {} 个技能缺少 SKILL.md 描述文件: {}",
            missing_skillmd.len(),
            missing_skillmd.join(", ")
        ));
    } else {
        suggestions.push(format!(
            "⚠️ 有 {} 个技能缺少 SKILL.md 描述文件（如 {}...）",
            missing_skillmd.len(),
            missing_skillmd[..5].join(", ")
        ));
    }
    if duplicates.is_empty() {
        suggestions.push("✅ 未发现明显重复的技能".to_string());
    } else {
        suggestions.push(format!("🔄 发现 {} 组可能重复的技能:", duplicates.len()));
        for duplicate in duplicates.iter().take(5) {
            suggestions.push(format!(
                "   - [{}] {} ({})",
                duplicate.group,
                duplicate.skills.join(", "),
                duplicate.reason
            ));
        }
        if duplicates.len() > 5 {
            suggestions.push(format!("   ... 还有 {} 组", duplicates.len() - 5));
        }
    }
    if distribution.categories.len() > 10 {
        suggestions.push(format!(
            "📂 技能分布在 {} 个命名空间下，可使用前缀分类整理",
            distribution.categories.len()
        ));
    }
    let coverage = if distribution.skill_subdirs > 0 {
        distribution.has_skill_md as f64 / distribution.skill_subdirs as f64 * 100.0
    } else {
        0.0
    };
    suggestions.push(format!(
        "📄 SKILL.md 覆盖率: {}/{} ({coverage:.1}%)",
        distribution.has_skill_md, distribution.skill_subdirs
    ));
    suggestions
}

pub fn get_skills_summary(unified_dir: &Path) -> SkillsAnalysis {
    let distribution = scan_skills_distribution(unified_dir);
    if distribution.total_skills == 0 {
        return SkillsAnalysis {
            distribution,
            duplicates: Vec::new(),
            missing_skillmd: Vec::new(),
            suggestions: vec!["skills 目录为空，暂无建议".to_string()],
        };
    }
    let real_skills: Vec<String> = distribution
        .skill_names
        .iter()
        .filter(|name| !name.starts_with('.'))
        .cloned()
        .collect();
    let duplicates = find_duplicates(&real_skills);
    let missing_skillmd = find_skills_without_skillmd(unified_dir);
    let suggestions = generate_suggestions(&distribution, &duplicates, &missing_skillmd);
    SkillsAnalysis {
        distribution,
        duplicates,
        missing_skillmd,
        suggestions,
    }
}

pub fn format_analysis_report(analysis: &SkillsAnalysis) -> String {
    let mut lines = vec![
        "=".repeat(60),
        "  Skills 分布分析与整理建议".to_string(),
        "=".repeat(60),
        String::new(),
        format!("  📊 技能总数: {}", analysis.distribution.total_skills),
        format!("     ├─ 实际技能: {}", analysis.distribution.skill_subdirs),
        format!(
            "     ├─ 系统/隐藏: {}",
            analysis.distribution.dot_prefix_count
        ),
        format!(
            "     ├─ 有 SKILL.md: {}",
            analysis.distribution.has_skill_md
        ),
        format!("     └─ 无 SKILL.md: {}", analysis.distribution.no_skill_md),
        String::new(),
    ];
    if !analysis.distribution.categories.is_empty() {
        lines.push("  📁 命名空间分布:".to_string());
        for (category, names) in &analysis.distribution.categories {
            lines.push(format!(
                "    {:<15} {:>3} {}",
                category,
                names.len(),
                "█".repeat(names.len().min(30))
            ));
        }
        lines.push(String::new());
    }
    if !analysis.duplicates.is_empty() {
        lines.push(format!(
            "  🔄 可能重复的技能 ({} 组):",
            analysis.duplicates.len()
        ));
        for duplicate in &analysis.duplicates {
            lines.push(format!("    [{}]", duplicate.group));
            lines.push(format!("      {}", duplicate.skills.join(", ")));
            lines.push(format!("      原因: {}", duplicate.reason));
        }
        lines.push(String::new());
    }
    if !analysis.missing_skillmd.is_empty() {
        lines.push(format!(
            "  ⚠️ 缺少 SKILL.md 描述 ({} 个):",
            analysis.missing_skillmd.len()
        ));
        for name in analysis.missing_skillmd.iter().take(10) {
            lines.push(format!("    {name}"));
        }
        if analysis.missing_skillmd.len() > 10 {
            lines.push(format!(
                "    ... 还有 {} 个",
                analysis.missing_skillmd.len() - 10
            ));
        }
        lines.push(String::new());
    }
    lines.push("━━━ 整理建议 ━━━".to_string());
    lines.push(String::new());
    for suggestion in &analysis.suggestions {
        lines.push(format!("  {suggestion}"));
    }
    lines.push(String::new());
    lines.push("=".repeat(60));
    lines.join("\n")
}
