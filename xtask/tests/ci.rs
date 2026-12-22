mod support;

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;
use support::{write_file, TempDir};
use xtask::ci::{self, CiPlan, CiStepKind};
use xtask::command::{CommandOutput, CommandSpec, HOOK_GIT_ENV_VARS};

fn write_baseline(root: &std::path::Path, platform: &str) {
    write_file(
        root,
        &format!("parity/skip_baselines/{platform}.json"),
        json!({
            "schema_version": 1,
            "platform": platform,
            "rust_expected_ignored": 0,
            "node_expected_skipped": 0,
            "chrome_expected_skipped": 0
        })
        .to_string(),
    );
}

fn ui_output(node_skipped: usize, chrome_skipped: usize) -> String {
    format!(
        "# tests 10\n# skipped {node_skipped}\n{}\n",
        json!({
            "suite": "chrome",
            "tests": 4,
            "passed": 4 - chrome_skipped,
            "failed": 0,
            "skipped": chrome_skipped
        })
    )
}

fn rust_output(ignored: usize) -> String {
    format!(
        "test result: ok. 100 passed; 0 failed; {ignored} ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
    )
}

#[test]
fn failures_accumulate_and_every_step_runs_with_git_hook_env_removed() {
    let temp = TempDir::new("ci-accumulate");
    let mut plan = CiPlan::external_only("macos-arm64", None, 1_800_000_000);
    plan.check_skip_baseline = false;
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        if spec.display().contains("fmt") {
            Ok(CommandOutput::failure(1, "first failed"))
        } else {
            Ok(CommandOutput::success())
        }
    };
    let report = ci::run_with_executor(temp.path(), &plan, &runner);
    assert!(!report.failures.is_empty());
    assert_eq!(report.commands_run.len(), 4);
    assert_eq!(report.commands_run[0], "fmt");
    assert_eq!(report.commands_run[1], "clippy");
    assert_eq!(report.commands_run[2], "workspace-tests");
    assert_eq!(report.commands_run[3], "ui-tests");
    graph_assert_clean(&captured.borrow());
    for spec in captured.borrow().iter() {
        assert_eq!(spec.cwd.as_deref(), Some(temp.path()));
    }
}

fn graph_assert_clean(specs: &[CommandSpec]) {
    for spec in specs {
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            assert!(
                spec.env_remove.contains(key),
                "{} did not remove {key}",
                spec.display()
            );
        }
        for key in HOOK_GIT_ENV_VARS {
            assert!(
                spec.env_remove.contains(*key),
                "{} missing {key}",
                spec.display()
            );
        }
        assert!(
            !matches!(
                spec.program.as_str(),
                "sh" | "bash" | "zsh" | "cmd" | "powershell" | "pwsh"
            ),
            "shell command is forbidden: {}",
            spec.display()
        );
    }
}

#[test]
fn rust_node_and_chrome_skip_parsers_require_summaries() {
    let rust = format!(
        "{}{}",
        rust_output(1),
        "test result: FAILED. 3 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out\n"
    );
    assert_eq!(ci::parse_rust_ignored(&rust).expect("rust"), 3);
    assert!(ci::parse_rust_ignored("no summary here").is_err());

    assert_eq!(
        ci::parse_node_skipped("# tests 4\n# pass 3\n# skipped 1\n").expect("tap"),
        1
    );
    assert_eq!(
        ci::parse_node_skipped("✔ suite mentions skip 99 (1ms)\nℹ tests 2\nℹ skipped 0\n")
            .expect("spec"),
        0
    );
    assert_eq!(
        ci::parse_node_skipped(
            &json!({"suite":"node","tests":5,"passed":3,"skipped":2}).to_string()
        )
        .expect("json"),
        2
    );
    assert!(ci::parse_node_skipped("not ok 1 - demo # SKIP").is_err());

    assert_eq!(
        ci::parse_chrome_skipped(
            &json!({"suite":"chrome","tests":3,"passed":2,"skipped":1}).to_string()
        )
        .expect("json"),
        1
    );
    assert_eq!(
        ci::parse_chrome_skipped("# chrome skipped: 2\n").expect("text"),
        2
    );
    assert!(ci::parse_chrome_skipped("Chrome completed").is_err());
}

#[test]
fn waiver_json_is_strict_about_shape_platform_reason_delta_and_expiry() {
    let now = xtask::util::parse_iso8601_utc("2026-12-22T12:00:00Z").expect("now");
    let valid = json!({
        "platform": "macos-arm64",
        "reason": "temporary upstream fixture",
        "expected_temporary_delta": {"rust": 1, "node": 2, "chrome": 0},
        "expires_at": "2026-12-23T12:00:00Z"
    })
    .to_string();
    let parsed = ci::validate_skip_waiver(&valid, "macos-arm64", now).expect("valid waiver");
    assert_eq!(parsed.rust, 1);
    assert_eq!(parsed.node, 2);
    assert_eq!(parsed.chrome, 0);

    let cases = vec![
        (
            json!({"reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "missing platform",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-23T12:00:00Z","extra":1}),
            "extra key",
        ),
        (
            json!({"platform":"macos-arm64","reason":"   ","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "empty reason",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":-1,"node":0,"chrome":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "negative delta",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0,"extra":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "extra delta key",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":0,"node":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "missing delta key",
        ),
        (
            json!({"platform":"linux-x64","reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-23T12:00:00Z"}),
            "platform mismatch",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-23 12:00:00"}),
            "malformed timestamp",
        ),
        (
            json!({"platform":"macos-arm64","reason":"x","expected_temporary_delta":{"rust":0,"node":0,"chrome":0},"expires_at":"2026-12-22T12:00:00Z"}),
            "expired",
        ),
    ];
    for (value, label) in cases {
        assert!(
            ci::validate_skip_waiver(&value.to_string(), "macos-arm64", now).is_err(),
            "{label} must be rejected"
        );
    }
}

#[test]
fn skip_growth_requires_a_valid_waiver_and_logs_it() {
    let temp = TempDir::new("ci-skip-growth");
    write_baseline(temp.path(), "macos-arm64");
    let now = xtask::util::parse_iso8601_utc("2026-12-22T12:00:00Z").expect("now");

    let plan = CiPlan::external_only("macos-arm64", None, now);
    let (report, _) = {
        let captured = Rc::new(RefCell::new(Vec::new()));
        let sink = Rc::clone(&captured);
        let runner = move |spec: &CommandSpec| {
            sink.borrow_mut().push(spec.clone());
            let text = spec.display();
            if text.contains("test --workspace") {
                Ok(CommandOutput::success_with_stdout(rust_output(1)))
            } else if text.contains("test-ui") {
                Ok(CommandOutput::success_with_stdout(ui_output(1, 0)))
            } else {
                Ok(CommandOutput::success())
            }
        };
        let report = ci::run_with_executor(temp.path(), &plan, &runner);
        (report, ())
    };
    assert!(report.failures.iter().any(|item| item.contains("skip")));

    let waiver = json!({
        "platform": "macos-arm64",
        "reason": "temporary fixture",
        "expected_temporary_delta": {"rust": 1, "node": 1, "chrome": 0},
        "expires_at": "2026-12-23T12:00:00Z"
    })
    .to_string();
    let plan = CiPlan::external_only("macos-arm64", Some(waiver.clone()), now);
    let (report, _) = {
        let runner = |spec: &CommandSpec| {
            let text = spec.display();
            if text.contains("test --workspace") {
                Ok(CommandOutput::success_with_stdout(rust_output(1)))
            } else if text.contains("test-ui") {
                Ok(CommandOutput::success_with_stdout(ui_output(1, 0)))
            } else {
                Ok(CommandOutput::success())
            }
        };
        let report = ci::run_with_executor(temp.path(), &plan, &runner);
        (report, ())
    };
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.rust_ignored, Some(1));
    assert_eq!(report.node_skipped, Some(1));
    assert_eq!(report.chrome_skipped, Some(0));
    let log = report.waiver_log.expect("waiver log");
    assert!(log.contains("SMS_SKIP_WAIVER_JSON"));
    assert!(log.contains("temporary fixture"));
    assert!(log.contains("macos-arm64"));

    let too_small = json!({
        "platform": "macos-arm64",
        "reason": "insufficient",
        "expected_temporary_delta": {"rust": 0, "node": 0, "chrome": 0},
        "expires_at": "2026-12-23T12:00:00Z"
    })
    .to_string();
    let plan = CiPlan::external_only("macos-arm64", Some(too_small), now);
    let runner = |spec: &CommandSpec| {
        let text = spec.display();
        if text.contains("test --workspace") {
            Ok(CommandOutput::success_with_stdout(rust_output(1)))
        } else if text.contains("test-ui") {
            Ok(CommandOutput::success_with_stdout(ui_output(1, 0)))
        } else {
            Ok(CommandOutput::success())
        }
    };
    let report = ci::run_with_executor(temp.path(), &plan, &runner);
    assert!(report
        .failures
        .iter()
        .any(|item| item.contains("超限") || item.contains("增量")));
}

#[test]
fn missing_baseline_and_unparseable_summary_fail() {
    let temp = TempDir::new("ci-missing-baseline");
    let plan = CiPlan::external_only("macos-arm64", None, 1_800_000_000);
    let runner = |spec: &CommandSpec| {
        if spec.display().contains("test") {
            Ok(CommandOutput::success_with_stdout("no summary"))
        } else {
            Ok(CommandOutput::success())
        }
    };
    let report = ci::run_with_executor(temp.path(), &plan, &runner);
    assert!(report
        .failures
        .iter()
        .any(|item| item.contains("解析") || item.contains("summary")));
    assert!(report
        .failures
        .iter()
        .any(|item| item.contains("基线") || item.contains("baseline")));
    assert_eq!(plan.steps.len(), 4);
    assert_eq!(plan.steps[2].kind, CiStepKind::RustTests);
    assert_eq!(plan.steps[3].kind, CiStepKind::UiTests);
}

#[test]
fn cli_help_and_argument_validation() {
    let temp = TempDir::new("ci-args");
    assert!(ci::parse_args(&["--help".to_string()]).expect("help"));
    assert!(!ci::parse_args(&[]).expect("default"));
    assert!(ci::parse_args(&["--wat".to_string()]).is_err());
    assert!(ci::run(temp.path(), &["--wat".to_string()]).is_err());
}
