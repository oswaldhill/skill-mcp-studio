//! Read-only extraction of a release section from CHANGELOG.md.

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotesOptions {
    pub tag: String,
}

fn usage() -> String {
    "用法: cargo xtask release-notes --tag <tag>".to_string()
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.starts_with('-')
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+'))
}

pub fn parse_args(args: &[String]) -> Result<Option<ReleaseNotesOptions>, String> {
    let mut tag: Option<String> = None;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--help" || arg == "-h" {
            if args.len() == 1 {
                return Ok(None);
            }
            return Err(usage());
        }
        let value = if arg == "--tag" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| "--tag 需要参数".to_string())?;
            index += 2;
            value.as_str()
        } else if let Some(value) = arg.strip_prefix("--tag=") {
            index += 1;
            value
        } else {
            return Err(format!("release-notes 未知参数：{arg}\n{}", usage()));
        };
        if tag.is_some() {
            return Err("--tag 只能出现一次".to_string());
        }
        if !valid_tag(value) {
            return Err(format!("非法 tag：{value:?}"));
        }
        tag = Some(value.to_string());
    }
    let tag = tag.ok_or_else(usage)?;
    Ok(Some(ReleaseNotesOptions { tag }))
}

fn heading_tag(line: &str) -> Option<String> {
    let rest = line.strip_prefix("## ")?;
    if let Some(after_open) = rest.strip_prefix('[') {
        let close = after_open.find(']')?;
        let tag = &after_open[..close];
        if !tag.is_empty() {
            return Some(tag.to_string());
        }
        return None;
    }
    let token = rest.split_whitespace().next()?;
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn normalize_tag(value: &str) -> &str {
    value
        .strip_prefix('v')
        .filter(|rest| rest.chars().next().is_some_and(|ch| ch.is_ascii_digit()))
        .unwrap_or(value)
}

fn tags_match(left: &str, right: &str) -> bool {
    left == right || normalize_tag(left) == normalize_tag(right)
}

pub fn extract_section(changelog: &str, tag: &str) -> Result<String, String> {
    let lines: Vec<&str> = changelog.lines().collect();
    let start_heading = lines.iter().position(|line| {
        heading_tag(line)
            .as_deref()
            .is_some_and(|found| tags_match(found, tag))
    });
    let Some(start_heading) = start_heading else {
        return Err(format!("CHANGELOG.md 缺少 tag {tag} 的段落"));
    };
    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(start_heading + 1) {
        if line.starts_with("## ") {
            end = index;
            break;
        }
    }
    let body = lines[start_heading + 1..end].join("\n").trim().to_string();
    if body.is_empty() {
        return Err(format!("CHANGELOG.md 中 tag {tag} 的正文为空"));
    }
    Ok(body)
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let Some(options) = parse_args(args)? else {
        println!("{}", usage());
        return Ok(());
    };
    let path = root.join("CHANGELOG.md");
    let text = fs::read_to_string(&path)
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    let section = extract_section(&text, &options.tag)?;
    println!("{section}");
    Ok(())
}
