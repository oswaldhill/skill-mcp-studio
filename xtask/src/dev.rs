//! Development launcher: rebuild the web assets, then run `tauri dev` with the
//! fixed development configuration.

use std::path::Path;
use std::process::Command;

use crate::build_gui;

pub const DEV_CONFIG: &str = "src-tauri/tauri.dev.conf.json";

fn validate_user_args(args: &[String]) -> Result<Vec<String>, String> {
    let mut input = args;
    if input.first().is_some_and(|arg| arg == "--") {
        input = &input[1..];
    }
    if let Some(conflicting) = input
        .iter()
        .find(|arg| *arg == "--config" || arg.starts_with("--config="))
    {
        return Err(format!(
            "cargo xtask dev 不允许传入 --config（收到 {conflicting}），固定配置为 {DEV_CONFIG}"
        ));
    }
    Ok(input.to_vec())
}

pub fn build_tauri_args(user_args: &[String]) -> Result<Vec<String>, String> {
    let user_args = validate_user_args(user_args)?;
    let mut args = vec![
        "dev".to_string(),
        "--config".to_string(),
        DEV_CONFIG.to_string(),
    ];
    args.extend(user_args);
    Ok(args)
}

pub fn run_with<B, R>(root: &Path, args: &[String], build: B, runner: R) -> Result<(), String>
where
    B: FnOnce(&Path) -> Result<(), String>,
    R: FnOnce(&Path, &[String]) -> Result<(), String>,
{
    let tauri_args = build_tauri_args(args)?;
    build(root)?;
    runner(root, &tauri_args)
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    run_with(
        root,
        args,
        |root| build_gui::run(root, &[]),
        |root, tauri_args| {
            let status = Command::new("tauri")
                .args(tauri_args)
                .current_dir(root)
                .status()
                .map_err(|error| format!("无法启动 tauri dev：{error}"))?;
            if status.success() {
                Ok(())
            } else {
                Err(format!("tauri dev 失败（退出码 {status}）"))
            }
        },
    )
}
