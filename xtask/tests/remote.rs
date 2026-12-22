mod support;

use std::cell::RefCell;
use std::rc::Rc;

use support::TempDir;
use xtask::command::{CommandOutput, CommandSpec};
use xtask::remote::{self, RemoteReport};

type CapturedCommands = Rc<RefCell<Vec<CommandSpec>>>;

fn capture_specs(
    run: impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) -> (
    CapturedCommands,
    impl Fn(&CommandSpec) -> Result<CommandOutput, String>,
) {
    let captured = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&captured);
    let runner = move |spec: &CommandSpec| {
        sink.borrow_mut().push(spec.clone());
        run(spec)
    };
    (captured, runner)
}

fn git_subcommand(spec: &CommandSpec) -> Vec<String> {
    assert_eq!(spec.program, "git", "unexpected program: {}", spec.program);
    let mut args = spec.args.clone();
    assert_eq!(args.first().map(String::as_str), Some("-C"));
    args.drain(0..2);
    args
}

fn remote_fixture(
    github_heads: &str,
    origin_master: &str,
    origin_develop: Option<&str>,
    ancestry: &'static str,
) -> impl Fn(&CommandSpec) -> Result<CommandOutput, String> {
    let github_heads = github_heads.to_string();
    let origin_master = origin_master.to_string();
    let origin_develop = origin_develop.map(str::to_string);
    move |spec| {
        let args = git_subcommand(spec);
        let joined = args.join(" ");
        let output = if joined == "remote" {
            CommandOutput::success_with_stdout("origin\ngithub\n")
        } else if joined.starts_with("ls-remote --heads github") {
            CommandOutput::success_with_stdout(github_heads.clone())
        } else if joined.starts_with("ls-remote --heads origin master") {
            CommandOutput::success_with_stdout(format!("{origin_master}\trefs/heads/master\n"))
        } else if joined.starts_with("ls-remote --heads origin develop") {
            match &origin_develop {
                Some(sha) => {
                    CommandOutput::success_with_stdout(format!("{sha}\trefs/heads/develop\n"))
                }
                None => CommandOutput::success(),
            }
        } else if joined.starts_with("merge-base --is-ancestor") {
            let behind = ancestry == "behind"
                && args.get(2).map(String::as_str) == Some("gggg")
                && args.get(3).map(String::as_str) == Some("oooo");
            let ahead = ancestry == "ahead"
                && args.get(2).map(String::as_str) == Some("oooo")
                && args.get(3).map(String::as_str) == Some("gggg");
            if behind || ahead {
                CommandOutput::success()
            } else {
                CommandOutput::failure(1, "")
            }
        } else if joined.starts_with("rev-list --count") {
            CommandOutput::success_with_stdout("3\n")
        } else {
            CommandOutput::failure(128, format!("unexpected args: {joined}"))
        };
        Ok(output)
    }
}

#[test]
fn in_sync_remotes_and_master_only_github_pass() {
    let temp = TempDir::new("remote-in-sync");
    let (captured, runner) = capture_specs(remote_fixture(
        "oooo\trefs/heads/master\n",
        "oooo",
        Some("dddd"),
        "in-sync",
    ));
    let report = remote::inspect_with(temp.path(), &runner);
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    assert!(report
        .pairs
        .iter()
        .any(|pair| pair.branch == "master" && pair.state == "in-sync"));
    assert!(!report.is_failure(false));
    assert!(!captured.borrow().is_empty());
}

#[test]
fn github_extra_branches_fail() {
    let temp = TempDir::new("remote-extra");
    let (_, runner) = capture_specs(remote_fixture(
        "oooo\trefs/heads/master\nffff\trefs/heads/feature/demo\n",
        "oooo",
        Some("dddd"),
        "in-sync",
    ));
    let report = remote::inspect_with(temp.path(), &runner);
    assert!(report.is_failure(false));
    assert!(report
        .problems
        .iter()
        .any(|item| item.contains("feature/demo") || item.contains("master")));
}

#[test]
fn diverged_remotes_fail() {
    let temp = TempDir::new("remote-diverged");
    let (_, runner) = capture_specs(remote_fixture(
        "gggg\trefs/heads/master\n",
        "oooo",
        Some("dddd"),
        "diverged",
    ));
    let report = remote::inspect_with(temp.path(), &runner);
    assert!(report.is_failure(false));
    assert!(report.problems.iter().any(|item| item.contains("分叉")));
}

#[test]
fn github_behind_is_allowed_unless_strict() {
    let temp = TempDir::new("remote-behind");
    let (_, runner) = capture_specs(remote_fixture(
        "gggg\trefs/heads/master\n",
        "oooo",
        Some("dddd"),
        "behind",
    ));
    let report = remote::inspect_with(temp.path(), &runner);
    assert!(!report.is_failure(false), "{:?}", report.problems);
    assert!(report.is_failure(true));
    assert!(report.notes.iter().any(|item| item.contains("落后")));
    assert!(report
        .pairs
        .iter()
        .any(|pair| pair.state == "github-behind" && pair.behind == Some(3)));
}

#[test]
fn missing_remote_is_a_note_but_no_remote_is_a_problem() {
    let temp = TempDir::new("remote-none");
    let no_remote = |spec: &CommandSpec| {
        assert_eq!(git_subcommand(spec), vec!["remote".to_string()]);
        Ok(CommandOutput::success())
    };
    let report = remote::inspect_with(temp.path(), &no_remote);
    assert!(report.is_failure(false));
    assert!(report.problems.iter().any(|item| item.contains("没有配置")));

    let origin_only = |spec: &CommandSpec| match git_subcommand(spec).join(" ").as_str() {
        "remote" => Ok(CommandOutput::success_with_stdout("origin\n")),
        args if args.starts_with("ls-remote --heads origin master") => Ok(
            CommandOutput::success_with_stdout("oooo\trefs/heads/master\n"),
        ),
        args if args.starts_with("ls-remote --heads origin develop") => {
            Ok(CommandOutput::success())
        }
        args => Err(format!("unexpected args: {args}")),
    };
    let report = remote::inspect_with(temp.path(), &origin_only);
    assert!(!report.is_failure(false), "{:?}", report.problems);
    assert!(report.notes.iter().any(|item| item.contains("github")));
}

#[test]
fn report_serializes_to_machine_readable_json() {
    let report = RemoteReport {
        remotes: vec!["origin".to_string()],
        problems: vec![],
        notes: vec!["note".to_string()],
        pairs: vec![],
        github_branches: vec![],
    };
    let value = report.to_json();
    assert_eq!(value["remotes"][0], "origin");
    assert_eq!(value["notes"][0], "note");
}

#[test]
fn cli_accepts_only_strict_and_json_flags_and_help() {
    let parsed =
        remote::parse_args(&["--strict".to_string(), "--json".to_string()]).expect("options");
    let parsed = parsed.expect("not help");
    assert!(parsed.strict && parsed.json);
    assert!(remote::parse_args(&["--help".to_string()])
        .expect("help")
        .is_none());
    assert!(remote::parse_args(&["--wat".to_string()]).is_err());
    assert!(remote::parse_args(&["master".to_string()]).is_err());
    assert!(remote::parse_args(&["--strict".to_string(), "--strict".to_string()]).is_err());
    assert!(remote::parse_args(&["--json".to_string(), "--json".to_string()]).is_err());
}
