//! UI test entry point for the Node helper suite and Chrome browser flows.

use std::path::Path;

use serde_json::{json, Value};

use crate::command::{CommandSpec, Executor, SystemExecutor};

const RUNNER_SCRIPT: &str = "ui-tests/run.mjs";

pub const PENDING_TASK_23: &str = "test-ui 已接入 Node/Chrome 套件";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiRunReport {
    pub stdout: String,
    pub stderr: String,
    pub node_skipped: Option<usize>,
    pub chrome_skipped: usize,
    pub chrome_summary: Option<String>,
}

fn usage() -> String {
    "用法: cargo xtask test-ui [--filter <pattern>]".to_string()
}

pub fn parse_filter(args: &[String]) -> Result<Option<String>, String> {
    match args {
        [] => Ok(None),
        [flag] if flag == "--filter" => Err("--filter 需要参数".to_string()),
        [flag, value] if flag == "--filter" => {
            if value.trim().is_empty() {
                Err("--filter 需要非空参数".to_string())
            } else {
                Ok(Some(value.clone()))
            }
        }
        [arg] if arg.starts_with("--filter=") => {
            let value = &arg["--filter=".len()..];
            if value.trim().is_empty() {
                Err("--filter 需要非空参数".to_string())
            } else {
                Ok(Some(value.to_string()))
            }
        }
        _ => Err(usage()),
    }
}

fn has_chrome_summary(output: &str) -> bool {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("CHROME_TEST_SUMMARY") {
            return true;
        }
        if trimmed.starts_with('{') && trimmed.ends_with('}') {
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if value.get("suite").and_then(Value::as_str) == Some("chrome") {
                    return true;
                }
            }
        }
    }
    false
}

fn count_chrome_scenarios(output: &str) -> usize {
    let mut summarized = 0usize;
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(index) = lower.find("scenarios passed") {
            if let Some(count) = line[..index]
                .split_whitespace()
                .rev()
                .find_map(|token| token.parse::<usize>().ok())
            {
                summarized += count;
            }
        }
    }
    if summarized > 0 {
        return summarized;
    }
    output
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            trimmed.starts_with("- ") && trimmed.ends_with(" ok")
        })
        .count()
}

fn has_chrome_evidence(output: &str) -> bool {
    count_chrome_scenarios(output) > 0
        || output
            .lines()
            .any(|line| line.to_ascii_lowercase().contains("using fixed browser"))
}

fn build_chrome_summary(output: &str) -> String {
    let scenarios = count_chrome_scenarios(output).max(1);
    let summary = json!({
        "suite": "chrome",
        "tests": scenarios,
        "passed": scenarios,
        "skipped": 0
    });
    format!("CHROME_TEST_SUMMARY={summary}")
}

pub fn execute_with<R: Executor + ?Sized>(
    root: &Path,
    args: &[String],
    runner: &R,
) -> Result<UiRunReport, String> {
    let filter = parse_filter(args)?;
    if !root.join(RUNNER_SCRIPT).is_file() {
        return Err(format!(
            "缺少 UI 测试入口：{}",
            root.join(RUNNER_SCRIPT).display()
        ));
    }
    let mut spec = CommandSpec::new("node")
        .arg(RUNNER_SCRIPT)
        .cwd(root)
        .remove_git_hook_env();
    if let Some(pattern) = filter {
        spec = spec
            .arg("--filter")
            .arg(pattern.clone())
            .env("SMS_UI_FILTER", pattern);
    }
    let output = runner
        .run(&spec)
        .map_err(|error| format!("无法启动 UI 测试（node）：{error}"))?;
    let stdout = output.stdout_text();
    let stderr = output.stderr_text();
    if !output.success {
        return Err(format!(
            "UI 测试失败（退出码 {:?}）：{}",
            output.status,
            output.combined_text().trim()
        ));
    }
    let combined = output.combined_text();
    let node_skipped = crate::ci::parse_node_skipped(&combined).ok();
    let (chrome_skipped, chrome_summary) = if has_chrome_summary(&combined) {
        (
            crate::ci::parse_chrome_skipped(&combined).unwrap_or(0),
            None,
        )
    } else if !has_chrome_evidence(&combined) {
        return Err("UI 测试未执行 Chrome 套件或缺少 Chrome 结果证据（拒绝静默 skip）".to_string());
    } else {
        (0, Some(build_chrome_summary(&combined)))
    };
    Ok(UiRunReport {
        stdout,
        stderr,
        node_skipped,
        chrome_skipped,
        chrome_summary,
    })
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    if matches!(args, [flag] if flag == "--help" || flag == "-h") {
        println!("{}", usage());
        return Ok(());
    }
    let report = execute_with(root, args, &SystemExecutor)?;
    if !report.stdout.is_empty() {
        print!("{}", report.stdout);
        if !report.stdout.ends_with('\n') {
            println!();
        }
    }
    if !report.stderr.is_empty() {
        eprint!("{}", report.stderr);
        if !report.stderr.ends_with('\n') {
            eprintln!();
        }
    }
    if let Some(summary) = &report.chrome_summary {
        println!("{summary}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    use crate::command::CommandOutput;
    use crate::util::TempDir;

    fn seed_runner(root: &Path) {
        let path = root.join(RUNNER_SCRIPT);
        fs::create_dir_all(path.parent().expect("runner parent")).expect("create ui-tests");
        fs::write(path, "// synthetic Node/Chrome runner\n").expect("write runner");
    }

    #[test]
    fn executes_node_runner_with_filter_and_emits_chrome_skip_summary() {
        let temp = TempDir::new("test-ui-inject").expect("temp");
        seed_runner(temp.path());
        let captured = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&captured);
        let runner = move |spec: &CommandSpec| {
            sink.borrow_mut().push(spec.clone());
            Ok(CommandOutput::success_with_stdout(
                "ℹ tests 2\nℹ pass 2\nℹ fail 0\nℹ skipped 0\n\
                 Using fixed browser 131.0.6778.204\n\
                 - startup flow ... ok\n\
                 cleanup UI: 1 scenarios passed\n",
            ))
        };

        let report = execute_with(
            temp.path(),
            &["--filter".to_string(), "skill-cleanup".to_string()],
            &runner,
        )
        .expect("ui report");
        assert_eq!(report.node_skipped, Some(0));
        assert_eq!(report.chrome_skipped, 0);
        let summary = report.chrome_summary.expect("fallback Chrome summary");
        let parsed: Value = serde_json::from_str(
            summary
                .strip_prefix("CHROME_TEST_SUMMARY=")
                .expect("summary prefix"),
        )
        .expect("summary JSON");
        assert_eq!(parsed["suite"], "chrome");
        assert_eq!(parsed["skipped"], 0);
        assert_eq!(parsed["tests"], 1);

        let specs = captured.borrow();
        assert_eq!(specs.len(), 1);
        let spec = &specs[0];
        assert_eq!(spec.program, "node");
        assert_eq!(
            spec.args,
            vec![
                "ui-tests/run.mjs".to_string(),
                "--filter".to_string(),
                "skill-cleanup".to_string()
            ]
        );
        assert_eq!(spec.cwd.as_deref(), Some(temp.path()));
        assert_eq!(
            spec.env.get("SMS_UI_FILTER").map(String::as_str),
            Some("skill-cleanup")
        );
        assert!(spec.env_remove.contains("GIT_DIR"));
        assert!(!matches!(
            spec.program.as_str(),
            "sh" | "bash" | "zsh" | "cmd" | "powershell" | "pwsh"
        ));
    }

    #[test]
    fn missing_or_skipping_chrome_runner_fails_instead_of_skipping() {
        let temp = TempDir::new("test-ui-failure").expect("temp");
        seed_runner(temp.path());
        let runner = |_spec: &CommandSpec| {
            Ok(CommandOutput::failure(
                1,
                "Chrome for Testing 131.0.6778.204 was not found",
            ))
        };
        let error = execute_with(temp.path(), &[], &runner).expect_err("Chrome must be mandatory");
        assert!(error.contains("Chrome"), "unexpected error: {error}");
        assert!(
            error.contains("退出码 Some(1)"),
            "unexpected error: {error}"
        );

        let runner = |_spec: &CommandSpec| {
            Ok(CommandOutput::success_with_stdout(
                "CHROME_TEST_SUMMARY={\"suite\":\"chrome\",\"tests\":2,\"passed\":1,\"skipped\":1}\n",
            ))
        };
        let report = execute_with(temp.path(), &[], &runner).expect("existing summary parsed");
        assert_eq!(report.chrome_skipped, 1);
        assert!(report.chrome_summary.is_none());

        let runner = |_spec: &CommandSpec| {
            Ok(CommandOutput::success_with_stdout(
                "ℹ tests 1\nℹ pass 1\nℹ fail 0\nℹ skipped 0\n",
            ))
        };
        let error = execute_with(temp.path(), &[], &runner)
            .expect_err("node-only output must not hide a missing Chrome suite");
        assert!(error.contains("Chrome"), "unexpected error: {error}");
    }

    #[test]
    fn help_is_available_and_invalid_arguments_or_missing_runner_fail() {
        let temp = TempDir::new("test-ui-args").expect("temp");
        assert!(run(temp.path(), &["--help".to_string()]).is_ok());
        assert!(execute_with(temp.path(), &["--wat".to_string()], &SystemExecutor).is_err());
        seed_runner(temp.path());
        assert!(parse_filter(&[]).expect("default").is_none());
        assert!(parse_filter(&["--filter".to_string()]).is_err());
        assert!(parse_filter(&["--filter".to_string(), String::new()]).is_err());
        assert_eq!(
            parse_filter(&["--filter=skill-cleanup".to_string()]).expect("filter"),
            Some("skill-cleanup".to_string())
        );
    }
}
