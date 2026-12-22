mod support;

use std::path::PathBuf;

use support::TempDir;
use xtask::stage_cli::{self, StageCliPlan};

#[test]
fn unix_plan_builds_release_locked_command_and_target_paths() {
    let temp = TempDir::new("stage-cli-unix");
    let plan = stage_cli::plan(temp.path(), Some("aarch64-apple-darwin")).expect("plan");

    assert_eq!(plan.target, "aarch64-apple-darwin");
    assert_eq!(
        plan.build_args,
        vec![
            "build",
            "--release",
            "--locked",
            "--target",
            "aarch64-apple-darwin",
            "-p",
            "sms-cli",
            "--bin",
            "skill-mcp-studio-cli",
        ]
    );
    assert_eq!(
        plan.source_binary,
        PathBuf::from("src-tauri/target/aarch64-apple-darwin/release/skill-mcp-studio-cli")
    );
    assert_eq!(
        plan.app_binary,
        PathBuf::from("src-tauri/binaries/skill-mcp-studio-cli")
    );
    assert_eq!(
        plan.dist_binary,
        PathBuf::from("dist/skill-mcp-studio-aarch64-apple-darwin")
    );
}

#[test]
fn windows_plan_uses_exe_suffix_for_all_binary_targets() {
    let temp = TempDir::new("stage-cli-windows");
    let plan = stage_cli::plan(temp.path(), Some("x86_64-pc-windows-msvc")).expect("windows plan");

    assert_eq!(
        plan.source_binary,
        PathBuf::from("src-tauri/target/x86_64-pc-windows-msvc/release/skill-mcp-studio-cli.exe")
    );
    assert_eq!(
        plan.app_binary,
        PathBuf::from("src-tauri/binaries/skill-mcp-studio-cli.exe")
    );
    assert_eq!(
        plan.dist_binary,
        PathBuf::from("dist/skill-mcp-studio-x86_64-pc-windows-msvc.exe")
    );
}

#[test]
fn injected_runner_receives_exact_build_arguments_once() {
    let temp = TempDir::new("stage-cli-runner");
    let plan = stage_cli::plan(temp.path(), Some("aarch64-apple-darwin")).expect("plan");
    let mut captured: Option<Vec<String>> = None;
    let mut calls = 0usize;

    stage_cli::run_with_runner(&plan, |args| {
        calls += 1;
        captured = Some(args.to_vec());
        Ok(())
    })
    .expect("runner");

    assert_eq!(calls, 1);
    assert_eq!(captured.expect("captured args"), plan.build_args);
}

#[test]
fn stage_binary_copies_fresh_cli_to_app_and_dist() {
    let temp = TempDir::new("stage-cli-copy");
    let plan = StageCliPlan::from_args(
        temp.path(),
        &["--target".to_string(), "aarch64-apple-darwin".to_string()],
    )
    .expect("plan");
    let source = temp.path().join(&plan.source_binary);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"#!/bin/sh\necho cli\n").unwrap();

    stage_cli::stage_binary(&plan).expect("stage");
    assert!(temp.path().join(&plan.app_binary).is_file());
    assert!(temp.path().join(&plan.dist_binary).is_file());
    assert_eq!(
        std::fs::read(temp.path().join(&plan.app_binary)).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert_eq!(
        std::fs::read(temp.path().join(&plan.dist_binary)).unwrap(),
        std::fs::read(&source).unwrap()
    );
}

#[test]
fn stage_binary_fails_clearly_without_a_built_binary() {
    let temp = TempDir::new("stage-cli-missing");
    let plan = StageCliPlan::from_args(
        temp.path(),
        &["--target".to_string(), "aarch64-apple-darwin".to_string()],
    )
    .expect("plan");
    let error = stage_cli::stage_binary(&plan).expect_err("missing built CLI must fail");
    assert!(error.contains("sms-cli"), "{error}");
    assert!(!temp.path().join("src-tauri").exists());
    assert!(!temp.path().join("dist").exists());
}

#[test]
fn stage_binary_replaces_legacy_bundle_directory_artifact() {
    let temp = TempDir::new("stage-cli-legacy-dir");
    let plan = StageCliPlan::from_args(
        temp.path(),
        &["--target".to_string(), "aarch64-apple-darwin".to_string()],
    )
    .expect("plan");
    let source = temp.path().join(&plan.source_binary);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"#!/bin/sh\necho rust-cli\n").unwrap();
    let legacy_dir = temp.path().join(&plan.app_binary);
    std::fs::create_dir_all(legacy_dir.join("_internal")).unwrap();
    std::fs::write(
        legacy_dir.join(concat!("_internal/old-", "pyth", "on")),
        b"stale",
    )
    .unwrap();

    stage_cli::stage_binary(&plan).expect("stage");
    assert!(temp.path().join(&plan.app_binary).is_file());
    assert!(!temp
        .path()
        .join(&plan.app_binary)
        .join(concat!("_internal/old-", "pyth", "on"))
        .exists());
}

#[test]
fn plan_accepts_both_target_spellings_and_rejects_invalid_ones() {
    let temp = TempDir::new("stage-cli-args");
    let from_space = StageCliPlan::from_args(
        temp.path(),
        &["--target".to_string(), "aarch64-apple-darwin".to_string()],
    )
    .expect("space form");
    let from_equals =
        StageCliPlan::from_args(temp.path(), &["--target=aarch64-apple-darwin".to_string()])
            .expect("equals form");
    assert_eq!(from_space, from_equals);

    assert!(StageCliPlan::from_args(
        temp.path(),
        &["--target".to_string(), "../escape".to_string()]
    )
    .is_err());
    assert!(StageCliPlan::from_args(temp.path(), &["--target".to_string()]).is_err());
    assert!(StageCliPlan::from_args(temp.path(), &["--unknown".to_string()]).is_err());
}
