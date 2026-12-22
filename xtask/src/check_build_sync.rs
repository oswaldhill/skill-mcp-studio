//! Read-only-by-default check that GUI sources, `gui/dist` and optional local
//! build products are in sync.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::build_gui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckBuildSyncMode {
    Help,
    Check,
    Fix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSyncReport {
    pub ok: bool,
    pub findings: Vec<String>,
    pub checked: Vec<String>,
    pub fixes: Vec<String>,
}

fn usage() -> String {
    "用法: cargo xtask check-build-sync [--fix]".to_string()
}

pub fn parse_args(args: &[String]) -> Result<CheckBuildSyncMode, String> {
    match args {
        [] => Ok(CheckBuildSyncMode::Check),
        [flag] if flag == "--fix" => Ok(CheckBuildSyncMode::Fix),
        [flag] if flag == "--help" || flag == "-h" => Ok(CheckBuildSyncMode::Help),
        _ => Err(usage()),
    }
}

fn collect_files(directory: &Path, output: &mut Vec<PathBuf>) -> Result<(), String> {
    if !directory.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<_> = fs::read_dir(directory)
        .map_err(|error| format!("无法读取 {}：{error}", directory.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("无法遍历 {}：{error}", directory.display()))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, output)?;
        } else if path.is_file() {
            output.push(path);
        }
    }
    Ok(())
}

fn latest_mtime(paths: &[PathBuf]) -> Result<Option<SystemTime>, String> {
    let mut latest: Option<SystemTime> = None;
    for path in paths {
        let modified = fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .map_err(|error| format!("无法读取 {} 修改时间：{error}", path.display()))?;
        if latest.is_none_or(|current| modified > current) {
            latest = Some(modified);
        }
    }
    Ok(latest)
}

fn local_build_artifacts(root: &Path) -> Vec<PathBuf> {
    let mut artifacts = Vec::new();
    let mac_app = root.join(
        "src-tauri/target/release/bundle/macos/skill-mcp-studio.app/Contents/MacOS/skill-mcp-studio",
    );
    if mac_app.is_file() {
        artifacts.push(mac_app);
    }
    for relative in [
        "src-tauri/target/release/bundle/nsis",
        "src-tauri/target/release/bundle/msi",
        "src-tauri/target/release/bundle/deb",
        "src-tauri/target/release/bundle/rpm",
        "src-tauri/target/release/bundle/appimage",
        "src-tauri/target/release/bundle/dmg",
    ] {
        let mut files = Vec::new();
        if collect_files(&root.join(relative), &mut files).is_ok() {
            artifacts.extend(files.into_iter().filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "exe" | "msi" | "deb" | "rpm" | "appimage" | "dmg"
                        )
                    })
            }));
        }
    }
    artifacts.sort();
    artifacts.dedup();
    artifacts
}

pub fn check(root: &Path) -> Result<BuildSyncReport, String> {
    let mut findings = Vec::new();
    let mut checked = Vec::new();

    checked.push("gui/dist".to_string());
    if let Err(error) = build_gui::check(root) {
        findings.push(error);
    }

    let dist = root.join("gui/dist");
    let mut dist_files = Vec::new();
    collect_files(&dist, &mut dist_files)?;
    let dist_latest = if dist_files.is_empty() {
        None
    } else {
        latest_mtime(&dist_files)?
    };

    let artifacts = local_build_artifacts(root);
    if artifacts.is_empty() {
        checked.push("本地构建产物（可选，不存在）".to_string());
    }
    if let Some(dist_latest) = dist_latest {
        for artifact in artifacts {
            let relative = artifact
                .strip_prefix(root)
                .unwrap_or(&artifact)
                .to_string_lossy()
                .replace('\\', "/");
            checked.push(relative.clone());
            let modified = fs::metadata(&artifact)
                .and_then(|metadata| metadata.modified())
                .map_err(|error| format!("无法读取 {} 修改时间：{error}", artifact.display()))?;
            if modified < dist_latest {
                findings.push(format!("dist 比本地构建产物新（未重新打包）：{relative}"));
            }
        }
    }

    Ok(BuildSyncReport {
        ok: findings.is_empty(),
        findings,
        checked,
        fixes: Vec::new(),
    })
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    match parse_args(args)? {
        CheckBuildSyncMode::Help => {
            println!("{}", usage());
            Ok(())
        }
        CheckBuildSyncMode::Check => {
            let report = check(root)?;
            print_report(&report);
            if report.ok {
                Ok(())
            } else {
                Err(format!("构建产物不同步：{}", report.findings.join("；")))
            }
        }
        CheckBuildSyncMode::Fix => {
            let summary = build_gui::build(root)?;
            let mut report = check(root)?;
            report
                .fixes
                .push(format!("已重建 gui/dist（{} 个文件）", summary.files.len()));
            print_report(&report);
            if report.ok {
                Ok(())
            } else {
                Err(format!(
                    "--fix 只重建可写生成物 gui/dist；仍有构建产物未同步：{}",
                    report.findings.join("；")
                ))
            }
        }
    }
}

fn print_report(report: &BuildSyncReport) {
    for fix in &report.fixes {
        println!("✓ {fix}");
    }
    for checked in &report.checked {
        println!("检查: {checked}");
    }
    for finding in &report.findings {
        println!("✗ {finding}");
    }
    if report.ok {
        println!("✓ 源码、gui/dist 与本地构建产物同步");
    }
}
