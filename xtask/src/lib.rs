//! Repository automation entry point.

pub mod artifacts;
pub mod benchmark;
pub mod branch_policy;
pub mod build_gui;
pub mod check_build_sync;
pub mod ci;
pub mod cold_start;
pub mod command;
pub mod dev;
pub mod doc_checks;
pub mod no_python;
pub mod parity;
pub mod privacy;
pub mod readme_stats;
pub mod release_common;
pub mod release_dmg;
pub mod release_notes;
pub mod release_zip;
pub mod remote;
pub mod stage_cli;
pub mod test_ui;
pub mod util;
pub mod verify;
pub mod version;

use std::path::{Path, PathBuf};

pub fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live under the workspace root")
        .to_path_buf()
}

pub fn run(args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let root = workspace_root();
    run_in(&root, args)
}

pub fn run_in(root: &Path, args: impl IntoIterator<Item = String>) -> Result<(), String> {
    let args: Vec<String> = args.into_iter().collect();
    if args.is_empty() {
        print_help();
        return Ok(());
    }
    if matches!(args.first().map(String::as_str), Some("--help" | "-h")) {
        if args.len() == 1 {
            print_help();
            return Ok(());
        }
        return Err("--help 不接受额外参数".to_string());
    }
    let command = args[0].as_str();
    let rest = &args[1..];
    match command {
        "build-gui" => build_gui::run(root, rest),
        "prepare" => {
            if rest.is_empty() {
                build_gui::run(root, &[])?;
                if root.join("Cargo.toml").is_file() {
                    stage_cli::run(root, &[])?;
                }
                Ok(())
            } else {
                Err("用法: cargo xtask prepare".to_string())
            }
        }
        "stage-cli" => stage_cli::run(root, rest),
        "dev" => dev::run(root, rest),
        "test-ui" => test_ui::run(root, rest),
        "bump-version" => version::run(root, rest),
        "sync-readme-stats" => readme_stats::run(root, rest),
        command
            if command == concat!("verify-no-pyth", "on-runtime")
                || command == concat!("no-pyth", "on") =>
        {
            if rest.is_empty() {
                no_python::run(root)
            } else {
                Err(concat!("用法: cargo xtask verify-no-pyth", "on-runtime").to_string())
            }
        }
        "privacy" | "verify-privacy" => {
            if rest.is_empty() {
                privacy::run(root)
            } else {
                Err("用法: cargo xtask privacy".to_string())
            }
        }
        "ci" => ci::run(root, rest),
        "verify" => verify::run(root, rest),
        "verify-remote" => remote::run(root, rest),
        "branch-policy" => branch_policy::run(root, rest),
        "check-build-sync" => check_build_sync::run(root, rest),
        "cold-start" => cold_start::run(root, rest),
        "release-dmg" => release_dmg::run(root, rest),
        "release-zip" => release_zip::run(root, rest),
        "release-notes" => release_notes::run(root, rest),
        "audit-artifacts" => artifacts::run(root, rest),
        "parity" => parity::run(root, rest),
        "benchmark" => benchmark::run(root, rest),
        other => Err(format!(
            "unknown xtask command: {other}\nRun `cargo xtask --help`."
        )),
    }
}

pub fn run_from_env() -> Result<(), String> {
    run(std::env::args().skip(1))
}

fn print_help() {
    print!("{}", help_text());
}

pub fn help_text() -> String {
    [
        "Skill MCP Studio xtask",
        "Usage: cargo xtask <command> [options]",
        "Commands:",
        "  build-gui [--check]",
        "  prepare",
        "  stage-cli [--target <triple>]",
        "  dev [-- <tauri_args>...]",
        "  test-ui [--filter <pattern>]",
        "  bump-version --bump <major|minor|patch> [--dry-run]",
        "  sync-readme-stats [--check|--fix]",
        concat!("  verify-no-pyth", "on-runtime"),
        "  privacy",
        "  ci",
        "  verify [--json]",
        "  verify-remote [--strict] [--json]",
        "  branch-policy",
        "  check-build-sync [--fix]",
        "  cold-start --app <path> --timeout <sec>",
        "  release-dmg",
        "  release-zip",
        "  release-notes --tag <tag>",
        "  audit-artifacts --path <dir> [--platform <platform>] [--allow-unsigned-internal]",
        "  parity",
        "  benchmark --baseline <file> --json",
    ]
    .join("\n")
        + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_succeeds() {
        assert!(run(["--help".to_string()]).is_ok());
    }

    #[test]
    fn unknown_command_fails() {
        assert!(run(["nope".to_string()]).is_err());
    }
}
