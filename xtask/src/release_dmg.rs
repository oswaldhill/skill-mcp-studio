//! macOS DMG packaging directly from a signed/notarized/stapled `.app`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::command::{run_checked, CommandSpec, Executor, SystemExecutor};
use crate::release_common;
use crate::util;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseDmgOptions {
    pub app: PathBuf,
    pub embedded_cli: PathBuf,
    pub standalone_cli: PathBuf,
    pub output: PathBuf,
    pub signing_identity: String,
    pub notary_profile: String,
}

fn usage() -> String {
    "用法: cargo xtask release-dmg".to_string()
}

pub fn parse_args(args: &[String]) -> Result<bool, String> {
    match args {
        [] => Ok(false),
        [flag] if flag == "--help" || flag == "-h" => Ok(true),
        _ => Err(usage()),
    }
}

fn default_output_path(root: &Path) -> Result<PathBuf, String> {
    let version = fs::read_to_string(root.join("version.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("version")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| "0.0.0".to_string());
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    Ok(root
        .join("dist")
        .join(format!("skill-mcp-studio_{version}_{arch}.dmg")))
}

fn default_options(root: &Path) -> Result<ReleaseDmgOptions, String> {
    let signing_identity = std::env::var("SMS_CODESIGN_IDENTITY")
        .or_else(|_| std::env::var("APPLE_SIGNING_IDENTITY"))
        .map_err(|_| {
            "缺少 SMS_CODESIGN_IDENTITY（或 APPLE_SIGNING_IDENTITY），公开发布禁止 ad-hoc"
                .to_string()
        })?;
    let notary_profile = match std::env::var("SMS_NOTARY_PROFILE") {
        Ok(value) => value,
        Err(_) if release_common::self_signed_internal_mode() => String::new(),
        Err(_) => return Err("缺少 SMS_NOTARY_PROFILE，无法执行公证".to_string()),
    };
    let app = release_common::default_app(root);
    let embedded_cli = release_common::default_embedded_cli(&app);
    let standalone_cli = release_common::default_standalone_cli(root)?;
    let output = default_output_path(root)?;
    Ok(ReleaseDmgOptions {
        app,
        embedded_cli,
        standalone_cli,
        output,
        signing_identity,
        notary_profile,
    })
}

fn validate_inputs(options: &ReleaseDmgOptions) -> Result<(), String> {
    if options.signing_identity.trim().is_empty() {
        return Err("signing_identity 不能为空（禁止回退 ad-hoc）".to_string());
    }
    if !release_common::self_signed_internal_mode() && options.notary_profile.trim().is_empty() {
        return Err("notary_profile 不能为空".to_string());
    }
    if !options
        .app
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".app"))
    {
        return Err(format!(
            "release-dmg 只接受 .app：{}",
            options.app.display()
        ));
    }
    if !options
        .output
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".dmg"))
    {
        return Err(format!(
            "release-dmg 输出名必须以 .dmg 结尾，收到 {}",
            options.output.display()
        ));
    }
    if !options.app.is_dir() {
        return Err(format!("缺少 App：{}", options.app.display()));
    }
    let expected_embedded = release_common::default_embedded_cli(&options.app);
    if options.embedded_cli != expected_embedded || !options.embedded_cli.is_file() {
        return Err(format!(
            "内置 CLI 必须位于 App 资源目录：{}",
            expected_embedded.display()
        ));
    }
    if !options.standalone_cli.is_file() {
        return Err(format!(
            "缺少独立 CLI：{}",
            options.standalone_cli.display()
        ));
    }
    Ok(())
}

fn verify_inputs<R: Executor + ?Sized>(
    runner: &R,
    options: &ReleaseDmgOptions,
    expected: &(
        release_common::MacBundleProof,
        String,
        String,
        String,
        String,
    ),
) -> Result<(), String> {
    let app = release_common::verify_macos_bundle(runner, &options.app)?;
    if app != expected.0 {
        return Err("打包前后 App 哈希、签名或公证票据发生变化".to_string());
    }
    let embedded_signature = release_common::verify_cli_signature(runner, &options.embedded_cli)?;
    if embedded_signature != expected.1 || util::sha256_file(&options.embedded_cli)? != expected.2 {
        return Err("打包前后内置 CLI 哈希或签名发生变化".to_string());
    }
    let standalone_signature =
        release_common::verify_cli_signature(runner, &options.standalone_cli)?;
    if standalone_signature != expected.3
        || util::sha256_file(&options.standalone_cli)? != expected.4
    {
        return Err("打包前后独立 CLI 哈希或签名发生变化".to_string());
    }
    Ok(())
}

pub fn run_with<R: Executor + ?Sized>(
    options: &ReleaseDmgOptions,
    runner: &R,
) -> Result<PathBuf, String> {
    validate_inputs(options)?;
    let app_proof = release_common::verify_macos_bundle(runner, &options.app)?;
    let embedded_signature = release_common::verify_cli_signature(runner, &options.embedded_cli)?;
    let embedded_hash = util::sha256_file(&options.embedded_cli)?;
    let standalone_signature =
        release_common::verify_cli_signature(runner, &options.standalone_cli)?;
    let standalone_hash = util::sha256_file(&options.standalone_cli)?;
    let expected = (
        app_proof.clone(),
        embedded_signature,
        embedded_hash,
        standalone_signature,
        standalone_hash,
    );

    if let Some(parent) = options.output.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
    }

    let staging = util::TempDir::new("release-dmg-staging")?;
    let staged_app = staging.path().join(
        options
            .app
            .file_name()
            .ok_or_else(|| "App 缺少文件名".to_string())?,
    );
    run_checked(
        runner,
        &CommandSpec::new("ditto")
            .arg(options.app.to_string_lossy().into_owned())
            .arg(staged_app.to_string_lossy().into_owned()),
        "ditto",
    )?;
    if util::sha256_tree(&staged_app)? != app_proof.tree_hash {
        return Err("staging App 与已签名输入 App 的树哈希不一致".to_string());
    }
    util::create_symlink(
        Path::new("/Applications"),
        &staging.path().join("Applications"),
    )?;

    run_checked(
        runner,
        &CommandSpec::new("hdiutil")
            .args(["create", "-srcfolder"])
            .arg(staging.path().to_string_lossy().into_owned())
            .args([
                "-volname",
                "skill-mcp-studio",
                "-fs",
                "HFS+",
                "-format",
                "UDZO",
                "-imagekey",
                "zlib-level=9",
            ])
            .arg(options.output.to_string_lossy().into_owned()),
        "hdiutil",
    )?;
    if !options.output.is_file() {
        return Err(format!("hdiutil 未生成 DMG：{}", options.output.display()));
    }
    verify_inputs(runner, options, &expected)?;

    if release_common::self_signed_internal_mode() {
        run_checked(
            runner,
            &CommandSpec::new("codesign")
                .args(["--force", "--sign", &options.signing_identity])
                .arg(options.output.to_string_lossy().into_owned()),
            "codesign",
        )?;
    } else {
        run_checked(
            runner,
            &CommandSpec::new("codesign")
                .args([
                    "--force",
                    "--sign",
                    &options.signing_identity,
                    "--timestamp",
                ])
                .arg(options.output.to_string_lossy().into_owned()),
            "codesign",
        )?;
        run_checked(
            runner,
            &CommandSpec::new("xcrun")
                .args(["notarytool", "submit"])
                .arg(options.output.to_string_lossy().into_owned())
                .args(["--keychain-profile", &options.notary_profile, "--wait"]),
            "xcrun notarytool",
        )?;
        run_checked(
            runner,
            &CommandSpec::new("xcrun")
                .args(["stapler", "staple"])
                .arg(options.output.to_string_lossy().into_owned()),
            "xcrun stapler",
        )?;
        run_checked(
            runner,
            &CommandSpec::new("xcrun")
                .args(["stapler", "validate"])
                .arg(options.output.to_string_lossy().into_owned()),
            "xcrun stapler",
        )?;
    }
    run_checked(
        runner,
        &CommandSpec::new("codesign")
            .args(["--verify", "--verbose=4"])
            .arg(options.output.to_string_lossy().into_owned()),
        "codesign",
    )?;

    verify_inputs(runner, options, &expected)?;
    Ok(options.output.clone())
}

pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    if parse_args(args)? {
        println!("{}", usage());
        return Ok(());
    }
    if !cfg!(target_os = "macos") {
        return Err("release-dmg 仅在 macOS 上运行".to_string());
    }
    let options = default_options(root)?;
    let output = run_with(&options, &SystemExecutor)?;
    println!("✓ 已生成 {}", output.display());
    Ok(())
}
