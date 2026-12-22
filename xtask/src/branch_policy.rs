//! Offline GitHub branch policy for pre-push input.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::Path;

pub const ALLOWED_BRANCH: &str = "refs/heads/master";

fn usage() -> String {
    "用法: cargo xtask branch-policy\n\
     读取 stdin 中的 pre-push ref 行；GitHub 只允许 master 与 tag，\
     并要求 GITHUB_PUSH_ALLOW=1 显式授权。"
        .to_string()
}

pub fn parse_args(args: &[String]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--help" || flag == "-h" => Ok(true),
        _ => Err(usage()),
    }
}

fn short_ref(reference: &str) -> &str {
    reference.strip_prefix("refs/heads/").unwrap_or(reference)
}

fn parse_push_line(line: &str) -> Result<(&str, &str, &str, &str), String> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 4 {
        return Err(format!("非法 pre-push 行：{line}"));
    }
    Ok((parts[0], parts[1], parts[2], parts[3]))
}

fn is_zero_sha(sha: &str) -> bool {
    !sha.is_empty() && sha.bytes().all(|byte| byte == b'0')
}

pub fn evaluate_push(stdin: &str, allow_github_push: bool) -> Result<Vec<String>, String> {
    let lines: Vec<&str> = stdin
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err("branch-policy 需要从 stdin 读取 pre-push ref 行".to_string());
    }
    if !allow_github_push {
        return Err(
            "推送到 GitHub 需要显式授权：请设置 GITHUB_PUSH_ALLOW=1，并仅用于已授权操作"
                .to_string(),
        );
    }

    let mut accepted = Vec::new();
    for line in lines {
        let (local_ref, local_sha, remote_ref, _remote_sha) = parse_push_line(line)?;
        let is_delete = local_ref == "(delete)" || is_zero_sha(local_sha);
        if remote_ref.starts_with("refs/heads/") {
            if is_delete {
                if remote_ref == ALLOWED_BRANCH {
                    return Err(format!("禁止删除 GitHub 的 {ALLOWED_BRANCH}"));
                }
                accepted.push(format!("允许清理分支 {}", short_ref(remote_ref)));
                continue;
            }
            if remote_ref != ALLOWED_BRANCH {
                return Err(format!(
                    "GitHub 只允许更新 {ALLOWED_BRANCH}，禁止推送分支: {}",
                    short_ref(remote_ref)
                ));
            }
            accepted.push("允许更新 refs/heads/master".to_string());
        } else if remote_ref.starts_with("refs/tags/") {
            accepted.push(format!("允许推送 tag {remote_ref}"));
        } else {
            return Err(format!(
                "GitHub 只允许 master 与 tag，禁止推送引用 {remote_ref}"
            ));
        }
    }
    Ok(accepted)
}

pub fn branch_policy_problems(current_refs: &[String], push_lines: &[String]) -> Vec<String> {
    let current: BTreeSet<String> = current_refs
        .iter()
        .filter(|reference| reference.starts_with("refs/heads/"))
        .cloned()
        .collect();
    let mut ops = Vec::new();
    for line in push_lines {
        let Ok((local_ref, local_sha, remote_ref, _remote_sha)) = parse_push_line(line) else {
            continue;
        };
        if !remote_ref.starts_with("refs/heads/") {
            continue;
        }
        let is_delete = local_ref == "(delete)" || is_zero_sha(local_sha);
        ops.push((remote_ref.to_string(), is_delete));
    }

    let mut resulting = current;
    for (reference, is_delete) in &ops {
        if *is_delete {
            resulting.remove(reference);
        } else {
            resulting.insert(reference.clone());
        }
    }

    let mut problems = Vec::new();
    if ops
        .iter()
        .any(|(reference, is_delete)| reference == ALLOWED_BRANCH && *is_delete)
    {
        problems.push(format!("禁止删除 GitHub 的 {ALLOWED_BRANCH}"));
    }

    let bad_updates: BTreeSet<String> = ops
        .iter()
        .filter(|(reference, is_delete)| !*is_delete && reference != ALLOWED_BRANCH)
        .map(|(reference, _)| reference.clone())
        .collect();
    if !bad_updates.is_empty() {
        let names: Vec<&str> = bad_updates.iter().map(|item| short_ref(item)).collect();
        problems.push(format!(
            "GitHub 只允许更新 {ALLOWED_BRANCH}，禁止推送分支: {}",
            names.join(", ")
        ));
    }

    let check_inventory = ops.is_empty() || ops.iter().any(|(_, is_delete)| !*is_delete);
    if check_inventory {
        if !resulting.contains(ALLOWED_BRANCH) {
            problems.push(format!("GitHub 缺少必需分支 {ALLOWED_BRANCH}"));
        }
        let extras: Vec<&str> = resulting
            .iter()
            .filter(|reference| reference.as_str() != ALLOWED_BRANCH)
            .map(|reference| short_ref(reference))
            .collect();
        if !extras.is_empty() {
            problems.push(format!(
                "GitHub 只允许 master 分支，发现额外分支: {}",
                extras.join(", ")
            ));
        }
    }
    problems
}

pub fn run(_root: &Path, args: &[String]) -> Result<(), String> {
    if parse_args(args)? {
        println!("{}", usage());
        return Ok(());
    }
    let allow = std::env::var("GITHUB_PUSH_ALLOW").ok().as_deref() == Some("1");
    let mut stdin = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin)
        .map_err(|error| format!("无法读取 pre-push stdin：{error}"))?;
    let accepted = evaluate_push(&stdin, allow)?;
    for line in accepted {
        println!("✓ GitHub 分支门禁通过：{line}");
    }
    Ok(())
}
