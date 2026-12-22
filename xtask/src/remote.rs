//! Explicit online remote-drift check. Only `git ls-remote`, ancestry and
//! rev-list read operations are issued; local build sync is never run here.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Value};

use crate::command::{CommandOutput, CommandSpec, Executor, SystemExecutor};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemoteOptions {
    pub strict: bool,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePair {
    pub branch: String,
    pub state: String,
    pub origin: String,
    pub github: String,
    pub behind: Option<u64>,
    pub ahead: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteReport {
    pub remotes: Vec<String>,
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    pub pairs: Vec<RemotePair>,
    pub github_branches: Vec<String>,
}

fn usage() -> String {
    "用法: cargo xtask verify-remote [--strict] [--json]".to_string()
}

pub fn parse_args(args: &[String]) -> Result<Option<RemoteOptions>, String> {
    let mut options = RemoteOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--help" | "-h" if args.len() == 1 => return Ok(None),
            "--strict" => {
                if options.strict {
                    return Err("verify-remote --strict 只能出现一次".to_string());
                }
                options.strict = true;
            }
            "--json" => {
                if options.json {
                    return Err("verify-remote --json 只能出现一次".to_string());
                }
                options.json = true;
            }
            other => return Err(format!("verify-remote 未知参数：{other}\n{}", usage())),
        }
        index += 1;
    }
    Ok(Some(options))
}

impl RemoteReport {
    pub fn to_json(&self) -> Value {
        let pairs: Vec<Value> = self
            .pairs
            .iter()
            .map(|pair| {
                let mut value = serde_json::Map::new();
                value.insert("branch".to_string(), json!(pair.branch));
                value.insert("state".to_string(), json!(pair.state));
                value.insert("origin".to_string(), json!(pair.origin));
                value.insert("github".to_string(), json!(pair.github));
                if let Some(behind) = pair.behind {
                    value.insert("behind".to_string(), json!(behind));
                }
                if let Some(ahead) = pair.ahead {
                    value.insert("ahead".to_string(), json!(ahead));
                }
                Value::Object(value)
            })
            .collect();
        json!({
            "remotes": self.remotes,
            "problems": self.problems,
            "notes": self.notes,
            "pairs": pairs,
            "github_branches": self.github_branches,
        })
    }

    pub fn is_failure(&self, strict: bool) -> bool {
        if !self.problems.is_empty() {
            return true;
        }
        strict && self.pairs.iter().any(|pair| pair.behind.is_some())
    }
}

fn git_spec(root: &Path, args: &[&str]) -> CommandSpec {
    let mut spec = CommandSpec::new("git")
        .arg("-C")
        .arg(root.to_string_lossy().into_owned());
    spec.args.extend(args.iter().map(|arg| (*arg).to_string()));
    spec.remove_git_hook_env()
}

fn git_output<R: Executor + ?Sized>(
    root: &Path,
    runner: &R,
    args: &[&str],
) -> Result<CommandOutput, String> {
    runner
        .run(&git_spec(root, args))
        .map_err(|error| format!("git {}：{error}", args.join(" ")))
}

fn ls_remote_tip<R: Executor + ?Sized>(
    root: &Path,
    runner: &R,
    remote: &str,
    branch: &str,
) -> Result<Option<String>, String> {
    let output = git_output(root, runner, &["ls-remote", "--heads", remote, branch])?;
    if !output.success {
        return Err(output.combined_text().trim().to_string());
    }
    let stdout = output.stdout_text();
    let Some(line) = stdout.lines().find(|line| !line.trim().is_empty()) else {
        return Ok(None);
    };
    Ok(line
        .split_whitespace()
        .next()
        .filter(|sha| !sha.is_empty())
        .map(str::to_string))
}

fn is_ancestor<R: Executor + ?Sized>(
    root: &Path,
    runner: &R,
    ancestor: &str,
    descendant: &str,
) -> Result<Option<bool>, String> {
    let output = git_output(
        root,
        runner,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )?;
    if output.success {
        Ok(Some(true))
    } else if output.status == Some(1) {
        Ok(Some(false))
    } else {
        Err(output.combined_text().trim().to_string())
    }
}

fn revision_count<R: Executor + ?Sized>(root: &Path, runner: &R, range: &str) -> u64 {
    let args = ["rev-list", "--count", range];
    git_output(root, runner, &args)
        .ok()
        .filter(|output| output.success)
        .and_then(|output| output.stdout_text().trim().parse::<u64>().ok())
        .unwrap_or(0)
}

pub fn inspect_with<R: Executor + ?Sized>(root: &Path, runner: &R) -> RemoteReport {
    let mut report = RemoteReport::default();
    let remote_output = match git_output(root, runner, &["remote"]) {
        Ok(output) => output,
        Err(error) => {
            report.problems.push(format!("无法读取远端列表：{error}"));
            return report;
        }
    };
    if !remote_output.success {
        report.problems.push(format!(
            "无法读取远端列表：{}",
            remote_output.combined_text().trim()
        ));
        return report;
    }
    report.remotes = remote_output
        .stdout_text()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if report.remotes.is_empty() {
        report.problems.push("本仓库没有配置任何远端".to_string());
        return report;
    }

    let mut tips: BTreeMap<String, Option<String>> = BTreeMap::new();

    if report.remotes.iter().any(|remote| remote == "github") {
        match git_output(root, runner, &["ls-remote", "--heads", "github"]) {
            Ok(output) if output.success => {
                let mut heads: BTreeMap<String, String> = BTreeMap::new();
                for line in output.stdout_text().lines() {
                    let Some((sha, reference)) = line.split_once('\t') else {
                        continue;
                    };
                    if reference.starts_with("refs/heads/") {
                        heads.insert(reference.to_string(), sha.to_string());
                    }
                }
                report.github_branches = heads.keys().cloned().collect();
                if !heads.contains_key("refs/heads/master") {
                    report
                        .problems
                        .push("GitHub 缺少必需分支 refs/heads/master".to_string());
                }
                let extras: Vec<String> = heads
                    .keys()
                    .filter(|reference| reference.as_str() != "refs/heads/master")
                    .map(|reference| {
                        reference
                            .strip_prefix("refs/heads/")
                            .unwrap_or(reference)
                            .to_string()
                    })
                    .collect();
                if !extras.is_empty() {
                    report.problems.push(format!(
                        "GitHub 只允许 master 分支，发现额外分支: {}",
                        extras.join(", ")
                    ));
                }
                tips.insert(
                    "github/master".to_string(),
                    heads.get("refs/heads/master").cloned(),
                );
            }
            Ok(output) => report.problems.push(format!(
                "无法读取 GitHub 远端分支列表：{}",
                output.combined_text().trim()
            )),
            Err(error) => report
                .problems
                .push(format!("无法读取 GitHub 远端分支列表：{error}")),
        }
    } else {
        report.notes.push("未配置远端 github，跳过".to_string());
    }

    if report.remotes.iter().any(|remote| remote == "origin") {
        for branch in ["master", "develop"] {
            match ls_remote_tip(root, runner, "origin", branch) {
                Ok(tip) => {
                    if branch == "develop" && tip.is_none() {
                        report.notes.push("origin 未配置 develop 分支".to_string());
                    }
                    tips.insert(format!("origin/{branch}"), tip);
                }
                Err(error) => report
                    .problems
                    .push(format!("无法读取 origin/{branch}：{error}")),
            }
        }
    } else {
        report.notes.push("未配置远端 origin，跳过".to_string());
    }

    if report.remotes.iter().any(|remote| remote == "origin")
        && report.remotes.iter().any(|remote| remote == "github")
    {
        for branch in ["master", "develop"] {
            let origin = tips.get(&format!("origin/{branch}")).cloned().flatten();
            let github = tips.get(&format!("github/{branch}")).cloned().flatten();
            let (Some(origin), Some(github)) = (origin, github) else {
                continue;
            };
            let short_origin: String = origin.chars().take(8).collect();
            let short_github: String = github.chars().take(8).collect();
            if origin == github {
                report.pairs.push(RemotePair {
                    branch: branch.to_string(),
                    state: "in-sync".to_string(),
                    origin: short_origin,
                    github: short_github,
                    behind: None,
                    ahead: None,
                });
                continue;
            }
            let github_in_origin = is_ancestor(root, runner, &github, &origin);
            let origin_in_github = is_ancestor(root, runner, &origin, &github);
            match (github_in_origin, origin_in_github) {
                (Ok(Some(true)), _) => {
                    let behind = revision_count(root, runner, &format!("{github}..{origin}"));
                    report.notes.push(format!(
                        "GitHub 的 {branch} 落后 origin 的 {branch} {behind} 个提交（发布镜像允许落后，发版前用 --strict 检查）"
                    ));
                    report.pairs.push(RemotePair {
                        branch: branch.to_string(),
                        state: "github-behind".to_string(),
                        origin: short_origin,
                        github: short_github,
                        behind: Some(behind),
                        ahead: None,
                    });
                }
                (_, Ok(Some(true))) => {
                    let ahead = revision_count(root, runner, &format!("{origin}..{github}"));
                    report.notes.push(format!(
                        "GitHub 的 {branch} 领先 origin {ahead} 个提交 —— 可能有人直接推了 GitHub，值得核对"
                    ));
                    report.pairs.push(RemotePair {
                        branch: branch.to_string(),
                        state: "github-ahead".to_string(),
                        origin: short_origin,
                        github: short_github,
                        behind: None,
                        ahead: Some(ahead),
                    });
                }
                (Ok(Some(false)), Ok(Some(false))) => {
                    report.problems.push(format!(
                        "{branch} 在 origin 与 github 之间已分叉，需人工处理"
                    ));
                    report.pairs.push(RemotePair {
                        branch: branch.to_string(),
                        state: "diverged".to_string(),
                        origin: short_origin,
                        github: short_github,
                        behind: None,
                        ahead: None,
                    });
                }
                (Err(error), _) | (_, Err(error)) => {
                    report
                        .problems
                        .push(format!("无法检查 {branch} 的祖先关系：{error}"));
                }
                _ => {}
            }
        }
    }

    report
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let Some(options) = parse_args(args)? else {
        println!("{}", usage());
        return Ok(());
    };
    let report = inspect_with(root, &SystemExecutor);
    if options.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report.to_json())
                .map_err(|error| format!("无法序列化远端报告：{error}"))?
        );
    } else {
        println!("远端漂移检查");
        println!(
            "  已配置远端: {}",
            if report.remotes.is_empty() {
                "(无)".to_string()
            } else {
                report.remotes.join(", ")
            }
        );
        for pair in &report.pairs {
            let extra = match (pair.behind, pair.ahead) {
                (Some(behind), _) => format!("  落后 {behind} 个提交"),
                (_, Some(ahead)) => format!("  领先 {ahead} 个提交"),
                _ => String::new(),
            };
            println!(
                "  [{:<14}] {:<8} origin={} github={}{}",
                pair.state, pair.branch, pair.origin, pair.github, extra
            );
        }
        for note in &report.notes {
            println!("  提示: {note}");
        }
        for problem in &report.problems {
            println!("  问题: {problem}");
        }
        if report.problems.is_empty() {
            println!("  无分叉，无违反契约的分支");
        }
    }
    if report.is_failure(options.strict) {
        return Err("verify-remote 检测到远端漂移或分支契约违规".to_string());
    }
    Ok(())
}
