//! Shared signed/notarized macOS bundle verification for release packagers and
//! artifact auditing.

use std::path::{Path, PathBuf};

use crate::command::{run_checked, CommandSpec, Executor};
use crate::util;

pub const MACOS_APP_RELATIVE: &str = "src-tauri/target/release/bundle/macos/skill-mcp-studio.app";
pub const MAIN_BINARY_RELATIVE: &str = "Contents/MacOS/skill-mcp-studio";
pub const EMBEDDED_CLI_RELATIVE: &str = "Contents/Resources/binaries/skill-mcp-studio-cli";
pub const EMBEDDED_LOCALE_RELATIVES: [&str; 2] = [
    "Contents/Resources/locale/zh.json",
    "Contents/Resources/locale/en.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacBundleProof {
    pub tree_hash: String,
    pub main_hash: String,
    pub embedded_cli_hash: Option<String>,
    pub signature: String,
    pub ticket: String,
    pub gatekeeper: String,
}

pub fn default_app(root: &Path) -> PathBuf {
    root.join(MACOS_APP_RELATIVE)
}

pub fn default_embedded_cli(app: &Path) -> PathBuf {
    app.join(EMBEDDED_CLI_RELATIVE)
}

pub fn default_standalone_cli(root: &Path) -> Result<PathBuf, String> {
    let triple = crate::stage_cli::host_target_triple()?;
    let extension = if triple.contains("windows") {
        ".exe"
    } else {
        ""
    };
    Ok(root
        .join("dist")
        .join(format!("skill-mcp-studio-{triple}{extension}")))
}

fn command_text(output: &crate::command::CommandOutput) -> String {
    output.combined_text().trim().to_string()
}

pub fn self_signed_internal_mode() -> bool {
    std::env::var("SMS_MACOS_INTERNAL").ok().as_deref() == Some("1")
}

pub fn verify_macos_bundle<R: Executor + ?Sized>(
    runner: &R,
    app: &Path,
) -> Result<MacBundleProof, String> {
    if !app.is_dir() {
        return Err(format!("缺少 macOS .app：{}", app.display()));
    }
    let main = app.join(MAIN_BINARY_RELATIVE);
    if !main.is_file() {
        return Err(format!("App 主程序不存在：{}", main.display()));
    }
    let embedded = app.join(EMBEDDED_CLI_RELATIVE);
    if !embedded.is_file() {
        return Err(format!("App 缺少内置 CLI：{}", embedded.display()));
    }
    for relative in EMBEDDED_LOCALE_RELATIVES {
        let locale = app.join(relative);
        if !locale.is_file() {
            return Err(format!("App 缺少内置语言包：{}", locale.display()));
        }
    }
    let embedded_cli_hash = Some(util::sha256_file(&embedded)?);

    let signature = run_checked(
        runner,
        &CommandSpec::new("codesign")
            .args(["--verify", "--deep", "--strict", "--verbose=2"])
            .arg(app.to_string_lossy().into_owned()),
        "codesign",
    )?;
    let (ticket, gatekeeper) = if self_signed_internal_mode() {
        (
            "self-signed internal: stapler validate skipped".to_string(),
            "self-signed internal: spctl skipped".to_string(),
        )
    } else {
        let ticket = run_checked(
            runner,
            &CommandSpec::new("xcrun")
                .args(["stapler", "validate", "-v"])
                .arg(app.to_string_lossy().into_owned()),
            "xcrun stapler",
        )?;
        let gatekeeper = run_checked(
            runner,
            &CommandSpec::new("spctl")
                .args(["--assess", "--type", "execute", "--verbose=4"])
                .arg(app.to_string_lossy().into_owned()),
            "spctl",
        )?;
        (command_text(&ticket), command_text(&gatekeeper))
    };
    verify_cli_signature(runner, &embedded)?;

    Ok(MacBundleProof {
        tree_hash: util::sha256_tree(app)?,
        main_hash: util::sha256_file(&main)?,
        embedded_cli_hash,
        signature: command_text(&signature),
        ticket,
        gatekeeper,
    })
}

pub fn verify_cli_signature<R: Executor + ?Sized>(
    runner: &R,
    cli: &Path,
) -> Result<String, String> {
    if !cli.is_file() {
        return Err(format!("缺少 CLI 文件：{}", cli.display()));
    }
    let output = run_checked(
        runner,
        &CommandSpec::new("codesign")
            .args(["--verify", "--strict", "--verbose=2"])
            .arg(cli.to_string_lossy().into_owned()),
        "codesign",
    )?;
    Ok(command_text(&output))
}
