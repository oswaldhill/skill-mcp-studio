//! Build the real `sms-cli` binary and stage it into Tauri resources and `dist`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const STAGED_CLI_NAME: &str = "skill-mcp-studio-cli";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageCliPlan {
    pub root: PathBuf,
    pub target: String,
    pub build_args: Vec<String>,
    pub source_binary: PathBuf,
    pub app_binary: PathBuf,
    pub dist_binary: PathBuf,
}

fn validate_target(target: &str) -> Result<(), String> {
    let valid = !target.is_empty()
        && !target.starts_with('-')
        && !target.ends_with('-')
        && target
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if valid {
        Ok(())
    } else {
        Err(format!("非法 target triple：{target}"))
    }
}

pub fn host_target_triple() -> Result<String, String> {
    let triple = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        (os, arch) => {
            return Err(format!(
                "无法自动推断当前平台 {os}/{arch} 的 target triple，请显式传入 --target <triple>"
            ));
        }
    };
    Ok(triple.to_string())
}

pub fn plan(root: &Path, requested_target: Option<&str>) -> Result<StageCliPlan, String> {
    let target = match requested_target {
        Some(target) => {
            validate_target(target)?;
            target.to_string()
        }
        None => host_target_triple()?,
    };
    let extension = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    let cli_name = format!("skill-mcp-studio-cli{extension}");
    let source_binary = PathBuf::from("src-tauri")
        .join("target")
        .join(&target)
        .join("release")
        .join(&cli_name);
    let app_binary = PathBuf::from("src-tauri").join("binaries").join(&cli_name);
    let dist_binary = PathBuf::from("dist").join(format!("skill-mcp-studio-{target}{extension}"));
    let build_args = vec![
        "build".to_string(),
        "--release".to_string(),
        "--locked".to_string(),
        "--target".to_string(),
        target.clone(),
        "-p".to_string(),
        "sms-cli".to_string(),
        "--bin".to_string(),
        "skill-mcp-studio-cli".to_string(),
    ];
    Ok(StageCliPlan {
        root: root.to_path_buf(),
        target,
        build_args,
        source_binary,
        app_binary,
        dist_binary,
    })
}

impl StageCliPlan {
    pub fn from_args(root: &Path, args: &[String]) -> Result<Self, String> {
        let target = match args {
            [] => None,
            [flag, value] if flag == "--target" => Some(value.as_str()),
            [arg] if arg.starts_with("--target=") => Some(&arg["--target=".len()..]),
            _ => {
                return Err("用法: cargo xtask stage-cli [--target <triple>]".to_string());
            }
        };
        plan(root, target)
    }
}

pub fn run_with_runner<F>(plan: &StageCliPlan, runner: F) -> Result<(), String>
where
    F: FnOnce(&[String]) -> Result<(), String>,
{
    runner(&plan.build_args)
}

fn copy_executable(source: &Path, destination: &Path) -> Result<(), String> {
    let parent = destination
        .parent()
        .ok_or_else(|| format!("暂存目标没有父目录：{}", destination.display()))?;
    if destination.is_dir() {
        fs::remove_dir_all(destination).map_err(|error| {
            format!(
                "无法清理旧版目录形态的 CLI 构建产物 {}：{error}",
                destination.display()
            )
        })?;
    }
    fs::create_dir_all(parent)
        .map_err(|error| format!("无法创建目录 {}：{error}", parent.display()))?;
    fs::copy(source, destination).map_err(|error| {
        format!(
            "无法复制 CLI {} -> {}：{error}",
            source.display(),
            destination.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(destination)
            .map_err(|error| format!("无法读取 {} 权限：{error}", destination.display()))?
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(destination, permissions)
            .map_err(|error| format!("无法设置 {} 可执行权限：{error}", destination.display()))?;
    }
    Ok(())
}

/// Copy the freshly built binary to the Tauri resource directory and the
/// platform release-name output under `dist/`.
pub fn stage_binary(plan: &StageCliPlan) -> Result<(), String> {
    let source = plan.root.join(&plan.source_binary);
    if !source.is_file() {
        return Err(format!(
            "未找到已编译的 sms-cli：{}；请先执行 cargo {}",
            source.display(),
            plan.build_args.join(" ")
        ));
    }
    let app_binary = plan.root.join(&plan.app_binary);
    let dist_binary = plan.root.join(&plan.dist_binary);
    copy_executable(&source, &app_binary)?;
    if let Err(error) = copy_executable(&source, &dist_binary) {
        let _ = fs::remove_file(&app_binary);
        return Err(error);
    }
    Ok(())
}

fn system_build(plan: &StageCliPlan) -> Result<(), String> {
    let output = Command::new("cargo")
        .args(&plan.build_args)
        .current_dir(&plan.root)
        .output()
        .map_err(|error| format!("无法启动 cargo：{error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "sms-cli 构建失败（{:?}）：{}",
            output.status.code(),
            format!("{stdout}{stderr}").trim()
        ));
    }
    Ok(())
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    let plan = StageCliPlan::from_args(root, args)?;
    run_with_runner(&plan, |_| system_build(&plan))?;
    stage_binary(&plan)?;
    println!(
        "CLI 已构建并暂存：{}；{}",
        plan.app_binary.display(),
        plan.dist_binary.display()
    );
    Ok(())
}
