//! macOS release ZIP creation from a signed/notarized/stapled `.app`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::command::{run_checked, CommandSpec, Executor, SystemExecutor};
use crate::release_common;
use crate::util;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseZipOptions {
    pub app: PathBuf,
    pub output: PathBuf,
}

fn usage() -> String {
    "用法: cargo xtask release-zip".to_string()
}

pub fn parse_args(args: &[String]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--help" || flag == "-h" => Ok(true),
        _ => Err(usage()),
    }
}

fn default_options(root: &Path) -> Result<ReleaseZipOptions, String> {
    let app = release_common::default_app(root);
    let name = app
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("无法读取 App 名称：{}", app.display()))?;
    let output = root.join("dist").join(format!("{name}.zip"));
    Ok(ReleaseZipOptions { app, output })
}

fn find_extracted_app(root: &Path, expected_name: Option<&str>) -> Result<PathBuf, String> {
    if let Some(expected_name) = expected_name {
        let expected = root.join(expected_name);
        if expected.is_dir() {
            return Ok(expected);
        }
    }
    let mut matches = Vec::new();
    let entries = fs::read_dir(root)
        .map_err(|error| format!("无法遍历解压目录 {}：{error}", root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法遍历解压目录：{error}"))?;
        let path = entry.path();
        if path.is_dir()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".app"))
        {
            matches.push(path);
        }
    }
    matches.sort();
    match matches.len() {
        0 => Err("ZIP 解压后缺少 .app".to_string()),
        1 => Ok(matches.remove(0)),
        _ => Err("ZIP 解压后包含多个 .app，无法确定校验目标".to_string()),
    }
}

pub fn run_with<R: Executor + ?Sized>(
    options: &ReleaseZipOptions,
    runner: &R,
) -> Result<PathBuf, String> {
    let app_name = options
        .app
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("非法 App 路径：{}", options.app.display()))?;
    if !app_name.ends_with(".app") {
        return Err(format!(
            "release-zip 只接受 .app：{}",
            options.app.display()
        ));
    }
    let output_name = options
        .output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("非法输出路径：{}", options.output.display()))?;
    if !output_name.ends_with(".app.zip") {
        return Err(format!(
            "release-zip 输出名必须以 .app.zip 结尾，收到 {output_name:?}"
        ));
    }

    let before = release_common::verify_macos_bundle(runner, &options.app)?;
    if let Some(parent) = options.output.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
    }

    run_checked(
        runner,
        &CommandSpec::new("ditto")
            .args(["-c", "-k", "--keepParent"])
            .arg(options.app.to_string_lossy().into_owned())
            .arg(options.output.to_string_lossy().into_owned()),
        "ditto",
    )?;
    if !options.output.is_file() {
        return Err(format!("ditto 未生成 ZIP：{}", options.output.display()));
    }

    let after = release_common::verify_macos_bundle(runner, &options.app)?;
    if after != before {
        return Err("打包前后输入 .app 的哈希、签名或公证票据发生变化".to_string());
    }

    let extract = util::TempDir::new("release-zip-extract")?;
    run_checked(
        runner,
        &CommandSpec::new("ditto")
            .args(["-x", "-k"])
            .arg(options.output.to_string_lossy().into_owned())
            .arg(extract.path().to_string_lossy().into_owned()),
        "ditto",
    )?;
    let extracted_app = find_extracted_app(extract.path(), Some(app_name))?;
    let extracted = release_common::verify_macos_bundle(runner, &extracted_app)?;
    if extracted.main_hash != before.main_hash
        || extracted.tree_hash != before.tree_hash
        || extracted.embedded_cli_hash != before.embedded_cli_hash
    {
        return Err("ZIP 解压后主程序或内置资源哈希与输入 .app 不一致".to_string());
    }
    Ok(options.output.clone())
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    if parse_args(args)? {
        println!("{}", usage());
        return Ok(());
    }
    if !cfg!(target_os = "macos") {
        return Err("release-zip 仅在 macOS 上运行".to_string());
    }
    let options = default_options(root)?;
    let output = run_with(&options, &SystemExecutor)?;
    println!("✓ 已生成 {}", output.display());
    Ok(())
}
